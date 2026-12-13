//! Owns the embedded backend and the game session. No helper executables.
use crate::{error::LauncherError, injector, state, steam};
use neverlose_server::launcher::{LauncherConfig, LauncherServer};
use std::{path::{Path, PathBuf}, process::Command, sync::{atomic::{AtomicBool, Ordering}, Mutex}, time::Duration};
use std::os::windows::process::CommandExt;
use tauri::{Emitter, Manager};
use tokio::sync::watch;

static SESSION: Mutex<Option<watch::Sender<bool>>> = Mutex::new(None);
static WINDOW_HIDDEN: AtomicBool = AtomicBool::new(false);

pub fn active() -> bool { SESSION.lock().unwrap_or_else(|error| error.into_inner()).is_some() }
pub fn hide_window() { WINDOW_HIDDEN.store(true, Ordering::Release); }
pub fn request_stop() {
    if let Some(session) = SESSION.lock().unwrap_or_else(|error| error.into_inner()).as_ref() {
        let _ = session.send(true);
    }
}

struct SessionGuard;
impl Drop for SessionGuard {
    fn drop(&mut self) { *SESSION.lock().unwrap_or_else(|error| error.into_inner()) = None; }
}

pub async fn launch(app: tauri::AppHandle, cloud: PathBuf, dll: PathBuf, appid: i32, config: Option<i32>) -> Result<(), LauncherError> {
    let (cancel, mut cancelled) = watch::channel(false);
    {
        let mut current = SESSION.lock().unwrap_or_else(|error| error.into_inner());
        if current.is_some() { return Err(LauncherError::Validation("A CS:GO session is already active".into())); }
        *current = Some(cancel);
    }
    let guard = SessionGuard;
    WINDOW_HIDDEN.store(false, Ordering::Release);
    state::refresh_lua_revisions(&cloud).await?;
    let server = match neverlose_server::launcher::start(LauncherConfig::new(cloud.clone(), config)).await {
        Ok(server) => server,
        Err(error) => return Err(LauncherError::System(format!("Embedded CS:GO server: {error:#}"))),
    };
    let mut overrides = Vec::new();
    let result = launch_game(&cloud, &dll, appid, &server, &mut cancelled, &mut overrides).await;
    match result {
        Ok(process) => {
            tauri::async_runtime::spawn(async move {
                let mut interval = tokio::time::interval(Duration::from_millis(400));
                let failure = loop {
                    tokio::select! {
                        _ = cancelled.changed() => break None,
                        _ = interval.tick() => {
                            match process.exited() {
                                Ok(true) => break None,
                                Err(error) => break Some(error.to_string()),
                                _ => {}
                            }
                            if server.is_finished() { break Some("The embedded CS:GO server stopped unexpectedly".into()); }
                        }
                    }
                };
                let stop_error = server.stop().await.err().map(|error| format!("Embedded server shutdown: {error:#}"));
                drop(overrides);
                drop(guard);
                if let Some(message) = failure.or(stop_error) {
                    if let Some(window) = app.get_webview_window("main") {
                        let _ = window.show();
                        let _ = window.set_focus();
                    }
                    WINDOW_HIDDEN.store(false, Ordering::Release);
                    let _ = app.emit("csgo-session-error", message);
                } else if WINDOW_HIDDEN.load(Ordering::Acquire) { app.exit(0); }
            });
            Ok(())
        }
        Err(error) => {
            let _ = server.stop().await;
            drop(overrides);
            drop(guard);
            if WINDOW_HIDDEN.swap(false, Ordering::AcqRel) {
                if let Some(window) = app.get_webview_window("main") { let _ = window.show(); }
            }
            Err(error)
        }
    }
}

async fn launch_game(cloud: &Path, dll: &Path, appid: i32, server: &LauncherServer,
    cancelled: &mut watch::Receiver<bool>, overrides: &mut Vec<FileOverride>) -> Result<injector::Process, LauncherError> {
    let existing = injector::find_csgo_pid()?;
    let (pid, reservation) = if let Some(pid) = existing {
        (pid, crate::payload_compat::PayloadReservation::reserve(pid)?)
    } else {
        let standalone = steam::find_game_install_path("csgo legacy");
        let regular = steam::find_game_install_path("Counter-Strike Global Offensive 730")
            .or_else(|| steam::find_game_install_path("Counter-Strike Global Offensive"));
        let (directory, standalone) = match (standalone, regular) {
            (Some(directory), None) => (directory, true),
            (None, Some(directory)) => (directory, false),
            (Some(directory), Some(_)) if appid == 4465480 => (directory, true),
            (_, Some(directory)) => (directory, false),
            _ => return Err(LauncherError::Validation("CS:GO Legacy is not installed; start csgo.exe manually or install its Steam branch".into())),
        };
        if standalone {
            let inf = directory.join("csgo/steam.inf");
            let original = std::fs::read_to_string(&inf)
                .map_err(|error| LauncherError::Io(format!("Cannot read {}: {error}", inf.display())))?;
            overrides.push(FileOverride::apply(inf, pin_client_version(&original).into_bytes())?);
        }
        overrides.push(FileOverride::apply(directory.join("steam_appid.txt"), b"730".to_vec())?);
        let options = steam_launch_options(if standalone { 4465480 } else { 730 })
            .or_else(|| standalone.then(|| steam_launch_options(730)).flatten()).unwrap_or_default();
        let options = options.split_once("%command%").map(|(_, suffix)| suffix).unwrap_or(&options);
        let mut command = Command::new(directory.join("csgo.exe"));
        command.current_dir(&directory).env("SteamAppId", "730").env("SteamGameId", "730")
            .env("NL_CLOUD_PATH", cloud).args(["-steam", "-insecure"]);
        if !options.trim().is_empty() { command.raw_arg(options); }
        // The child's environment is isolated from changes to the launcher.
        let (child, reservation) = injector::spawn_reserved(&mut command, 0)
            .map_err(|error| LauncherError::System(format!("Cannot start CS:GO with its address reservation: {error}")))?;
        (child.id(), reservation)
    };
    let process = injector::Process::open(pid)?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(90);
    loop {
        if *cancelled.borrow() { return Err(LauncherError::Validation("CS:GO load cancelled".into())); }
        if process.exited()? { return Err(LauncherError::System("CS:GO exited before its modules were ready".into())); }
        if server.is_finished() { return Err(LauncherError::System("Embedded server exited before DLL loading".into())); }
        if injector::modules_ready(pid)? { break; }
        if tokio::time::Instant::now() >= deadline { return Err(LauncherError::System("Timed out waiting for CS:GO serverbrowser.dll; no DLL was loaded".into())); }
        tokio::select! {
            _ = cancelled.changed() => return Err(LauncherError::Validation("CS:GO load cancelled".into())),
            _ = tokio::time::sleep(Duration::from_millis(100)) => {}
        }
    }
    let dll = dll.to_owned();
    tokio::task::spawn_blocking(move || injector::inject_neverlose(pid, &dll, reservation)).await
        .map_err(|error| LauncherError::System(format!("CS:GO injector task: {error}")))??;
    if process.exited()? { return Err(LauncherError::System("CS:GO exited during DLL loading".into())); }
    if server.is_finished() { return Err(LauncherError::System("Embedded server stopped during DLL loading".into())); }
    let initialized = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        if process.exited()? { return Err(LauncherError::System("CS:GO exited during Neverlose initialization; launch history was not updated".into())); }
        if server.is_finished() { return Err(LauncherError::System("Embedded server stopped during Neverlose initialization".into())); }
        if server.client_ready().await { break; }
        if tokio::time::Instant::now() >= initialized {
            return Err(LauncherError::System(format!("Neverlose was mapped but did not complete its local server handshake within 60 seconds. Close CS:GO completely before retrying. Log: {}", cloud.join("server.log").display())));
        }
        tokio::select! {
            _ = cancelled.changed() => return Err(LauncherError::Validation("CS:GO load cancelled".into())),
            _ = tokio::time::sleep(Duration::from_millis(100)) => {},
        }
    }
    Ok(process)
}

// Source: FemboyLose-main/injector/main.cpp CLIENT_VERSION, not a guessed build.
const CLIENT_VERSION: &str = "2000258";
fn pin_client_version(input: &str) -> String {
    let mut found = false;
    let mut lines: Vec<String> = input.lines().map(|line| {
        if line.get(..14).is_some_and(|prefix| prefix.eq_ignore_ascii_case("ClientVersion=")) {
            found = true; format!("ClientVersion={CLIENT_VERSION}")
        } else { line.into() }
    }).collect();
    if !found { lines.push(format!("ClientVersion={CLIENT_VERSION}")); }
    lines.join("\r\n") + "\r\n"
}

struct FileOverride { path: PathBuf, original: Option<Vec<u8>>, temporary: Vec<u8>, permissions: Option<std::fs::Permissions> }
impl FileOverride {
    fn apply(path: PathBuf, temporary: Vec<u8>) -> Result<Self, LauncherError> {
        let original = match std::fs::read(&path) {
            Ok(bytes) => Some(bytes),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        let permissions = std::fs::metadata(&path).ok().map(|metadata| metadata.permissions());
        if let Some(bytes) = &original {
            let backup = path.with_file_name(format!("{}.launcher-backup", path.file_name().unwrap().to_string_lossy()));
            if !backup.exists() { std::fs::write(backup, bytes)?; }
        }
        if let Some(mut permissions) = permissions.clone() {
            if permissions.readonly() { permissions.set_readonly(false); std::fs::set_permissions(&path, permissions)?; }
        }
        let result = Self { path, original, temporary, permissions };
        std::fs::write(&result.path, &result.temporary)?;
        Ok(result)
    }
}
impl Drop for FileOverride {
    fn drop(&mut self) {
        // Never overwrite a concurrent user edit.
        if std::fs::read(&self.path).ok().as_ref() != Some(&self.temporary) { return; }
        let result = match &self.original { Some(bytes) => std::fs::write(&self.path, bytes), None => std::fs::remove_file(&self.path) };
        if result.is_ok() { if let Some(permissions) = &self.permissions { let _ = std::fs::set_permissions(&self.path, permissions.clone()); } }
    }
}

fn steam_launch_options(appid: u32) -> Option<String> {
    use winreg::{RegKey, enums::HKEY_CURRENT_USER};
    let steam = steam::get_steam_install_path()?;
    let users = steam.join("userdata");
    let active = RegKey::predef(HKEY_CURRENT_USER).open_subkey("Software\\Valve\\Steam\\ActiveProcess").ok()
        .and_then(|key| key.get_value::<u32, _>("ActiveUser").ok()).filter(|id| *id != 0);
    let user = active.map(|id| users.join(id.to_string())).or_else(|| {
        let mut candidates: Vec<_> = std::fs::read_dir(&users).ok()?.flatten()
            .filter(|entry| entry.file_name().to_string_lossy().parse::<u32>().is_ok()).map(|entry| entry.path()).collect();
        candidates.sort(); candidates.into_iter().next()
    })?;
    let text = std::fs::read_to_string(user.join("config/localconfig.vdf")).ok()?;
    let vdf = keyvalues_parser::parse(&text).map(keyvalues_parser::Vdf::from).ok()?;
    find_options(&vdf.value, &appid.to_string())
}

fn find_options(value: &keyvalues_parser::Value<'_>, appid: &str) -> Option<String> {
    if let keyvalues_parser::Value::Obj(object) = value {
        for (key, values) in object.iter() {
            for value in values {
                if key.as_ref() == appid {
                    if let keyvalues_parser::Value::Obj(app) = value {
                        for (key, values) in app.iter() {
                            if key.eq_ignore_ascii_case("LaunchOptions") {
                                if let Some(keyvalues_parser::Value::Str(text)) = values.first() { return Some(text.to_string()); }
                            }
                        }
                    }
                }
                if let Some(found) = find_options(value, appid) { return Some(found); }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn launch_options_stay_inside_the_requested_app() {
        let source = r#""root" { "apps" { "730" { "LaunchOptions" "-novid -w 1280" } "4465480" { "LaunchOptions" "-windowed" } } }"#;
        let vdf = keyvalues_parser::parse(source).map(keyvalues_parser::Vdf::from).unwrap();
        assert_eq!(find_options(&vdf.value, "730").as_deref(), Some("-novid -w 1280"));
        assert_eq!(find_options(&vdf.value, "999"), None);
    }
    #[test]
    fn temporary_files_restore_original_bytes_and_preserve_user_edits() {
        let root = std::env::temp_dir().join(format!("nl-overrides-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("steam_appid.txt");
        std::fs::write(&path, b"original").unwrap();
        drop(FileOverride::apply(path.clone(), b"730".to_vec()).unwrap());
        assert_eq!(std::fs::read(&path).unwrap(), b"original");
        let temporary = FileOverride::apply(path.clone(), b"730".to_vec()).unwrap();
        std::fs::write(&path, b"user edit").unwrap();
        drop(temporary);
        assert_eq!(std::fs::read(&path).unwrap(), b"user edit");
        std::fs::remove_dir_all(root).unwrap();
    }
}

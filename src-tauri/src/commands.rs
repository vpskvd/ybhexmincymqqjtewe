use tauri::AppHandle;
use tauri::Manager;
use crate::error::LauncherError;
use crate::steam;
use crate::downloader;
use crate::theme;
use crate::appearance;

static LAUNCH_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[tauri::command]
pub async fn check_launcher_updates() -> crate::startup::Startup { crate::startup::load().await }

#[tauri::command]
pub async fn load_launcher_theme() -> Result<appearance::LauncherTheme, LauncherError> {
    appearance::load_launcher_theme().await
}

#[tauri::command]
pub async fn save_launcher_theme(name: appearance::ThemeName) -> Result<appearance::LauncherTheme, LauncherError> {
    appearance::save_launcher_theme(name).await
}

#[tauri::command]
pub async fn save_launcher_avatar(avatar_bytes: Vec<u8>) -> Result<theme::LauncherSettings, LauncherError> {
    theme::save_launcher_avatar(avatar_bytes).await
}

#[tauri::command]
pub fn minimize_main_window(app: AppHandle) -> Result<(), LauncherError> {
    let window = app
        .get_webview_window("main")
        .ok_or_else(|| LauncherError::System("main window was not found".to_string()))?;
    window
        .minimize()
        .map_err(|error| LauncherError::System(format!("failed to minimize main window: {error}")))
}

#[tauri::command]
pub fn close_main_window(app: AppHandle) -> Result<(), LauncherError> {
    let window = app
        .get_webview_window("main")
        .ok_or_else(|| LauncherError::System("main window was not found".to_string()))?;
    window
        .close()
        .map_err(|error| LauncherError::System(format!("failed to close main window: {error}")))
}

#[tauri::command]
pub async fn load_launcher_settings() -> Result<theme::LauncherSettings, LauncherError> {
    let sync_error = theme::sync_neverwin_profile_full().await.err().map(|error| error.to_string());
    let mut settings = theme::read_launcher_settings().await?;
    settings.profile_sync_error = sync_error;
    Ok(settings)
}

#[tauri::command]
pub async fn save_launcher_profile(
    username: String,
    avatar_bytes: Option<Vec<u8>>,
) -> Result<theme::LauncherSettings, LauncherError> {
    theme::save_launcher_profile(username, avatar_bytes).await
}

#[tauri::command]
pub async fn save_subscription_days(days: u32) -> Result<theme::LauncherSettings, LauncherError> {
    theme::save_subscription_days(days).await
}

#[tauri::command]
pub async fn save_launcher_preferences(username: String, days: Option<u32>, avatar_bytes: Option<Vec<u8>>) -> Result<theme::LauncherSettings, LauncherError> {
    theme::save_launcher_preferences(username, days, avatar_bytes).await
}

#[tauri::command]
pub async fn load_git_metadata(game: Option<String>) -> Result<downloader::LauncherGitMetadata, LauncherError> {
    if let Some(g) = game {
        if g.eq_ignore_ascii_case("cs2") {
            return downloader::load_cs2_git_metadata().await;
        }
    }
    downloader::load_git_metadata().await
}

#[tauri::command]
pub async fn download_and_launch_version(
    app: AppHandle,
    tag: String,
    config_id: Option<i32>,
    appid: i32,
    game: Option<String>,
) -> Result<LaunchResult, LauncherError> {
    let _guard = LAUNCH_LOCK.try_lock().map_err(|_| LauncherError::Validation("a launch is already in progress".into()))?;
    let target = game.as_deref().unwrap_or("csgo");
    if target.eq_ignore_ascii_case("cs2") {
        downloader::download_and_launch_cs2(tag).await?;
    } else if target.eq_ignore_ascii_case("csgo") {
        downloader::download_and_launch_version(app, tag, config_id, appid).await?;
    } else {
        return Err(LauncherError::Validation("Unknown game".into()));
    }
    let launched_at = crate::subscription::now()?;
    let history_error = theme::record_game_launch(&target.to_ascii_lowercase(), launched_at).await.err().map(|error| error.to_string());
    Ok(LaunchResult { launched_at, history_error })
}

#[derive(serde::Serialize)]
pub struct LaunchResult { pub launched_at: u64, pub history_error: Option<String> }

#[tauri::command]
pub fn cancel_launch() -> Result<(), LauncherError> {
    crate::csgo::request_stop();
    Ok(())
}

#[tauri::command]
pub fn detect_installed_games() -> Result<steam::InstalledGames, LauncherError> {
    Ok(steam::InstalledGames {
        cs2_legacy_branch: steam::find_game_install_path("Counter-Strike Global Offensive").is_some(),
        csgo_standalone: steam::find_game_install_path("csgo legacy").is_some(),
        csgo_running: steam::is_csgo_running(),
        cs2: steam::find_cs2_exe_path().is_some(),
        cs2_running: steam::is_cs2_running(),
    })
}

#[tauri::command]
pub fn is_csgo_running() -> Result<bool, LauncherError> {
    Ok(steam::is_csgo_running())
}

#[tauri::command]
pub fn is_cs2_running() -> Result<bool, LauncherError> {
    Ok(steam::is_cs2_running())
}

use std::path::{Path, PathBuf};
use serde::{Deserialize, Serialize};
use base64::Engine as _;
use crate::error::LauncherError;
use crate::{state, profile, subscription};
use tokio::io::AsyncReadExt;

static SUBSCRIPTION_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static PREFERENCES_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
const MAX_AVATAR_BYTES: usize = 4 * 1024 * 1024;


#[derive(Debug, Deserialize)]
pub struct CloudState {
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub subscription_expires_at: Option<u64>,
    #[serde(default)]
    pub last_launch_cs2: Option<u64>,
    #[serde(default)]
    pub last_launch_csgo: Option<u64>,
    #[serde(default)]
    pub last_loaded_config_id: Option<i32>,
    #[serde(default)]
    pub log: Vec<LogEntry>,
}

#[derive(Debug, Deserialize)]
pub struct LogEntry {
    #[serde(default)]
    pub entry_id: i32,
    #[serde(default)]
    pub entry_type: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub deleted_at: Option<i32>,
}

pub fn nl_cloud_path() -> Result<PathBuf, LauncherError> {
    if let Ok(path) = std::env::var("NL_CLOUD_PATH") {
        if path.trim().is_empty() || !Path::new(&path).is_absolute() {
            return Err(LauncherError::Validation("NL_CLOUD_PATH must be an absolute, non-empty path".into()));
        }
        return Ok(PathBuf::from(path));
    }

    launcher_cloud_dir()
}

pub fn launcher_cloud_dir() -> Result<PathBuf, LauncherError> {
    let root_neverlose = PathBuf::from("C:\\neverlose");
    if root_neverlose.exists() {
        return Ok(root_neverlose);
    }
    let root_cloud = PathBuf::from("C:\\nl-cloud");
    if root_cloud.exists() {
        return Ok(root_cloud);
    }
    let root_cloud_underscore = PathBuf::from("C:\\nl_cloud");
    if root_cloud_underscore.exists() {
        return Ok(root_cloud_underscore);
    }

    Ok(root_neverlose)
}

pub fn sanitize_filename(name: &str) -> String {
    let value: String = name
        .chars()
        .map(|character| match character {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            character if character.is_control() => '_',
            character => character,
        })
        .collect();
    let value = value.trim_end_matches(|character: char| {
        character == '.' || character == ' ' || character.is_control()
    });
    if value.is_empty() {
        "unnamed".to_string()
    } else {
        value.to_string()
    }
}

pub fn sanitize_path_segment(name: &str) -> String {
    let value = sanitize_filename(name);
    if value == "." || value == ".." {
        "version".to_string()
    } else {
        value
    }
}

#[derive(Debug, Serialize)]
pub struct LauncherSettings {
    pub username: String,
    pub avatar_data_url: Option<String>,
    pub subscription_days: u32,
    pub subscription_expires_at: Option<u64>,
    pub subscription_lifetime: bool,
    pub subscription_expired: bool,
    pub profile_sync_error: Option<String>,
    pub subscription_expiry: String,
    pub selected_config_id: Option<i32>,
    pub configs: Vec<ConfigEntry>,
    pub last_launch_cs2: Option<u64>,
    pub last_launch_csgo: Option<u64>,
}

#[derive(Debug, Serialize)]
pub struct ConfigEntry {
    pub entry_id: i32,
    pub name: String,
}

pub async fn read_launcher_settings() -> Result<LauncherSettings, LauncherError> {
    let cloud = nl_cloud_path()?;
    let state: CloudState = serde_json::from_value(ensure_subscription_state(&cloud).await?)?;

    let configs = state
        .log
        .iter()
        .filter(|entry| entry.entry_type == "Config" && entry.deleted_at.is_none())
        .map(|entry| ConfigEntry {
            entry_id: entry.entry_id,
            name: entry.name.clone(),
        })
        .collect::<Vec<_>>();

    let now = subscription::now()?;
    let expiry = state.subscription_expires_at;
    let subscription_days = subscription::remaining(expiry, now);
    let subscription_expiry = match expiry {
        None => "lifetime".to_string(),
        Some(end) if end <= now => "expired".to_string(),
        Some(_) => format!("{subscription_days} days"),
    };

    let history = crate::launch_history::load(&cloud,
        state.last_launch_cs2.or_else(read_cs2_last_launch_fallback), state.last_launch_csgo).await?;
    let last_launch_cs2 = history.cs2;
    let last_launch_csgo = history.csgo;

    Ok(LauncherSettings {
        username: state.username,
        avatar_data_url: load_avatar_data_url(&cloud).await.ok().flatten(),
        subscription_days,
        subscription_expires_at: expiry,
        subscription_lifetime: expiry.is_none(),
        subscription_expired: expiry.is_some_and(|end| end <= now),
        profile_sync_error: None,
        subscription_expiry,
        selected_config_id: state.last_loaded_config_id,
        configs,
        last_launch_cs2,
        last_launch_csgo,
    })
}

async fn load_avatar_data_url(cloud: &Path) -> Result<Option<String>, LauncherError> {
    let Some(bytes) = read_avatar(cloud).await? else {
        return Ok(None);
    };
    let Some(mime) = image_mime_type(&bytes) else {
        return Ok(None);
    };
    Ok(Some(format!(
        "data:{mime};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    )))
}

async fn read_avatar(cloud: &Path) -> Result<Option<Vec<u8>>, LauncherError> {
    let path = cloud.join("avatar.png");
    let file = match tokio::fs::File::open(&path).await {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(LauncherError::Io(format!("failed to open {}: {error}", path.display()))),
    };
    let mut bytes = Vec::new();
    file.take(MAX_AVATAR_BYTES as u64 + 1).read_to_end(&mut bytes).await?;
    if bytes.len() > MAX_AVATAR_BYTES {
        return Err(LauncherError::Validation("profile image exceeds 4 MiB".into()));
    }
    Ok(Some(bytes))
}

fn image_mime_type(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return Some("image/png");
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some("image/jpeg");
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some("image/gif");
    }
    if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    None
}

pub async fn save_launcher_profile(username: String, avatar_bytes: Option<Vec<u8>>) -> Result<LauncherSettings, LauncherError> {
    save_preferences(username, None, avatar_bytes).await
}

fn validate_avatar(bytes: &[u8]) -> Result<(), LauncherError> {
    if bytes.len() > MAX_AVATAR_BYTES || image_mime_type(bytes).is_none() {
        return Err(LauncherError::Validation("profile image must be PNG, JPEG, GIF or WebP, up to 4 MiB".into()));
    }
    profile::prepare_avatar(Some(bytes))?;
    Ok(())
}

async fn persist_avatar_at(cloud: &Path, bytes: &[u8]) -> Result<(), LauncherError> {
    validate_avatar(bytes)?;
    tokio::fs::create_dir_all(cloud).await?;
    state::atomic_write(&cloud.join("avatar.png"), bytes).await
}

pub async fn save_launcher_avatar(avatar_bytes: Vec<u8>) -> Result<LauncherSettings, LauncherError> {
    let _guard = PREFERENCES_LOCK.lock().await;
    let cloud = nl_cloud_path()?;
    ensure_subscription_state(&cloud).await?;
    persist_avatar_at(&cloud, &avatar_bytes).await?;
    let sync_error = sync_profile_unlocked().await.err().map(|error| error.to_string());
    let mut settings = read_launcher_settings().await?;
    settings.profile_sync_error = sync_error;
    Ok(settings)
}

pub async fn save_launcher_preferences(username: String, days: Option<u32>, avatar_bytes: Option<Vec<u8>>) -> Result<LauncherSettings, LauncherError> {
    save_preferences(username, days, avatar_bytes).await
}

async fn save_preferences(username: String, days: Option<u32>, avatar_bytes: Option<Vec<u8>>) -> Result<LauncherSettings, LauncherError> {
    let _guard = PREFERENCES_LOCK.lock().await;
    let username = username.trim();
    if username.is_empty() || username.chars().count() > 32 || username.chars().any(char::is_control) {
        return Err(LauncherError::Validation("profile name must contain 1–32 characters".into()));
    }
    if days.is_some_and(|days| days > 36500) {
        return Err(LauncherError::Validation("Subscription days must be 0–36500".into()));
    }
    if let Some(bytes) = &avatar_bytes {
        validate_avatar(bytes)?;
    }
    let cloud = nl_cloud_path()?;
    let now = subscription::now()?;
    ensure_subscription_state(&cloud).await?;
    let subscription_guard = SUBSCRIPTION_LOCK.lock().await;
    state::update(&cloud, |value| {
        value["username"] = serde_json::json!(username);
        if let Some(days) = days { subscription::set_days(value, days, now); }
    }).await?;
    if days.is_some() { write_subscription_metadata(&cloud, days.filter(|days| *days > 0).map(|days| now + u64::from(days) * subscription::DAY)).await?; }
    drop(subscription_guard);
    if let Some(bytes) = avatar_bytes {
        state::atomic_write(&cloud.join("avatar.png"), &bytes).await?;
    }
    settings_after_sync().await
}

pub async fn save_subscription_days(days: u32) -> Result<LauncherSettings, LauncherError> {
    let _guard = PREFERENCES_LOCK.lock().await;
    if days > 36500 {
        return Err(LauncherError::Validation("Subscription days must be 0–36500".into()));
    }
    let cloud = nl_cloud_path()?;
    let now = subscription::now()?;
    ensure_subscription_state(&cloud).await?;
    let subscription_guard = SUBSCRIPTION_LOCK.lock().await;
    state::update(&cloud, |value| subscription::set_days(value, days, now)).await?;
    write_subscription_metadata(&cloud, (days > 0).then_some(now + u64::from(days) * subscription::DAY)).await?;
    drop(subscription_guard);
    settings_after_sync().await
}

async fn settings_after_sync() -> Result<LauncherSettings, LauncherError> {
    // Local persistence has already succeeded. Report a projection failure separately
    // so the UI cannot retry an already committed subscription and extend its deadline.
    let sync_error = sync_profile_unlocked().await.err().map(|error| error.to_string());
    let mut settings = read_launcher_settings().await?;
    settings.profile_sync_error = sync_error;
    Ok(settings)
}

fn read_cs2_last_launch_fallback() -> Option<u64> {
    crate::steam::read_steam_last_played(730)
}

pub async fn record_game_launch(game: &str, timestamp: u64) -> Result<(), LauncherError> {
    crate::launch_history::record(&nl_cloud_path()?, game, timestamp).await
}

async fn write_subscription_metadata(cloud: &Path, expiry: Option<u64>) -> Result<(), LauncherError> {
    let value = serde_json::json!({"version":1,"expires_at":expiry});
    state::atomic_write(&cloud.join("launcher-subscription.json"), &serde_json::to_vec_pretty(&value)?).await
}

async fn ensure_subscription_state(cloud: &Path) -> Result<serde_json::Value, LauncherError> {
    let _guard = SUBSCRIPTION_LOCK.lock().await;
    let value = state::read(cloud).await?;
    let now = subscription::now()?;
    let expiry = match tokio::fs::read(cloud.join("launcher-subscription.json")).await {
        Ok(bytes) => {
            let metadata: serde_json::Value = serde_json::from_slice(&bytes)?;
            if metadata.get("version").and_then(serde_json::Value::as_u64) != Some(1) ||
                !metadata.get("expires_at").is_some_and(|v| v.is_null() || v.as_u64().is_some()) {
                return Err(LauncherError::Validation("invalid launcher-subscription.json; original file preserved".into()));
            }
            metadata.get("expires_at").and_then(serde_json::Value::as_u64)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let expiry = if value.get("subscription_expires_at").is_some() {
                subscription::expiry(&value)
            } else if let Some(days) = value.get("subscription_days").and_then(serde_json::Value::as_u64) {
                (days > 0).then_some(now + days.min(36500) * subscription::DAY)
            } else {
                std::env::var_os("LOCALAPPDATA").and_then(|path| {
                    std::fs::read(PathBuf::from(path).join("Neverwin/subscription-sync-v1.bin")).ok()
                }).and_then(|bytes| profile::read_subscription(&bytes, now)).flatten()
            };
            write_subscription_metadata(cloud, expiry).await?;
            expiry
        }
        Err(error) => return Err(error.into()),
    };
    let remaining = subscription::remaining(expiry, now);
    if value.get("subscription_expires_at") != Some(&serde_json::json!(expiry)) ||
        value.get("subscription_days").and_then(serde_json::Value::as_u64) != Some(u64::from(remaining)) {
        state::update(cloud, |value| {
            value["subscription_expires_at"] = serde_json::json!(expiry);
            value["subscription_days"] = serde_json::json!(remaining);
        }).await?;
    }
    state::read(cloud).await
}

async fn sync_profile_unlocked() -> Result<(), LauncherError> {
    let cloud = nl_cloud_path()?;
    let value = ensure_subscription_state(&cloud).await?;
    let name = value.get("username").and_then(serde_json::Value::as_str).unwrap_or("Player").to_string();
    let raw_avatar = read_avatar(&cloud).await?;
    let avatar = tokio::task::spawn_blocking(move || profile::prepare_avatar(raw_avatar.as_deref()))
        .await.map_err(|e| LauncherError::System(e.to_string()))??;
    let local = PathBuf::from(std::env::var_os("LOCALAPPDATA")
        .ok_or_else(|| LauncherError::System("LOCALAPPDATA is not available".into()))?).join("Neverwin");
    profile::write_files(Path::new("C:\\neverwin"), &local, &name, &avatar, subscription::expiry(&value)).await
}

pub async fn sync_neverwin_profile_full() -> Result<(), LauncherError> {
    let _guard = PREFERENCES_LOCK.lock().await;
    sync_profile_unlocked().await
}

#[cfg(test)]
mod subscription_tests {
    use super::*;

    #[test]
    fn avatar_autosave_preserves_name_and_deadline_and_rejects_invalid_images() {
        tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(async {
            let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
            let directory = std::env::temp_dir().join(format!("nl-avatar-test-{}-{nonce}", std::process::id()));
            tokio::fs::create_dir_all(&directory).await.unwrap();
            let settings = br#"{"username":"Keep name","subscription_expires_at":1900000000}"#;
            tokio::fs::write(directory.join("state.json"), settings).await.unwrap();
            let image = image::RgbImage::from_pixel(8, 8, image::Rgb([20, 100, 220]));
            let mut bytes = std::io::Cursor::new(Vec::new());
            image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
            persist_avatar_at(&directory, bytes.get_ref()).await.unwrap();
            assert_eq!(tokio::fs::read(directory.join("avatar.png")).await.unwrap(), *bytes.get_ref());
            assert_eq!(tokio::fs::read(directory.join("state.json")).await.unwrap(), settings);
            assert!(persist_avatar_at(&directory, b"invalid image").await.is_err());
            assert_eq!(tokio::fs::read(directory.join("avatar.png")).await.unwrap(), *bytes.get_ref());
            let file = tokio::fs::OpenOptions::new().write(true).open(directory.join("avatar.png")).await.unwrap();
            file.set_len(MAX_AVATAR_BYTES as u64 + 1).await.unwrap();
            drop(file);
            assert!(load_avatar_data_url(&directory).await.is_err());
            assert_eq!(tokio::fs::read(directory.join("state.json")).await.unwrap(), settings);
            let resolved = directory.canonicalize().unwrap();
            assert_eq!(resolved.parent(), Some(std::env::temp_dir().canonicalize().unwrap().as_path()));
            assert!(resolved.file_name().unwrap().to_string_lossy().starts_with(&format!("nl-avatar-test-{}-", std::process::id())));
            tokio::fs::remove_dir_all(resolved).await.unwrap();
        });
    }

    #[test]
    fn helper_state_rewrite_cannot_reset_the_subscription_deadline() {
        tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(async {
            let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
            let directory = std::env::temp_dir().join(format!("nl-subscription-test-{}-{nonce}", std::process::id()));
            state::update(&directory, |value| value["subscription_days"] = serde_json::json!(7)).await.unwrap();
            let first = ensure_subscription_state(&directory).await.unwrap();
            let expiry = subscription::expiry(&first);
            state::update(&directory, |value| *value = serde_json::json!({"username":"Other","subscription_days":0})).await.unwrap();
            let second = ensure_subscription_state(&directory).await.unwrap();
            assert_eq!(subscription::expiry(&second), expiry);
            assert_eq!(second["subscription_days"], 7);
            let metadata = directory.join("launcher-subscription.json");
            tokio::fs::write(&metadata, b"{broken").await.unwrap();
            assert!(ensure_subscription_state(&directory).await.is_err());
            assert_eq!(tokio::fs::read(&metadata).await.unwrap(), b"{broken");
            let resolved = directory.canonicalize().unwrap();
            assert_eq!(resolved.parent(), Some(std::env::temp_dir().canonicalize().unwrap().as_path()));
            assert!(resolved.file_name().unwrap().to_string_lossy().starts_with(&format!("nl-subscription-test-{}-", std::process::id())));
            tokio::fs::remove_dir_all(resolved).await.unwrap();
        });
    }

}

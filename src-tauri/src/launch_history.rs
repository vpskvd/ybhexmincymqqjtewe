//! Launcher-owned timestamps; the game server rewrites its own state.json.
use crate::{error::LauncherError, state};
use serde::{Deserialize, Serialize};
use std::path::Path;

static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct History {
    version: u32,
    pub cs2: Option<u64>,
    pub csgo: Option<u64>,
}

async fn read_at(cloud: &Path, legacy_cs2: Option<u64>, legacy_csgo: Option<u64>) -> Result<History, LauncherError> {
    let path = cloud.join("launcher-launches.json");
    match tokio::fs::read(&path).await {
        Ok(bytes) => {
            let history: History = serde_json::from_slice(&bytes)?;
            if history.version != 1 { return Err(LauncherError::Validation("Unsupported launch history version; original file preserved".into())); }
            Ok(history)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let history = History { version: 1, cs2: legacy_cs2.filter(|v| *v > 0), csgo: legacy_csgo.filter(|v| *v > 0) };
            state::atomic_write(&path, &serde_json::to_vec_pretty(&history)?).await?;
            Ok(history)
        }
        Err(error) => Err(error.into()),
    }
}

pub async fn load(cloud: &Path, legacy_cs2: Option<u64>, legacy_csgo: Option<u64>) -> Result<History, LauncherError> {
    let _guard = LOCK.lock().await;
    tokio::fs::create_dir_all(cloud).await?;
    let _file = state::acquire_file_lock(&cloud.join("launcher-launches.lock")).await?;
    read_at(cloud, legacy_cs2, legacy_csgo).await
}

pub async fn record(cloud: &Path, game: &str, timestamp: u64) -> Result<(), LauncherError> {
    if !matches!(game, "cs2" | "csgo") { return Err(LauncherError::Validation("Unknown game for launch history".into())); }
    let _guard = LOCK.lock().await;
    tokio::fs::create_dir_all(cloud).await?;
    let _file = state::acquire_file_lock(&cloud.join("launcher-launches.lock")).await?;
    let legacy = if tokio::fs::try_exists(cloud.join("launcher-launches.json")).await? {
        serde_json::json!({})
    } else { state::read(cloud).await? };
    let mut history = read_at(cloud, legacy.get("last_launch_cs2").and_then(serde_json::Value::as_u64),
        legacy.get("last_launch_csgo").and_then(serde_json::Value::as_u64)).await?;
    if game == "cs2" { history.cs2 = Some(timestamp); } else { history.csgo = Some(timestamp); }
    state::atomic_write(&cloud.join("launcher-launches.json"), &serde_json::to_vec_pretty(&history)?).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn server_rewrites_and_stale_migrations_cannot_reset_launches() {
        let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let cloud = std::env::temp_dir().join(format!("nl-launch-history-{}-{nonce}", std::process::id()));
        assert_eq!(load(&cloud, Some(100), Some(200)).await.unwrap().csgo, Some(200));
        record(&cloud, "csgo", 500).await.unwrap();
        state::update(&cloud, |value| *value = serde_json::json!({"username":"Test"})).await.unwrap();
        let history = load(&cloud, Some(1), Some(2)).await.unwrap();
        assert_eq!((history.cs2, history.csgo), (Some(100), Some(500)));
        record(&cloud, "cs2", 700).await.unwrap();
        assert_eq!(load(&cloud, None, None).await.unwrap().csgo, Some(500));
        let path = cloud.join("launcher-launches.json");
        tokio::fs::write(&path, b"{broken").await.unwrap();
        assert!(record(&cloud, "csgo", 900).await.is_err());
        assert_eq!(tokio::fs::read(&path).await.unwrap(), b"{broken");
        tokio::fs::remove_dir_all(&cloud).await.unwrap();
    }
}

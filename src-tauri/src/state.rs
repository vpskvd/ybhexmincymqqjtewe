//! Serialized, atomic updates to the launcher's JSON state.
use crate::error::LauncherError;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::UNIX_EPOCH;
use tokio::io::AsyncWriteExt;

static STATE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static TEMP_ID: AtomicU64 = AtomicU64::new(0);

pub(crate) async fn acquire_file_lock(path: &Path) -> Result<std::fs::File, LauncherError> {
    for _ in 0..40 {
        let mut options = std::fs::OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(windows)] {
            use std::os::windows::fs::OpenOptionsExt;
            options.share_mode(0);
        }
        match options.open(path) {
            Ok(file) => return Ok(file),
            Err(error) if matches!(error.raw_os_error(), Some(32 | 33)) => {
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
            Err(error) => return Err(error.into()),
        }
    }
    Err(LauncherError::System(format!("{} is busy; please retry", path.display())))
}

pub async fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), LauncherError> {
    let name = path.file_name().ok_or_else(|| LauncherError::Validation("missing filename".into()))?;
    let temp = path.with_file_name(format!("{}.{}.{}.tmp", name.to_string_lossy(), std::process::id(), TEMP_ID.fetch_add(1, Ordering::Relaxed)));
    let mut file = tokio::fs::OpenOptions::new().write(true).create_new(true).open(&temp).await
        .map_err(|error| LauncherError::Io(format!("failed to create temporary file for {}: {error}", path.display())))?;
    let result = async {
        file.write_all(bytes).await?;
        file.sync_all().await?;
        drop(file);
        // On Windows, Rust rename uses MoveFileExW with REPLACE_EXISTING.
        let mut attempts = 0;
        loop {
            match tokio::fs::rename(&temp, path).await {
                Ok(()) => break,
                Err(error) if matches!(error.raw_os_error(), Some(32 | 33)) && attempts < 20 => {
                    attempts += 1;
                    tokio::time::sleep(std::time::Duration::from_millis(15)).await;
                }
                Err(error) => return Err(error),
            }
        }
        Ok::<(), std::io::Error>(())
    }.await;
    if result.is_err() {
        let _ = tokio::fs::remove_file(&temp).await;
    }
    result.map_err(|e| LauncherError::Io(format!("failed to write {}: {e}", path.display())))
}

async fn read_unlocked(cloud: &Path) -> Result<Value, LauncherError> {
    let path = cloud.join("state.json");
    let mut value = match tokio::fs::read(&path).await {
        Ok(bytes) => serde_json::from_slice::<Value>(&bytes)
            .map_err(|e| LauncherError::SerdeJson(format!("failed to parse {}: {e}; original file preserved", path.display())))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let created_at = chrono::DateTime::<chrono::Utc>::from(std::time::SystemTime::now())
                .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
            let value = json!({"username":"Player", "subscription_days":0, "last_loaded_config_id":null, "next_entry_id":3, "log":[], "serial":"", "created_at":created_at});
            atomic_write(&path, &serde_json::to_vec_pretty(&value)?).await?;
            value
        }
        Err(e) => return Err(e.into()),
    };
    if !value.is_object() {
        return Err(LauncherError::Validation("state.json root must be an object; original file preserved".into()));
    }
    // The published v1 server requires created_at: String. Older launcher
    // defaults omitted it, making the helper panic before opening either port.
    // Keep the first original and preserve every other field during migration.
    if value.get("created_at").is_none() {
        let backup = cloud.join("state.json.before-created-at");
        if !tokio::fs::try_exists(&backup).await? {
            atomic_write(&backup, &tokio::fs::read(&path).await?).await?;
        }
        let created = tokio::fs::metadata(&path).await?.created().unwrap_or_else(|_| std::time::SystemTime::now());
        value["created_at"] = json!(chrono::DateTime::<chrono::Utc>::from(created)
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true));
        atomic_write(&path, &serde_json::to_vec_pretty(&value)?).await?;
    }
    Ok(value)
}

async fn lock_cloud(cloud: &Path) -> Result<std::fs::File, LauncherError> {
    tokio::fs::create_dir_all(cloud).await?;
    let lock = acquire_file_lock(&cloud.join("state.json.launcher.lock")).await?;
    for folder in ["configs", "scripts", "styles"] {
        tokio::fs::create_dir_all(cloud.join(folder)).await?;
    }
    Ok(lock)
}

pub async fn read(cloud: &Path) -> Result<Value, LauncherError> {
    let _guard = STATE_LOCK.lock().await;
    let _file_lock = lock_cloud(cloud).await?;
    read_unlocked(cloud).await
}

pub async fn update(cloud: &Path, change: impl FnOnce(&mut Value)) -> Result<(), LauncherError> {
    let _guard = STATE_LOCK.lock().await;
    let _file_lock = lock_cloud(cloud).await?;
    let mut value = read_unlocked(cloud).await?;
    change(&mut value);
    atomic_write(&cloud.join("state.json"), &serde_json::to_vec_pretty(&value)?).await
}

/// Update existing Lua records before the server reads the cloud state.
pub async fn refresh_lua_revisions(cloud: &Path) -> Result<(), LauncherError> {
    let _guard = STATE_LOCK.lock().await;
    let _file_lock = lock_cloud(cloud).await?;
    let mut state = read_unlocked(cloud).await?;
    let Some(log) = state.get_mut("log").and_then(Value::as_array_mut) else {
        return Ok(());
    };

    let mut revisions = HashMap::new();
    let mut scripts = tokio::fs::read_dir(cloud.join("scripts")).await?;
    while let Some(file) = scripts.next_entry().await? {
        let filename = file.file_name();
        let Some(filename) = filename.to_str() else { continue };
        let Some((id, name)) = filename.split_once('_') else { continue };
        let Ok(id) = id.parse::<u64>() else { continue };
        if !name.to_ascii_lowercase().ends_with(".lua") || !file.file_type().await?.is_file() {
            continue;
        }
        let Ok(modified) = file.metadata().await?.modified()?.duration_since(UNIX_EPOCH) else {
            continue;
        };
        // Multiple files for one ID are ambiguous. Leave that record to the server.
        revisions.entry(id).and_modify(|value| *value = None).or_insert(Some(modified.as_secs()));
    }

    let now = crate::subscription::now()?;
    let mut changed = false;
    for entry in log {
        if entry.get("entry_type").and_then(Value::as_str) != Some("Script")
            || entry.get("deleted_at").is_some_and(|value| !value.is_null())
        {
            continue;
        }
        let Some(id) = entry.get("entry_id").and_then(Value::as_u64) else { continue };
        let Some(old_time) = entry.get("timestamp").and_then(Value::as_u64) else { continue };
        let Some(Some(file_time)) = revisions.get(&id) else { continue };
        if *file_time > old_time && *file_time <= now {
            entry["timestamp"] = json!(file_time);
            changed = true;
        }
    }
    if changed {
        atomic_write(&cloud.join("state.json"), &serde_json::to_vec_pretty(&state)?).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn temp_dir() -> std::path::PathBuf {
        std::env::temp_dir().join(format!("nl-state-test-{}-{}", std::process::id(), TEMP_ID.fetch_add(1, Ordering::Relaxed)))
    }

    async fn remove_test_dir(dir: &Path) {
        let resolved = dir.canonicalize().unwrap();
        let root = std::env::temp_dir().canonicalize().unwrap();
        assert_eq!(resolved.parent(), Some(root.as_path()));
        assert!(resolved.file_name().unwrap().to_string_lossy().starts_with(&format!("nl-state-test-{}-", std::process::id())));
        tokio::fs::remove_dir_all(resolved).await.unwrap();
    }

    #[derive(serde::Deserialize)]
    struct ServerState {
        username: String,
        next_entry_id: i32,
        log: Vec<serde_json::Value>,
        serial: String,
        created_at: String,
    }

    #[test]
    fn fresh_state_is_compatible_with_required_server_fields() {
        tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(async {
            let dir = temp_dir();
            let state: ServerState = serde_json::from_value(read(&dir).await.unwrap()).unwrap();
            assert_eq!(state.username, "Player");
            assert_eq!(state.next_entry_id, 3);
            assert!(state.log.is_empty());
            assert!(state.serial.is_empty());
            chrono::DateTime::parse_from_rfc3339(&state.created_at).unwrap();
            remove_test_dir(&dir).await;
        });
    }

    #[test]
    fn old_launcher_state_is_repaired_without_losing_user_data() {
        tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(async {
            let dir = temp_dir();
            std::fs::create_dir_all(&dir).unwrap();
            let original = json!({"username":"Existing", "next_entry_id":51, "log":[], "serial":"", "custom":{"keep":true}});
            let bytes = serde_json::to_vec(&original).unwrap();
            std::fs::write(dir.join("state.json"), &bytes).unwrap();
            let mut repaired = read(&dir).await.unwrap();
            let created = repaired.as_object_mut().unwrap().remove("created_at").unwrap();
            chrono::DateTime::parse_from_rfc3339(created.as_str().unwrap()).unwrap();
            assert_eq!(repaired, original);
            assert_eq!(std::fs::read(dir.join("state.json.before-created-at")).unwrap(), bytes);
            let second = read(&dir).await.unwrap();
            assert_eq!(second["created_at"], created);
            assert_eq!(std::fs::read(dir.join("state.json.before-created-at")).unwrap(), bytes);
            remove_test_dir(&dir).await;
        });
    }

    #[test]
    fn lua_refresh_updates_only_newer_unambiguous_active_scripts() {
        tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap().block_on(async {
            let root = temp_dir();
            let entry = |id, kind, deleted| json!({"entry_id":id,"entry_type":kind,"timestamp":100,"deleted_at":deleted,"keep":"value"});
            let mut log = vec![entry(480, "Script", None), entry(481, "Script", Some(200)),
                entry(482, "Config", None), entry(483, "Script", None), entry(484, "Script", None)];
            update(&root, |state| state["log"] = json!(log)).await.unwrap();
            for name in ["480_edited.lua", "481_deleted.lua", "482_config.lua", "483_a.lua", "483_b.lua", "485_unindexed.lua"] {
                let file = std::fs::File::create(root.join("scripts").join(name)).unwrap();
                file.set_modified(UNIX_EPOCH + std::time::Duration::from_secs(200)).unwrap();
            }
            refresh_lua_revisions(&root).await.unwrap();
            log[0]["timestamp"] = json!(200);
            assert_eq!(read(&root).await.unwrap()["log"], json!(log));
            refresh_lua_revisions(&root).await.unwrap();
            assert_eq!(read(&root).await.unwrap()["log"], json!(log));
            remove_test_dir(&root).await;
        });
    }

    #[test]
    fn concurrent_updates_preserve_fields_and_existing_data() {
        tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(async {
        let dir = temp_dir();
        update(&dir, |v| v["unknown_field"] = json!({"keep":true})).await.unwrap();
        let mut jobs = Vec::new();
        for i in 0..16 {
            let dir = dir.clone();
            jobs.push(tokio::spawn(async move { update(&dir, |v| v[format!("field_{i}")] = json!(i)).await.unwrap() }));
        }
        for job in jobs { job.await.unwrap(); }
        let value = read(&dir).await.unwrap();
        for i in 0..16 { assert_eq!(value[format!("field_{i}")], i); }
        assert_eq!(value["unknown_field"]["keep"], true);
        assert!(dir.join("styles").is_dir());
        assert!(!std::fs::read_dir(&dir).unwrap().any(|e| e.unwrap().path().extension().is_some_and(|e| e == "tmp")));
        remove_test_dir(&dir).await;
        });
    }

    #[test]
    #[cfg(windows)]
    fn state_operations_wait_for_an_existing_file_lock() {
        tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap().block_on(async {
            let dir = temp_dir();
            let lock = lock_cloud(&dir).await.unwrap();
            let mut update_task = tokio::spawn({
                let dir = dir.clone();
                async move { update(&dir, |value| value["counter"] = json!(42)).await }
            });
            assert!(tokio::time::timeout(std::time::Duration::from_millis(60), &mut update_task).await.is_err());
            assert!(!dir.join("state.json").exists());
            drop(lock);
            update_task.await.unwrap().unwrap();
            assert_eq!(read(&dir).await.unwrap()["counter"], 42);
            remove_test_dir(&dir).await;
        });
    }

    #[test]
    fn invalid_state_is_never_replaced_with_defaults() {
        tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(async {
        let dir = temp_dir();
        tokio::fs::create_dir_all(&dir).await.unwrap();
        for bytes in [b"{broken".as_slice(), b"[]".as_slice()] {
            tokio::fs::write(dir.join("state.json"), bytes).await.unwrap();
            assert!(update(&dir, |v| v["username"] = json!("new")).await.is_err());
            assert_eq!(tokio::fs::read(dir.join("state.json")).await.unwrap(), bytes);
        }
        remove_test_dir(&dir).await;
        });
    }
}

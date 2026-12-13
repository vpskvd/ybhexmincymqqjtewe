mod files;
mod scan;
mod trash;
pub mod types;
pub mod util;

pub use self::types::{BrandingSettings, LogEntryData, ScriptRow, UserData};
pub use self::util::now_iso;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use tokio::sync::RwLock;

use self::types::StateData;

pub struct Storage {
    root: PathBuf,
    inner: Arc<RwLock<StateData>>,
}

impl Storage {
    pub async fn load_or_init(root: PathBuf, default_avatar: &[u8]) -> Result<Self> {
        let dirs = [
            root.join("configs"),
            root.join("scripts"),
            root.join("styles"),
            root.join("languages"),
            root.join("libraries"),
            root.join(".trash"),
        ];
        for dir in &dirs {
            tokio::fs::create_dir_all(dir)
                .await
                .with_context(|| format!("failed to create {}", dir.display()))?;
        }

        let state_path = root.join("state.json");
        let state = Self::load_state_with_recovery(&state_path).await?;

        let avatar_path = root.join("avatar.png");
        if !avatar_path.exists() {
            tokio::fs::write(&avatar_path, default_avatar)
                .await
                .with_context(|| "failed to write default avatar")?;
        }

        let settings_path = root.join("settings.json");
        if !settings_path.exists() {
            let defaults = BrandingSettings::default();
            if let Ok(json) = serde_json::to_vec_pretty(&defaults) {
                let _ = util::atomic_write_bytes(&settings_path, &json).await;
            }
        }

        let storage = Storage {
            root,
            inner: Arc::new(RwLock::new(state)),
        };

        // Older settings files could keep a profile name here while the
        // account state (used by KV and the websocket handshake) kept another.
        // Import it once, then keep state.json as the single profile source.
        let mut settings = storage.read_settings().await;
        if let Some(username) = settings.username.take() {
            storage.set_username(&username).await
                .context("failed to migrate profile username")?;
            storage.write_settings(&settings).await
                .context("failed to finish profile username migration")?;
        }

        storage.cleanup_trash().await?;

        Ok(storage)
    }

    async fn load_state_with_recovery(state_path: &Path) -> Result<StateData> {
        let default_state = || StateData {
            username: "astolfo".to_string(),
            type7_blob: None,
            type7_updated_at: None,
            last_loaded_config_id: None,
            last_loaded_style_id: None,
            next_entry_id: 3,
            log: Vec::new(),
            serial: String::new(),
            created_at: util::now_iso(),
        };

        if state_path.exists() {
            match tokio::fs::read_to_string(state_path).await {
                Ok(json) => match serde_json::from_str::<StateData>(&json) {
                    Ok(state) => return Ok(state),
                    Err(parse_err) => {
                        tracing::error!(
                            "state.json is corrupt ({parse_err}); preserving corrupt copy and attempting recovery"
                        );
                        let corrupt_copy = state_path.with_file_name(format!(
                            "state.json.corrupt.{}",
                            util::unix_timestamp()
                        ));
                        let _ = tokio::fs::copy(state_path, &corrupt_copy).await;
                    }
                },
                Err(read_err) => {
                    tracing::error!(
                        "failed to read state.json ({read_err}); attempting backup recovery"
                    );
                }
            }

            let bak_path = state_path.with_extension("json.bak");
            if bak_path.exists() {
                if let Ok(json) = tokio::fs::read_to_string(&bak_path).await {
                    if let Ok(state) = serde_json::from_str::<StateData>(&json) {
                        tracing::warn!("recovered state from {}", bak_path.display());
                        let _ = util::persist_state(state_path, &state).await;
                        return Ok(state);
                    }
                }
            }

            tracing::warn!(
                "no valid backup found; rebuilding empty state.json (files on disk will be re-indexed)"
            );
            let state = default_state();
            util::persist_state(state_path, &state).await?;
            return Ok(state);
        }

        let state = default_state();
        util::persist_state(state_path, &state).await?;
        Ok(state)
    }

    pub fn root_dir(&self) -> &Path {
        &self.root
    }

    pub fn avatar_path(&self) -> PathBuf {
        self.root.join("avatar.png")
    }

    pub async fn read_avatar(&self) -> Result<Vec<u8>> {
        tokio::fs::read(self.avatar_path())
            .await
            .with_context(|| "failed to read avatar")
    }

    pub async fn write_avatar(&self, bytes: &[u8]) -> Result<()> {
        util::atomic_write_bytes(&self.avatar_path(), bytes).await
    }

    pub async fn set_username(&self, new_name: &str) -> Result<()> {
        let trimmed = new_name.trim();
        if trimmed.is_empty() {
            return Ok(());
        }
        let mut s = self.inner.write().await;
        s.username = trimmed.to_string();
        self.persist(&s).await
    }

    pub fn settings_path(&self) -> PathBuf {
        self.root.join("settings.json")
    }

    pub async fn read_settings(&self) -> BrandingSettings {
        let path = self.settings_path();
        match tokio::fs::read_to_string(&path).await {
            Ok(text) => match serde_json::from_str::<BrandingSettings>(&text) {
                Ok(settings) => settings,
                Err(e) => {
                    tracing::warn!("invalid settings.json ({e}); using defaults");
                    BrandingSettings::default()
                }
            },
            Err(_) => BrandingSettings::default(),
        }
    }

    pub async fn write_settings(&self, settings: &BrandingSettings) -> Result<()> {
        let json = serde_json::to_vec_pretty(settings).context("failed to serialize settings")?;
        util::atomic_write_bytes(&self.settings_path(), &json).await
    }

    pub async fn user_data(&self) -> UserData {
        let s = self.inner.read().await;
        UserData {
            username: s.username.clone(),
            type7_blob: s.type7_blob.clone(),
            type7_updated_at: s.type7_updated_at.clone(),
            last_loaded_config_id: s.last_loaded_config_id,
            last_loaded_style_id: s.last_loaded_style_id,
            serial: s.serial.clone(),
            created_at: s.created_at.clone(),
        }
    }

    pub async fn username(&self) -> String {
        self.inner.read().await.username.clone()
    }

    // ── User state ──

    pub async fn update_type7_blob(&self, blob: Option<&str>) -> Result<()> {
        let mut s = self.inner.write().await;
        s.type7_blob = blob.map(String::from);
        s.type7_updated_at = Some(util::now_iso());
        self.persist(&s).await
    }

    pub async fn set_last_loaded_config(&self, entry_id: Option<i32>) -> Result<()> {
        let mut s = self.inner.write().await;
        s.last_loaded_config_id = entry_id;
        self.persist(&s).await
    }

    pub async fn set_last_loaded_style(&self, entry_id: Option<i32>) -> Result<()> {
        let mut s = self.inner.write().await;
        s.last_loaded_style_id = entry_id;
        self.persist(&s).await
    }

    pub async fn update_last_loaded_entry(&self, entry_type: &str, entry_id: i32) -> Result<bool> {
        match entry_type {
            "Config" => {
                self.set_last_loaded_config(Some(entry_id)).await?;
                Ok(true)
            }
            "Style" => {
                self.set_last_loaded_style(Some(entry_id)).await?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    // ── Log entries ──

    pub async fn log_entries(&self) -> Vec<LogEntryData> {
        self.inner.read().await.log.clone()
    }

    pub async fn get_log_entry(&self, entry_id: i32) -> Option<LogEntryData> {
        self.inner
            .read()
            .await
            .log
            .iter()
            .find(|e| e.entry_id == entry_id)
            .cloned()
    }

    pub async fn create_entry(
        &self,
        entry_type: &str,
        author: &str,
        name: &str,
        timestamp: i32,
        created_at: String,
        content: &str,
    ) -> Result<LogEntryData> {
        let mut s = self.inner.write().await;
        let entry_id = s.next_entry_id;
        let path = Self::entry_path(&self.root, entry_id, entry_type, name);
        util::atomic_write_bytes(&path, content.as_bytes()).await?;

        s.next_entry_id = entry_id + 1;
        let entry = LogEntryData {
            entry_id,
            timestamp,
            entry_type: entry_type.to_string(),
            author: author.to_string(),
            name: name.to_string(),
            created_at,
            deleted_at: None,
        };
        s.log.push(entry.clone());
        if let Err(e) = self.persist(&s).await {
            s.log.pop();
            s.next_entry_id = entry_id;
            return Err(e);
        }
        Ok(entry)
    }

    pub async fn update_log_entry_name(&self, entry_id: i32, new_name: &str) -> Result<bool> {
        let mut s = self.inner.write().await;
        let Some(idx) = s.log.iter().position(|e| e.entry_id == entry_id) else {
            return Ok(false);
        };
        let old_name = s.log[idx].name.clone();
        let entry_type = s.log[idx].entry_type.clone();
        let old_path = Self::entry_path(&self.root, entry_id, &entry_type, &old_name);
        let new_path = Self::entry_path(&self.root, entry_id, &entry_type, new_name);

        // Perform the filesystem rename before updating state.json so a watcher tick
        // can never observe the new name in state.json while the file is still at old_path.
        if old_path.exists() && old_path != new_path {
            if let Some(parent) = new_path.parent() {
                tokio::fs::create_dir_all(parent).await?;
            }
            tokio::fs::rename(&old_path, &new_path)
                .await
                .with_context(|| {
                    format!(
                        "failed to rename {} -> {}",
                        old_path.display(),
                        new_path.display()
                    )
                })?;
        }

        s.log[idx].name = new_name.to_string();
        if let Err(e) = self.persist(&s).await {
            s.log[idx].name = old_name;
            if new_path.exists() && old_path != new_path {
                let _ = tokio::fs::rename(&new_path, &old_path).await;
            }
            return Err(e);
        }
        Ok(true)
    }

    pub async fn update_log_entry_timestamp(&self, entry_id: i32, timestamp: i32) -> Result<bool> {
        let mut s = self.inner.write().await;
        let Some(entry) = s.log.iter_mut().find(|e| e.entry_id == entry_id) else {
            return Ok(false);
        };
        entry.timestamp = timestamp;
        self.persist(&s).await?;
        Ok(true)
    }

    // ── Entry content (files) ──

    pub async fn read_entry_content(&self, entry_id: i32) -> Result<Option<String>> {
        let path = {
            let s = self.inner.read().await;
            s.log
                .iter()
                .find(|e| e.entry_id == entry_id)
                .map(|e| Self::entry_path(&self.root, entry_id, &e.entry_type, &e.name))
        };
        let Some(path) = path else {
            return Ok(None);
        };
        if !path.exists() {
            return Ok(None);
        }
        tokio::fs::read_to_string(&path)
            .await
            .with_context(|| format!("failed to read {}", path.display()))
            .map(Some)
    }

    pub async fn write_entry_content(&self, entry_id: i32, content: &str) -> Result<()> {
        let path = {
            let s = self.inner.read().await;
            s.log
                .iter()
                .find(|e| e.entry_id == entry_id)
                .map(|e| Self::entry_path(&self.root, entry_id, &e.entry_type, &e.name))
        };
        let Some(path) = path else {
            anyhow::bail!("no log entry for entry_id {entry_id}")
        };
        util::atomic_write_bytes(&path, content.as_bytes()).await
    }

    pub async fn get_script_by_name(&self, name: &str) -> Result<Option<ScriptRow>> {
        let s = self.inner.read().await;
        let Some(entry) = s
            .log
            .iter()
            .find(|e| e.entry_type == "Script" && e.name == name)
        else {
            return Ok(None);
        };
        let path = Self::entry_path(&self.root, entry.entry_id, "Script", &entry.name);
        let entry_id = entry.entry_id;
        let entry_name = entry.name.clone();
        drop(s);
        let content = if path.exists() {
            tokio::fs::read_to_string(&path)
                .await
                .with_context(|| format!("failed to read {}", path.display()))?
        } else {
            String::new()
        };
        Ok(Some(ScriptRow {
            entry_id,
            name: entry_name,
            content,
        }))
    }

    pub(crate) async fn persist(&self, state: &StateData) -> Result<()> {
        let state_path = self.root.join("state.json");
        util::persist_state(&state_path, state).await
    }
}

impl Clone for Storage {
    fn clone(&self) -> Self {
        Storage {
            root: self.root.clone(),
            inner: Arc::clone(&self.inner),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_cloud_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "femboylose_test_{name}_{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn atomic_create_rename_trash_restore_and_recovery() {
        let root = temp_cloud_dir("storage_solid");
        let storage = Storage::load_or_init(root.clone(), b"png").await.unwrap();

        // 1. Atomic create_entry writes file before persisting state.json
        let entry = storage
            .create_entry("Config", "tester", "my:cfg.", 1000, util::now_iso(), "hello")
            .await
            .unwrap();
        assert_eq!(entry.entry_id, 3);
        assert_eq!(
            storage.read_entry_content(entry.entry_id).await.unwrap().as_deref(),
            Some("hello")
        );

        // sync_removed must NOT drop an existing sanitized-name entry
        let removed = storage.sync_removed().await.unwrap();
        assert!(removed.is_empty());

        // 2. Rename updates disk and state together
        assert!(storage.update_log_entry_name(entry.entry_id, "renamed").await.unwrap());
        assert_eq!(
            storage.read_entry_content(entry.entry_id).await.unwrap().as_deref(),
            Some("hello")
        );
        assert!(storage.sync_removed().await.unwrap().is_empty());

        // 3. Move to trash and restore preserves content
        assert!(storage.move_to_trash(entry.entry_id).await.unwrap());
        assert!(storage.get_log_entry(entry.entry_id).await.unwrap().deleted_at.is_some());
        assert!(storage.sync_removed().await.unwrap().is_empty());

        assert!(storage.restore_from_trash(entry.entry_id).await.unwrap());
        assert!(storage.get_log_entry(entry.entry_id).await.unwrap().deleted_at.is_none());
        assert_eq!(
            storage.read_entry_content(entry.entry_id).await.unwrap().as_deref(),
            Some("hello")
        );

        // 4. Corrupt state.json recovers automatically from state.json.bak
        let state_path = root.join("state.json");
        let bak_path = root.join("state.json.bak");
        assert!(bak_path.exists());
        tokio::fs::write(&state_path, b"{corrupt json").await.unwrap();

        let recovered = Storage::load_or_init(root.clone(), b"png").await.unwrap();
        assert_eq!(recovered.log_entries().await.len(), 1);
        assert_eq!(recovered.log_entries().await[0].entry_id, entry.entry_id);

        // 5. Corrupt both state.json and .bak falls back cleanly and scan_new_content re-indexes disk files
        tokio::fs::write(&state_path, b"{corrupt").await.unwrap();
        tokio::fs::write(&bak_path, b"{also corrupt").await.unwrap();
        let rebuilt = Storage::load_or_init(root.clone(), b"png").await.unwrap();
        let rescanned = rebuilt.scan_new_content().await.unwrap();
        assert_eq!(rescanned.len(), 1);
        assert_eq!(rescanned[0].entry_id, entry.entry_id);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn trash_scan_includes_styles_and_respects_deleted_at() {
        let root = temp_cloud_dir("trash_styles");
        let storage = Storage::load_or_init(root.clone(), b"png").await.unwrap();

        let style = storage
            .create_entry("Style", "tester", "neon", 1000, util::now_iso(), "{}")
            .await
            .unwrap();
        assert!(storage.move_to_trash(style.entry_id).await.unwrap());

        // cleanup_trash should NOT delete a freshly trashed item
        assert_eq!(storage.cleanup_trash().await.unwrap(), 0);
        assert_eq!(storage.log_entries().await.len(), 1);

        // Simulate an orphaned .style file in .trash
        let orphan = root.join(".trash").join("42_orphan.style");
        tokio::fs::write(&orphan, "{}").await.unwrap();
        let found = storage.scan_new_trash().await.unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].entry_type, "Style");
        assert_eq!(found[0].entry_id, 42);

        let _ = std::fs::remove_dir_all(&root);
    }
}

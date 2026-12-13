use anyhow::{Context, Result};

use super::Storage;
use super::types::LogEntryData;
use super::util;

impl Storage {
    pub async fn move_to_trash(&self, entry_id: i32) -> Result<bool> {
        let mut s = self.inner.write().await;
        let Some(idx) = s.log.iter().position(|e| e.entry_id == entry_id) else {
            return Ok(false);
        };
        let src = Self::entry_path(
            &self.root,
            entry_id,
            &s.log[idx].entry_type,
            &s.log[idx].name,
        );
        let dst = Self::trash_path(
            &self.root,
            entry_id,
            &s.log[idx].entry_type,
            &s.log[idx].name,
        );

        // Move the file first while holding the write lock so sync_removed can never
        // observe deleted_at=Some while the file is still in the active directory.
        let mut moved = false;
        if src.exists() {
            if let Some(parent) = dst.parent() {
                tokio::fs::create_dir_all(parent).await?;
            }
            tokio::fs::rename(&src, &dst)
                .await
                .with_context(|| format!("failed to move {} to trash", src.display()))?;
            moved = true;
        }

        let prev_deleted = s.log[idx].deleted_at;
        s.log[idx].deleted_at = Some(util::unix_timestamp());
        if let Err(e) = self.persist(&s).await {
            s.log[idx].deleted_at = prev_deleted;
            if moved && dst.exists() {
                let _ = tokio::fs::rename(&dst, &src).await;
            }
            return Err(e);
        }
        Ok(true)
    }

    pub async fn restore_from_trash(&self, entry_id: i32) -> Result<bool> {
        let mut s = self.inner.write().await;
        let Some(idx) = s.log.iter().position(|e| e.entry_id == entry_id) else {
            return Ok(false);
        };
        if s.log[idx].deleted_at.is_none() {
            return Ok(false);
        }

        let entry_type = s.log[idx].entry_type.clone();
        let name = s.log[idx].name.clone();
        let dest = Self::entry_path(&self.root, entry_id, &entry_type, &name);
        let expected_trash = Self::trash_path(&self.root, entry_id, &entry_type, &name);

        let src_trash = if expected_trash.exists() {
            Some(expected_trash)
        } else {
            let prefix = format!("{}_", entry_id);
            let expected_ext = Self::entry_extension(&entry_type);
            let trash_dir = self.root.join(".trash");
            let mut found = None;
            if trash_dir.exists() {
                let mut entries = tokio::fs::read_dir(&trash_dir).await?;
                while let Some(entry) = entries.next_entry().await? {
                    let path = entry.path();
                    let ext_ok = path
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e == expected_ext);
                    let name_ok = path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with(&prefix));
                    if ext_ok && name_ok {
                        found = Some(path);
                        break;
                    }
                }
            }
            found
        };

        let mut moved = false;
        if let Some(ref src) = src_trash {
            if let Some(parent) = dest.parent() {
                tokio::fs::create_dir_all(parent).await?;
            }
            tokio::fs::rename(src, &dest).await.with_context(|| {
                format!("failed to restore {} -> {}", src.display(), dest.display())
            })?;
            moved = true;
        }

        let prev_deleted = s.log[idx].deleted_at;
        s.log[idx].deleted_at = None;
        if let Err(e) = self.persist(&s).await {
            s.log[idx].deleted_at = prev_deleted;
            if moved {
                if let Some(ref src) = src_trash {
                    let _ = tokio::fs::rename(&dest, src).await;
                }
            }
            return Err(e);
        }
        Ok(true)
    }

    pub async fn delete_from_trash(&self, entry_id: i32) -> Result<bool> {
        let mut s = self.inner.write().await;
        let Some(idx) = s.log.iter().position(|e| e.entry_id == entry_id) else {
            return Ok(false);
        };
        let entry_type = s.log[idx].entry_type.clone();
        let name = s.log[idx].name.clone();
        let expected_trash = Self::trash_path(&self.root, entry_id, &entry_type, &name);

        if expected_trash.exists() {
            tokio::fs::remove_file(&expected_trash).await?;
        } else {
            let prefix = format!("{}_", entry_id);
            let expected_ext = Self::entry_extension(&entry_type);
            let trash_dir = self.root.join(".trash");
            if trash_dir.exists() {
                let mut entries = tokio::fs::read_dir(&trash_dir).await?;
                while let Some(entry) = entries.next_entry().await? {
                    let path = entry.path();
                    let ext_ok = path
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e == expected_ext);
                    let name_ok = path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with(&prefix));
                    if ext_ok && name_ok {
                        tokio::fs::remove_file(&path).await?;
                        break;
                    }
                }
            }
        }

        s.log.remove(idx);
        self.persist(&s).await?;
        Ok(true)
    }

    pub async fn sync_removed(&self) -> Result<Vec<LogEntryData>> {
        let mut s = self.inner.write().await;
        let mut removed = Vec::new();
        let mut to_remove = Vec::new();
        for entry in &s.log {
            let path = if entry.deleted_at.is_some() {
                Self::trash_path(&self.root, entry.entry_id, &entry.entry_type, &entry.name)
            } else {
                Self::entry_path(&self.root, entry.entry_id, &entry.entry_type, &entry.name)
            };

            // Only treat an entry as removed when the OS explicitly reports NotFound.
            // Transient Windows sharing/permission errors must never wipe entries.
            if matches!(tokio::fs::try_exists(&path).await, Ok(false)) {
                to_remove.push(entry.entry_id);
                removed.push(entry.clone());
            }
        }
        if !to_remove.is_empty() {
            s.log.retain(|e| !to_remove.contains(&e.entry_id));
            self.persist(&s).await?;
        }
        Ok(removed)
    }

    pub async fn cleanup_trash(&self) -> Result<usize> {
        let cutoff = util::unix_timestamp().saturating_sub(7 * 86400);
        let mut removed = 0;

        let mut s = self.inner.write().await;
        let mut expired_entries = Vec::new();
        for entry in &s.log {
            if let Some(deleted_at) = entry.deleted_at {
                if deleted_at > 0 && deleted_at <= cutoff {
                    expired_entries.push((
                        entry.entry_id,
                        Self::trash_path(
                            &self.root,
                            entry.entry_id,
                            &entry.entry_type,
                            &entry.name,
                        ),
                    ));
                }
            }
        }

        for (_, path) in &expired_entries {
            if matches!(tokio::fs::try_exists(path).await, Ok(true)) {
                if let Err(e) = tokio::fs::remove_file(path).await {
                    tracing::warn!("failed to remove expired trash {}: {e}", path.display());
                } else {
                    removed += 1;
                }
            }
        }

        if !expired_entries.is_empty() {
            let expired_ids: std::collections::HashSet<i32> =
                expired_entries.iter().map(|(id, _)| *id).collect();
            let prev = s.log.len();
            s.log.retain(|e| !expired_ids.contains(&e.entry_id));
            removed = removed.max(prev - s.log.len());
            if prev != s.log.len() {
                self.persist(&s).await?;
            }
        }
        drop(s);

        if removed > 0 {
            tracing::info!("cleaned {} expired trash item(s)", removed);
        }
        Ok(removed)
    }
}

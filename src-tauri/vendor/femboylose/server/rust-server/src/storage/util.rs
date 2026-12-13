use anyhow::{Context, Result};
use std::path::Path;
use tokio::io::AsyncWriteExt;

use super::types::StateData;

/// Write bytes atomically to `path` via a unique temp file + fsync + retry rename on Windows.
pub(crate) async fn atomic_write_bytes(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }

    let tmp_name = format!(
        ".{}.{}.tmp",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("file"),
        uuid::Uuid::new_v4().simple()
    );
    let tmp = path.with_file_name(tmp_name);

    let write_res = async {
        let mut file = tokio::fs::File::create(&tmp)
            .await
            .with_context(|| format!("failed to create {}", tmp.display()))?;
        file.write_all(bytes)
            .await
            .with_context(|| format!("failed to write {}", tmp.display()))?;
        file.sync_all()
            .await
            .with_context(|| format!("failed to sync {}", tmp.display()))?;
        Ok::<(), anyhow::Error>(())
    }
    .await;

    if let Err(e) = write_res {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(e);
    }

    let mut last_err = None;
    for attempt in 0..5u32 {
        match tokio::fs::rename(&tmp, path).await {
            Ok(()) => return Ok(()),
            Err(e) => {
                last_err = Some(e);
                tokio::time::sleep(std::time::Duration::from_millis(20 * (attempt as u64 + 1)))
                    .await;
            }
        }
    }

    let _ = tokio::fs::remove_file(&tmp).await;
    Err(last_err.unwrap())
        .with_context(|| format!("failed to rename {} -> {}", tmp.display(), path.display()))
}

pub(crate) async fn persist_state(path: &Path, state: &StateData) -> Result<()> {
    let json = serde_json::to_vec_pretty(state).context("failed to serialize state")?;

    // Keep a last-known-good backup before overwriting state.json
    if path.exists() {
        let bak = path.with_extension("json.bak");
        if let Err(e) = tokio::fs::copy(path, &bak).await {
            tracing::warn!("failed to update state backup {}: {e}", bak.display());
        }
    }

    atomic_write_bytes(path, &json).await
}

pub fn now_iso() -> String {
    let dur = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    chrono_now(dur)
}

fn chrono_now(dur: std::time::Duration) -> String {
    let secs = dur.as_secs();
    let days_since_epoch = secs / 86400;
    let secs_of_day = secs % 86400;
    let (y, m, d) = days_to_date((days_since_epoch as i64) + 719468);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        y,
        m,
        d,
        secs_of_day / 3600,
        (secs_of_day % 3600) / 60,
        secs_of_day % 60
    )
}

fn days_to_date(days: i64) -> (i64, i64, i64) {
    let era = if days >= 0 { days } else { days - 146096 } / 146097;
    let doe = days - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d)
}

pub(crate) fn unix_timestamp() -> i32 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i32
}

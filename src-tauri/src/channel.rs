//! Public update channel in GitHub; no credentials are shipped with the client.
use crate::{downloader, error::LauncherError, http_cache, state, theme};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;

pub const REPOSITORY: &str = "vpskvd/lksdhfkjswds";
pub const BRANCH: &str = "main";
pub const CHANNEL_FILE: &str = "launcher-channel.json";
static CURRENT: tokio::sync::Mutex<Option<ChannelStatus>> = tokio::sync::Mutex::const_new(None);
pub async fn reset_session() {
    *CURRENT.lock().await = None;
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Release {
    pub version: String,
    pub changelog: String,
    pub download_url: String,
    pub sha256: String,
    pub size: u64,
    pub updated_at: String,
    pub outdated: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Games {
    pub cs2: Release,
    // The former mixed CS:GO entry may point at a removed payload. Only the
    // dedicated Neverlose key supplies its status; DLLs use the pinned v1 asset.
    #[serde(rename(deserialize = "csgo_neverlose", serialize = "csgo"))]
    pub csgo: Release,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Sources {
    pub cs2: Vec<downloader::GithubRelease>,
    pub csgo_neverlose: Vec<downloader::GithubRelease>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Document { pub schema_version: u32, pub games: Games, #[serde(default)] pub sources: Option<Sources> }
impl Default for Document { fn default() -> Self { Self { schema_version: 1, games: Games::default(), sources: None } } }
#[derive(Clone, Serialize)]
pub struct ChannelStatus { pub document: Document, pub warning: Option<String> }

pub fn raw_url(file: &str) -> String { format!("https://raw.githubusercontent.com/{REPOSITORY}/{BRANCH}/{file}") }

pub fn validate_release(release: &Release, complete: bool) -> Result<(), LauncherError> {
    if release.version.len() > 64 || release.changelog.len() > 16000 {
        return Err(LauncherError::Validation("Invalid version or changelog".into()));
    }
    if !release.download_url.is_empty() {
        downloader::github_asset_url(&release.download_url)?;
        if release.version.trim().is_empty() {
            return Err(LauncherError::Validation("The GitHub download requires a version".into()));
        }
        if complete && (release.size == 0 || release.size > 128 * 1024 * 1024 || !valid_hash(&release.sha256)) {
            return Err(LauncherError::Validation("Update has no valid size/SHA256".into()));
        }
    }
    Ok(())
}
pub fn validate(document: &Document) -> Result<(), LauncherError> {
    if document.schema_version != 1 { return Err(LauncherError::Validation("Unsupported update channel format".into())); }
    if let Some(sources) = &document.sources {
        for releases in [&sources.cs2, &sources.csgo_neverlose] {
            if releases.len() > 30 || releases.iter().any(|release| release.tag_name.is_empty() || release.assets.len() > 100) {
                return Err(LauncherError::Validation("Invalid release source snapshot".into()));
            }
        }
    }
    validate_release(&document.games.cs2, true)?;
    validate_release(&document.games.csgo, true)?;
    Ok(())
}
fn valid_hash(value: &str) -> bool { value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit()) }

pub async fn load() -> ChannelStatus {
    let mut current = CURRENT.lock().await;
    if let Some(status) = current.as_ref() { return status.clone(); }
    let result = async {
        let document: Document = http_cache::get_validated_json(
            &downloader::github_client()?,
            &raw_url(CHANNEL_FILE),
            0,
            |document| validate(document).is_ok(),
        ).await?;
        if let (Ok(cloud), Ok(bytes)) = (theme::nl_cloud_path(), serde_json::to_vec(&document)) {
            // IPC serializes the status as `csgo`; persisted source documents
            // keep the dedicated key so a restart cannot revive the old entry.
            if let Ok(mut value) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                if let Some(games) = value.get_mut("games").and_then(serde_json::Value::as_object_mut) {
                    if let Some(status) = games.remove("csgo") { games.insert("csgo_neverlose".into(), status); }
                }
                if let Ok(bytes) = serde_json::to_vec(&value) {
                    let _ = state::atomic_write(&cloud.join("launcher-channel-cache.json"), &bytes).await;
                }
            }
        }
        Ok::<_, LauncherError>(document)
    }.await;
    let (document, warning) = match result {
        Ok(document) => (document, None),
        Err(error) => {
            let document = match theme::nl_cloud_path() {
                Ok(cloud) => tokio::fs::read(cloud.join("launcher-channel-cache.json")).await.ok().and_then(|bytes| serde_json::from_slice::<Document>(&bytes).ok()).filter(|document| validate(document).is_ok()).unwrap_or_default(),
                Err(_) => Document::default(),
            };
            let warning = (!error.to_string().contains("HTTP 404")).then(|| "Shared update channel could not be refreshed".into());
            (document, warning)
        }
    };
    let status = ChannelStatus { document, warning };
    *current = Some(status.clone());
    status
}

pub async fn release_for(game: &str) -> Result<Release, LauncherError> {
    let client = downloader::github_client()?;
    let url = downloader::github_asset_url(&raw_url(CHANNEL_FILE))?;
    let text = downloader::live_github_text(&client, url).await?;
    let document: Document = serde_json::from_str(&text)?;
    validate(&document)?;
    let release = match game { "cs2" => document.games.cs2, "csgo" => document.games.csgo, _ => return Err(LauncherError::Validation("Unknown game".into())) };
    if release.outdated { return Err(LauncherError::Validation("This game is OUTDATED. Wait for the next update.".into())); }
    Ok(release)
}

pub async fn download_bytes(url: &str) -> Result<Vec<u8>, LauncherError> {
    let url = downloader::github_asset_url(url)?;
    let mut response = downloader::github_client()?.get(url).send().await?.error_for_status()?;
    if response.content_length().is_some_and(|size| size > 128 * 1024 * 1024) { return Err(LauncherError::Validation("Update exceeds 128 MiB".into())); }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if bytes.len() + chunk.len() > 128 * 1024 * 1024 { return Err(LauncherError::Validation("Update exceeds 128 MiB".into())); }
        bytes.extend_from_slice(&chunk);
    }
    if !bytes.starts_with(b"MZ") { return Err(LauncherError::Validation("Download is not a Windows binary; use a direct file URL".into())); }
    Ok(bytes)
}

pub async fn install(release: &Release, target: &Path) -> Result<(), LauncherError> {
    validate_release(release, true)?;
    if let Ok(bytes) = tokio::fs::read(target).await { if verify(release, &bytes).is_ok() { return Ok(()); } }
    let bytes = download_bytes(&release.download_url).await?;
    verify(release, &bytes)?;
    if let Some(parent) = target.parent() { tokio::fs::create_dir_all(parent).await?; }
    state::atomic_write(target, &bytes).await
}
pub fn verify(release: &Release, bytes: &[u8]) -> Result<(), LauncherError> {
    if bytes.len() as u64 != release.size || !format!("{:x}", Sha256::digest(bytes)).eq_ignore_ascii_case(&release.sha256) {
        return Err(LauncherError::Validation("Update failed SHA256 verification; previous file preserved".into()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retired_mixed_entry_cannot_override_neverlose_status() {
        let document: Document = serde_json::from_str(r#"{"schema_version":1,"games":{"csgo":{"outdated":true,"download_url":"https://example.invalid/old.dll"}}}"#).unwrap();
        assert!(!document.games.csgo.outdated);
        assert!(document.games.csgo.download_url.is_empty());
        let document: Document = serde_json::from_str(r#"{"schema_version":1,"games":{"csgo_neverlose":{"outdated":true}}}"#).unwrap();
        assert!(document.games.csgo.outdated);
        assert!(validate(&document).is_ok());
    }

    #[test]
    fn channel_rejects_bad_urls_versions_and_integrity() {
        let mut release = Release { version: "1.2".into(), download_url: "https://github.com/example/files/releases/download/v1.2/a.dll".into(), size: 4, sha256: format!("{:x}", Sha256::digest(b"good")), ..Default::default() };
        assert!(validate_release(&release, true).is_ok());
        assert!(verify(&release, b"good").is_ok());
        assert!(verify(&release, b"evil").is_err());
        for url in ["https://example.com/a", "file:///a", "https://user:secret@raw.githubusercontent.com/example/files/main/a.dll"] { release.download_url = url.into(); assert!(validate_release(&release, true).is_err()); }
        let mut document = Document::default(); document.schema_version = 2; assert!(validate(&document).is_err());
    }
}

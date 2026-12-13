use std::collections::HashMap;
use std::path::{Path, PathBuf};
use serde::{Deserialize, Serialize};
use crate::error::LauncherError;
use crate::steam;
use crate::theme;
use crate::state;


const GITHUB_RELEASE_BY_TAG_URL: &str =
    "https://api.github.com/repos/vpskvd/ksamfjlwken/releases/tags";
const GITHUB_CS2_RELEASE_BY_TAG_URL: &str =
    "https://api.github.com/repos/fuwaes/aaasdsda/releases/tags";
const GITHUB_CS2_RELEASES_URL: &str =
    "https://api.github.com/repos/fuwaes/aaasdsda/releases";
const CSGO_V1_DLL_ASSET: &str = "neverlose.dll";
// Origin: public v1 asset metadata checked 2026-12-13. This is the exact build
// whose existing-allocation contract is verified in payload_compat.rs.
const CSGO_V1_DLL_URL: &str = "https://github.com/vpskvd/ksamfjlwken/releases/download/v1/neverlose.dll";

async fn ensure_csgo_asset(client: &reqwest::Client, target: &Path) -> Result<(), LauncherError> {
    let asset = GithubAsset {
        name: CSGO_V1_DLL_ASSET.into(), browser_download_url: CSGO_V1_DLL_URL.into(),
        size: crate::payload_compat::WRAPPER_SIZE,
        digest: Some(format!("sha256:{}", crate::payload_compat::WRAPPER_SHA256)),
    };
    install_asset(client, &asset, github_asset_url(CSGO_V1_DLL_URL)?, target,
        crate::payload_compat::WRAPPER_SHA256).await
}

pub async fn seed_public_sources(sources: &crate::channel::Sources) -> Result<(), LauncherError> {
    crate::http_cache::seed_public_json(GITHUB_CS2_RELEASES_URL, serde_json::to_string(&sources.cs2)?).await?;
    for release in sources.csgo_neverlose.iter().filter(|release| release.tag_name == "v1") {
        crate::http_cache::seed_public_json(&format!("{GITHUB_RELEASE_BY_TAG_URL}/v1"), serde_json::to_string(release)?).await?;
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GithubRelease {
    pub tag_name: String,
    pub name: Option<String>,
    pub body: Option<String>,
    pub prerelease: bool,
    pub draft: bool,
    pub published_at: Option<String>,
    pub updated_at: String,
    pub html_url: String,
    pub assets: Vec<GithubAsset>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GithubAsset {
    pub name: String,
    pub browser_download_url: String,
    pub size: u64,
    #[serde(default)]
    pub digest: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LauncherGitMetadata {
    pub releases: Vec<LauncherVersion>,
    pub nightlies: Vec<LauncherVersion>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LauncherVersion {
    pub tag: String,
    pub name: String,
    pub changelog: String,
    pub updated_at: String,
    pub url: String,
    pub assets: Vec<LauncherAsset>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LauncherAsset {
    pub name: String,
    pub url: String,
    pub size: u64,
}

pub fn github_client() -> Result<reqwest::Client, LauncherError> {
    reqwest::Client::builder()
        .user_agent("NeverloseTauriOfficial")
        .timeout(std::time::Duration::from_secs(120))
        .connect_timeout(std::time::Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 5 || !is_github_redirect(attempt.url()) {
                return attempt.error("unexpected redirect from GitHub");
            }
            attempt.follow()
        }))
        .build()
        .map_err(|error| LauncherError::Reqwest(format!("failed to create GitHub client: {error}")))
}

fn secure_github_url(url: &reqwest::Url) -> bool {
    url.scheme() == "https"
        && url.port_or_known_default() == Some(443)
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
}

fn is_github_redirect(url: &reqwest::Url) -> bool {
    secure_github_url(url) && matches!(
        url.host_str(),
        Some("github.com" | "api.github.com" | "raw.githubusercontent.com"
            | "release-assets.githubusercontent.com" | "objects.githubusercontent.com")
    )
}

pub(crate) fn github_asset_url(value: &str) -> Result<reqwest::Url, LauncherError> {
    let url = reqwest::Url::parse(value)
        .map_err(|_| LauncherError::Validation("invalid GitHub asset URL".into()))?;
    let valid_path = match url.host_str() {
        Some("github.com") => {
            let mut parts = url.path().trim_start_matches('/').split('/');
            let has_repo = parts.by_ref().take(2).filter(|part| !part.is_empty()).count() == 2;
            has_repo && parts.next() == Some("releases") && parts.next() == Some("download")
                && parts.by_ref().filter(|part| !part.is_empty()).count() >= 2
        }
        Some("raw.githubusercontent.com") => {
            url.path().split('/').filter(|part| !part.is_empty()).count() >= 4
        }
        _ => false,
    };
    if !secure_github_url(&url) || !valid_path {
        return Err(LauncherError::Validation("DLLs and release files require a GitHub download URL".into()));
    }
    Ok(url)
}

pub(crate) async fn live_github_text(client: &reqwest::Client, url: reqwest::Url) -> Result<String, LauncherError> {
    let response = client.get(url)
        .header(reqwest::header::CACHE_CONTROL, "no-cache")
        .timeout(std::time::Duration::from_secs(10))
        .send().await?.error_for_status()?;
    crate::http_cache::read_limited_text(response).await
}

pub async fn load_git_metadata() -> Result<LauncherGitMetadata, LauncherError> {
    let client = github_client()?;
    let release: GithubRelease = crate::http_cache::get_json(&client, &format!("{GITHUB_RELEASE_BY_TAG_URL}/v1"), 0).await?;
    Ok(LauncherGitMetadata { releases: vec![LauncherVersion {
        tag: "v1".into(), name: "Neverlose".into(), changelog: release.body.unwrap_or_default(),
        updated_at: release.updated_at, url: release.html_url,
        assets: release.assets.into_iter().filter(|asset| asset.name.eq_ignore_ascii_case(CSGO_V1_DLL_ASSET))
            .map(|asset| LauncherAsset { name: asset.name, url: asset.browser_download_url, size: asset.size }).collect(),
    }], nightlies: vec![] })
}

pub fn version_install_dir(tag: &str) -> Result<PathBuf, LauncherError> {
    let appdata = std::env::var("APPDATA")
        .map_err(|error| LauncherError::System(format!("APPDATA is not available: {error}")))?;
    Ok(Path::new(&appdata)
        .join("neverlose")
        .join("bin")
        .join(theme::sanitize_path_segment(tag)))
}

pub async fn download_and_launch_version(
    app: tauri::AppHandle, tag: String, config_id: Option<i32>, appid: i32,
) -> Result<(), LauncherError> {
    if tag != "v1" { return Err(LauncherError::Validation("Unknown CS:GO version".into())); }
    if crate::csgo::active() { return Err(LauncherError::Validation("A CS:GO session is already active".into())); }
    if let Some(pid) = crate::injector::find_csgo_pid()? {
        if crate::injector::already_loaded(pid)? {
            return Err(LauncherError::Validation("Neverlose is already loaded; close CS:GO completely before loading again".into()));
        }
    }
    if crate::channel::load().await.document.games.csgo.outdated {
        return Err(LauncherError::Validation("This game is OUTDATED. Wait for the next update.".into()));
    }
    let install_dir = version_install_dir(&tag)?;
    let dll = install_dir.join(CSGO_V1_DLL_ASSET);
    crate::prerequisites::ensure_helper_runtime("x86").await?;
    let client = github_client()?;
    ensure_csgo_asset(&client, &dll).await?;
    let cloud = theme::nl_cloud_path()?;
    tokio::fs::create_dir_all(&cloud).await?;
    crate::csgo::launch(app, cloud, dll, appid, config_id).await?;
    Ok(())
}

async fn calculate_file_sha256(path: &Path) -> Result<String, LauncherError> {
    use sha2::{Digest, Sha256};
    use tokio::io::AsyncReadExt;

    let mut file = tokio::fs::File::open(path)
        .await
        .map_err(|e| LauncherError::Io(format!("failed to open file for hashing: {e}")))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0; 65536];
    loop {
        let count = file
            .read(&mut buffer)
            .await
            .map_err(|e| LauncherError::Io(format!("failed to read file for hashing: {e}")))?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

async fn fetch_release_by_tag(client: &reqwest::Client, base: &str, tag: &str) -> Result<GithubRelease, LauncherError> {
    if tag.is_empty() || tag == "Unavailable" {
        return Err(LauncherError::Validation("no release version is selected".into()));
    }
    let mut url = reqwest::Url::parse(base).map_err(|e| LauncherError::Validation(e.to_string()))?;
    url.path_segments_mut().map_err(|_| LauncherError::Validation("invalid release URL".into()))?.push(tag);
    let release: GithubRelease = serde_json::from_str(&live_github_text(client, url).await?)?;
    if release.draft || release.tag_name != tag {
        return Err(LauncherError::Validation("release endpoint returned a different or draft release".into()));
    }
    Ok(release)
}

async fn load_checksums(client: &reqwest::Client, release: &GithubRelease) -> Result<HashMap<String, String>, LauncherError> {
    let mut checksums = HashMap::new();
    if let Some(asset) = release.assets.iter().find(|a| a.name.eq_ignore_ascii_case("SHA256SUMS.txt")) {
        let url = github_asset_url(&asset.browser_download_url)?;
        let text = live_github_text(client, url).await?;
        for line in text.trim_start_matches('\u{feff}').lines().filter(|line| !line.trim().is_empty()) {
            let mut parts = line.split_whitespace();
            let hash = parts.next().unwrap_or_default();
            let name = parts.next().unwrap_or_default().trim_start_matches('*');
            if !valid_sha256(hash) || name.is_empty() || parts.next().is_some() {
                return Err(LauncherError::Validation("invalid SHA256SUMS.txt entry".into()));
            }
            if let Some(previous) = checksums.insert(name.to_ascii_lowercase(), hash.to_ascii_lowercase()) {
                if !previous.eq_ignore_ascii_case(hash) {
                    return Err(LauncherError::Validation(format!("conflicting checksums for {name}")));
                }
            }
        }
    }
    Ok(checksums)
}

fn valid_sha256(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn expected_sha256(asset: &GithubAsset, checksums: &HashMap<String, String>) -> Result<String, LauncherError> {
    let api_hash = asset.digest.as_deref().and_then(|digest| digest.strip_prefix("sha256:"));
    let sums_hash = checksums.get(&asset.name.to_ascii_lowercase()).map(String::as_str);
    if let (Some(a), Some(b)) = (api_hash, sums_hash) {
        if !a.eq_ignore_ascii_case(b) {
            return Err(LauncherError::Validation(format!("conflicting SHA256 values for {}", asset.name)));
        }
    }
    let hash = api_hash.or(sums_hash).filter(|hash| valid_sha256(hash))
        .ok_or_else(|| LauncherError::Validation(format!("release asset {} has no valid SHA256 digest; refusing to use an unverified file", asset.name)))?;
    Ok(hash.to_ascii_lowercase())
}

async fn ensure_asset(client: &reqwest::Client, release: &GithubRelease, asset_name: &str,
    target: &Path, checksums: &HashMap<String, String>) -> Result<(), LauncherError> {
    let asset = release.assets.iter().find(|asset| asset.name.eq_ignore_ascii_case(asset_name))
        .ok_or_else(|| LauncherError::Validation(format!("release {} is missing {asset_name}", release.tag_name)))?;
    let url = github_asset_url(&asset.browser_download_url)?;
    let expected = expected_sha256(asset, checksums)?;
    install_asset(client, asset, url, target, &expected).await
}

async fn install_asset(client: &reqwest::Client, asset: &GithubAsset, url: reqwest::Url,
    target: &Path, expected: &str) -> Result<(), LauncherError> {
    const LIMIT: u64 = 128 * 1024 * 1024;
    if asset.size == 0 || asset.size > LIMIT {
        return Err(LauncherError::Validation(format!("invalid download size for {}", asset.name)));
    }
    if std::fs::metadata(target).is_ok_and(|metadata| metadata.len() == asset.size) && calculate_file_sha256(target).await? == expected {
        return Ok(());
    }
    let mut response = client.get(url).send().await?.error_for_status()?;
    if response.content_length().is_some_and(|size| size > asset.size) {
        return Err(LauncherError::Validation(format!("invalid download size for {}", asset.name)));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if chunk.len() as u64 > asset.size - bytes.len() as u64 {
            return Err(LauncherError::Validation(format!("download exceeds declared size for {}", asset.name)));
        }
        bytes.extend_from_slice(&chunk);
    }
    verify_download(asset, &bytes, expected)?;
    state::atomic_write(target, &bytes).await.map_err(|error| {
        if asset.name.eq_ignore_ascii_case("payload.dll") {
            LauncherError::Io(format!("could not replace CS2 payload.dll; close CS2 completely and retry. {error}"))
        } else if asset.name.eq_ignore_ascii_case(CSGO_V1_DLL_ASSET) {
            LauncherError::Io(format!("could not replace {}; close CS:GO completely and retry. {error}", asset.name))
        } else { error }
    })
}

fn verify_download(asset: &GithubAsset, bytes: &[u8], expected: &str) -> Result<(), LauncherError> {
    use sha2::{Digest, Sha256};
    if bytes.is_empty() || bytes.len() as u64 != asset.size || format!("{:x}", Sha256::digest(bytes)) != expected {
        return Err(LauncherError::Validation(format!("downloaded {} failed size/SHA256 verification; existing file preserved", asset.name)));
    }
    Ok(())
}

pub async fn load_cs2_git_metadata() -> Result<LauncherGitMetadata, LauncherError> {
    let client = github_client()?;
    let releases = crate::http_cache::get_json::<Vec<GithubRelease>>(&client, GITHUB_CS2_RELEASES_URL, 0).await?;
    let mut stable = Vec::new();
    let mut nightly = Vec::new();
    for release in releases.into_iter().filter(|release| !release.draft) {
        let version = LauncherVersion {
            name: release.name.unwrap_or_else(|| release.tag_name.clone()),
            tag: release.tag_name,
            changelog: release.body.unwrap_or_default(),
            updated_at: release.updated_at,
            url: release.html_url,
            assets: release.assets.into_iter().map(|asset| LauncherAsset {
                name: asset.name, url: asset.browser_download_url, size: asset.size,
            }).collect(),
        };
        if release.prerelease { nightly.push(version); } else { stable.push(version); }
    }
    Ok(LauncherGitMetadata { releases: stable, nightlies: nightly })
}

pub async fn download_and_launch_cs2(tag: String) -> Result<(), LauncherError> {
    let channel_release = crate::channel::release_for("cs2").await?;
    let neverwin_dir = PathBuf::from("C:\\neverwin");
    tokio::fs::create_dir_all(&neverwin_dir).await?;
    let target_dll = neverwin_dir.join("payload.dll");
    theme::sync_neverwin_profile_full().await?;

    if !channel_release.download_url.is_empty() {
        crate::channel::install(&channel_release, &target_dll).await?;
    } else {
        let client = github_client()?;
        let release = fetch_release_by_tag(&client, GITHUB_CS2_RELEASE_BY_TAG_URL, &tag).await?;
        let checksums = load_checksums(&client, &release).await?;
        ensure_asset(&client, &release, "payload.dll", &target_dll, &checksums).await?;
    }

    // Check if CS2 is already running
    let mut pid = steam::find_cs2_pid();
    let already_running = pid.is_some();
    if pid.is_none() {
        steam::launch_cs2()?;
        for _ in 0..120 {
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            pid = steam::find_cs2_pid();
            if pid.is_some() {
                break;
            }
        }
    }

    let cs2_pid = pid.ok_or_else(|| LauncherError::System("timed out waiting for cs2.exe to start".to_string()))?;

    // Wait for client.dll or engine2.dll to be loaded in cs2.exe
    let mut modules_ready = steam::is_cs2_modules_ready(cs2_pid);
    if !modules_ready {
        for _ in 0..120 {
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            if steam::is_cs2_modules_ready(cs2_pid) {
                modules_ready = true;
                break;
            }
        }
    }

    if !modules_ready {
        return Err(LauncherError::System("timed out waiting for CS2 client.dll; no DLL was loaded".into()));
    }
    if !already_running {
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }

    // Inject payload.dll
    tokio::task::spawn_blocking(move || steam::inject_dll_into_process(cs2_pid, &target_dll))
        .await.map_err(|error| LauncherError::System(format!("CS2 loader task failed: {error}")))??;

    Ok(())
}


#[cfg(test)]
mod integrity_tests {
    use super::*;
    use sha2::{Digest, Sha256};
    fn asset(digest: Option<String>) -> GithubAsset {
        GithubAsset { name: "test.bin".into(), browser_download_url: "https://example.invalid/test.bin".into(), size: 4, digest }
    }

    #[tokio::test]
    #[ignore = "requires NL_TEST_NEVERLOSE_DLL; verifies a cache hit with no usable network URL"]
    async fn inspected_csgo_cache_does_not_depend_on_github_api() {
        let path = std::env::var_os("NL_TEST_NEVERLOSE_DLL").expect("NL_TEST_NEVERLOSE_DLL is required");
        let asset = GithubAsset { name: CSGO_V1_DLL_ASSET.into(), browser_download_url: CSGO_V1_DLL_URL.into(),
            size: crate::payload_compat::WRAPPER_SIZE, digest: None };
        let client = reqwest::Client::builder().timeout(std::time::Duration::from_millis(100)).build().unwrap();
        install_asset(&client, &asset, reqwest::Url::parse("file:///network-must-not-be-used").unwrap(),
            Path::new(&path), crate::payload_compat::WRAPPER_SHA256).await.unwrap();
    }
    #[test]
    fn missing_or_conflicting_hash_is_rejected() {
        assert!(expected_sha256(&asset(None), &HashMap::new()).is_err());
        assert!(expected_sha256(&asset(Some("sha256:invalid".into())), &HashMap::new()).is_err());
        let mut sums = HashMap::new();
        sums.insert("test.bin".into(), "a".repeat(64));
        assert!(expected_sha256(&asset(Some(format!("sha256:{}", "b".repeat(64)))), &sums).is_err());
        assert_eq!(expected_sha256(&asset(None), &sums).unwrap(), "a".repeat(64));
    }
    #[test]
    fn equal_size_corruption_is_rejected() {
        let expected = format!("{:x}", Sha256::digest(b"good"));
        assert!(verify_download(&asset(None), b"good", &expected).is_ok());
        assert!(verify_download(&asset(None), b"evil", &expected).is_err());
        assert!(verify_download(&asset(None), b"", &expected).is_err());
    }

    #[test]
    fn dll_sources_and_redirects_stay_on_github() {
        assert!(github_asset_url("https://github.com/owner/repo/releases/download/v1/neverlose.dll").is_ok());
        assert!(github_asset_url("https://raw.githubusercontent.com/owner/repo/main/payload.dll").is_ok());
        for value in [
            "https://github.com.evil.invalid/owner/repo/releases/download/v1/payload.dll",
            "https://github.com:8443/owner/repo/releases/download/v1/payload.dll",
            "https://github.com/owner/repo/blob/main/payload.dll",
            "http://github.com/owner/repo/releases/download/v1/payload.dll",
            "file:///C:/neverwin/payload.dll",
        ] {
            assert!(github_asset_url(value).is_err(), "{value}");
        }
        let redirected = reqwest::Url::parse("https://release-assets.githubusercontent.com/github-production-release-asset/example").unwrap();
        assert!(is_github_redirect(&redirected));
        let external = reqwest::Url::parse("https://files.example.com/payload.dll").unwrap();
        assert!(!is_github_redirect(&external));
    }

    #[test]
    fn asset_updates_equal_size_files_and_preserves_previous_file_on_bad_download() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/payload.dll", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for body in [b"new!", b"evil"] {
                let (mut stream, _) = listener.accept().unwrap();
                stream.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
                let mut request = Vec::new(); let mut buffer = [0; 1024];
                while !request.windows(4).any(|bytes| bytes == b"\r\n\r\n") {
                    let count = stream.read(&mut buffer).unwrap(); assert!(count > 0);
                    request.extend_from_slice(&buffer[..count]);
                }
                stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\n").unwrap();
                stream.write_all(body).unwrap();
            }
        });
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
            let root = std::env::temp_dir().join(format!("nl-download-test-{}-{nonce}", std::process::id()));
            tokio::fs::create_dir_all(&root).await.unwrap();
            let target = root.join("neverlose.dll");
            tokio::fs::write(&target, b"old!").await.unwrap();
            let asset = GithubAsset { name: CSGO_V1_DLL_ASSET.into(), browser_download_url: url.clone(), size: 4, digest: None };
            let url = reqwest::Url::parse(&url).unwrap();
            let expected = format!("{:x}", Sha256::digest(b"new!"));
            let client = reqwest::Client::builder().no_proxy().build().unwrap();
            install_asset(&client, &asset, url.clone(), &target, &expected).await.unwrap();
            assert_eq!(tokio::fs::read(&target).await.unwrap(), b"new!");
            // Matching cached bytes require no further network request.
            install_asset(&client, &asset, url.clone(), &target, &expected).await.unwrap();
            let expected_next = format!("{:x}", Sha256::digest(b"next"));
            assert!(install_asset(&client, &asset, url, &target, &expected_next).await.is_err());
            assert_eq!(tokio::fs::read(&target).await.unwrap(), b"new!");
            let resolved = root.canonicalize().unwrap();
            assert_eq!(resolved.parent(), Some(std::env::temp_dir().canonicalize().unwrap().as_path()));
            assert!(resolved.file_name().unwrap().to_string_lossy().starts_with(&format!("nl-download-test-{}-", std::process::id())));
            tokio::fs::remove_dir_all(resolved).await.unwrap();
        });
        server.join().unwrap();
    }
}

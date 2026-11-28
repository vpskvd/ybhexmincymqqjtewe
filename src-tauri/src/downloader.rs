use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use serde::{Deserialize, Serialize};
use crate::error::LauncherError;
use crate::steam;
use crate::theme;
use crate::state;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

const GITHUB_RELEASE_BY_TAG_URL: &str =
    "https://api.github.com/repos/vpskvd/ksamfjlwken/releases/tags";
const GITHUB_CSGO_V2_RELEASES_URL: &str =
    "https://api.github.com/repos/vpskvd/potehwjbn/releases";
const GITHUB_CSGO_V2_RELEASE_BY_TAG_URL: &str =
    "https://api.github.com/repos/vpskvd/potehwjbn/releases/tags";
const GITHUB_CS2_RELEASE_BY_TAG_URL: &str =
    "https://api.github.com/repos/fuwaes/aaasdsda/releases/tags";
const GITHUB_CS2_RELEASES_URL: &str =
    "https://api.github.com/repos/fuwaes/aaasdsda/releases";
const CREATE_NO_WINDOW: u32 = 0x08000000;
const CSGO_V1_DLL_ASSET: &str = "neverlose.dll";

pub async fn seed_public_sources(sources: &crate::channel::Sources) -> Result<(), LauncherError> {
    for (url, releases) in [(GITHUB_CS2_RELEASES_URL, &sources.cs2), (GITHUB_CSGO_V2_RELEASES_URL, &sources.csgo_gamesense)] {
        crate::http_cache::seed_public_json(url, serde_json::to_string(releases)?).await?;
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

fn is_valid_non_empty_file(path: &Path) -> bool {
    path.is_file() && std::fs::metadata(path).map(|m| m.len() > 0).unwrap_or(false)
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
    let mut stable = vec![LauncherVersion {
        tag: "v1".to_string(),
        name: "Neverlose".to_string(),
        changelog: "Neverlose for Counter-Strike: Global Offensive Legacy.".to_string(),
        updated_at: String::new(),
        url: String::new(),
        assets: vec![],
    }];
    let mut nightly = Vec::new();

    // The v1 assets are resolved on demand when starting CS:GO.
    let v2_releases = crate::http_cache::get_json::<Vec<GithubRelease>>(&client, GITHUB_CSGO_V2_RELEASES_URL, 0).await.unwrap_or_default();

    for release in v2_releases.into_iter().filter(|r| !r.draft) {
        let display_name = "Gamesense".to_string();
        let changelog = if release.body.as_deref().unwrap_or("").trim().is_empty() {
            "Gamesense for Counter-Strike: Global Offensive Legacy.".to_string()
        } else {
            release.body.unwrap_or_default()
        };

        let version = LauncherVersion {
            name: display_name,
            tag: release.tag_name,
            changelog,
            updated_at: release.updated_at,
            url: release.html_url,
            assets: release
                .assets
                .into_iter()
                .map(|asset| LauncherAsset {
                    name: asset.name,
                    url: asset.browser_download_url,
                    size: asset.size,
                })
                .collect(),
        };

        if release.prerelease {
            nightly.push(version);
        } else {
            stable.push(version);
        }
    }

    if !stable.iter().any(|version| version.tag == "v2") {
        stable.push(LauncherVersion {
            tag: "v2".to_string(),
            name: "Gamesense".to_string(),
            changelog: "Gamesense for Counter-Strike: Global Offensive Legacy.".to_string(),
            updated_at: String::new(),
            url: "https://github.com/vpskvd/potehwjbn/releases/tag/v2".to_string(),
            assets: vec![],
        });
    }

    Ok(LauncherGitMetadata {
        releases: stable,
        nightlies: nightly,
    })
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
    tag: String,
    config_id: Option<i32>,
    appid: i32,
) -> Result<(), LauncherError> {
    if !matches!(tag.as_str(), "v1" | "v2") {
        return Err(LauncherError::Validation("unknown CS:GO version".to_string()));
    }

    let install_dir = version_install_dir(&tag)?;
    tokio::fs::create_dir_all(&install_dir)
        .await
        .map_err(|error| LauncherError::Io(format!("failed to create {}: {error}", install_dir.display())))?;

    #[cfg(windows)]
    let _ = kill_background_processes();

    // v2 (Skeet for CS:GO Legacy)
    if tag.eq_ignore_ascii_case("v2") {
        let channel_release = crate::channel::release_for("csgo").await?;
        let use_channel = channel_release.applies_to_csgo(&tag);
        crate::prerequisites::ensure_helper_runtime("x86").await?;
        let client = github_client()?;
        let release = fetch_release_by_tag(&client, GITHUB_CSGO_V2_RELEASE_BY_TAG_URL, &tag).await?;
        let checksums = load_checksums(&client, &release).await?;
        if use_channel { crate::channel::install(&channel_release, &install_dir.join("skeet.dll")).await?; }
        else { ensure_asset(&client, &release, "skeet.dll", &install_dir.join("skeet.dll"), &checksums).await?; }
        ensure_asset(&client, &release, "skeet-injector.exe", &install_dir.join("skeet-injector.exe"), &checksums).await?;

        // Directly launch csgo.exe if not already running (never use Steam protocol 730/option2 which starts CS2)
        let is_running = steam::is_csgo_running();
        let legacy_standalone = steam::find_game_install_path("csgo legacy");
        let steam_csgo = steam::find_game_install_path("Counter-Strike Global Offensive");

        let (game_dir, target_appid) = match (legacy_standalone, steam_csgo) {
            (Some(standalone_dir), None) => (Some(standalone_dir), "4465480"),
            (None, Some(steam_dir)) => (Some(steam_dir), "730"),
            (Some(standalone_dir), Some(steam_dir)) => {
                if appid == 4465480 {
                    (Some(standalone_dir), "4465480")
                } else {
                    (Some(steam_dir), "730")
                }
            }
            (None, None) => (None, "730"),
        };

        if !is_running {
            if let Some(ref dir) = game_dir {
                let csgo_exe = dir.join("csgo.exe");
                if csgo_exe.exists() {
                    let mut cmd = Command::new(&csgo_exe);
                    cmd.args(["-steam", "-insecure", "-novid"]);
                    cmd.current_dir(dir);
                    cmd.env("SteamAppId", target_appid);
                    cmd.env("SteamGameId", target_appid);
                    crate::lua_env::configure(&mut cmd, Some(dir))?;
                    #[cfg(windows)]
                    cmd.creation_flags(0x01000000);
                    cmd.spawn().map_err(|error| LauncherError::System(format!("failed to launch csgo.exe: {error}")))?;
                }
            }
        }

        tokio::time::sleep(std::time::Duration::from_millis(500)).await;

        let mut injector_cmd = Command::new(install_dir.join("skeet-injector.exe"));
        injector_cmd.arg("-vac");
        injector_cmd.current_dir(&install_dir);
        crate::lua_env::configure(&mut injector_cmd, game_dir.as_deref())?;
        #[cfg(windows)]
        injector_cmd.creation_flags(CREATE_NO_WINDOW | 0x01000000);
        injector_cmd
            .spawn()
            .map(|_| ())
            .map_err(|e| LauncherError::System(format!("failed to launch skeet-injector.exe: {e}")))?;

        let _ = theme::record_game_launch("csgo").await;
        return Ok(());
    }

    crate::prerequisites::ensure_helper_runtime("x64").await?;
    // The server is x64, but injector.exe and neverlose.dll are x86.
    crate::prerequisites::ensure_helper_runtime("x86").await?;
    ensure_local_certificates(&install_dir).await?;
    let client = github_client()?;
    let release = fetch_release_by_tag(&client, GITHUB_RELEASE_BY_TAG_URL, &tag).await?;
    let checksums = load_checksums(&client, &release).await?;
    for name in ["neverlose-server.exe", "injector.exe", CSGO_V1_DLL_ASSET] {
        ensure_asset(&client, &release, name, &install_dir.join(name), &checksums).await?;
    }
    let cloud_dir = theme::nl_cloud_path()?;

    let is_running = steam::is_csgo_running();

    let legacy_standalone = steam::find_game_install_path("csgo legacy");
    let steam_csgo = steam::find_game_install_path("Counter-Strike Global Offensive");

    let (headless_choice, game_dir) = if is_running {
        // Choice 3: Scan for running csgo.exe and inject
        (3, None)
    } else {
        match (legacy_standalone, steam_csgo) {
            (Some(standalone_dir), None) => {
                // Only CS:GO Legacy Standalone is installed (AppID 4465480)
                (1, Some(standalone_dir))
            }
            (None, Some(steam_dir)) => {
                // Only regular CS:GO Beta Branch is installed (AppID 730)
                (2, Some(steam_dir))
            }
            (Some(standalone_dir), Some(steam_dir)) => {
                // Both installed: if requested choice or appid is 4465480, use standalone; else Steam beta branch
                if appid == 4465480 {
                    (1, Some(standalone_dir))
                } else {
                    (2, Some(steam_dir))
                }
            }
            (None, None) => (2, None),
        }
    };

    tokio::fs::create_dir_all(&cloud_dir)
        .await
        .map_err(|error| LauncherError::Io(format!("failed to create {}: {error}", cloud_dir.display())))?;

    state::refresh_lua_revisions(&cloud_dir).await?;
    crate::cloud_link::prepare(&install_dir, &cloud_dir).await?;
    let mut server = spawn_server_hidden(
        &install_dir.join("neverlose-server.exe"),
        &install_dir,
        &cloud_dir,
        config_id,
    )?;

    if let Err(error) = crate::helper_process::wait_for_server(&mut server, &install_dir).await {
        let _ = server.kill();
        let _ = server.wait();
        return Err(error);
    }

    let mut injector = match spawn_injector_headless(&install_dir.join("injector.exe"), &install_dir, &cloud_dir, headless_choice, game_dir) {
        Ok(child) => child,
        Err(error) => {
            let _ = server.kill();
            let _ = server.wait();
            return Err(error);
        }
    };
    if let Err(error) = crate::helper_process::wait_for_injector(&mut injector, &mut server, &install_dir).await {
        let _ = injector.kill();
        let _ = injector.wait();
        let _ = server.kill();
        let _ = server.wait();
        return Err(error);
    }
    let _ = theme::record_game_launch("csgo").await;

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
        } else if asset.name.eq_ignore_ascii_case(CSGO_V1_DLL_ASSET) || asset.name.eq_ignore_ascii_case("skeet.dll") {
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

async fn ensure_local_certificates(install_dir: &Path) -> Result<(), LauncherError> {
    let target = install_dir.join("certs");
    if ["cert.pem", "key.pem"].iter().all(|name| is_valid_non_empty_file(&target.join(name))) {
        return Ok(());
    }
    // The server generates a fresh localhost certificate/key pair on first start.
    // An explicit directory remains an optional compatibility override.
    let Some(source) = std::env::var_os("NL_CERTS_PATH").map(PathBuf::from) else { return Ok(()); };
    if !source.is_absolute() || !["cert.pem", "key.pem"].iter().all(|name| is_valid_non_empty_file(&source.join(name))) {
        return Err(LauncherError::Validation("NL_CERTS_PATH must point to an absolute directory with non-empty cert.pem and key.pem".into()));
    }
    tokio::fs::create_dir_all(&target).await?;
    for name in ["cert.pem", "key.pem"] {
        state::atomic_write(&target.join(name), &tokio::fs::read(source.join(name)).await?).await?;
    }
    Ok(())
}

pub fn kill_background_processes() -> Result<(), LauncherError> {
    #[cfg(windows)]
    {
        let mut cmd1 = Command::new("taskkill");
        cmd1.args(["/im", "injector.exe", "/f"]);
        cmd1.creation_flags(CREATE_NO_WINDOW);
        let _ = cmd1.status();

        let mut cmd2 = Command::new("taskkill");
        cmd2.args(["/im", "neverlose-server.exe", "/f"]);
        cmd2.creation_flags(CREATE_NO_WINDOW);
        let _ = cmd2.status();

        let mut cmd3 = Command::new("taskkill");
        cmd3.args(["/im", "skeet-injector.exe", "/f"]);
        cmd3.creation_flags(CREATE_NO_WINDOW);
        let _ = cmd3.status();
    }
    Ok(())
}

#[allow(dead_code)]
fn spawn_hidden(exe: &Path, working_dir: &Path) -> Result<(), LauncherError> {
    let mut command = Command::new(exe);
    command.current_dir(working_dir);

    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW | 0x01000000);

    command
        .spawn()
        .map(|_| ())
        .map_err(|error| LauncherError::System(format!("failed to launch {}: {error}", exe.display())))
}

fn spawn_injector_headless(
    exe: &Path,
    working_dir: &Path,
    cloud_dir: &Path,
    choice: i32,
    game_dir: Option<PathBuf>,
) -> Result<std::process::Child, LauncherError> {
    let mut command = Command::new(exe);
    command.current_dir(working_dir);
    command.env("NL_CLOUD_PATH", cloud_dir);
    command.env("INJECTOR_HEADLESS", choice.to_string());
    if let Some(dir) = game_dir {
        command.env("INJECTOR_GAME_DIR", dir);
    }

    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW | 0x01000000);

    crate::helper_process::configure_logs(&mut command, working_dir, "injector")?;
    command
        .spawn()
        .map_err(|error| LauncherError::System(format!("failed to launch injector: {error}")))
}

fn spawn_server_hidden(
    exe: &Path,
    working_dir: &Path,
    cloud_dir: &Path,
    config_id: Option<i32>,
) -> Result<std::process::Child, LauncherError> {
    let mut command = Command::new(exe);
    command.current_dir(working_dir);
    command.env("NL_CLOUD_PATH", cloud_dir);
    // Keep inherited developer overrides from disabling TLS or redirecting keys.
    command.env("WS_TLS", "true");
    command.env("TLS_CERT", working_dir.join("certs/cert.pem"));
    command.env("TLS_KEY", working_dir.join("certs/key.pem"));
    command.env("RUST_LOG", "info");
    if let Some(config_id) = config_id {
        command.args(["--boot-config", &config_id.to_string()]);
    }

    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW | 0x01000000);

    crate::helper_process::configure_logs(&mut command, working_dir, "server")?;
    command
        .spawn()
        .map_err(|error| LauncherError::System(format!("failed to launch {}: {error}", exe.display())))
}

#[allow(dead_code)]
pub fn is_legacy_version(tag: &str) -> bool {
    let clean_tag = tag.trim_start_matches('v');
    let parts: Vec<&str> = clean_tag.split('.').collect();
    if parts.is_empty() {
        return false;
    }
    if let Ok(major) = parts[0].parse::<i32>() {
        if major < 1 {
            return true;
        }
        if major == 1 && parts.len() > 1 {
            if let Ok(minor) = parts[1].parse::<i32>() {
                if minor < 1 {
                    return true;
                }
            }
        }
    }
    false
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
    let _ = theme::record_game_launch("cs2").await;

    Ok(())
}


#[cfg(test)]
mod integrity_tests {
    use super::*;
    use sha2::{Digest, Sha256};
    fn asset(digest: Option<String>) -> GithubAsset {
        GithubAsset { name: "test.bin".into(), browser_download_url: "https://example.invalid/test.bin".into(), size: 4, digest }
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

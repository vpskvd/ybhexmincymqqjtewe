//! Persistent conditional GETs, session deduplication and shared GitHub backoff.
use crate::{error::LauncherError, state, theme};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, sync::{Arc, atomic::{AtomicBool, Ordering}}};
use tokio::sync::Mutex;

type RequestSlot = Arc<Mutex<Option<Result<Entry, String>>>>;
static SESSION: Mutex<Option<HashMap<String, RequestSlot>>> = Mutex::const_new(None);
static STALE: AtomicBool = AtomicBool::new(false);
static BACKOFF_WRITE: Mutex<()> = Mutex::const_new(());
const METADATA_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

#[derive(Clone, Serialize, Deserialize)]
struct Entry { body: String, etag: Option<String>, checked_at: u64 }

pub fn used_stale_data() -> bool { STALE.load(Ordering::Relaxed) }
pub async fn reset_session() {
    *SESSION.lock().await = None;
    STALE.store(false, Ordering::Relaxed);
}
pub async fn seed_public_json(url: &str, body: String) -> Result<(), LauncherError> {
    serde_json::from_str::<serde_json::Value>(&body)?;
    let directory = theme::nl_cloud_path()?.join("http-cache");
    seed_fallback_at(url, body, &directory).await
}

async fn seed_fallback_at(url: &str, body: String, directory: &std::path::Path) -> Result<(), LauncherError> {
    tokio::fs::create_dir_all(&directory).await?;
    // A channel snapshot is an offline fallback, never evidence of a fresh API check.
    // Keep it separate so an old channel cannot overwrite a newer live response.
    let entry = Entry { body, etag: None, checked_at: 0 };
    state::atomic_write(&directory.join(format!("{:x}.fallback.json", Sha256::digest(url.as_bytes()))), &serde_json::to_vec(&entry)?).await
}
fn now() -> u64 { crate::subscription::now().unwrap_or(0) }
fn fresh(entry: &Entry, time: u64, ttl: u64) -> bool { time >= entry.checked_at && time - entry.checked_at < ttl }

pub async fn get_json<T: serde::de::DeserializeOwned>(client: &reqwest::Client, url: &str, ttl: u64) -> Result<T, LauncherError> {
    get_validated_json(client, url, ttl, |_| true).await
}

pub async fn get_validated_json<T: serde::de::DeserializeOwned>(
    client: &reqwest::Client,
    url: &str,
    ttl: u64,
    validate: impl Fn(&T) -> bool,
) -> Result<T, LauncherError> {
    let body = get_validated_text_at(client, url, ttl, theme::nl_cloud_path()?.join("http-cache"),
        |body| serde_json::from_str::<T>(body).is_ok_and(|document| validate(&document))).await?;
    serde_json::from_str(&body).map_err(Into::into)
}

#[cfg(test)]
async fn get_text_at(client: &reqwest::Client, url: &str, ttl: u64, directory: std::path::PathBuf) -> Result<String, LauncherError> {
    let is_json = reqwest::Url::parse(url).is_ok_and(|url|
        url.host_str() == Some("api.github.com") || url.path().ends_with(".json"));
    get_validated_text_at(client, url, ttl, directory,
        |body| !is_json || serde_json::from_str::<serde_json::Value>(body).is_ok()).await
}

async fn get_validated_text_at(client: &reqwest::Client, url: &str, ttl: u64, directory: std::path::PathBuf,
    valid: impl Fn(&str) -> bool) -> Result<String, LauncherError> {
    // Only callers for the same URL wait for each other.
    let slot = SESSION.lock().await.get_or_insert_with(HashMap::new)
        .entry(url.into()).or_default().clone();
    let mut session_result = slot.lock().await;
    match session_result.as_ref() {
        Some(Ok(entry)) if valid(&entry.body) => return Ok(entry.body.clone()),
        Some(Err(message)) => return Err(LauncherError::System(message.clone())),
        _ => {}
    }
    tokio::fs::create_dir_all(&directory).await?;
    let path = directory.join(format!("{:x}.json", Sha256::digest(url.as_bytes())));
    let read_entry = |bytes: Vec<u8>| serde_json::from_slice::<Entry>(&bytes).ok().filter(|entry| valid(&entry.body));
    let cached = tokio::fs::read(&path).await.ok().and_then(&read_entry);
    let fallback_path = directory.join(format!("{:x}.fallback.json", Sha256::digest(url.as_bytes())));
    let fallback = tokio::fs::read(fallback_path).await.ok().and_then(&read_entry);
    let time = now();
    if let Some(entry) = cached.as_ref().filter(|entry| fresh(entry, time, ttl)) {
        *session_result = Some(Ok(entry.clone()));
        return Ok(entry.body.clone());
    }
    let is_github_api = reqwest::Url::parse(url).ok().and_then(|url| url.host_str().map(str::to_owned)).as_deref() == Some("api.github.com");
    let backoff_path = directory.join("github-backoff.json");
    let retry_at = if is_github_api { read_backoff(&backoff_path).await } else { 0 };
    let response = if retry_at > time {
        Err(LauncherError::System("GitHub is temporarily rate limited".into()))
    } else {
        let mut request = client.get(url).timeout(METADATA_TIMEOUT);
        if url.starts_with("https://raw.githubusercontent.com/") { request = request.header(reqwest::header::CACHE_CONTROL, "no-cache").query(&[("_", time)]); }
        if let Some(etag) = cached.as_ref().and_then(|entry| entry.etag.as_ref()) { request = request.header(reqwest::header::IF_NONE_MATCH, etag); }
        match request.send().await {
            Ok(response) => {
                let status = response.status();
                if is_github_api && matches!(status.as_u16(), 403 | 429) {
                    let header = |name| response.headers().get(name).and_then(|value| value.to_str().ok()).and_then(|value| value.parse::<u64>().ok());
                    let until = header("x-ratelimit-reset").unwrap_or(time + 60).max(time + header("retry-after").unwrap_or(60));
                    let _guard = BACKOFF_WRITE.lock().await;
                    let until = until.max(read_backoff(&backoff_path).await);
                    let _ = state::atomic_write(&backoff_path, &serde_json::to_vec(&until)?).await;
                }
                if status == reqwest::StatusCode::NOT_MODIFIED {
                    cached.clone().map(|mut entry| { entry.checked_at = time; entry }).ok_or_else(|| LauncherError::System("No cached response for HTTP 304".into()))
                } else if status.is_success() {
                    let etag = response.headers().get(reqwest::header::ETAG).and_then(|value| value.to_str().ok()).map(str::to_owned);
                    read_limited_text(response).await.map(|body| Entry { body, etag, checked_at: time })
                } else { Err(LauncherError::System(format!("Update service returned HTTP {}", status.as_u16()))) }
            }
            Err(error) => Err(error.into()),
        }
    };
    match response {
        Ok(entry) => {
            // Do not let an HTML error replace usable cached release data.
            if !valid(&entry.body) {
                STALE.store(true, Ordering::Relaxed);
                if let Some(previous) = cached.or(fallback) {
                    *session_result = Some(Ok(previous.clone()));
                    return Ok(previous.body);
                }
                return Err(LauncherError::Validation("Invalid update service response".into()));
            }
            // A read-only cache directory must not discard a successful network response.
            let _ = state::atomic_write(&path, &serde_json::to_vec(&entry)?).await;
            *session_result = Some(Ok(entry.clone()));
            Ok(entry.body)
        }
        Err(error) => { if !error.to_string().contains("HTTP 404") { STALE.store(true, Ordering::Relaxed); } match cached.or(fallback) {
            Some(entry) => { STALE.store(true, Ordering::Relaxed); *session_result = Some(Ok(entry.clone())); Ok(entry.body) }
            None => { *session_result = Some(Err(error.to_string())); Err(error) },
        } }
    }
}

async fn read_backoff(path: &std::path::Path) -> u64 {
    tokio::fs::read(path).await.ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or(0)
}

pub(crate) async fn read_limited_text(mut response: reqwest::Response) -> Result<String, LauncherError> {
    const LIMIT: usize = 4 * 1024 * 1024;
    if response.content_length().is_some_and(|size| size > LIMIT as u64) {
        return Err(LauncherError::Validation("Update response is too large".into()));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if chunk.len() > LIMIT - bytes.len() {
            return Err(LauncherError::Validation("Update response is too large".into()));
        }
        bytes.extend_from_slice(&chunk);
    }
    String::from_utf8(bytes).map_err(|_| LauncherError::Validation("Update response is not UTF-8".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn persistent_cache_expires_and_clock_reversal_is_not_fresh() {
        let entry = Entry { body: "{}".into(), etag: None, checked_at: 1000 };
        assert!(fresh(&entry, 1000, 3600));
        assert!(fresh(&entry, 4599, 3600));
        assert!(!fresh(&entry, 4600, 3600));
        assert!(!fresh(&entry, 999, 3600));
    }

    #[test]
    fn a_slow_metadata_url_does_not_block_another_url() {
        use std::io::{Read, Write};
        use std::time::Duration;

        let slow = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let fast = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let slow_url = format!("http://{}/slow", slow.local_addr().unwrap());
        let fast_url = format!("http://{}/fast", fast.local_addr().unwrap());
        let (started, waiting_for_slow) = tokio::sync::oneshot::channel();
        let (unblock, blocked) = std::sync::mpsc::channel();
        let reply = |stream: &mut std::net::TcpStream| {
            stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut request = Vec::new();
            let mut buffer = [0; 1024];
            while !request.windows(4).any(|bytes| bytes == b"\r\n\r\n") {
                let count = stream.read(&mut buffer).unwrap();
                assert!(count > 0);
                request.extend_from_slice(&buffer[..count]);
            }
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n[]").unwrap();
        };

        let slow_server = std::thread::spawn(move || {
            let (mut stream, _) = slow.accept().unwrap();
            started.send(()).unwrap();
            let _ = blocked.recv_timeout(Duration::from_secs(4));
            reply(&mut stream);
        });
        let fast_server = std::thread::spawn(move || {
            let (mut stream, _) = fast.accept().unwrap();
            reply(&mut stream);
        });

        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
            let root = std::env::temp_dir().join(format!("nl-http-test-{}-{nonce}", std::process::id()));
            let client = reqwest::Client::builder().no_proxy().build().unwrap();
            let slow_request = tokio::spawn({
                let client = client.clone();
                let root = root.clone();
                async move { get_text_at(&client, &slow_url, 0, root).await }
            });
            tokio::time::timeout(Duration::from_secs(4), waiting_for_slow).await.unwrap().unwrap();
            let fast_result = tokio::time::timeout(Duration::from_secs(2), get_text_at(&client, &fast_url, 0, root.clone())).await;
            unblock.send(()).unwrap();
            assert_eq!(fast_result.expect("slow URL held the shared cache lock").unwrap(), "[]");
            assert_eq!(slow_request.await.unwrap().unwrap(), "[]");

            let resolved = root.canonicalize().unwrap();
            assert_eq!(resolved.parent(), Some(std::env::temp_dir().canonicalize().unwrap().as_path()));
            assert!(resolved.file_name().unwrap().to_string_lossy().starts_with(&format!("nl-http-test-{}-", std::process::id())));
            tokio::fs::remove_dir_all(resolved).await.unwrap();
        });
        slow_server.join().unwrap();
        fast_server.join().unwrap();
    }
    #[test]
    fn conditional_requests_and_http_failures_preserve_disk_cache_and_deduplicate() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/releases", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for (index, reply) in [
                "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nETag: \"v1\"\r\nConnection: close\r\n\r\n[]",
                "HTTP/1.1 304 Not Modified\r\nConnection: close\r\n\r\n",
                "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            ].into_iter().enumerate() {
                let (mut stream, _) = listener.accept().unwrap();
                stream.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
                let mut request = Vec::new(); let mut buffer = [0u8; 1024];
                while !request.windows(4).any(|bytes| bytes == b"\r\n\r\n") {
                    let count = stream.read(&mut buffer).unwrap(); assert!(count > 0); request.extend_from_slice(&buffer[..count]);
                }
                if index > 0 { assert!(String::from_utf8_lossy(&request).to_lowercase().contains("if-none-match: \"v1\"")); }
                stream.write_all(reply.as_bytes()).unwrap();
            }
        });
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
            let root = std::env::temp_dir().join(format!("nl-http-test-{}-{nonce}", std::process::id()));
            let client = reqwest::Client::builder().no_proxy().build().unwrap();
            assert_eq!(get_text_at(&client, &url, 3600, root.clone()).await.unwrap(), "[]");
            // Session reuse does not hit the server, even with a zero TTL.
            assert_eq!(get_text_at(&client, &url, 0, root.clone()).await.unwrap(), "[]");
            for _ in 0..2 {
                SESSION.lock().await.as_mut().unwrap().remove(&url);
                assert_eq!(get_text_at(&client, &url, 0, root.clone()).await.unwrap(), "[]");
            }
            let path = root.join(format!("{:x}.json", Sha256::digest(url.as_bytes())));
            let entry: Entry = serde_json::from_slice(&tokio::fs::read(path).await.unwrap()).unwrap(); assert_eq!(entry.body, "[]");
            SESSION.lock().await.as_mut().unwrap().remove(&url);
            let resolved = root.canonicalize().unwrap();
            assert_eq!(resolved.parent(), Some(std::env::temp_dir().canonicalize().unwrap().as_path()));
            assert!(resolved.file_name().unwrap().to_string_lossy().starts_with(&format!("nl-http-test-{}-", std::process::id())));
            tokio::fs::remove_dir_all(resolved).await.unwrap();
        });
        server.join().unwrap();
    }

    #[test]
    fn channel_snapshot_cannot_pin_live_releases_and_wrong_schema_preserves_cache() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/releases", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for reply in [
                "HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\n[\"v1.4.1\"]",
                "HTTP/1.1 200 OK\r\nContent-Length: 14\r\nConnection: close\r\n\r\n[\"bad schema\"]",
                "HTTP/1.1 503 Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                stream.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
                let mut request = Vec::new(); let mut buffer = [0; 1024];
                while !request.windows(4).any(|bytes| bytes == b"\r\n\r\n") {
                    let count = stream.read(&mut buffer).unwrap(); assert!(count > 0);
                    request.extend_from_slice(&buffer[..count]);
                }
                stream.write_all(reply.as_bytes()).unwrap();
            }
        });
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
            let root = std::env::temp_dir().join(format!("nl-http-test-{}-{nonce}", std::process::id()));
            let client = reqwest::Client::builder().no_proxy().build().unwrap();
            let valid = |body: &str| serde_json::from_str::<Vec<String>>(body)
                .is_ok_and(|versions| versions.iter().all(|version| version.starts_with('v')));
            seed_fallback_at(&url, "[\"v1.3.9\"]".into(), &root).await.unwrap();
            assert_eq!(get_validated_text_at(&client, &url, 0, root.clone(), valid).await.unwrap(), "[\"v1.4.1\"]");
            seed_fallback_at(&url, "[\"v1.3.9\"]".into(), &root).await.unwrap();
            assert_eq!(get_validated_text_at(&client, &url, 0, root.clone(), valid).await.unwrap(), "[\"v1.4.1\"]");
            SESSION.lock().await.as_mut().unwrap().remove(&url);
            assert_eq!(get_validated_text_at(&client, &url, 0, root.clone(), valid).await.unwrap(), "[\"v1.4.1\"]");
            let fallback_url = format!("{url}/offline");
            seed_fallback_at(&fallback_url, "[\"v1.3.9\"]".into(), &root).await.unwrap();
            assert_eq!(get_validated_text_at(&client, &fallback_url, 0, root.clone(), valid).await.unwrap(), "[\"v1.3.9\"]");
            let disk: Entry = serde_json::from_slice(&tokio::fs::read(root.join(format!("{:x}.json", Sha256::digest(url.as_bytes())))).await.unwrap()).unwrap();
            assert_eq!(disk.body, "[\"v1.4.1\"]");
            assert!(used_stale_data());
            let resolved = root.canonicalize().unwrap();
            assert_eq!(resolved.parent(), Some(std::env::temp_dir().canonicalize().unwrap().as_path()));
            assert!(resolved.file_name().unwrap().to_string_lossy().starts_with(&format!("nl-http-test-{}-", std::process::id())));
            tokio::fs::remove_dir_all(resolved).await.unwrap();
        });
        server.join().unwrap();
    }
}

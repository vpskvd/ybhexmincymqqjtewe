//! In-process host API. No command-line parsing, environment mutation or EXE.
use super::*;
use tokio::task::JoinHandle;

pub struct LauncherConfig {
    pub cloud_dir: PathBuf,
    pub boot_config: Option<i32>,
    pub http_addr: SocketAddr,
    pub ws_addr: SocketAddr,
}

impl LauncherConfig {
    pub fn new(cloud_dir: PathBuf, boot_config: Option<i32>) -> Self {
        Self {
            cloud_dir, boot_config,
            http_addr: ([127, 0, 0, 1], config::HTTP_PORT).into(),
            ws_addr: ([127, 0, 0, 1], config::WS_PORT).into(),
        }
    }
}

pub struct LauncherServer {
    shutdown: watch::Sender<bool>,
    task: Option<JoinHandle<anyhow::Result<()>>>,
    state: AppState,
    pub http_addr: SocketAddr,
    pub ws_addr: SocketAddr,
}

impl LauncherServer {
    /// True only after the WebSocket session received its auth/module/key data
    /// and was registered for live replies, not merely after a TCP connection.
    pub async fn client_ready(&self) -> bool {
        !self.state.live_replies.read().await.is_empty()
    }

    pub fn is_finished(&self) -> bool {
        self.task.as_ref().is_none_or(JoinHandle::is_finished)
    }

    pub async fn stop(mut self) -> anyhow::Result<()> {
        let _ = self.shutdown.send(true);
        if let Some(task) = self.task.take() {
            task.await.context("embedded server supervisor failed")??;
        }
        Ok(())
    }
}

impl Drop for LauncherServer {
    fn drop(&mut self) {
        let _ = self.shutdown.send(true);
    }
}

pub async fn start(config: LauncherConfig) -> anyhow::Result<LauncherServer> {
    anyhow::ensure!(config.cloud_dir.is_absolute(), "cloud directory must be absolute");
    anyhow::ensure!(config.http_addr.ip().is_loopback() && config.ws_addr.ip().is_loopback(),
        "launcher server accepts loopback endpoints only");
    // Both binds complete before the caller is allowed to inject the client.
    let http_listener = TcpListener::bind(config.http_addr).await
        .with_context(|| format!("cannot bind embedded HTTP server {}", config.http_addr))?;
    let ws_listener = TcpListener::bind(config.ws_addr).await
        .with_context(|| format!("cannot bind embedded WSS server {}", config.ws_addr))?;
    let http_addr = http_listener.local_addr()?;
    let ws_addr = ws_listener.local_addr()?;
    let _ = rustls::crypto::ring::default_provider().install_default();
    init_embedded_tracing(&config.cloud_dir.to_string_lossy());

    let base_module = parse_embedded_base_module()?;
    let storage = Storage::load_or_init(config.cloud_dir.clone(), data::DEFAULT_AVATAR_PNG).await?;
    storage.scan_new_content().await?;
    if let Some(id) = config.boot_config {
        anyhow::ensure!(storage.log_entries().await.iter().any(|entry|
            entry.entry_id == id && entry.entry_type == "Config" && entry.deleted_at.is_none()),
            "selected config #{id} does not exist");
        storage.set_last_loaded_config(Some(id)).await?;
    }
    let mut translations = IndexMap::new();
    let seed: Vec<nl_parser::module::Language> =
        serde_json::from_value(base_module.languages_json.clone())?;
    if let Some(en) = seed.iter().find(|language| language.code == "en") {
        if let Some(value) = &en.translations { translations.insert("en".into(), value.clone()); }
    }
    for entry in storage.log_entries().await {
        if entry.entry_type == "Language" && entry.deleted_at.is_none() {
            if let Some(text) = storage.read_entry_content(entry.entry_id).await? {
                match serde_json::from_str::<serde_json::Value>(&text) {
                    Ok(value) => {
                        if let Ok(canonical) = nl_parser::module::translations_json_string(&value) {
                            if canonical != text { storage.write_entry_content(entry.entry_id, &canonical).await?; }
                        }
                        translations.entry(entry.name).or_insert(value);
                    }
                    Err(error) => tracing::warn!("invalid language '{}': {error}", entry.name),
                }
            }
        }
    }
    let cert_dir = config.cloud_dir.join("server-certs");
    tokio::fs::create_dir_all(&cert_dir).await?;
    let cert = cert_dir.join("cert.pem").to_string_lossy().into_owned();
    let key = cert_dir.join("key.pem").to_string_lossy().into_owned();
    tls::ensure_self_signed_certs(&cert, &key)?;
    let tls = tls::load_rustls_config(&cert, &key).await?;
    let (shutdown, _) = watch::channel(false);
    let state = AppState {
        storage, base_module, raw_module: None,
        live_replies: Arc::new(RwLock::new(HashMap::new())),
        shutdown_tx: shutdown.clone(),
        shutdown_on_disconnect: false,
        language_translations: Arc::new(RwLock::new(translations)),
        has_connections: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        last_internal_write_ms: Arc::new(std::sync::atomic::AtomicU64::new(0)),
    };
    let ws_handle = axum_server::Handle::new();
    let ws_service = axum_server::from_tcp_rustls(ws_listener.into_std()?, tls)
        .handle(ws_handle.clone())
        .serve(ws::router(state.clone()).into_make_service_with_connect_info::<SocketAddr>());
    let mut http_shutdown = shutdown.subscribe();
    let http_service = axum::serve(http_listener,
        http::router(state.clone()).into_make_service_with_connect_info::<SocketAddr>())
        .with_graceful_shutdown(async move { wait_for_embedded_shutdown(&mut http_shutdown).await; });
    let mut http_task = tokio::spawn(http_service.into_future());
    let mut ws_task = tokio::spawn(ws_service);
    let readiness = state.clone();
    let mut watcher = tokio::spawn(watch_content_dirs(state, shutdown.subscribe()));
    let supervisor_shutdown = shutdown.clone();
    let mut receiver = shutdown.subscribe();
    let task = tokio::spawn(async move {
        let mut http_done = false;
        let mut ws_done = false;
        let result = tokio::select! {
            result = &mut http_task => {
                http_done = true;
                result.context("HTTP task failed").and_then(|result| result.context("HTTP server failed"))
            }
            result = &mut ws_task => {
                ws_done = true;
                result.context("WSS task failed").and_then(|result| result.context("WSS server failed"))
            }
            _ = wait_for_embedded_shutdown(&mut receiver) => Ok(()),
        };
        let _ = supervisor_shutdown.send(true);
        ws_handle.graceful_shutdown(Some(std::time::Duration::from_secs(2)));
        if !http_done { finish_task(&mut http_task).await; }
        if !ws_done { finish_task(&mut ws_task).await; }
        finish_task(&mut watcher).await;
        result
    });
    Ok(LauncherServer { shutdown, task: Some(task), state: readiness, http_addr, ws_addr })
}

async fn finish_task<T>(task: &mut JoinHandle<T>) {
    if tokio::time::timeout(std::time::Duration::from_secs(3), &mut *task).await.is_err() {
        task.abort();
        let _ = task.await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn server_serves_http_stops_and_rebinds() {
        let root = std::env::temp_dir().join(format!("nl-host-test-{}", Uuid::new_v4()));
        let mut config = LauncherConfig::new(root.clone(), None);
        config.http_addr.set_port(0);
        config.ws_addr.set_port(0);
        let server = start(config).await.unwrap();
        let http_addr = server.http_addr;
        let ws_addr = server.ws_addr;
        let mut stream = tokio::net::TcpStream::connect(http_addr).await.unwrap();
        stream.write_all(b"GET /api/settings HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").await.unwrap();
        let mut response = Vec::new();
        stream.read_to_end(&mut response).await.unwrap();
        assert!(response.starts_with(b"HTTP/1.1 200"));
        assert!(String::from_utf8_lossy(&response).contains("FEMBOYLOSE"));
        // The build script must embed the actual libraries, not an empty path.
        assert!(crate::http::get_embedded_lua("base64").is_some());
        // Trust only this fixture's generated certificate, then exercise a real
        // TLS + WebSocket upgrade. No certificate bypass is used.
        use base64::Engine;
        let pem = tokio::fs::read_to_string(root.join("server-certs/cert.pem")).await.unwrap();
        let encoded: String = pem.lines().filter(|line| !line.starts_with("---")).collect();
        let certificate = rustls::pki_types::CertificateDer::from(
            base64::engine::general_purpose::STANDARD.decode(encoded).unwrap());
        let mut roots = rustls::RootCertStore::empty();
        roots.add(certificate).unwrap();
        let config = rustls::ClientConfig::builder().with_root_certificates(roots).with_no_client_auth();
        let connector = tokio_rustls::TlsConnector::from(Arc::new(config));
        let tcp = tokio::net::TcpStream::connect(ws_addr).await.unwrap();
        let mut tls = connector.connect(rustls::pki_types::ServerName::try_from("localhost").unwrap(), tcp).await.unwrap();
        tls.write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n").await.unwrap();
        let mut header = Vec::new();
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            while !header.ends_with(b"\r\n\r\n") { header.push(tls.read_u8().await.unwrap()); }
        }).await.unwrap();
        assert!(header.starts_with(b"HTTP/1.1 101"));
        assert!(!server.client_ready().await);
        // A synthetic session token, masked as required for client WS frames.
        let token = b"fixture-session";
        let mask = [1u8, 2, 3, 4];
        let mut frame = vec![0x81, 0x80 | token.len() as u8];
        frame.extend_from_slice(&mask);
        frame.extend(token.iter().enumerate().map(|(i, byte)| byte ^ mask[i % 4]));
        tls.write_all(&frame).await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            let mut buffer = [0u8; 8192];
            while !server.client_ready().await {
                if let Ok(result) = tokio::time::timeout(std::time::Duration::from_millis(100), tls.read(&mut buffer)).await {
                    assert!(result.unwrap() > 0);
                }
            }
        }).await.unwrap();
        assert!(server.client_ready().await);
        drop(tls);
        server.stop().await.unwrap();
        let mut config = LauncherConfig::new(root.clone(), None);
        config.http_addr = http_addr;
        config.ws_addr = ws_addr;
        start(config).await.unwrap().stop().await.unwrap();
        tokio::fs::remove_dir_all(root).await.unwrap();
    }

    #[tokio::test]
    async fn occupied_wss_port_does_not_leave_http_bound() {
        let root = std::env::temp_dir().join(format!("nl-bind-test-{}", Uuid::new_v4()));
        let blocked = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let free = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let http_addr = free.local_addr().unwrap();
        drop(free);
        let mut config = LauncherConfig::new(root, None);
        config.http_addr = http_addr;
        config.ws_addr = blocked.local_addr().unwrap();
        assert!(start(config).await.is_err());
        assert!(TcpListener::bind(http_addr).await.is_ok());
    }
}

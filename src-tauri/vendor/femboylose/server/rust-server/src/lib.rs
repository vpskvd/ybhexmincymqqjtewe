pub mod launcher;
pub mod client_msg;
pub mod config;
pub mod data;
pub mod http;
pub mod models;
pub mod module_builder;
pub mod response;
pub mod storage;
pub mod tls;
pub mod utils;
pub mod ws;

use anyhow::Context;
use axum::serve::ListenerExt;
use indexmap::IndexMap;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::sync::{RwLock, mpsc, watch};
use uuid::Uuid;

use notify::{Event, EventKind, RecursiveMode, Watcher};

use crate::models::BaseModuleData;
use crate::storage::Storage;

#[derive(Clone)]
pub struct AppState {
    pub storage: Storage,
    pub base_module: BaseModuleData,
    pub raw_module: Option<Vec<u8>>,
    pub live_replies: Arc<RwLock<HashMap<String, HashMap<Uuid, mpsc::UnboundedSender<Vec<u8>>>>>>,
    pub shutdown_tx: watch::Sender<bool>,
    pub shutdown_on_disconnect: bool,
    pub language_translations: Arc<RwLock<IndexMap<String, serde_json::Value>>>,
    pub has_connections: Arc<std::sync::atomic::AtomicBool>,
    pub last_internal_write_ms: Arc<std::sync::atomic::AtomicU64>,
}

impl AppState {
    pub fn mark_internal_write(&self) {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        self.last_internal_write_ms
            .store(now_ms, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn is_recent_internal_write(&self, window_ms: u64) -> bool {
        let last = self
            .last_internal_write_ms
            .load(std::sync::atomic::Ordering::Relaxed);
        if last == 0 {
            return false;
        }
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        now_ms.saturating_sub(last) < window_ms
    }
}

/// Shared server body — used by both the standalone binary and the
/// embedded (in-DLL) runtime. Returns when the server shuts down.
pub async fn run() {
    rustls::crypto::ring::default_provider()
        .install_default()
        .expect("failed to install rustls crypto provider");

    let base_module = parse_embedded_base_module().expect("failed to parse embedded base module");
    let cloud_path = nl_cloud_path().expect("failed to resolve nl_cloud directory path");
    let storage = Storage::load_or_init(cloud_path, data::DEFAULT_AVATAR_PNG)
        .await
        .expect("failed to initialize storage");

    let added = storage
        .scan_new_content()
        .await
        .expect("failed to scan for new content");
    if !added.is_empty() {
        tracing::info!("found {} new file(s)", added.len());
    }

    handle_boot_config_arg(&storage).await;

    let raw_module = load_raw_module_arg().expect("failed to load raw module override");
    let (shutdown_tx, _shutdown_rx) = watch::channel(false);

    // Populate translations: English from seed module, plus user languages from disk.
    let mut language_translations: IndexMap<String, serde_json::Value> = IndexMap::new();
    let seed_languages: Vec<nl_parser::module::Language> =
        serde_json::from_value(base_module.languages_json.clone()).unwrap_or_default();

    if let Some(en) = seed_languages.iter().find(|l| l.code == "en") {
        if let Some(ref translations) = en.translations {
            language_translations.insert("en".to_string(), translations.clone());
        }
    }

    for entry in storage.log_entries().await {
        if entry.entry_type == "Language" && entry.deleted_at.is_none() {
            if let Ok(Some(content)) = storage.read_entry_content(entry.entry_id).await {
                match serde_json::from_str::<serde_json::Value>(&content) {
                    Ok(value) => {
                        if let Ok(canonical) = nl_parser::module::translations_json_string(&value) {
                            if canonical != content {
                                if let Err(e) = storage
                                    .write_entry_content(entry.entry_id, &canonical)
                                    .await
                                {
                                    tracing::warn!(
                                        "failed to normalize language '{}': {e}",
                                        entry.name
                                    );
                                } else {
                                    tracing::info!("normalized language file '{}'", entry.name);
                                }
                            }
                        }
                        if !language_translations.contains_key(&entry.name) {
                            language_translations.insert(entry.name, value);
                        }
                    }
                    Err(e) => {
                        tracing::warn!("invalid language JSON '{}': {e}", entry.name);
                    }
                }
            }
        }
    }

    let state = AppState {
        storage,
        base_module,
        raw_module,
        live_replies: Arc::new(RwLock::new(HashMap::new())),
        shutdown_tx,
        shutdown_on_disconnect: true,
        language_translations: Arc::new(RwLock::new(language_translations)),
        has_connections: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        last_internal_write_ms: Arc::new(std::sync::atomic::AtomicU64::new(0)),
    };

    // expose the shutdown channel to the FFI stop function
    let _ = SHUTDOWN_TX.set(state.shutdown_tx.clone());

    let shutdown_watch = state.shutdown_tx.subscribe();
    tokio::spawn(watch_content_dirs(state.clone(), shutdown_watch));

    boot_servers(state).await;
}

async fn boot_servers(state: AppState) {
    let http_addr = SocketAddr::from(([127, 0, 0, 1], config::HTTP_PORT));
    let ws_addr = SocketAddr::from(([127, 0, 0, 1], config::WS_PORT));

    let ws_tls = std::env::var("WS_TLS").unwrap_or_else(|_| "true".to_string());
    let ws_tls_enabled = ws_tls != "false";

    let cert_path = std::env::var("TLS_CERT").unwrap_or_else(|_| config::TLS_CERT_PATH.to_string());
    let key_path = std::env::var("TLS_KEY").unwrap_or_else(|_| config::TLS_KEY_PATH.to_string());

    let http_listener = TcpListener::bind(http_addr)
        .await
        .expect("failed to bind HTTP port");

    tracing::info!("http on {http_addr}");

    let http_server = axum::serve(
        http_listener,
        http::router(state.clone()).into_make_service_with_connect_info::<SocketAddr>(),
    );

    let mut shutdown_rx = state.shutdown_tx.subscribe();

    // Idle timeout: kill the server if no client connects within this window.
    // NL_IDLE_TIMEOUT_SECS=0 disables it entirely (embedded default: 10 min).
    let idle_secs: u64 = std::env::var("NL_IDLE_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(40);
    let has_conn = state.has_connections.clone();
    let idle_timeout = async move {
        if idle_secs == 0 {
            std::future::pending::<()>().await;
        } else {
            tokio::time::sleep(std::time::Duration::from_secs(idle_secs)).await;
            if !has_conn.load(std::sync::atomic::Ordering::Relaxed) {
                tracing::info!("no connections received within {idle_secs} seconds, shutting down");
            } else {
                std::future::pending::<()>().await;
            }
        }
    };

    if ws_tls_enabled {
        tls::ensure_self_signed_certs(&cert_path, &key_path)
            .expect("failed to ensure TLS certificates");

        let rustls_config = tls::load_rustls_config(&cert_path, &key_path)
            .await
            .expect("failed to load TLS config");

        tracing::info!("ws on {ws_addr}");

        let ws_server = axum_server::bind_rustls(ws_addr, rustls_config)
            .serve(ws::router(state.clone()).into_make_service_with_connect_info::<SocketAddr>());

        tokio::select! {
            r = http_server => {
                if let Err(e) = r { tracing::error!("HTTP server error: {e}"); }
            }
            r = ws_server => {
                if let Err(e) = r { tracing::error!("WSS server error: {e}"); }
            }
            _ = wait_for_embedded_shutdown(&mut shutdown_rx) => {}
            _ = idle_timeout => {}
            _ = tokio::signal::ctrl_c() => {
                tracing::info!("shutting down");
            }
        }
    } else {
        let ws_listener = TcpListener::bind(ws_addr)
            .await
            .expect("failed to bind WS port");

        tracing::info!("ws on {ws_addr}");

        let ws_server = axum::serve(
            ws_listener,
            ws::router(state.clone()).into_make_service_with_connect_info::<SocketAddr>(),
        );

        tokio::select! {
            r = http_server => {
                if let Err(e) = r { tracing::error!("HTTP server error: {e}"); }
            }
            r = ws_server => {
                if let Err(e) = r { tracing::error!("WS server error: {e}"); }
            }
            _ = wait_for_embedded_shutdown(&mut shutdown_rx) => {}
            _ = idle_timeout => {}
            _ = tokio::signal::ctrl_c() => {
                tracing::info!("shutting down");
            }
        }
    }
}

fn nl_cloud_path() -> anyhow::Result<PathBuf> {
    if let Ok(path) = std::env::var("NL_CLOUD_PATH") {
        let path = PathBuf::from(path);
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("failed to create {}", parent.display()))?;
        }
        return Ok(path);
    }

    let exe = std::env::current_exe().context("failed to get current exe path")?;
    let dir = exe.parent().unwrap_or_else(|| Path::new("."));
    Ok(dir.join("nl_cloud"))
}

async fn wait_for_embedded_shutdown(rx: &mut watch::Receiver<bool>) {
    while rx.changed().await.is_ok() {
        if *rx.borrow() {
            break;
        }
    }
}

fn arg_value(args: &[String], flag: &str) -> anyhow::Result<Option<String>> {
    let Some(index) = args.iter().position(|arg| arg == flag) else {
        return Ok(None);
    };

    args.get(index + 1)
        .cloned()
        .map(Some)
        .ok_or_else(|| anyhow::anyhow!("{flag} requires a path"))
}

fn read_file(path: impl AsRef<Path>, label: &str) -> anyhow::Result<Vec<u8>> {
    let path = path.as_ref();
    std::fs::read(path).with_context(|| format!("failed to read {label} {}", path.display()))
}

fn load_raw_module_arg() -> anyhow::Result<Option<Vec<u8>>> {
    let args: Vec<String> = std::env::args().collect();

    if let Some(path) = arg_value(&args, "--raw-module")? {
        let data = read_file(&path, "raw module")?;
        return Ok(Some(data));
    }

    if let Some(path) = arg_value(&args, "--raw-decrypted-module")? {
        let data = read_file(&path, "decrypted module")?;
        let encrypted =
            nl_parser::pipeline::save_module(&data).context("failed to compress+encrypt module")?;
        tracing::info!("encrypted module: {} bytes", encrypted.len());
        return Ok(Some(encrypted));
    }

    if let Some(path) = arg_value(&args, "--reencrypt-module")? {
        let data = read_file(&path, "module")?;
        let decompressed = nl_parser::pipeline::load_module(&data)
            .context("failed to decrypt+decompress module")?;
        let encrypted = nl_parser::pipeline::save_module(&decompressed)
            .context("failed to compress+encrypt module")?;
        tracing::info!("reencrypted module: {} bytes", encrypted.len());
        return Ok(Some(encrypted));
    }

    Ok(None)
}

async fn handle_boot_config_arg(storage: &Storage) {
    let args: Vec<String> = std::env::args().collect();
    let Ok(Some(entry_id_str)) = arg_value(&args, "--boot-config") else {
        return;
    };
    match entry_id_str.parse::<i32>() {
        Ok(entry_id) => {
            let log = storage.log_entries().await;
            if log
                .iter()
                .any(|e| e.entry_id == entry_id && e.entry_type == "Config")
            {
                storage
                    .set_last_loaded_config(Some(entry_id))
                    .await
                    .expect("failed to set boot config");
                tracing::info!("boot config: #{entry_id}");
            } else {
                tracing::warn!(
                    "--boot-config {} specified but no matching config entry found",
                    entry_id_str
                );
            }
        }
        Err(e) => {
            tracing::warn!(
                "--boot-config requires a numeric entry_id, got '{}'",
                entry_id_str
            );
            let _ = e;
        }
    }
}

async fn watch_content_dirs(state: AppState, mut shutdown_rx: watch::Receiver<bool>) {
    let (tx, mut rx) = mpsc::channel::<PathBuf>(64);
    let mut watcher = match notify::recommended_watcher(move |e: Result<Event, notify::Error>| {
        if let Ok(e) = e {
            if !matches!(e.kind, EventKind::Access(_)) {
                for path in e.paths {
                    if path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with('.') && n.ends_with(".tmp"))
                    {
                        continue;
                    }
                    let _ = tx.try_send(path);
                }
            }
        }
    }) {
        Ok(w) => w,
        Err(e) => {
            tracing::error!("watch: failed to create watcher: {e}");
            return;
        }
    };

    let root = state.storage.root_dir().to_path_buf();
    for sub in ["configs", "scripts", "styles", "languages", ".trash"] {
        let dir = root.join(sub);
        if dir.exists() {
            let _ = watcher.watch(&dir, RecursiveMode::NonRecursive);
        }
    }

    tracing::info!("watching {}", root.display());

    let mut debounce = tokio::time::interval(std::time::Duration::from_millis(500));
    let mut pending = false;
    let mut changed_paths: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();

    loop {
        tokio::select! {
            path = rx.recv() => {
                match path {
                    Some(p) => {
                        changed_paths.insert(p);
                        pending = true;
                        debounce.reset();
                    }
                    None => {
                        tracing::warn!("watch: filesystem watcher channel closed");
                        break;
                    }
                }
            }
            _ = debounce.tick(), if pending => {
                pending = false;
                let paths = std::mem::take(&mut changed_paths);

                if state.is_recent_internal_write(800) {
                    continue;
                }

                let username = state.storage.username().await;

                let new_entries = match state.storage.scan_new_content().await {
                    Ok(e) => e,
                    Err(e) => { tracing::error!("watch: scan: {e}"); Vec::new() }
                };
                for entry in &new_entries {
                    let content = state.storage.read_entry_content(entry.entry_id).await.ok().flatten();
                    if entry.entry_type == "Language" {
                        if let Some(ref c) = content {
                            if let Ok(value) = serde_json::from_str::<serde_json::Value>(c) {
                                state.language_translations.write().await.insert(entry.name.clone(), value);
                            }
                        }
                    }
                    send_live_insert(&state, entry, &username, content.as_deref()).await;
                }

                let new_trash = match state.storage.scan_new_trash().await {
                    Ok(e) => e,
                    Err(e) => { tracing::error!("watch: trash scan: {e}"); Vec::new() }
                };
                for entry in &new_trash {
                    send_live_insert(&state, entry, &username, None).await;
                }

                for path in &paths {
                    if let Some((entry_id, entry_type, name, _ext)) = parse_watched_file(path) {
                        let log = state.storage.log_entries().await;
                        if let Some(entry) = log.iter().find(|e| {
                            e.entry_id == entry_id
                                && Storage::matches_sanitized_name(&e.name, &name)
                        }) {
                            if entry.deleted_at.is_none() {
                                if let Ok(Some(content)) = state.storage.read_entry_content(entry_id).await {
                                    if entry.entry_type == "Language" {
                                        if let Ok(value) = serde_json::from_str::<serde_json::Value>(&content) {
                                            state.language_translations.write().await.insert(entry.name.clone(), value);
                                        }
                                        continue;
                                    }
                                    if let Ok(reply) = crate::response::build_live_update_reply(
                                        entry_id as u32, entry_type, &content,
                                    ) {
                                        let live = state.live_replies.read().await;
                                        for conns in live.values() {
                                            for sender in conns.values() {
                                                let _ = sender.send(reply.clone());
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                match state.storage.sync_removed().await {
                    Ok(removed) => {
                        for entry in &removed {
                            let entry_type_id = crate::response::entry_type_id_from_name(&entry.entry_type);
                            if let Ok(reply) = crate::response::build_live_delete_reply(
                                entry.entry_id as u32, entry_type_id,
                            ) {
                                let live = state.live_replies.read().await;
                                for conns in live.values() {
                                    for sender in conns.values() {
                                        let _ = sender.send(reply.clone());
                                    }
                                }
                            }
                        }
                    }
                    Err(e) => tracing::error!("watch: sync_removed: {e}"),
                }
            }
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() { break; }
            }
        }
    }
}

async fn send_live_insert(
    state: &AppState,
    entry: &storage::LogEntryData,
    author: &str,
    content: Option<&str>,
) {
    let reply = match crate::response::build_live_insert_reply(
        entry.entry_id as u32,
        entry.timestamp as u32,
        &entry.entry_type,
        &entry.name,
        author,
        content,
    ) {
        Ok(r) => r,
        Err(e) => {
            tracing::error!("watch: build reply: {e}");
            return;
        }
    };
    let live = state.live_replies.read().await;
    for conns in live.values() {
        for sender in conns.values() {
            let _ = sender.send(reply.clone());
        }
    }
}

/// Parse a watched file path into (entry_id, entry_type_id, name, extension).
fn parse_watched_file(path: &Path) -> Option<(i32, u32, String, String)> {
    let ext = path.extension()?.to_str()?;
    let fname = path.file_name()?.to_str()?;
    let stem = fname.strip_suffix(&format!(".{}", ext))?;
    let pos = stem.find('_')?;
    let id: i32 = stem[..pos].parse().ok()?;
    let name = stem[pos + 1..].to_string();
    let entry_type = match ext {
        "cfg" => 0u32,
        "lua" => 1,
        "style" => 2,
        "lang" => 3,
        _ => return None,
    };
    Some((id, entry_type, name, ext.to_string()))
}

fn parse_embedded_base_module() -> anyhow::Result<BaseModuleData> {
    use nl_parser::{module::Module, pipeline};

    let flat = pipeline::load_module(data::SEED_MODULE_BIN)
        .context("failed to decrypt+decompress seed module")?;
    let base = Module::base_from_flatbuffer(&flat)
        .context("failed to parse base module from flatbuffer")?;
    let skin_data_msgpack =
        Module::extract_raw_skin_data(&flat).context("failed to extract skin data")?;
    let languages_json =
        serde_json::to_value(&base.languages).context("failed to serialize languages")?;

    Ok(BaseModuleData {
        name: "default".to_string(),
        version: base.version as i32,
        author: base.author,
        checksum: base.checksum as i32,
        buffer_capacity: base.buffer_capacity as i32,
        enabled: base.enabled as i32,
        skin_data_msgpack,
        languages_json,
    })
}

// ---------------------------------------------------------------------------
// Embedded (in-DLL) runtime — in-memory pipe transport. NO sockets, NO TCP,
// NO loopback: the game never performs any network operation for the cloud.
// The loader hooks nl.bin's wsock32 boundary and shuttles bytes through the
// pipe FFI below; on the Rust side, axum serves the exact same routers over
// in-memory streams (TLS included, since the pipe is the "wire").
// ---------------------------------------------------------------------------

use std::collections::VecDeque;
use std::ffi::CStr;
use std::os::raw::c_char;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering as AtomicOrdering};
use std::sync::{Mutex as StdMutex, Mutex};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::mpsc as tokio_mpsc;

static SHUTDOWN_TX: OnceLock<watch::Sender<bool>> = OnceLock::new();
static WS_LISTENER_TX: OnceLock<tokio_mpsc::UnboundedSender<PipeEnd>> = OnceLock::new();

// --------------------------------------------------------------------------
// Pipe plumbing
// --------------------------------------------------------------------------

/// One in-memory connection. `in_rx` carries client→server bytes (consumed by
/// the async stream), `out_q` carries server→client bytes (drained by the
/// loader's recv shim on the game side).
struct PipeEnd {
    in_rx: tokio_mpsc::UnboundedReceiver<Vec<u8>>,
    in_tx_clone: tokio_mpsc::UnboundedSender<Vec<u8>>,
    out_q: Arc<StdMutex<VecDeque<u8>>>,
    closed: Arc<std::sync::atomic::AtomicBool>,
}

struct PipeGameSide {
    in_tx: tokio_mpsc::UnboundedSender<Vec<u8>>,
    out_q: Arc<StdMutex<VecDeque<u8>>>,
    closed: Arc<std::sync::atomic::AtomicBool>,
}

static PIPES: OnceLock<StdMutex<HashMap<u32, PipeGameSide>>> = OnceLock::new();
static NEXT_PIPE: AtomicU32 = AtomicU32::new(1);

fn pipes() -> &'static StdMutex<HashMap<u32, PipeGameSide>> {
    PIPES.get_or_init(|| StdMutex::new(HashMap::new()))
}

fn make_pipe() -> (u32, PipeEnd) {
    let (in_tx, in_rx) = tokio_mpsc::unbounded_channel::<Vec<u8>>();
    let out_q = Arc::new(StdMutex::new(VecDeque::new()));
    let closed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let id = NEXT_PIPE.fetch_add(1, AtomicOrdering::Relaxed);
    let game = PipeGameSide {
        in_tx: in_tx.clone(),
        out_q: out_q.clone(),
        closed: closed.clone(),
    };
    pipes().lock().unwrap().insert(id, game);
    let end = PipeEnd {
        in_rx,
        in_tx_clone: in_tx,
        out_q,
        closed,
    };
    (id, end)
}

/// AsyncRead/AsyncWrite adapter over the in-memory pipe — this is what hyper
/// treats as the "socket".
struct PipeStream {
    in_rx: tokio_mpsc::UnboundedReceiver<Vec<u8>>,
    cur: std::io::Cursor<Vec<u8>>,
    out_q: Arc<StdMutex<VecDeque<u8>>>,
    closed: Arc<std::sync::atomic::AtomicBool>,
}

impl PipeStream {
    fn from_end(end: PipeEnd) -> Self {
        PipeStream {
            in_rx: end.in_rx,
            cur: std::io::Cursor::new(Vec::new()),
            out_q: end.out_q,
            closed: end.closed,
        }
    }
}

impl AsyncRead for PipeStream {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        loop {
            if self.cur.position() < self.cur.get_ref().len() as u64 {
                let n = std::io::Read::read(&mut self.cur, buf.initialize_unfilled())?;
                buf.advance(n);
                return std::task::Poll::Ready(Ok(()));
            }
            match self.in_rx.poll_recv(cx) {
                std::task::Poll::Ready(Some(bytes)) => {
                    self.cur = std::io::Cursor::new(bytes);
                }
                std::task::Poll::Ready(None) => {
                    return std::task::Poll::Ready(Ok(())); // EOF
                }
                std::task::Poll::Pending => return std::task::Poll::Pending,
            }
        }
    }
}

impl AsyncWrite for PipeStream {
    fn poll_write(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        self.out_q.lock().unwrap().extend(buf.iter().copied());
        std::task::Poll::Ready(Ok(buf.len()))
    }

    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }

    fn poll_shutdown(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        self.closed.store(true, std::sync::atomic::Ordering::Relaxed);
        std::task::Poll::Ready(Ok(()))
    }
}

// --------------------------------------------------------------------------
// Listener feeding axum::serve with TLS-wrapped pipe streams
// --------------------------------------------------------------------------

struct PipeListener {
    rx: tokio_mpsc::UnboundedReceiver<PipeEnd>,
    acceptor: tokio_rustls::TlsAcceptor,
}

impl axum::serve::Listener for PipeListener {
    type Io = tokio_rustls::server::TlsStream<PipeStream>;
    type Addr = SocketAddr;

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        // Pipes have no OS endpoint. Use the same synthetic loopback identity
        // supplied for accepted connections.
        Ok(SocketAddr::from(([127, 0, 0, 1], 0)))
    }

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            if let Some(end) = self.rx.recv().await {
                let stream = PipeStream::from_end(end);
                match self.acceptor.accept(stream).await {
                    Ok(tls) => {
                        return (tls, SocketAddr::from(([127, 0, 0, 1], 0)));
                    }
                    Err(e) => {
                        tracing::warn!("pipe TLS accept failed: {e}");
                    }
                }
            } else {
                // channel closed; park forever
                std::future::pending::<()>().await;
            }
        }
    }
}

fn build_tls_acceptor() -> anyhow::Result<tokio_rustls::TlsAcceptor> {
    use rcgen::generate_simple_self_signed;
    let subject_alt_names = vec!["localhost".to_string(), "127.0.0.1".to_string()];
    let rcgen::CertifiedKey { cert, key_pair } = generate_simple_self_signed(subject_alt_names)?;
    let certs = vec![rustls::pki_types::CertificateDer::from(cert.der().to_vec())];
    let key = rustls::pki_types::PrivateKeyDer::try_from(key_pair.serialize_der())
        .map_err(|e| anyhow::anyhow!("key der: {e}"))?;
    let mut cfg = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(certs, key)?;
    cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(tokio_rustls::TlsAcceptor::from(std::sync::Arc::new(cfg)))
}

/// Serve the websocket router purely over in-memory pipes.
async fn serve_pipes(state: AppState) {
    let acceptor = match build_tls_acceptor() {
        Ok(a) => a,
        Err(e) => {
            tracing::error!("embedded TLS setup failed: {e}");
            return;
        }
    };
    let (tx, rx) = tokio_mpsc::unbounded_channel::<PipeEnd>();
    let _ = WS_LISTENER_TX.set(tx);

    // Axum's TapIo adapter provides Connected<IncomingStream<...>> for a custom
    // listener's address type, preserving the websocket route's SocketAddr
    // ConnectInfo extractor without inventing a TCP connection.
    let listener = PipeListener { rx, acceptor }.tap_io(|_| {});
    let make_svc = ws::router(state.clone()).into_make_service_with_connect_info::<SocketAddr>();

    let mut shutdown_rx = state.shutdown_tx.subscribe();
    tokio::select! {
        r = axum::serve(listener, make_svc).into_future() => {
            if let Err(e) = r { tracing::error!("pipe ws server error: {e}"); }
        }
        _ = wait_for_embedded_shutdown(&mut shutdown_rx) => {}
    }
}

use std::future::IntoFuture;

// --------------------------------------------------------------------------
// FFI — pipe socket API used by the loader's wsock32 shim
// --------------------------------------------------------------------------

/// Create a new in-memory connection to the embedded "server".
/// Returns pipe id (>0) or 0 on failure.
#[unsafe(no_mangle)]
pub extern "C" fn nl_pipe_connect() -> u32 {
    let (id, end) = make_pipe();
    if let Some(tx) = WS_LISTENER_TX.get() {
        if tx.send(end).is_ok() {
            return id;
        }
    }
    // not listening: drop
    pipes().lock().unwrap().remove(&id);
    0
}

/// Game→server bytes (hooked WSASend/send). Returns bytes accepted or -1.
#[unsafe(no_mangle)]
pub extern "C" fn nl_pipe_write(id: u32, buf: *const u8, len: u32) -> i32 {
    if buf.is_null() || len == 0 {
        return 0;
    }
    let bytes = unsafe { std::slice::from_raw_parts(buf, len as usize) }.to_vec();
    let map = pipes().lock().unwrap();
    if let Some(p) = map.get(&id) {
        if p.in_tx.send(bytes).is_ok() {
            return len as i32;
        }
    }
    -1
}

/// Server→game bytes (hooked WSARecv/recv). Non-blocking pull.
/// Returns number of bytes copied, 0 if none available, -1 if pipe dead.
#[unsafe(no_mangle)]
pub extern "C" fn nl_pipe_read(id: u32, buf: *mut u8, len: u32) -> i32 {
    if buf.is_null() || len == 0 {
        return 0;
    }
    let mut map = pipes().lock().unwrap();
    if let Some(p) = map.get_mut(&id) {
        let mut q = p.out_q.lock().unwrap();
        if q.is_empty() {
            if p.closed.load(std::sync::atomic::Ordering::Relaxed) {
                return -1;
            }
            return 0;
        }
        let n = (len as usize).min(q.len());
        let dst = unsafe { std::slice::from_raw_parts_mut(buf, n) };
        for (i, slot) in dst.iter_mut().enumerate() {
            *slot = q[i];
        }
        q.drain(..n);
        return n as i32;
    }
    -1
}

/// How many server→game bytes are queued right now.
#[unsafe(no_mangle)]
pub extern "C" fn nl_pipe_pending(id: u32) -> u32 {
    let map = pipes().lock().unwrap();
    if let Some(p) = map.get(&id) {
        return p.out_q.lock().unwrap().len() as u32;
    }
    0
}

/// Close a pipe from the game side.
#[unsafe(no_mangle)]
pub extern "C" fn nl_pipe_close(id: u32) {
    pipes().lock().unwrap().remove(&id);
}

// --------------------------------------------------------------------------
// FFI — direct HTTP dispatch (no transport at all): loader's MakeRequest hook
// routes straight into the axum router.
// --------------------------------------------------------------------------

static HTTP_ROUTER: OnceLock<Mutex<Option<axum::Router>>> = OnceLock::new();

async fn http_dispatch(path: &str) -> Option<(u16, Vec<u8>)> {
    let router = HTTP_ROUTER.get_or_init(|| Mutex::new(None)).lock().unwrap().clone()?;
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    let uri: axum::http::Uri = path.parse().ok()?;
    let req = axum::http::Request::builder()
        .method("GET")
        .uri(uri)
        .body(axum::body::Body::empty())
        .ok()?;
    let resp = router.oneshot(req).await.ok()?;
    let status = resp.status().as_u16();
    let body = resp.into_body().collect().await.ok()?.to_bytes().to_vec();
    Some((status, body))
}

static RT_HANDLE: OnceLock<tokio::runtime::Handle> = OnceLock::new();

/// blocking wrapper callable from any thread
fn http_dispatch_blocking(path: &str) -> Option<(u16, Vec<u8>)> {
    let handle = RT_HANDLE.get()?.clone();
    let path = path.to_string();
    let (tx, rx) = std::sync::mpsc::channel();
    handle.spawn(async move {
        let _ = tx.send(http_dispatch(&path).await);
    });
    rx.recv().ok().flatten()
}

/// Route an HTTP GET into the embedded router. Writes response body into a
/// malloc'd buffer: returns pointer, or null. *out_len receives length,
/// *out_status the HTTP status. Free with nl_http_free.
#[unsafe(no_mangle)]
pub extern "C" fn nl_http_get(path: *const c_char, out_len: *mut u32, out_status: *mut u32) -> *mut u8 {
    if path.is_null() {
        return std::ptr::null_mut();
    }
    let p = unsafe { CStr::from_ptr(path) }.to_string_lossy().to_string();
    match http_dispatch_blocking(&p) {
        Some((status, body)) => {
            unsafe {
                if !out_len.is_null() {
                    *out_len = body.len() as u32;
                }
                if !out_status.is_null() {
                    *out_status = status as u32;
                }
            }
            if body.is_empty() {
                return std::ptr::null_mut();
            }
            let mut v = body.into_boxed_slice();
            let ptr = v.as_mut_ptr();
            std::mem::forget(v);
            ptr
        }
        None => std::ptr::null_mut(),
    }
}

/// Free a buffer returned by nl_http_get.
#[unsafe(no_mangle)]
pub extern "C" fn nl_http_free(ptr: *mut u8, len: u32) {
    if !ptr.is_null() {
        unsafe {
            drop(Box::from_raw(std::slice::from_raw_parts_mut(ptr, len as usize)));
        }
    }
}

// --------------------------------------------------------------------------
// Embedded startup
// --------------------------------------------------------------------------

fn init_embedded_tracing(log_dir: &str) {
    use tracing_subscriber::EnvFilter;
    let path = Path::new(log_dir);
    let _ = std::fs::create_dir_all(path);
    if let Ok(file) = std::fs::File::create(path.join("server.log")) {
        let file = std::sync::Arc::new(file);
        let _ = tracing_subscriber::fmt()
            .without_time()
            .with_target(false)
            .with_ansi(false)
            .with_env_filter(
                EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
            )
            .with_writer(move || file.try_clone().expect("log file clone"))
            .try_init();
    }
}

/// Start the embedded backend on background threads. Zero sockets, zero
/// network: everything is served over in-memory pipes + direct dispatch.
/// `cloud_dir` (UTF-8, may be NULL) sets the storage root.
/// Returns 0 on spawn, negative on failure.
#[unsafe(no_mangle)]
pub extern "C" fn nl_server_start(cloud_dir: *const c_char) -> i32 {
    std::panic::catch_unwind(|| {
        let dir = if cloud_dir.is_null() {
            None
        } else {
            unsafe { Some(CStr::from_ptr(cloud_dir).to_string_lossy().to_string()) }
        };

        if let Some(ref d) = dir {
            unsafe { std::env::set_var("NL_CLOUD_PATH", d) };
            init_embedded_tracing(d);
        }

        let rt = match tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("nl-server")
            .build()
        {
            Ok(r) => r,
            Err(_) => return -1,
        };

        let _ = RT_HANDLE.set(rt.handle().clone());

        std::thread::Builder::new()
            .name("nl-server-main".into())
            .spawn(move || {
                rt.block_on(run_embedded());
            })
            .map(|_| 0)
            .unwrap_or(-2)
    })
    .unwrap_or(-3)
}

/// Same initialization as run() but no TCP listeners at all:
/// ws traffic arrives via pipes, HTTP via direct dispatch.
pub async fn run_embedded() {
    rustls::crypto::ring::default_provider()
        .install_default()
        .expect("failed to install rustls crypto provider");

    let base_module = parse_embedded_base_module().expect("failed to parse embedded base module");
    let cloud_path = nl_cloud_path().expect("failed to resolve nl_cloud directory path");
    let storage = Storage::load_or_init(cloud_path, data::DEFAULT_AVATAR_PNG)
        .await
        .expect("failed to initialize storage");

    let added = storage
        .scan_new_content()
        .await
        .expect("failed to scan for new content");
    if !added.is_empty() {
        tracing::info!("found {} new file(s)", added.len());
    }

    handle_boot_config_arg(&storage).await;

    let raw_module = load_raw_module_arg().expect("failed to load raw module override");
    let (shutdown_tx, _shutdown_rx) = watch::channel(false);

    let mut language_translations: IndexMap<String, serde_json::Value> = IndexMap::new();
    let seed_languages: Vec<nl_parser::module::Language> =
        serde_json::from_value(base_module.languages_json.clone()).unwrap_or_default();

    if let Some(en) = seed_languages.iter().find(|l| l.code == "en") {
        if let Some(ref translations) = en.translations {
            language_translations.insert("en".to_string(), translations.clone());
        }
    }

    for entry in storage.log_entries().await {
        if entry.entry_type == "Language" && entry.deleted_at.is_none() {
            if let Ok(Some(content)) = storage.read_entry_content(entry.entry_id).await {
                if let Ok(value) = serde_json::from_str::<serde_json::Value>(&content) {
                    if let Ok(canonical) = nl_parser::module::translations_json_string(&value) {
                        if canonical != content {
                            let _ = storage.write_entry_content(entry.entry_id, &canonical).await;
                        }
                    }
                    if !language_translations.contains_key(&entry.name) {
                        language_translations.insert(entry.name, value);
                    }
                }
            }
        }
    }

    let state = AppState {
        storage,
        base_module,
        raw_module,
        live_replies: Arc::new(RwLock::new(HashMap::new())),
        shutdown_tx,
        shutdown_on_disconnect: true,
        language_translations: Arc::new(RwLock::new(language_translations)),
        has_connections: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        last_internal_write_ms: Arc::new(std::sync::atomic::AtomicU64::new(0)),
    };

    let _ = SHUTDOWN_TX.set(state.shutdown_tx.clone());

    // store the HTTP router for direct dispatch (no transport)
    let http_router = http::router(state.clone());
    {
        let slot = HTTP_ROUTER.get_or_init(|| Mutex::new(None));
        *slot.lock().unwrap() = Some(http_router);
    }

    let shutdown_watch = state.shutdown_tx.subscribe();
    tokio::spawn(watch_content_dirs(state.clone(), shutdown_watch));

    // serve websocket protocol over in-memory pipes — never touches network
    serve_pipes(state).await;
}

/// Signal the embedded server to shut down (call from DLL_PROCESS_DETACH).
#[unsafe(no_mangle)]
pub extern "C" fn nl_server_stop() {
    let _ = std::panic::catch_unwind(|| {
        if let Some(tx) = SHUTDOWN_TX.get() {
            let _ = tx.send(true);
        }
    });
}


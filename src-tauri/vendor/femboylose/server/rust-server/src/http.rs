use std::{collections::HashMap, net::SocketAddr};

use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::{ConnectInfo, DefaultBodyLimit, Path as AxumPath, Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde_json::json;

use crate::{AppState, data::DEFAULT_AVATAR_PNG, storage::BrandingSettings};

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/getavatar", get(avatar_handler))
        .route("/api/getavatar", get(avatar_handler))
        .route("/api/avatar", post(upload_avatar_handler))
        .route("/getitem", get(getitem_handler))
        .route("/api/reqitem", get(reqitem_handler))
        .route("/api/items", get(items_handler))
        .route("/api/settings", get(get_settings_handler).post(post_settings_handler))
        .route("/api/settings.kv", get(get_settings_kv_handler))
        .route("/lua/{*name}", get(lua_handler))
        .fallback(fallback_handler)
        .layer(DefaultBodyLimit::max(8 * 1024 * 1024))
        .layer(axum::middleware::from_fn_with_state(state.clone(), track_connections))
        .with_state(state)
}

async fn track_connections(
    State(state): State<AppState>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    state.has_connections.store(true, std::sync::atomic::Ordering::Relaxed);
    next.run(request).await
}

async fn avatar_handler(
    State(state): State<AppState>,
    ConnectInfo(_addr): ConnectInfo<SocketAddr>,
    Query(_params): Query<HashMap<String, String>>,
) -> Response {
    match state.storage.read_avatar().await {
        Ok(avatar) => return avatar_response(avatar),
        Err(e) => tracing::error!("[HTTP] failed to read avatar: {e}"),
    }

    avatar_response(DEFAULT_AVATAR_PNG.to_vec())
}

async fn upload_avatar_handler(State(state): State<AppState>, body: Bytes) -> Response {
    if body.is_empty() || body.len() > 8 * 1024 * 1024 {
        return json_response(StatusCode::BAD_REQUEST, json!({ "status": "invalid_size" }));
    }
    match state.storage.write_avatar(&body).await {
        Ok(()) => {
            tracing::info!("[HTTP] updated nl_cloud/avatar.png ({} bytes)", body.len());
            json_response(StatusCode::OK, json!({ "status": "ok" }))
        }
        Err(e) => {
            tracing::error!("[HTTP] failed to save avatar: {e}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

async fn lua_handler(
    State(state): State<AppState>,
    AxumPath(name): AxumPath<String>,
    Query(_params): Query<HashMap<String, String>>,
) -> Response {
    let body = match state.storage.get_script_by_name(&name).await {
        Ok(Some(script)) if !script.content.is_empty() => script.content.into_bytes(),
        _ => format!("-- lua library: {name}\n").into_bytes(),
    };

    bytes_response(StatusCode::OK, "text/plain; charset=utf-8", body)
}

async fn getitem_handler(Query(params): Query<HashMap<String, String>>) -> Response {
    let code = params.get("c").map(String::as_str).unwrap_or("");
    tracing::debug!("getitem c={}", crate::utils::preview_text(code, 64));

    match nl_parser::pipeline::encrypt(&[]) {
        Ok(encrypted) => bytes_response(StatusCode::OK, "application/octet-stream", encrypted),
        Err(e) => {
            tracing::error!("[HTTP] /getitem encryption failed: {e}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

async fn reqitem_handler(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let requested = params
        .get("name")
        .and_then(|name| requested_lua_library_name(name));

    let Some(name) = requested else {
        return bytes_response(
            StatusCode::OK,
            "application/json; charset=utf-8",
            reqitem_library_not_found(""),
        );
    };

    if let Some(body) = read_lua_library(&state, &name).await {
        return bytes_response(
            StatusCode::OK,
            "application/json; charset=utf-8",
            reqitem_library_json(&name, &body),
        );
    }

    tracing::warn!("[HTTP] /api/reqitem missing library {}", name);
    bytes_response(
        StatusCode::OK,
        "application/json; charset=utf-8",
        reqitem_library_not_found(&name),
    )
}

async fn items_handler(
    State(state): State<AppState>,
    Query(_params): Query<HashMap<String, String>>,
) -> Response {
    let log_entries = state.storage.log_entries().await;

    let mut scripts = Vec::new();
    let mut configs = Vec::new();
    let mut styles = Vec::new();
    let mut languages = Vec::new();

    for entry in &log_entries {
        if entry.deleted_at.is_some() {
            continue;
        }
        match state.storage.read_entry_content(entry.entry_id).await {
            Ok(Some(content)) => {
                let item = json!({
                    "entry_id": entry.entry_id,
                    "name": entry.name,
                    "content": content,
                });
                match entry.entry_type.as_str() {
                    "Script" => scripts.push(item),
                    "Style" => styles.push(item),
                    "Language" => languages.push(item),
                    _ => configs.push(item),
                }
            }
            Ok(None) => {}
            Err(e) => {
                tracing::error!(
                    "[HTTP] /api/items failed to read {} {}: {e}",
                    entry.entry_type,
                    entry.entry_id
                );
            }
        }
    }

    json_response(
        StatusCode::OK,
        json!({
            "status": "ok",
            "scripts": scripts,
            "configs": configs,
            "styles": styles,
            "languages": languages,
        }),
    )
}

async fn get_settings_handler(State(state): State<AppState>) -> Response {
    let mut settings = state.storage.read_settings().await;
    settings.username = Some(state.storage.username().await);
    match serde_json::to_vec_pretty(&settings) {
        Ok(bytes) => bytes_response(StatusCode::OK, "application/json; charset=utf-8", bytes),
        Err(e) => {
            tracing::error!("[HTTP] failed to serialize settings: {e}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

async fn post_settings_handler(
    State(state): State<AppState>,
    Json(mut settings): Json<BrandingSettings>,
) -> Response {
    settings.watermark_branding_position = settings.watermark_branding_position.min(6);
    if let Some(ref uname) = settings.username {
        if let Err(e) = state.storage.set_username(uname).await {
            tracing::error!("[HTTP] failed to update username: {e}");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    }
    settings.username = None;
    match state.storage.write_settings(&settings).await {
        Ok(()) => json_response(StatusCode::OK, json!({ "status": "ok" })),
        Err(e) => {
            tracing::error!("[HTTP] failed to save settings: {e}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

async fn get_settings_kv_handler(State(state): State<AppState>) -> Response {
    let s = state.storage.read_settings().await;
    let username = state.storage.username().await;
    let sanitize = |v: &str| v.replace(['\r', '\n'], " ");
    let body = format!(
        "menu_title={}\nabout_title={}\nwatermark_logo={}\nabout_branch={}\nabout_updated={}\nabout_valid_until={}\nprofile_till_label={}\nprofile_till_value={}\nhide_chat={}\nwatermark_visible={}\nwatermark_branding_visible={}\nwatermark_branding_position={}\nusername={}\n",
        sanitize(&s.menu_title),
        sanitize(&s.about_title),
        sanitize(&s.watermark_logo),
        sanitize(&s.about_branch),
        sanitize(&s.about_updated),
        sanitize(&s.about_valid_until),
        sanitize(&s.profile_till_label),
        sanitize(&s.profile_till_value),
        if s.hide_chat { "1" } else { "0" },
        if s.watermark_visible { "1" } else { "0" },
        if s.watermark_branding_visible { "1" } else { "0" },
        s.watermark_branding_position.min(6),
        sanitize(&username),
    );
    bytes_response(StatusCode::OK, "text/plain; charset=utf-8", body.into_bytes())
}

async fn fallback_handler() -> Response {
    bytes_response(
        StatusCode::NOT_FOUND,
        "text/plain; charset=utf-8",
        b"not found".to_vec(),
    )
}

fn avatar_response(bytes: Vec<u8>) -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "image/png")
        .header(
            header::CACHE_CONTROL,
            "no-store, no-cache, must-revalidate, max-age=0",
        )
        .header(header::PRAGMA, "no-cache")
        .header(header::EXPIRES, "0")
        .body(Body::from(bytes))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

fn json_response(status: StatusCode, value: serde_json::Value) -> Response {
    bytes_response(status, "application/json", value.to_string().into_bytes())
}

fn bytes_response(status: StatusCode, content_type: &'static str, bytes: Vec<u8>) -> Response {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CONTENT_LENGTH, bytes.len().to_string())
        .body(Body::from(bytes))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

fn requested_lua_library_name(name: &str) -> Option<String> {
    let trimmed = name.trim();
    let library_name = trimmed
        .strip_prefix("-- lua library:")
        .map(str::trim)
        .unwrap_or(trimmed);
    sanitize_lua_library_name(library_name)
}

fn sanitize_lua_library_name(name: &str) -> Option<String> {
    let normalized = name.trim().trim_matches('/').replace('\\', "/");
    if normalized.is_empty()
        || normalized.len() > 160
        || normalized
            .chars()
            .any(|ch| ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
        || normalized
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return None;
    }
    Some(normalized)
}

include!(concat!(env!("OUT_DIR"), "/embedded_lua.rs"));

async fn read_lua_library(state: &AppState, name: &str) -> Option<Vec<u8>> {
    // 1. Check user-provided local libraries in `nl_cloud/libraries/` first (allows overrides/additions).
    let libs_dir = state.storage.root_dir().join("libraries");
    if libs_dir.exists() {
        let candidates = [
            libs_dir.join(name),
            libs_dir.join(format!("{name}.lua")),
        ];
        for path in candidates {
            if path.is_file() {
                if let Ok(bytes) = tokio::fs::read(&path).await {
                    tracing::debug!("[HTTP] loaded local lua library {}", path.display());
                    return Some(bytes);
                }
            }
        }
    }

    // 2. Check user scripts in `nl_cloud/scripts/` by name.
    if let Ok(Some(script)) = state.storage.get_script_by_name(name).await {
        if !script.content.is_empty() {
            return Some(script.content.into_bytes());
        }
    }

    // 3. Fall back to embedded open-source libraries.
    if let Some(data) = get_embedded_lua(name) {
        return Some(data.to_vec());
    }

    let requested = std::path::Path::new(name);
    if let Some(stem) = requested.file_stem().and_then(|s| s.to_str()) {
        if let Some(data) = get_embedded_lua(stem) {
            return Some(data.to_vec());
        }
    }

    None
}

fn reqitem_library_json(name: &str, body: &[u8]) -> Vec<u8> {
    let body_text = String::from_utf8_lossy(body);
    let payload = json!({
        "succ": true,
        "closure": 0,
        "name": name,
        "type": "library",
        "content": body_text,
        "data": body_text,
    });
    serde_json::to_vec(&payload).unwrap_or_else(|_| b"{\"succ\":false}".to_vec())
}

fn reqitem_library_not_found(name: &str) -> Vec<u8> {
    let payload = json!({
        "succ": false,
        "error": format!("library '{}' not found", name),
        "name": name,
    });
    serde_json::to_vec(&payload).unwrap_or_else(|_| b"{\"succ\":false}".to_vec())
}

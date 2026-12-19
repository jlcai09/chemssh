use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::header::{CONTENT_SECURITY_POLICY, CONTENT_TYPE};
use axum::http::HeaderValue;
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::AppResult;
use crate::state::AppState;

#[derive(Debug, Deserialize)]
struct DependencyInstallRequest {
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    venv: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ExternalPythonRequest {
    python: String,
}

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/", get(list_plugins))
        .route("/{plugin_id}/activate", post(activate_plugin))
        .route("/{plugin_id}/deactivate", post(deactivate_plugin))
        .route("/{plugin_id}/dependencies", get(dependency_status))
        .route("/{plugin_id}/dependencies/install", post(install_deps))
        .route("/{plugin_id}/dependencies/external", post(external_python))
        .route("/{plugin_id}/assets", get(plugin_index))
        .route("/{plugin_id}/assets/{*asset_path}", get(plugin_asset))
}

async fn list_plugins(State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(json!({ "plugins": state.plugin_service.list_plugins() }))
}

async fn activate_plugin(
    State(state): State<Arc<AppState>>,
    Path(plugin_id): Path<String>,
) -> AppResult<Json<Value>> {
    Ok(Json(state.plugin_service.activate(&plugin_id)?))
}

async fn deactivate_plugin(
    State(state): State<Arc<AppState>>,
    Path(plugin_id): Path<String>,
) -> AppResult<Json<Value>> {
    Ok(Json(state.plugin_service.deactivate(&plugin_id)?))
}

async fn dependency_status(
    State(state): State<Arc<AppState>>,
    Path(plugin_id): Path<String>,
) -> AppResult<Json<Value>> {
    Ok(Json(state.plugin_service.dependency_status(&plugin_id)?))
}

async fn install_deps(
    State(state): State<Arc<AppState>>,
    Path(plugin_id): Path<String>,
    Json(payload): Json<DependencyInstallRequest>,
) -> AppResult<Json<Value>> {
    Ok(Json(state.plugin_service.install_dependencies(
        &plugin_id,
        payload.mode.as_deref(),
        payload.venv.as_deref(),
    )?))
}

async fn external_python(
    State(state): State<Arc<AppState>>,
    Path(plugin_id): Path<String>,
    Json(payload): Json<ExternalPythonRequest>,
) -> AppResult<Json<Value>> {
    Ok(Json(
        state
            .plugin_service
            .configure_external_python(&plugin_id, &payload.python)?,
    ))
}

async fn serve_asset(
    state: Arc<AppState>,
    plugin_id: &str,
    rel: Option<&str>,
) -> AppResult<Response> {
    let path = state.plugin_service.asset_path(plugin_id, rel)?;
    let bytes = tokio::fs::read(&path).await?;
    let mime = guess_mime(&path);
    let mut resp = Response::new(Body::from(bytes));
    resp.headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static(mime));
    resp.headers_mut().insert(
        CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'self' 'unsafe-inline' 'unsafe-eval' data: blob:"),
    );
    Ok(resp)
}

async fn plugin_index(
    State(state): State<Arc<AppState>>,
    Path(plugin_id): Path<String>,
) -> AppResult<Response> {
    serve_asset(state, &plugin_id, None).await
}

async fn plugin_asset(
    State(state): State<Arc<AppState>>,
    Path((plugin_id, asset_path)): Path<(String, String)>,
) -> AppResult<Response> {
    serve_asset(state, &plugin_id, Some(&asset_path)).await
}

fn guess_mime(path: &std::path::Path) -> &'static str {
    match path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("html") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "application/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("wasm") => "application/wasm",
        Some("woff2") => "font/woff2",
        _ => "application/octet-stream",
    }
}

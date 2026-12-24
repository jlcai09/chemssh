use std::sync::Arc;

use axum::extract::State;
use axum::http::HeaderMap;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde_json::Value;

use crate::error::{AppError, AppResult};
use crate::state::AppState;

const CLIENT_ID_HEADER: &str = "x-chemssh-client-id";
const CACHE_SCOPE_HEADER: &str = "x-chemssh-cache-scope";

fn extract_client_id(headers: &HeaderMap) -> AppResult<String> {
    let raw = headers
        .get(CLIENT_ID_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            AppError::bad_request("CLIENT_ID_REQUIRED", "Missing X-ChemSSH-Client-Id header")
        })?;
    Ok(raw.to_string())
}

fn extract_scope(headers: &HeaderMap) -> String {
    headers
        .get(CACHE_SCOPE_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("default")
        .to_string()
}

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/", get(read_cache).delete(clear_cache))
        .route("/preferences", put(write_preferences))
        .route("/boards", put(write_boards))
        .route("/heartbeat", post(heartbeat))
}

async fn read_cache(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> AppResult<Json<Value>> {
    let client_id = extract_client_id(&headers)?;
    let scope = extract_scope(&headers);
    Ok(Json(state.client_cache.read_cache(&client_id, &scope)?))
}

async fn write_preferences(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<Value>,
) -> AppResult<Json<Value>> {
    let client_id = extract_client_id(&headers)?;
    let scope = extract_scope(&headers);
    Ok(Json(
        state
            .client_cache
            .write_preferences(&client_id, payload, &scope)?,
    ))
}

async fn write_boards(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<Value>,
) -> AppResult<Json<Value>> {
    let client_id = extract_client_id(&headers)?;
    let scope = extract_scope(&headers);
    Ok(Json(
        state.client_cache.write_boards(&client_id, payload, &scope)?,
    ))
}

async fn heartbeat(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> AppResult<Json<Value>> {
    let client_id = extract_client_id(&headers)?;
    Ok(Json(state.client_cache.heartbeat(&client_id)?))
}

async fn clear_cache(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> AppResult<Json<Value>> {
    let client_id = extract_client_id(&headers)?;
    Ok(Json(state.client_cache.clear_cache(&client_id)?))
}

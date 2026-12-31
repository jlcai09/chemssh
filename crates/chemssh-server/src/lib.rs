pub mod api;
pub mod config;
pub mod error;
pub mod file_types;
pub mod middleware;
pub mod security;
pub mod services;
pub mod state;

use std::sync::Arc;

use axum::extract::DefaultBodyLimit;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::{HeaderName, HeaderValue, Method};
use axum::middleware as axum_mw;
use axum::routing::get;
use axum::{Json, Router};
use serde_json::json;
use tower_http::cors::{AllowOrigin, CorsLayer};
use tower_http::services::{ServeDir, ServeFile};

use crate::config::Settings;
use crate::middleware::{
    brotli_middleware, idle_shutdown_middleware, structure_concurrency_middleware,
    token_auth_middleware,
};
use crate::state::AppState;

pub fn build_app(settings: Settings, effective_port: u16) -> (Router, Arc<AppState>) {
    let max_upload_bytes = settings
        .workspace
        .max_upload_size_mb
        .saturating_mul(1024 * 1024)
        .max(16 * 1024 * 1024) as usize;
    let state = AppState::new(settings.clone(), effective_port);

    let allowed_origins: Vec<HeaderValue> = settings
        .server
        .cors_origins
        .iter()
        .filter_map(|o| HeaderValue::from_str(o).ok())
        .collect();
    let cors = if allowed_origins.is_empty() {
        CorsLayer::new()
    } else {
        let allow_origin = if allowed_origins.contains(&HeaderValue::from_static("*")) {
            AllowOrigin::mirror_request()
        } else {
            AllowOrigin::list(allowed_origins)
        };
        CorsLayer::new()
            .allow_origin(allow_origin)
            .allow_credentials(true)
            .allow_methods([
                Method::GET,
                Method::POST,
                Method::PUT,
                Method::PATCH,
                Method::DELETE,
                Method::OPTIONS,
            ])
            .allow_headers([
                AUTHORIZATION,
                CONTENT_TYPE,
                HeaderName::from_static("x-chemssh-token"),
                HeaderName::from_static("x-chemssh-client-id"),
                HeaderName::from_static("x-chemssh-cache-scope"),
            ])
    };

    let api_router = Router::new()
        .nest("/system", api::system::router())
        .nest("/files", api::files::router(max_upload_bytes.saturating_add(1024 * 1024)))
        .nest("/structures", api::structures::router())
        .nest("/queue", api::queue::router())
        .nest("/jobs", api::jobs::router())
        .nest("/terminal", api::terminal::router())
        .nest("/plugins", api::plugins::router())
        .nest("/client-cache", api::client_cache::router());

    let mut router = Router::new()
        .nest("/api", api_router)
        .layer(DefaultBodyLimit::max(max_upload_bytes))
        .layer(axum_mw::from_fn_with_state(
            state.clone(),
            structure_concurrency_middleware,
        ))
        .layer(axum_mw::from_fn_with_state(
            state.clone(),
            brotli_middleware,
        ))
        .layer(axum_mw::from_fn_with_state(
            state.clone(),
            token_auth_middleware,
        ))
        .layer(axum_mw::from_fn_with_state(
            state.clone(),
            idle_shutdown_middleware,
        ))
        .layer(cors)
        .with_state(state.clone());

    if let Some(dist_dir) = &state.frontend_dist {
        let index = dist_dir.join("index.html");
        let serve = ServeDir::new(dist_dir).not_found_service(ServeFile::new(index));
        router = router.fallback_service(serve);
    } else {
        router = router.route(
            "/",
            get(|| async {
                Json(json!({
                    "name": "chemssh",
                    "message": "Backend is running. Build the frontend to serve the web UI.",
                }))
            }),
        );
    }

    (router, state)
}

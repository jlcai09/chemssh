use std::sync::Arc;

use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{json, Value};

use crate::config::APP_VERSION;
use crate::services::scheduler::detect_scheduler;
use crate::state::AppState;

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/health", get(health).head(health))
        .route("/info", get(info))
        .route("/identity", get(identity))
}

async fn health() -> Json<Value> {
    Json(json!({ "status": "ok" }))
}

fn current_username() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .or_else(|_| {
            #[cfg(windows)]
            {
                std::env::var("USERNAME")
            }
            #[cfg(not(windows))]
            {
                Err(std::env::VarError::NotPresent)
            }
        })
        .unwrap_or_else(|_| "unknown".to_string())
}

fn current_hostname() -> String {
    #[cfg(unix)]
    {
        nix::unistd::gethostname()
            .ok()
            .and_then(|s| s.into_string().ok())
            .unwrap_or_else(|| "localhost".to_string())
    }
    #[cfg(windows)]
    {
        std::env::var("COMPUTERNAME")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "localhost".to_string())
    }
    #[cfg(not(any(unix, windows)))]
    {
        "localhost".to_string()
    }
}

async fn info(State(state): State<Arc<AppState>>) -> Json<Value> {
    let username = current_username();
    let hostname = current_hostname();
    let cwd = std::env::current_dir()
        .ok()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| ".".to_string());
    let scheduler = detect_scheduler(&state.settings.scheduler.kind).as_str();
    Json(json!({
        "username": username,
        "hostname": hostname,
        "cwd": cwd,
        "project_version": APP_VERSION,
        "python_version": format!("rust-{}", env!("CARGO_PKG_VERSION")),
        "runtime": "rust",
        "strucio_version": env!("CHEMSSH_STRUCIO_VERSION"),
        "scheduler": scheduler,
        "workspace_root": state.settings.workspace.root.to_string_lossy(),
        "allow_outside_root": state.settings.workspace.allow_outside_root,
        "max_upload_size_mb": state.settings.workspace.max_upload_size_mb,
    }))
}

async fn identity(State(state): State<Arc<AppState>>) -> Json<Value> {
    let scheduler = detect_scheduler(&state.settings.scheduler.kind).as_str();
    Json(json!({
        "app": "chemssh",
        "runtime": "rust",
        "project_version": APP_VERSION,
        "strucio_version": env!("CHEMSSH_STRUCIO_VERSION"),
        "pid": std::process::id(),
        "scheduler": scheduler,
        "workspace_root": state.settings.workspace.root.to_string_lossy(),
        "allow_outside_root": state.settings.workspace.allow_outside_root,
    }))
}

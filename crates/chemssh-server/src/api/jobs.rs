use std::sync::Arc;

use axum::extract::State;
use axum::routing::post;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::{AppError, AppResult};
use crate::security::validate_script_name;
use crate::services::scheduler::{detect_scheduler, submit_job, SchedulerKind};
use crate::state::AppState;

pub fn router() -> Router<Arc<AppState>> {
    Router::new().route("/submit", post(submit))
}

fn default_script() -> String {
    "run.sh".to_string()
}

#[derive(Debug, Deserialize)]
struct SubmitJobReq {
    workdir: String,
    #[serde(default = "default_script")]
    script: String,
    #[serde(default)]
    scheduler: Option<String>,
    #[serde(default)]
    command: Option<String>,
    #[serde(default)]
    args: Vec<String>,
}

async fn submit(
    State(state): State<Arc<AppState>>,
    Json(req): Json<SubmitJobReq>,
) -> AppResult<Json<Value>> {
    let configured = state.settings.scheduler.kind.clone();
    let detected = detect_scheduler(&configured);
    if let Some(requested_sched) = req
        .scheduler
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if detected != SchedulerKind::Unavailable
            && !requested_sched.eq_ignore_ascii_case(detected.as_str())
        {
            return Err(AppError::bad_request(
                "SCHEDULER_MISMATCH",
                format!(
                    "Configured scheduler is {}, got {requested_sched}",
                    detected.as_str()
                ),
            ));
        }
    }

    validate_script_name(&req.script)?;
    let workdir = state.security.resolve_path(Some(&req.workdir))?;
    if !workdir.is_dir() {
        return Err(AppError::not_found(
            "WORKDIR_NOT_FOUND",
            format!("Workdir not found: {}", workdir.display()),
        ));
    }

    // Re-resolve the joined script path through WorkspaceSecurity to catch symlink escapes.
    let raw_script_path = workdir.join(&req.script);
    let script_path = state
        .security
        .resolve_path(Some(&raw_script_path.to_string_lossy()))?;
    if !script_path.is_file() {
        return Err(AppError::not_found(
            "SCRIPT_NOT_FOUND",
            format!("Script not found: {}", script_path.display()),
        ));
    }

    let script = req.script;
    let command = req.command;
    let args = req.args;
    let result = tokio::task::spawn_blocking(move || {
        submit_job(&configured, &script, &workdir, command.as_deref(), &args)
    })
    .await
    .map_err(|e| AppError::internal("TASK_JOIN_ERROR", e.to_string()))??;
    Ok(Json(json!({
        "success": true,
        "scheduler": result.scheduler,
        "job_id": result.job_id,
        "message": result.message,
    })))
}

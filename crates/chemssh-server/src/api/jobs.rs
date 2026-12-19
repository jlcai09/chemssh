use std::sync::Arc;

use axum::extract::State;
use axum::routing::post;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::{AppError, AppResult};
use crate::security::validate_script_name;
use crate::services::scheduler::submit_job;
use crate::state::AppState;

pub fn router() -> Router<Arc<AppState>> {
    Router::new().route("/submit", post(submit))
}

#[derive(Debug, Deserialize)]
struct SubmitJobReq {
    workdir: String,
    script: String,
    #[serde(default)]
    command: Option<String>,
    #[serde(default)]
    args: Vec<String>,
}

async fn submit(
    State(state): State<Arc<AppState>>,
    Json(req): Json<SubmitJobReq>,
) -> AppResult<Json<Value>> {
    validate_script_name(&req.script)?;
    let workdir = state.security.resolve_path(Some(&req.workdir))?;
    if !workdir.is_dir() {
        return Err(AppError::not_found("DIR_NOT_FOUND", "Workdir does not exist"));
    }
    let script_path = workdir.join(&req.script);
    if !script_path.is_file() {
        return Err(AppError::not_found(
            "SCRIPT_NOT_FOUND",
            format!("Script not found: {}", req.script),
        ));
    }
    let sched_kind = req
        .command
        .as_deref()
        .map(|c| match c {
            "sbatch" => "slurm".to_string(),
            "qsub" => "pbs".to_string(),
            _ => state.settings.scheduler.kind.clone(),
        })
        .unwrap_or_else(|| state.settings.scheduler.kind.clone());
    let resp_sched = sched_kind.clone();
    let args = req.args;
    let output = tokio::task::spawn_blocking(move || {
        submit_job(&sched_kind, &script_path, &workdir, &args)
    })
    .await
    .map_err(|e| AppError::internal("TASK_JOIN_ERROR", e.to_string()))??;
    Ok(Json(json!({
        "success": true,
        "scheduler": resp_sched,
        "job_id": output.trim(),
        "message": output,
        "output": output,
    })))
}

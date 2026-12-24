use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::AppResult;
use crate::services::scheduler::{job_action, job_detail, list_queue};
use crate::services::vasp_stats::collect_vasp_stats;
use crate::state::AppState;

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/list", get(list))
        .route("/job/{job_id}", get(detail))
        .route("/cancel", post(cancel))
        .route("/action", post(action))
        .route("/vasp-stats", post(vasp_stats))
}

#[derive(Debug, Deserialize)]
struct ListQuery {
    #[serde(default)]
    current_user_only: bool,
}

#[derive(Debug, Deserialize)]
struct CancelReq {
    job_id: String,
}

#[derive(Debug, Deserialize)]
struct ActionReq {
    job_id: String,
    action: String,
}

#[derive(Debug, Deserialize)]
struct VaspStatsReq {
    workdirs: Vec<String>,
}

async fn list(
    State(state): State<Arc<AppState>>,
    Query(q): Query<ListQuery>,
) -> AppResult<Json<Value>> {
    let sched_kind = state.settings.scheduler.kind.clone();
    let result =
        tokio::task::spawn_blocking(move || list_queue(&sched_kind, !q.current_user_only))
            .await
            .map_err(|e| crate::error::AppError::internal("TASK_JOIN_ERROR", e.to_string()))??;
    Ok(Json(json!({
        "scheduler": result.scheduler,
        "available": result.available,
        "message": result.message,
        "items": result.items,
        "total": result.items.len(),
    })))
}

async fn detail(
    State(state): State<Arc<AppState>>,
    Path(job_id): Path<String>,
) -> AppResult<Json<Value>> {
    let sched_kind = state.settings.scheduler.kind.clone();
    let jid = job_id.clone();
    let fields = tokio::task::spawn_blocking(move || job_detail(&sched_kind, &jid))
        .await
        .map_err(|e| crate::error::AppError::internal("TASK_JOIN_ERROR", e.to_string()))??;
    Ok(Json(json!({
        "job_id": job_id,
        "detail": fields,
        "job": fields,
    })))
}

async fn cancel(
    State(state): State<Arc<AppState>>,
    Json(req): Json<CancelReq>,
) -> AppResult<Json<Value>> {
    let sched_kind = state.settings.scheduler.kind.clone();
    let job_id = req.job_id.clone();
    let result = tokio::task::spawn_blocking(move || job_action(&sched_kind, &job_id, "cancel"))
        .await
        .map_err(|e| crate::error::AppError::internal("TASK_JOIN_ERROR", e.to_string()))??;
    Ok(Json(json!({
        "success": true,
        "scheduler": result.scheduler,
        "job_id": req.job_id,
        "action": "cancel",
        "command": result.command,
        "message": result.message,
    })))
}

async fn action(
    State(state): State<Arc<AppState>>,
    Json(req): Json<ActionReq>,
) -> AppResult<Json<Value>> {
    let sched_kind = state.settings.scheduler.kind.clone();
    let job_id = req.job_id.clone();
    let act = req.action.clone();
    let result = tokio::task::spawn_blocking(move || job_action(&sched_kind, &job_id, &act))
        .await
        .map_err(|e| crate::error::AppError::internal("TASK_JOIN_ERROR", e.to_string()))??;
    Ok(Json(json!({
        "success": true,
        "scheduler": result.scheduler,
        "job_id": req.job_id,
        "action": req.action,
        "command": result.command,
        "message": result.message,
    })))
}

async fn vasp_stats(
    State(state): State<Arc<AppState>>,
    Json(req): Json<VaspStatsReq>,
) -> AppResult<Json<Value>> {
    let security = state.security.clone();
    let resp = tokio::task::spawn_blocking(move || collect_vasp_stats(&security, &req.workdirs))
        .await
        .map_err(|e| crate::error::AppError::internal("TASK_JOIN_ERROR", e.to_string()))??;
    Ok(Json(serde_json::to_value(resp).unwrap_or(json!({}))))
}

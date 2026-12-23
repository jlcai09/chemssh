use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::header::SEC_WEBSOCKET_PROTOCOL;
use axum::http::HeaderMap;
use axum::response::Response;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::error::{AppError, AppResult};
use crate::security::WorkspaceSecurity;
use crate::services::client_cache::validate_client_id;
use crate::services::terminal_service::{default_shell, PendingSession, TerminalEvent};
use crate::state::AppState;

pub const TERMINAL_READY_PROTOCOL: &str = "chemssh-terminal-ready";

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/sessions", post(create_session).get(list_sessions))
        .route("/sessions/{session_id}", delete(close_session))
        .route("/ws/{session_id}", get(ws_handler))
}

#[derive(Debug, Deserialize)]
struct ClientQuery {
    #[serde(default = "default_client_id")]
    client_id: String,
    #[serde(default)]
    binary: Option<String>,
}

fn default_client_id() -> String {
    "default".to_string()
}

#[derive(Debug, Deserialize)]
struct CreateSessionReq {
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    rows: Option<u16>,
    #[serde(default)]
    cols: Option<u16>,
}

const CLIENT_ID_HEADER: &str = "x-chemssh-client-id";

fn resolve_client_id(headers: &HeaderMap, query_val: &str) -> String {
    if let Some(h) = headers
        .get(CLIENT_ID_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return h.to_string();
    }
    if !query_val.trim().is_empty() {
        return query_val.trim().to_string();
    }
    "default".to_string()
}

fn resolve_terminal_cwd(security: &WorkspaceSecurity, raw_cwd: Option<&str>) -> AppResult<PathBuf> {
    let mut cwd = security.resolve_path(raw_cwd)?;
    if !cwd.exists() {
        tracing::info!(
            "Terminal cwd does not exist, falling back to workspace root: {} -> {}",
            cwd.display(),
            security.root.display()
        );
        cwd = security.root.clone();
    }
    if !cwd.is_dir() {
        return Err(AppError::bad_request(
            "NOT_A_DIRECTORY",
            format!("Terminal cwd is not a directory: {}", cwd.display()),
        ));
    }
    Ok(cwd)
}

async fn create_session(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<ClientQuery>,
    Json(req): Json<CreateSessionReq>,
) -> AppResult<Json<Value>> {
    let raw_client = resolve_client_id(&headers, &q.client_id);
    let client_id = validate_client_id(&raw_client)?;
    let cwd = resolve_terminal_cwd(&state.security, req.cwd.as_deref())?;
    let rows = req.rows.unwrap_or(state.settings.terminal.default_rows);
    let cols = req.cols.unwrap_or(state.settings.terminal.default_cols);
    let session_id = uuid::Uuid::new_v4().to_string();
    let now = chrono::Utc::now().to_rfc3339();
    state.terminal_manager.register_pending(PendingSession {
        id: session_id.clone(),
        client_id: client_id.to_string(),
        cwd: cwd.clone(),
        rows,
        cols,
    });
    let shell = default_shell(state.settings.terminal.shell.as_deref());
    Ok(Json(json!({
        "session_id": session_id,
        "client_id": client_id,
        "cwd": cwd.to_string_lossy(),
        "shell": shell,
        "created_at": now,
        "last_active_at": now,
        "alive": true,
        "clients": 0,
        "rows": rows,
        "cols": cols,
    })))
}

async fn list_sessions(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<ClientQuery>,
) -> AppResult<Json<Value>> {
    let raw_client = resolve_client_id(&headers, &q.client_id);
    let client_id = validate_client_id(&raw_client)?;
    Ok(Json(json!({
        "items": state.terminal_manager.list_for_client(client_id),
        "active": state.terminal_manager.session_count(),
    })))
}

async fn close_session(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(session_id): Path<String>,
    Query(q): Query<ClientQuery>,
) -> AppResult<Json<Value>> {
    let raw_client = resolve_client_id(&headers, &q.client_id);
    let client_id = validate_client_id(&raw_client)?;
    state.terminal_manager.remove_owned(&session_id, client_id)?;
    Ok(Json(json!({ "success": true })))
}

async fn ws_handler(
    ws: WebSocketUpgrade,
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
    Path(session_id): Path<String>,
    Query(q): Query<ClientQuery>,
) -> AppResult<Response> {
    let ready_proto = headers
        .get(SEC_WEBSOCKET_PROTOCOL)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.split(',').any(|p| p.trim() == TERMINAL_READY_PROTOCOL))
        .unwrap_or(false);
    let binary_mode = q.binary.as_deref() == Some("1");
    let client_id = q.client_id;

    let mut upgrade = ws;
    if ready_proto {
        upgrade = upgrade.protocols([TERMINAL_READY_PROTOCOL]);
    }
    Ok(upgrade.on_upgrade(move |socket| {
        handle_ws(socket, state, session_id, client_id, ready_proto, binary_mode)
    }))
}

async fn handle_ws(
    socket: WebSocket,
    state: Arc<AppState>,
    session_id: String,
    client_id: String,
    ready_proto: bool,
    binary_mode: bool,
) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    if let Err(err) = validate_client_id(&client_id) {
        let _ = ws_tx
            .send(Message::Text(
                json!({ "type": "error", "code": err.code, "message": err.message })
                    .to_string()
                    .into(),
            ))
            .await;
        let _ = ws_tx.close().await;
        return;
    }

    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<TerminalEvent>();
    let Some(spec) = state.terminal_manager.take_pending(&session_id, &client_id) else {
        let _ = ws_tx
            .send(Message::Text(
                json!({
                    "type": "error",
                    "code": "SESSION_NOT_FOUND",
                    "message": "Terminal session not found or does not belong to this client",
                })
                .to_string()
                .into(),
            ))
            .await;
        let _ = ws_tx.close().await;
        return;
    };
    let (spec_cwd, rows, cols) = (spec.cwd, spec.rows, spec.cols);
    let cwd = if spec_cwd.exists() {
        spec_cwd
    } else {
        tracing::info!(
            "Terminal cwd disappeared before spawn, falling back to workspace root: {} -> {}",
            spec_cwd.display(),
            state.security.root.display()
        );
        state.security.root.clone()
    };
    let session = match state.terminal_manager.spawn_session(
        &state.settings,
        &client_id,
        &cwd,
        rows,
        cols,
        ev_tx,
    ) {
        Ok(s) => s,
        Err(err) => {
            let _ = ws_tx
                .send(Message::Text(
                    json!({ "type": "error", "code": err.code, "message": err.message })
                        .to_string()
                        .into(),
                ))
                .await;
            let _ = ws_tx.close().await;
            return;
        }
    };

    if ready_proto {
        let _ = ws_tx
            .send(Message::Text(json!({ "type": "ready", "session_id": session_id }).to_string().into()))
            .await;
    }

    loop {
        tokio::select! {
            Some(ev) = ev_rx.recv() => {
                match ev {
                    TerminalEvent::Output(bytes) => {
                        let msg = if binary_mode {
                            Message::Binary(bytes.into())
                        } else {
                            let text = String::from_utf8_lossy(&bytes).to_string();
                            Message::Text(json!({ "type": "output", "data": text }).to_string().into())
                        };
                        if ws_tx.send(msg).await.is_err() {
                            break;
                        }
                    }
                    TerminalEvent::Cwd(path) => {
                        let _ = ws_tx
                            .send(Message::Text(json!({ "type": "cwd", "cwd": path }).to_string().into()))
                            .await;
                    }
                    TerminalEvent::Exit(code) => {
                        let _ = ws_tx
                            .send(Message::Text(json!({ "type": "exit", "code": code }).to_string().into()))
                            .await;
                        break;
                    }
                }
            }
            incoming = ws_rx.next() => {
                match incoming {
                    Some(Ok(Message::Binary(data))) => {
                        if let Err(err) = session.write_input(&data) {
                            let _ = ws_tx
                                .send(Message::Text(json!({ "type": "error", "message": err.message }).to_string().into()))
                                .await;
                        }
                    }
                    Some(Ok(Message::Text(text))) => {
                        let Ok(val) = serde_json::from_str::<Value>(&text) else {
                            let _ = session.write_input(text.as_bytes());
                            continue;
                        };
                        let msg_type = val.get("type").and_then(|v| v.as_str()).unwrap_or("");
                        match msg_type {
                            "input" => {
                                if let Some(data) = val.get("data").and_then(|v| v.as_str()) {
                                    let _ = session.write_input(data.as_bytes());
                                }
                            }
                            "resize" => {
                                let rows = val.get("rows").and_then(|v| v.as_u64()).unwrap_or(30) as u16;
                                let cols = val.get("cols").and_then(|v| v.as_u64()).unwrap_or(120) as u16;
                                let _ = session.resize(rows, cols);
                            }
                            "queue_cwd" | "sync_cwd" => {
                                if state.settings.terminal.allow_sync_cwd {
                                    let target = val.get("path").and_then(|v| v.as_str()).unwrap_or("");
                                    if let Ok(resolved) = state.security.resolve_path(Some(target))
                                        && let Some(cmd) = session.format_cd_command(&resolved)
                                    {
                                        let _ = session.write_input(cmd.as_bytes());
                                    }
                                }
                            }
                            "cancel_cwd" => {
                                let _ = ws_tx
                                    .send(Message::Text(json!({ "type": "cwd_sync_cancelled" }).to_string().into()))
                                    .await;
                            }
                            _ => {}
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    _ => {}
                }
            }
        }
    }
    state.terminal_manager.remove(&session.id);
}

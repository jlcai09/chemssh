use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::header::SEC_WEBSOCKET_PROTOCOL;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::error::{AppError, AppResult};
use crate::security::WorkspaceSecurity;
use crate::services::client_cache::validate_client_id;
use crate::services::terminal_service::{
    MAX_JS_SAFE_INT, TERMINAL_EVENT_CAPACITY, TerminalAttachError, TerminalEvent, TerminalSession,
};
use crate::state::AppState;

pub const TERMINAL_READY_PROTOCOL: &str = "chemssh-terminal-ready";
const WS_CLOSE_POLICY_VIOLATION: u16 = 1008;
const WS_CLOSE_TRY_AGAIN_LATER: u16 = 1013;
const WS_SEND_TIMEOUT: Duration = Duration::from_secs(15);
const WS_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(30);
const WS_HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(90);

struct TerminalWebSocketSink {
    inner: futures_util::stream::SplitSink<WebSocket, Message>,
    failed: bool,
}

impl TerminalWebSocketSink {
    async fn send(&mut self, message: Message) -> Result<(), ()> {
        if self.failed {
            return Err(());
        }
        if matches!(tokio::time::timeout(WS_SEND_TIMEOUT, self.inner.send(message)).await, Ok(Ok(()))) {
            Ok(())
        } else {
            self.failed = true;
            Err(())
        }
    }
}

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/sessions", post(create_session).get(list_sessions))
        .route("/sessions/{session_id}", delete(close_session))
        .route("/ws/{session_id}", get(ws_handler))
}

#[derive(Debug, Deserialize)]
struct ClientQuery {
    #[serde(default)]
    client_id: String,
    #[serde(default)]
    binary: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CreateSessionReq {
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    shell: Option<String>,
    #[serde(default)]
    startup_command: Option<String>,
    #[serde(default)]
    apply_to_tmux: bool,
    #[serde(default)]
    rows: Option<i64>,
    #[serde(default)]
    cols: Option<i64>,
    #[serde(default = "default_true")]
    vim_compatibility: bool,
}

fn default_true() -> bool {
    true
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
    query_val.trim().to_string()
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

fn validate_terminal_size(
    value: Option<i64>,
    default: u16,
    min: i64,
    max: i64,
    field: &str,
) -> AppResult<u16> {
    let Some(v) = value else {
        return Ok(default.clamp(min as u16, max as u16));
    };
    if v < min || v > max {
        return Err(AppError::new(
            "INVALID_TERMINAL_SIZE",
            format!("{field} must be between {min} and {max}"),
            StatusCode::UNPROCESSABLE_ENTITY,
        ));
    }
    Ok(v as u16)
}

async fn create_session(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<ClientQuery>,
    Json(req): Json<CreateSessionReq>,
) -> AppResult<Json<Value>> {
    let raw_client = resolve_client_id(&headers, &q.client_id);
    let client_id = validate_client_id(&raw_client)?.to_string();
    if !state.settings.terminal.enabled {
        return Err(AppError::forbidden(
            "TERMINAL_DISABLED",
            "Terminal is disabled in server configuration",
        ));
    }
    let cwd = resolve_terminal_cwd(&state.security, req.cwd.as_deref())?;
    let rows = validate_terminal_size(
        req.rows,
        state.settings.terminal.default_rows,
        2,
        200,
        "rows",
    )?;
    let cols = validate_terminal_size(
        req.cols,
        state.settings.terminal.default_cols,
        20,
        500,
        "cols",
    )?;
    let shell_override = req.shell.clone();
    let vim_compatibility = req.vim_compatibility;
    let security = state.security.clone();
    let st = state.clone();
    // Start sweeping before creation, even if the POST is dropped before
    // its blocking task can deliver the session ID to the browser.
    state.terminal_manager.ensure_reaper();

    let session = tokio::task::spawn_blocking(move || {
        st.terminal_manager.create_session(
            &st.settings,
            &client_id,
            &cwd,
            shell_override.as_deref(),
            req.startup_command.as_deref(),
            req.apply_to_tmux,
            rows,
            cols,
            vim_compatibility,
            security,
        )
    })
    .await
    .map_err(|e| AppError::internal("PTY_THREAD_ERROR", e.to_string()))??;

    session.hold_until_exit(state.idle_shutdown.begin_request());
    Ok(Json(session.to_response()))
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
    })))
}

async fn close_session(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(session_id): Path<String>,
    Query(q): Query<ClientQuery>,
) -> AppResult<Json<Value>> {
    let raw_client = resolve_client_id(&headers, &q.client_id);
    let client_id = validate_client_id(&raw_client)?.to_string();
    let st = state.clone();
    tokio::task::spawn_blocking(move || st.terminal_manager.remove_owned(&session_id, &client_id))
        .await
        .map_err(|e| AppError::internal("PTY_THREAD_ERROR", e.to_string()))??;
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
    let client_id = resolve_client_id(&headers, &q.client_id);

    let mut upgrade = ws;
    if ready_proto {
        upgrade = upgrade.protocols([TERMINAL_READY_PROTOCOL]);
    }
    Ok(upgrade
        .on_upgrade(move |socket| handle_ws(socket, state, session_id, client_id, binary_mode)))
}

async fn send_ws_error_and_close(
    ws_tx: &mut TerminalWebSocketSink,
    code: &str,
    message: &str,
    close_code: u16,
) {
    let _ = ws_tx
        .send(Message::Text(
            json!({
                "type": "error",
                "code": code,
                "message": message,
            })
            .to_string()
            .into(),
        ))
        .await;
    let _ = ws_tx
        .send(Message::Close(Some(CloseFrame {
            code: close_code,
            reason: message.into(),
        })))
        .await;
}

fn error_payload(err: &AppError, request_id: Option<u64>) -> Value {
    let mut obj = serde_json::Map::new();
    obj.insert("type".to_string(), json!("error"));
    obj.insert("code".to_string(), json!(err.code));
    obj.insert("message".to_string(), json!(err.message));
    if let Some(id) = request_id {
        obj.insert("request_id".to_string(), json!(id));
    }
    Value::Object(obj)
}

async fn write_terminal_input(session: Arc<TerminalSession>, data: Vec<u8>) -> AppResult<()> {
    tokio::task::spawn_blocking(move || session.write_input(&data))
        .await
        .map_err(|e| AppError::internal("TERMINAL_MESSAGE_FAILED", e.to_string()))?
}

struct TerminalAttachment(Arc<TerminalSession>);

impl Drop for TerminalAttachment {
    fn drop(&mut self) {
        // A transport failure starts a recovery lease, unlike an explicit
        // DELETE which terminates the PTY immediately.
        self.0.detach();
    }
}

async fn handle_ws(
    socket: WebSocket,
    state: Arc<AppState>,
    session_id: String,
    client_id: String,
    binary_mode: bool,
) {
    let (sink, mut ws_rx) = socket.split();
    let mut ws_tx = TerminalWebSocketSink { inner: sink, failed: false };
    if let Err(err) = validate_client_id(&client_id) {
        send_ws_error_and_close(
            &mut ws_tx,
            &err.code,
            &err.message,
            WS_CLOSE_POLICY_VIOLATION,
        )
        .await;
        return;
    }
    if !state.settings.terminal.enabled {
        send_ws_error_and_close(
            &mut ws_tx,
            "TERMINAL_DISABLED",
            "Terminal is disabled in server configuration",
            WS_CLOSE_POLICY_VIOLATION,
        )
        .await;
        return;
    }

    let session = match state.terminal_manager.get_owned(&session_id, &client_id) {
        Ok(s) => s,
        Err(err) => {
            send_ws_error_and_close(
                &mut ws_tx,
                &err.code,
                &err.message,
                WS_CLOSE_POLICY_VIOLATION,
            )
            .await;
            return;
        }
    };

    let (ev_tx, mut ev_rx) = mpsc::channel::<TerminalEvent>(TERMINAL_EVENT_CAPACITY);
    if let Err(reason) = session.try_attach(ev_tx) {
        let (code, message, close) = match reason {
            TerminalAttachError::Unavailable => (
                "TERMINAL_SESSION_NOT_FOUND",
                "Terminal session not found or its reconnect window has expired",
                WS_CLOSE_POLICY_VIOLATION,
            ),
            TerminalAttachError::Attached => (
                "TERMINAL_SESSION_ATTACHED",
                "Terminal session is already attached by another client",
                WS_CLOSE_TRY_AGAIN_LATER,
            ),
        };
        send_ws_error_and_close(&mut ws_tx, code, message, close).await;
        return;
    }

    let _attachment = TerminalAttachment(session.clone());
    let _active_terminal = state.idle_shutdown.begin_request();
    if ws_tx
        .send(Message::Text(json!({ "type": "ready" }).to_string().into()))
        .await
        .is_err()
    {
        return;
    }

    let mut last_received = tokio::time::Instant::now();
    let mut heartbeat = tokio::time::interval_at(
        last_received + WS_HEARTBEAT_INTERVAL,
        WS_HEARTBEAT_INTERVAL,
    );
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        tokio::select! {
            _ = heartbeat.tick() => {
                // WebSocket clients answer ping independently of the browser
                // tab's JS timers. Detect a dead TCP peer even for a quiet PTY.
                if last_received.elapsed() >= WS_HEARTBEAT_TIMEOUT
                    || ws_tx.send(Message::Ping(axum::body::Bytes::new())).await.is_err()
                {
                    break;
                }
            }
            ev_opt = ev_rx.recv() => {
                let Some(ev) = ev_opt else {
                    break;
                };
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
                        if ws_tx
                            .send(Message::Text(json!({ "type": "cwd", "path": path }).to_string().into()))
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                    TerminalEvent::CwdSyncResult { request_id, path } => {
                        if ws_tx
                            .send(Message::Text(json!({
                                "type": "cwd_sync_result",
                                "request_id": request_id,
                                "path": path,
                            }).to_string().into()))
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                    TerminalEvent::CommandDone { seq, path } => {
                        if ws_tx
                            .send(Message::Text(json!({
                                "type": "command_done",
                                "seq": seq,
                                "path": path,
                            }).to_string().into()))
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                    TerminalEvent::TransferRequest(req) => {
                        if ws_tx
                            .send(Message::Text(req.to_message().to_string().into()))
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                    TerminalEvent::Error { code, message } => {
                        if ws_tx
                            .send(Message::Text(json!({
                                "type": "error",
                                "code": code,
                                "message": message,
                            }).to_string().into()))
                            .await
                            .is_err()
                        {
                            break;
                        }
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
                if matches!(&incoming, Some(Ok(_))) {
                    last_received = tokio::time::Instant::now();
                }
                match incoming {
                    Some(Ok(Message::Binary(data))) => {
                        if let Err(err) = write_terminal_input(session.clone(), data.to_vec()).await {
                            let _ = ws_tx
                                .send(Message::Text(error_payload(&err, None).to_string().into()))
                                .await;
                        }
                    }
                    Some(Ok(Message::Text(text))) => {
                        let val = match serde_json::from_str::<Value>(&text) {
                            Ok(v) => v,
                            Err(_) => {
                                let _ = ws_tx
                                    .send(Message::Text(json!({
                                        "type": "error",
                                        "code": "INVALID_MESSAGE",
                                        "message": "Invalid terminal JSON message",
                                    }).to_string().into()))
                                    .await;
                                continue;
                            }
                        };
                        let Some(obj) = val.as_object() else {
                            let _ = ws_tx
                                .send(Message::Text(json!({
                                    "type": "error",
                                    "code": "INVALID_MESSAGE",
                                    "message": "Message must be an object",
                                }).to_string().into()))
                                .await;
                            continue;
                        };
                        if let Err((err, request_id)) = handle_client_message(&state, &session, obj, &mut ws_tx).await {
                            let _ = ws_tx
                                .send(Message::Text(error_payload(&err, request_id).to_string().into()))
                                .await;
                        }
                    }
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                    _ => {}
                }
            }
        }
        if ws_tx.failed {
            break;
        }
    }

}

async fn handle_client_message(
    state: &Arc<AppState>,
    session: &Arc<TerminalSession>,
    obj: &serde_json::Map<String, Value>,
    ws_tx: &mut TerminalWebSocketSink,
) -> Result<(), (AppError, Option<u64>)> {
    let msg_type = obj.get("type").and_then(|v| v.as_str());
    let request_id: Option<u64>;

    match msg_type {
        Some("input") => {
            let Some(data) = obj.get("data").and_then(|v| v.as_str()) else {
                return Err((
                    AppError::bad_request("INVALID_INPUT", "Terminal input must be a string"),
                    None,
                ));
            };
            write_terminal_input(session.clone(), data.as_bytes().to_vec())
                .await
                .map_err(|e| (e, None))?;
        }
        Some("resize") => {
            let rows = obj
                .get("rows")
                .and_then(|v| v.as_i64())
                .unwrap_or(30)
                .clamp(2, 200) as u16;
            let cols = obj
                .get("cols")
                .and_then(|v| v.as_i64())
                .unwrap_or(120)
                .clamp(20, 500) as u16;
            let s = session.clone();
            tokio::task::spawn_blocking(move || s.resize(rows, cols))
                .await
                .map_err(|e| {
                    (
                        AppError::internal("TERMINAL_MESSAGE_FAILED", e.to_string()),
                        None,
                    )
                })?
                .map_err(|e| (e, None))?;
        }
        Some(t @ ("queue_cwd" | "sync_cwd")) => {
            let min_id: u64 = if t == "queue_cwd" { 1 } else { 0 };
            let sync_id = match obj.get("request_id") {
                None if t == "sync_cwd" => 0,
                Some(v) => match v.as_u64() {
                    Some(n) if n >= min_id && n <= MAX_JS_SAFE_INT => n,
                    _ => {
                        return Err((
                            AppError::bad_request(
                                "INVALID_REQUEST_ID",
                                "Invalid terminal cwd request id",
                            ),
                            None,
                        ));
                    }
                },
                None => {
                    return Err((
                        AppError::bad_request(
                            "INVALID_REQUEST_ID",
                            "Invalid terminal cwd request id",
                        ),
                        None,
                    ));
                }
            };
            request_id = if sync_id > 0 { Some(sync_id) } else { None };
            let Some(raw_path) = obj.get("path").and_then(|v| v.as_str()) else {
                return Err((
                    AppError::bad_request("INVALID_PATH", "Terminal cwd path must be a string"),
                    request_id,
                ));
            };
            if !state.settings.terminal.allow_sync_cwd {
                return Err((
                    AppError::forbidden(
                        "TERMINAL_SYNC_DISABLED",
                        "Terminal cwd sync is disabled in server configuration",
                    ),
                    request_id,
                ));
            }
            let resolved = state
                .security
                .resolve_path(Some(raw_path))
                .map_err(|e| (e, request_id))?;
            if !resolved.is_dir() {
                return Err((
                    AppError::bad_request(
                        "NOT_A_DIRECTORY",
                        format!("Terminal cwd is not a directory: {}", resolved.display()),
                    ),
                    request_id,
                ));
            }
            let s = session.clone();
            tokio::task::spawn_blocking(move || s.queue_cwd(&resolved, sync_id))
                .await
                .map_err(|e| {
                    (
                        AppError::internal("TERMINAL_MESSAGE_FAILED", e.to_string()),
                        request_id,
                    )
                })?
                .map_err(|e| (e, request_id))?;
        }
        Some("cancel_cwd") => {
            let Some(sync_id) = obj
                .get("request_id")
                .and_then(|v| v.as_u64())
                .filter(|&n| n >= 1 && n <= MAX_JS_SAFE_INT)
            else {
                return Err((
                    AppError::bad_request("INVALID_REQUEST_ID", "Invalid terminal cwd request id"),
                    None,
                ));
            };
            request_id = Some(sync_id);
            let s = session.clone();
            let cancelled = tokio::task::spawn_blocking(move || s.cancel_cwd(sync_id))
                .await
                .map_err(|e| {
                    (
                        AppError::internal("TERMINAL_MESSAGE_FAILED", e.to_string()),
                        request_id,
                    )
                })?;
            let _ = ws_tx
                .send(Message::Text(
                    json!({
                        "type": "cwd_sync_cancelled",
                        "request_id": sync_id,
                        "cancelled": cancelled,
                    })
                    .to_string()
                    .into(),
                ))
                .await;
        }
        Some("transfer_result") => {
            let Some(transfer_id) = obj
                .get("transfer_id")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(str::to_string)
            else {
                return Err((
                    AppError::bad_request("INVALID_TRANSFER", "Terminal transfer id is required"),
                    None,
                ));
            };
            let success = obj
                .get("success")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let message = match obj.get("message") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => Some(s.clone()),
                Some(_) => {
                    return Err((
                        AppError::bad_request(
                            "INVALID_TRANSFER",
                            "Terminal transfer message must be a string",
                        ),
                        None,
                    ));
                }
            };
            let s = session.clone();
            let output = tokio::task::spawn_blocking(move || {
                s.format_transfer_result(&transfer_id, success, message.as_deref())
            })
            .await
            .map_err(|e| {
                (
                    AppError::internal("TERMINAL_MESSAGE_FAILED", e.to_string()),
                    None,
                )
            })?
            .map_err(|e| (e, None))?;
            let _ = ws_tx
                .send(Message::Text(
                    json!({ "type": "output", "data": output })
                        .to_string()
                        .into(),
                ))
                .await;
        }
        other => {
            let shown = other.unwrap_or("None");
            return Err((
                AppError::bad_request(
                    "INVALID_MESSAGE_TYPE",
                    format!("Unsupported terminal message type: {shown}"),
                ),
                None,
            ));
        }
    }
    Ok(())
}

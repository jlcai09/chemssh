use std::io::Write;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::body::{to_bytes, Body};
use axum::extract::{Request, State};
use axum::http::header::{
    self, ACCEPT_ENCODING, ACCESS_CONTROL_ALLOW_CREDENTIALS, ACCESS_CONTROL_ALLOW_HEADERS,
    ACCESS_CONTROL_ALLOW_METHODS, ACCESS_CONTROL_ALLOW_ORIGIN, CONTENT_ENCODING, CONTENT_LENGTH,
    CONTENT_TYPE, COOKIE, SET_COOKIE, VARY,
};
use axum::http::{HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use tokio::sync::Notify;

use crate::error::AppError;
use crate::state::AppState;

pub const TOKEN_COOKIE_NAME: &str = "chemssh_token";
pub const TOKEN_HEADER_NAME: &str = "x-chemssh-token";

fn unix_ms_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn is_health_exempt(method: &Method, path: &str) -> bool {
    (method == Method::GET || method == Method::HEAD) && path == "/api/system/health"
}

fn extract_query_param(query: Option<&str>, keys: &[&str]) -> Option<String> {
    let q = query?;
    for pair in q.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if keys.contains(&k) && !v.is_empty() {
                return Some(urlencoding::decode(v).map(|s| s.into_owned()).unwrap_or_else(|_| v.to_string()));
            }
        }
    }
    None
}

fn extract_cookie(cookie_header: Option<&str>, name: &str) -> Option<String> {
    let header = cookie_header?;
    for part in header.split(';') {
        let trimmed = part.trim();
        if let Some((k, v)) = trimmed.split_once('=') {
            if k.trim() == name && !v.trim().is_empty() {
                return Some(v.trim().to_string());
            }
        }
    }
    None
}

fn is_https_request(req: &Request) -> bool {
    if req.uri().scheme_str() == Some("https") {
        return true;
    }
    req.headers()
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.eq_ignore_ascii_case("https"))
        .unwrap_or(false)
}

fn append_cors_headers(resp: &mut Response, origin: Option<&str>, allowed_origins: &[String]) {
    let Some(origin) = origin else { return };
    if allowed_origins.iter().any(|o| o == "*" || o == origin) {
        if let Ok(val) = HeaderValue::from_str(origin) {
            resp.headers_mut().insert(ACCESS_CONTROL_ALLOW_ORIGIN, val);
            resp.headers_mut()
                .insert(ACCESS_CONTROL_ALLOW_CREDENTIALS, HeaderValue::from_static("true"));
            resp.headers_mut().insert(
                ACCESS_CONTROL_ALLOW_HEADERS,
                HeaderValue::from_static("Authorization, Content-Type, X-ChemSSH-Token"),
            );
            resp.headers_mut().insert(
                ACCESS_CONTROL_ALLOW_METHODS,
                HeaderValue::from_static("GET, POST, PUT, PATCH, DELETE, OPTIONS"),
            );
            resp.headers_mut().insert(VARY, HeaderValue::from_static("Origin"));
        }
    }
}

pub async fn token_auth_middleware(
    State(state): State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Response {
    if !state.settings.security.enable_token {
        return next.run(req).await;
    }
    let path = req.uri().path().to_string();
    let method = req.method().clone();
    if !path.starts_with("/api") || method == Method::OPTIONS || is_health_exempt(&method, &path) {
        return next.run(req).await;
    }

    let expected = state.settings.security.token.as_bytes();
    let bearer = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer ").or_else(|| s.strip_prefix("bearer ")))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let x_token = req
        .headers()
        .get(TOKEN_HEADER_NAME)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let query_token = extract_query_param(req.uri().query(), &["token", "access_token"]);
    let cookie_token = req
        .headers()
        .get(COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| extract_cookie(Some(s), TOKEN_COOKIE_NAME));

    let presented = bearer
        .as_deref()
        .or(x_token.as_deref())
        .or(query_token.as_deref())
        .or(cookie_token.as_deref());

    let origin = req
        .headers()
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .map(ToOwned::to_owned);

    match presented {
        Some(tok) if constant_time_eq(tok.as_bytes(), expected) => {
            let need_cookie = query_token.is_some() && cookie_token.as_deref() != Some(tok);
            let secure = is_https_request(&req);
            let mut resp = next.run(req).await;
            if need_cookie {
                let samesite = if secure { "Strict" } else { "Lax" };
                let secure_flag = if secure { "; Secure" } else { "" };
                let cookie = format!(
                    "{TOKEN_COOKIE_NAME}={tok}; Path=/api; HttpOnly; SameSite={samesite}{secure_flag}"
                );
                if let Ok(val) = HeaderValue::from_str(&cookie) {
                    resp.headers_mut().append(SET_COOKIE, val);
                }
            }
            resp
        }
        _ => {
            let mut resp = AppError::new("UNAUTHORIZED", "Invalid or missing token", StatusCode::UNAUTHORIZED)
                .into_response();
            append_cors_headers(&mut resp, origin.as_deref(), &state.settings.server.cors_origins);
            resp
        }
    }
}

#[derive(Debug)]
pub struct IdleShutdownManager {
    timeout_secs: u64,
    last_activity_ms: AtomicI64,
    shutdown_notify: Notify,
}

impl IdleShutdownManager {
    pub fn new(timeout_secs: u64) -> Self {
        Self {
            timeout_secs,
            last_activity_ms: AtomicI64::new(unix_ms_now()),
            shutdown_notify: Notify::new(),
        }
    }

    pub fn touch(&self) {
        self.last_activity_ms.store(unix_ms_now(), Ordering::Relaxed);
    }

    pub fn timeout_secs(&self) -> u64 {
        self.timeout_secs
    }

    pub async fn wait_for_idle(&self) {
        if self.timeout_secs == 0 {
            self.shutdown_notify.notified().await;
            return;
        }
        let interval_secs = (self.timeout_secs as f64 / 10.0).clamp(1.0, 30.0);
        let interval = Duration::from_secs_f64(interval_secs);
        let timeout_ms = (self.timeout_secs as i64) * 1000;
        loop {
            tokio::select! {
                _ = tokio::time::sleep(interval) => {
                    let idle = unix_ms_now() - self.last_activity_ms.load(Ordering::Relaxed);
                    if idle >= timeout_ms {
                        tracing::info!("Idle shutdown threshold ({}s) reached; shutting down", self.timeout_secs);
                        return;
                    }
                }
                _ = self.shutdown_notify.notified() => return,
            }
        }
    }
}

pub async fn idle_shutdown_middleware(
    State(state): State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Response {
    if !is_health_exempt(req.method(), req.uri().path()) {
        state.idle_shutdown.touch();
    }
    next.run(req).await
}

pub async fn structure_concurrency_middleware(
    State(state): State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Response {
    let path = req.uri().path().to_string();
    let permit = if path == "/api/queue/vasp-stats" {
        Some(state.sem_vasp_stats.clone().acquire_owned().await)
    } else if path.starts_with("/api/structures/")
        && (path.ends_with(".stream") || path.ends_with(".bin-stream"))
    {
        Some(state.sem_structure_streams.clone().acquire_owned().await)
    } else if path.starts_with("/api/structures/") {
        Some(state.sem_structure_reads.clone().acquire_owned().await)
    } else {
        None
    };

    let _guard = match permit {
        Some(Ok(g)) => Some(g),
        Some(Err(_)) => {
            return AppError::internal("CONCURRENCY_ERROR", "semaphore closed").into_response();
        }
        None => None,
    };
    next.run(req).await
}

fn accepts_brotli(req: &Request) -> bool {
    req.headers()
        .get(ACCEPT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .map(|s| {
            s.split(',').any(|part| {
                let mut iter = part.trim().split(';');
                let enc = iter.next().unwrap_or("").trim();
                if !enc.eq_ignore_ascii_case("br") {
                    return false;
                }
                !iter.any(|p| p.trim().eq_ignore_ascii_case("q=0"))
            })
        })
        .unwrap_or(false)
}

fn should_brotli_content_type(ct: &str) -> bool {
    let lower = ct.to_ascii_lowercase();
    lower.starts_with("application/json")
        || lower.starts_with("application/octet-stream")
        || lower.starts_with("text/")
        || lower.starts_with("application/javascript")
        || lower.starts_with("application/xml")
}

pub async fn brotli_middleware(
    State(state): State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Response {
    if !state.settings.compression.brotli.enabled || !accepts_brotli(&req) {
        return next.run(req).await;
    }
    let path = req.uri().path().to_string();
    // Skip WebSocket, SSE, and already-streaming endpoints.
    if path.starts_with("/api/terminal/ws")
        || path.ends_with(".stream")
        || path.ends_with(".bin-stream")
    {
        return next.run(req).await;
    }

    let resp = next.run(req).await;
    if resp.headers().contains_key(CONTENT_ENCODING) || resp.status() != StatusCode::OK {
        return resp;
    }
    let ct = resp
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    if !should_brotli_content_type(&ct) {
        return resp;
    }
    // Avoid buffering huge binary downloads (> 16 MiB) in memory.
    if let Some(len) = resp
        .headers()
        .get(CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<usize>().ok())
        && len > 16 * 1024 * 1024
    {
        return resp;
    }

    let (mut parts, body) = resp.into_parts();
    let Ok(bytes) = to_bytes(body, 16 * 1024 * 1024).await else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    if bytes.len() < 1024 {
        return Response::from_parts(parts, Body::from(bytes));
    }

    let level = state.settings.compression.brotli.level.clamp(1, 11);
    let mut compressed = Vec::with_capacity(bytes.len() / 2);
    {
        let mut writer = brotli::CompressorWriter::new(&mut compressed, 4096, level, 22);
        if writer.write_all(&bytes).is_err() || writer.flush().is_err() {
            return Response::from_parts(parts, Body::from(bytes));
        }
    }
    if compressed.len() >= bytes.len() {
        return Response::from_parts(parts, Body::from(bytes));
    }

    parts.headers.insert(CONTENT_ENCODING, HeaderValue::from_static("br"));
    parts.headers.insert(
        CONTENT_LENGTH,
        HeaderValue::from_str(&compressed.len().to_string()).expect("valid len"),
    );
    parts.headers.append(VARY, HeaderValue::from_static("Accept-Encoding"));
    Response::from_parts(parts, Body::from(compressed))
}

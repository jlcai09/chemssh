use std::io::Write;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::body::{Body, Bytes};
use axum::extract::{Request, State};
use axum::http::header::{
    self, ACCEPT_ENCODING, ACCESS_CONTROL_ALLOW_CREDENTIALS, ACCESS_CONTROL_ALLOW_HEADERS,
    ACCESS_CONTROL_ALLOW_METHODS, ACCESS_CONTROL_ALLOW_ORIGIN, CONTENT_ENCODING, CONTENT_LENGTH,
    CONTENT_TYPE, COOKIE, SET_COOKIE, VARY, WWW_AUTHENTICATE,
};
use axum::http::{HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt;
use tokio::sync::Notify;

use crate::error::AppError;
use crate::state::AppState;

pub const TOKEN_COOKIE_NAME: &str = "chemssh_token";
pub const TOKEN_HEADER_NAME: &str = "x-chemssh-token";

fn bearer_token(header: &str) -> Option<&str> {
    let (scheme, token) = header.split_once(' ')?;
    let token = token.trim();
    (scheme.eq_ignore_ascii_case("bearer") && !token.is_empty()).then_some(token)
}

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
                HeaderValue::from_static(
                    "Authorization, Content-Type, X-ChemSSH-Token, X-ChemSSH-Client-Id, X-ChemSSH-Cache-Scope",
                ),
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
        .and_then(bearer_token)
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
            // Set session cookie when authenticated via any non-cookie source (header or query)
            // so subsequent browser/asset/WebSocket requests don't need to re-send credentials.
            let from_non_cookie = bearer.is_some() || x_token.is_some() || query_token.is_some();
            let need_cookie = from_non_cookie && cookie_token.as_deref() != Some(tok);
            let secure = is_https_request(&req);
            let mut resp = next.run(req).await;
            if need_cookie {
                let secure_flag = if secure { "; Secure" } else { "" };
                let cookie = format!(
                    "{TOKEN_COOKIE_NAME}={tok}; Path=/api; HttpOnly; SameSite=Strict{secure_flag}"
                );
                if let Ok(val) = HeaderValue::from_str(&cookie) {
                    resp.headers_mut().append(SET_COOKIE, val);
                }
            }
            resp
        }
        _ => {
            // Note: axum middleware runs before WebSocket upgrade handshakes, so WS clients
            // receive HTTP 401 here. Closing with WS code 1008 requires handling inside the
            // terminal WebSocket handler itself (`api/terminal.rs`).
            let mut resp = AppError::new(
                "AUTH_REQUIRED",
                "Invalid or missing token",
                StatusCode::UNAUTHORIZED,
            )
            .into_response();
            resp.headers_mut()
                .insert(WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
            append_cors_headers(&mut resp, origin.as_deref(), &state.settings.server.cors_origins);
            resp
        }
    }
}

#[derive(Debug)]
pub struct IdleShutdownManager {
    timeout_secs: u64,
    last_activity_ms: AtomicI64,
    active_requests: AtomicUsize,
    shutdown_notify: Notify,
}

pub struct ActiveRequestGuard {
    manager: Arc<IdleShutdownManager>,
}

impl Drop for ActiveRequestGuard {
    fn drop(&mut self) {
        // Publish the completion timestamp before the final active count can reach zero.
        self.manager.touch();
        self.manager.active_requests.fetch_sub(1, Ordering::AcqRel);
    }
}

impl IdleShutdownManager {
    pub fn new(timeout_secs: u64) -> Self {
        Self {
            timeout_secs,
            last_activity_ms: AtomicI64::new(unix_ms_now()),
            active_requests: AtomicUsize::new(0),
            shutdown_notify: Notify::new(),
        }
    }

    pub fn touch(&self) {
        self.last_activity_ms.store(unix_ms_now(), Ordering::Relaxed);
    }

    pub fn begin_request(self: &Arc<Self>) -> ActiveRequestGuard {
        self.active_requests.fetch_add(1, Ordering::AcqRel);
        self.touch();
        ActiveRequestGuard {
            manager: Arc::clone(self),
        }
    }

    pub fn active_requests(&self) -> usize {
        self.active_requests.load(Ordering::Acquire)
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
                    if self.active_requests.load(Ordering::Acquire) > 0 {
                        continue;
                    }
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

// Retain the allowance across response streaming, but do not alter HTTP size
// hints or discard trailers. Dropping an abandoned body also releases the guard.
struct GuardedBody<G> {
    inner: Body,
    guard: Option<G>,
}

impl<G: Unpin> http_body::Body for GuardedBody<G> {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<http_body::Frame<Self::Data>, Self::Error>>> {
        let this = self.get_mut();
        let result = std::pin::Pin::new(&mut this.inner).poll_frame(cx);
        if matches!(result, std::task::Poll::Ready(None | Some(Err(_)))) {
            this.guard.take();
        }
        result
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> http_body::SizeHint {
        self.inner.size_hint()
    }
}

fn guard_response(resp: Response, guard: impl Send + Unpin + 'static) -> Response {
    use http_body::Body as _;
    if resp.body().is_end_stream() {
        return resp;
    }
    let (parts, inner) = resp.into_parts();
    Response::from_parts(parts, Body::new(GuardedBody { inner, guard: Some(guard) }))
}

pub async fn idle_shutdown_middleware(
    State(state): State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Response {
    if is_health_exempt(req.method(), req.uri().path()) {
        return next.run(req).await;
    }
    let guard = state.idle_shutdown.begin_request();
    guard_response(next.run(req).await, guard)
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

    let guard = match permit {
        Some(Ok(g)) => Some(g),
        Some(Err(_)) => {
            return AppError::internal("CONCURRENCY_ERROR", "semaphore closed").into_response();
        }
        None => None,
    };
    let resp = next.run(req).await;
    match guard {
        Some(guard) => guard_response(resp, guard),
        None => resp,
    }
}

const MAX_BROTLI_BYTES: usize = 16 * 1024 * 1024;

fn parse_quality<'a>(params: impl Iterator<Item = &'a str>) -> f32 {
    for p in params {
        if let Some((k, v)) = p.trim().split_once('=') {
            if k.trim().eq_ignore_ascii_case("q") {
                return v.trim().parse::<f32>().ok().unwrap_or(0.0).clamp(0.0, 1.0);
            }
        }
    }
    1.0
}

fn accepts_brotli(req: &Request) -> bool {
    let mut br_q: Option<f32> = None;
    let mut star_q: Option<f32> = None;
    for header_val in req.headers().get_all(ACCEPT_ENCODING) {
        let Ok(s) = header_val.to_str() else { continue };
        for part in s.split(',') {
            let mut iter = part.trim().split(';');
            let enc = iter.next().unwrap_or("").trim();
            if enc.eq_ignore_ascii_case("br") {
                br_q = Some(parse_quality(iter));
            } else if enc == "*" {
                star_q = Some(parse_quality(iter));
            }
        }
    }
    br_q.or(star_q).unwrap_or(0.0) > 0.0
}

fn should_brotli_content_type(ct: &str) -> bool {
    let mime = ct
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    mime.starts_with("text/")
        || mime.ends_with("+json")
        || mime.ends_with("+xml")
        || matches!(
            mime.as_str(),
            "application/json"
                | "application/javascript"
                | "application/xml"
                | "application/octet-stream"
                | "image/svg+xml"
        )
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
        && len > MAX_BROTLI_BYTES
    {
        return resp;
    }

    let (mut parts, body) = resp.into_parts();
    let mut stream = body.into_data_stream();
    let mut bytes = Vec::new();
    while let Some(item) = stream.next().await {
        match item {
            Ok(chunk) => {
                if bytes.len().saturating_add(chunk.len()) > MAX_BROTLI_BYTES {
                    // Pass through uncompressed instead of failing with HTTP 500.
                    let prefix = Bytes::from(bytes);
                    let replay = futures_util::stream::iter([Ok(prefix), Ok(chunk)]).chain(stream);
                    return Response::from_parts(parts, Body::from_stream(replay));
                }
                bytes.extend_from_slice(&chunk);
            }
            Err(err) => {
                let prefix = Bytes::from(bytes);
                let replay = futures_util::stream::iter([Ok(prefix), Err(err)]).chain(stream);
                return Response::from_parts(parts, Body::from_stream(replay));
            }
        }
    }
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

#[cfg(test)]
mod lifetime_tests {
    use super::*;

    #[tokio::test]
    async fn response_guard_survives_headers_and_drops_at_end_or_disconnect() {
        let idle = Arc::new(IdleShutdownManager::new(60));
        let pending = Body::from_stream(futures_util::stream::pending::<Result<Bytes, std::io::Error>>());
        let response = guard_response(Response::new(pending), idle.begin_request());
        assert_eq!(idle.active_requests(), 1);
        drop(response);
        assert_eq!(idle.active_requests(), 0);

        let sem = Arc::new(tokio::sync::Semaphore::new(1));
        let body = Body::from("sample");
        let guarded = guard_response(Response::new(body), sem.clone().acquire_owned().await.unwrap());
        assert_eq!(sem.available_permits(), 0);
        use http_body::Body as _;
        assert_eq!(guarded.body().size_hint().exact(), Some(6));
        assert_eq!(axum::body::to_bytes(guarded.into_body(), 6).await.unwrap(), "sample");
        assert_eq!(sem.available_permits(), 1);
    }

    #[test]
    fn bearer_scheme_is_ascii_case_insensitive() {
        assert_eq!(bearer_token("BEARER abc"), Some("abc"));
        assert_eq!(bearer_token("bEaReR abc"), Some("abc"));
        assert_eq!(bearer_token("Basic abc"), None);
        assert_eq!(bearer_token("Bearer  "), None);
    }
}

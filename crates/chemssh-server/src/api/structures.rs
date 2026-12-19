use std::io::Write;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Query, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_ENCODING, CONTENT_TYPE, VARY};
use axum::http::{HeaderMap, HeaderValue};
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use futures_util::stream;
use serde::Deserialize;
use serde_json::{json, Value};
use strucio_wire::{
    encode_cws_chunk, encode_cws_done, encode_cws_error, encode_cws_header, PositionCodec,
};

use crate::error::{AppError, AppResult};
use crate::services::structure_service::{
    encode_cwb1_chunk, evaluate_dynamic_display, frequencies_json, metrics, open_reader, preview,
    query_fragments, read_frame_chunk, read_single_frame, volume_binary, AseDynamicDisplayRequest,
    AseFragmentRequest,
};
use crate::state::AppState;

pub const CWB1_MEDIA_TYPE: &str = "application/x-chemssh-structure-batch";
pub const CWS1_MEDIA_TYPE: &str = "application/x-chemssh-structure-stream";

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/frequencies", get(get_frequencies))
        .route("/volume", get(get_volume))
        .route("/ase/preview", get(ase_preview))
        .route("/ase/metrics", get(ase_metrics))
        .route("/ase/frame", get(ase_frame))
        .route("/ase/frames", get(ase_frames))
        .route("/ase/frames.bin", get(ase_frames_bin))
        .route("/ase/frames.stream", get(ase_frames_stream))
        .route("/ase/frames.bin-stream", get(ase_frames_bin_stream))
        .route("/ase/fragments", post(ase_fragments))
        .route("/ase/dynamic-display", post(ase_dynamic_display))
}

#[derive(Debug, Deserialize)]
struct PathForceQuery {
    path: String,
    #[serde(default)]
    force: bool,
}

#[derive(Debug, Deserialize)]
struct PreviewQuery {
    path: String,
    #[serde(default)]
    format: Option<String>,
    #[serde(default)]
    force: bool,
}

#[derive(Debug, Deserialize)]
struct MetricsQuery {
    path: String,
    #[serde(default)]
    format: Option<String>,
    #[serde(default)]
    force: bool,
    #[serde(default = "default_max_points")]
    max_points: usize,
}

fn default_max_points() -> usize {
    2000
}

#[derive(Debug, Deserialize)]
struct FrameQuery {
    path: String,
    #[serde(default, alias = "index")]
    frame_index: usize,
    #[serde(default)]
    format: Option<String>,
    #[serde(default)]
    force: bool,
}

#[derive(Debug, Deserialize)]
struct FramesQuery {
    path: String,
    #[serde(default)]
    start: usize,
    #[serde(default = "default_count")]
    count: usize,
    #[serde(default = "default_stride")]
    stride: usize,
    #[serde(default)]
    format: Option<String>,
    #[serde(default)]
    force: bool,
    #[serde(default)]
    codec: Option<String>,
    #[serde(default)]
    chunk_frames: Option<usize>,
}

fn default_count() -> usize {
    32
}

fn default_stride() -> usize {
    1
}

fn resolve_codec(raw: Option<&str>) -> PositionCodec {
    raw.and_then(PositionCodec::parse_name)
        .unwrap_or(PositionCodec::QDelta16)
}

fn accepts_brotli(headers: &HeaderMap) -> bool {
    headers
        .get(axum::http::header::ACCEPT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.split(',').any(|p| p.trim().starts_with("br")))
        .unwrap_or(false)
}

fn compress_brotli_if_helpful(bytes: &[u8], level: u32) -> Option<Vec<u8>> {
    if bytes.len() < 1024 {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    {
        let mut w = brotli::CompressorWriter::new(&mut out, 4096, level.clamp(1, 11), 22);
        w.write_all(bytes).ok()?;
        w.flush().ok()?;
    }
    (out.len() < bytes.len()).then_some(out)
}

async fn get_frequencies(
    State(state): State<Arc<AppState>>,
    Query(q): Query<PathForceQuery>,
) -> AppResult<Response> {
    let val = tokio::task::spawn_blocking(move || {
        frequencies_json(&state.security, &state.settings, &q.path, q.force, None)
    })
    .await
    .map_err(|e| AppError::internal("TASK_JOIN_ERROR", e.to_string()))??;
    let body = serde_json::to_vec(&val)
        .map_err(|e| AppError::internal("JSON_ERROR", e.to_string()))?;
    let mut resp = Response::new(Body::from(body));
    resp.headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    resp.headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(resp)
}

async fn get_volume(
    State(state): State<Arc<AppState>>,
    Query(q): Query<PathForceQuery>,
) -> AppResult<Response> {
    let data = tokio::task::spawn_blocking(move || {
        volume_binary(&state.security, &state.settings, &q.path, q.force, None)
    })
    .await
    .map_err(|e| AppError::internal("TASK_JOIN_ERROR", e.to_string()))??;
    let mut resp = Response::new(Body::from(data));
    resp.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    resp.headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(resp)
}

async fn ase_preview(
    State(state): State<Arc<AppState>>,
    Query(q): Query<PreviewQuery>,
) -> AppResult<Json<Value>> {
    let resp = tokio::task::spawn_blocking(move || {
        preview(
            &state.security,
            &state.settings,
            &q.path,
            q.format.as_deref(),
            q.force,
            None,
        )
    })
    .await
    .map_err(|e| AppError::internal("TASK_JOIN_ERROR", e.to_string()))??;
    Ok(Json(serde_json::to_value(resp).unwrap_or(json!({}))))
}

async fn ase_metrics(
    State(state): State<Arc<AppState>>,
    Query(q): Query<MetricsQuery>,
) -> AppResult<Json<Value>> {
    let resp = tokio::task::spawn_blocking(move || {
        metrics(
            &state.security,
            &state.settings,
            &q.path,
            q.format.as_deref(),
            q.force,
            q.max_points,
            None,
        )
    })
    .await
    .map_err(|e| AppError::internal("TASK_JOIN_ERROR", e.to_string()))??;
    Ok(Json(serde_json::to_value(resp).unwrap_or(json!({}))))
}

async fn ase_frame(
    State(state): State<Arc<AppState>>,
    Query(q): Query<FrameQuery>,
) -> AppResult<Json<Value>> {
    let resp = tokio::task::spawn_blocking(move || {
        read_single_frame(
            &state.security,
            &state.settings,
            &q.path,
            q.frame_index,
            q.format.as_deref(),
            q.force,
            None,
        )
    })
    .await
    .map_err(|e| AppError::internal("TASK_JOIN_ERROR", e.to_string()))??;
    Ok(Json(serde_json::to_value(resp).unwrap_or(json!({}))))
}

async fn ase_frames(
    State(state): State<Arc<AppState>>,
    Query(q): Query<FramesQuery>,
) -> AppResult<Json<Value>> {
    let resp = tokio::task::spawn_blocking(move || {
        read_frame_chunk(
            &state.security,
            &state.settings,
            &q.path,
            q.start,
            q.count,
            q.stride,
            q.format.as_deref(),
            q.force,
            None,
        )
    })
    .await
    .map_err(|e| AppError::internal("TASK_JOIN_ERROR", e.to_string()))??;
    Ok(Json(serde_json::to_value(resp).unwrap_or(json!({}))))
}

async fn ase_frames_bin(
    State(state): State<Arc<AppState>>,
    Query(q): Query<FramesQuery>,
) -> AppResult<Response> {
    let codec = resolve_codec(q.codec.as_deref());
    let stride = q.stride.max(1);
    let count = q
        .count
        .clamp(1, state.settings.viewer.ase.stream_chunk_frames);
    let bytes = tokio::task::spawn_blocking(move || -> AppResult<Vec<u8>> {
        let (path, reader, _) = open_reader(
            &state.security,
            &state.settings,
            &q.path,
            q.format.as_deref(),
            q.force,
            None,
        )?;
        let (encoded, _) = encode_cwb1_chunk(&reader, &path, q.start, count, stride, codec, None)?;
        Ok(encoded)
    })
    .await
    .map_err(|e| AppError::internal("TASK_JOIN_ERROR", e.to_string()))??;
    let mut resp = Response::new(Body::from(bytes));
    resp.headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static(CWB1_MEDIA_TYPE));
    resp.headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(resp)
}

async fn ase_frames_stream(
    State(state): State<Arc<AppState>>,
    Query(q): Query<FramesQuery>,
) -> AppResult<Response> {
    let chunk_size = q
        .chunk_frames
        .unwrap_or(state.settings.viewer.ase.binary_chunk_frames)
        .clamp(1, state.settings.viewer.ase.stream_chunk_frames);
    let stride = q.stride.max(1);
    let codec = resolve_codec(q.codec.as_deref());
    let opened = tokio::task::spawn_blocking(move || {
        open_reader(
            &state.security,
            &state.settings,
            &q.path,
            q.format.as_deref(),
            q.force,
            None,
        )
    })
    .await
    .map_err(|e| AppError::internal("TASK_JOIN_ERROR", e.to_string()))??;
    let (path, reader, _) = opened;
    let total = reader.len();
    let start_idx = q.start;
    let end_idx = q
        .start
        .saturating_add(q.count.saturating_mul(stride))
        .min(total);

    let sse = stream::unfold(
        (reader, path, start_idx, end_idx, chunk_size, stride, codec, false),
        |(reader, path, cur, end, chunk_size, stride, codec, done)| async move {
            if done {
                return None;
            }
            if cur >= end {
                let evt = format!("event: done\ndata: {}\n\n", json!({ "total": end }));
                return Some((
                    Ok::<_, std::convert::Infallible>(axum::body::Bytes::from(evt)),
                    (reader, path, cur, end, chunk_size, stride, codec, true),
                ));
            }
            let remaining_steps = ((end - cur) + stride - 1) / stride;
            let take = remaining_steps.min(chunk_size);
            match encode_cwb1_chunk(&reader, &path, cur, take, stride, codec, None) {
                Ok((bin, sent)) => {
                    let b64 = base64::engine::general_purpose::STANDARD.encode(&bin);
                    let payload = json!({ "start": cur, "count": sent, "cwb1_b64": b64 });
                    let evt = format!("event: chunk\ndata: {payload}\n\n");
                    let next = cur.saturating_add(sent.saturating_mul(stride));
                    Some((
                        Ok(axum::body::Bytes::from(evt)),
                        (reader, path, next, end, chunk_size, stride, codec, false),
                    ))
                }
                Err(err) => {
                    let evt = format!("event: error\ndata: {}\n\n", err.to_payload());
                    Some((
                        Ok(axum::body::Bytes::from(evt)),
                        (reader, path, cur, end, chunk_size, stride, codec, true),
                    ))
                }
            }
        },
    );

    let mut resp = Response::new(Body::from_stream(sse));
    resp.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream; charset=utf-8"),
    );
    resp.headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    Ok(resp)
}

async fn ase_frames_bin_stream(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<FramesQuery>,
) -> AppResult<Response> {
    let chunk_size = q
        .chunk_frames
        .unwrap_or(state.settings.viewer.ase.binary_chunk_frames)
        .clamp(1, state.settings.viewer.ase.stream_chunk_frames);
    let stride = q.stride.max(1);
    let codec = resolve_codec(q.codec.as_deref());
    let use_brotli = state.settings.compression.brotli.enabled && accepts_brotli(&headers);
    let brotli_level = state.settings.compression.brotli.level;

    let bytes = tokio::task::spawn_blocking(move || -> AppResult<Vec<u8>> {
        let (path, reader, _) = open_reader(
            &state.security,
            &state.settings,
            &q.path,
            q.format.as_deref(),
            q.force,
            None,
        )?;
        let total = reader.len();
        let mut out = Vec::new();
        out.extend_from_slice(&encode_cws_header());
        let mut cur = q.start;
        let end = q
            .start
            .saturating_add(q.count.saturating_mul(stride))
            .min(total);
        let mut total_sent = 0usize;
        while cur < end {
            let remaining_steps = ((end - cur) + stride - 1) / stride;
            let take = remaining_steps.min(chunk_size);
            match encode_cwb1_chunk(&reader, &path, cur, take, stride, codec, None) {
                Ok((chunk, sent)) => {
                    let rec = encode_cws_chunk(&chunk)?;
                    out.extend_from_slice(&rec);
                    total_sent += sent;
                    cur = cur.saturating_add(sent.saturating_mul(stride));
                }
                Err(err) => {
                    let rec = encode_cws_error(&err.code, &err.message)?;
                    out.extend_from_slice(&rec);
                    return Ok(out);
                }
            }
        }
        let done_rec = encode_cws_done(total_sent)?;
        out.extend_from_slice(&done_rec);
        Ok(out)
    })
    .await
    .map_err(|e| AppError::internal("TASK_JOIN_ERROR", e.to_string()))??;

    let mut resp = if use_brotli {
        if let Some(compressed) = compress_brotli_if_helpful(&bytes, brotli_level) {
            let mut r = Response::new(Body::from(compressed));
            r.headers_mut()
                .insert(CONTENT_ENCODING, HeaderValue::from_static("br"));
            r.headers_mut()
                .insert(VARY, HeaderValue::from_static("Accept-Encoding"));
            r
        } else {
            Response::new(Body::from(bytes))
        }
    } else {
        Response::new(Body::from(bytes))
    };
    resp.headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static(CWS1_MEDIA_TYPE));
    resp.headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    let codec_name = match codec {
        PositionCodec::Raw => "raw",
        PositionCodec::QDelta16 => "qdelta16-split-v1",
    };
    resp.headers_mut().insert(
        "x-chemssh-stream-codec",
        HeaderValue::from_static(codec_name),
    );
    if let Ok(val) = HeaderValue::from_str(&stride.to_string()) {
        resp.headers_mut().insert("x-chemssh-stream-stride", val);
    }
    Ok(resp)
}

async fn ase_fragments(
    State(state): State<Arc<AppState>>,
    Json(req): Json<AseFragmentRequest>,
) -> AppResult<Json<Value>> {
    let resp = tokio::task::spawn_blocking(move || {
        query_fragments(&state.security, &state.settings, &req, None)
    })
    .await
    .map_err(|e| AppError::internal("TASK_JOIN_ERROR", e.to_string()))??;
    Ok(Json(serde_json::to_value(resp).unwrap_or(json!({}))))
}

async fn ase_dynamic_display(
    State(state): State<Arc<AppState>>,
    Json(req): Json<AseDynamicDisplayRequest>,
) -> AppResult<Json<Value>> {
    let resp = tokio::task::spawn_blocking(move || {
        evaluate_dynamic_display(&state.security, &state.settings, &req, None)
    })
    .await
    .map_err(|e| AppError::internal("TASK_JOIN_ERROR", e.to_string()))??;
    Ok(Json(serde_json::to_value(resp).unwrap_or(json!({}))))
}

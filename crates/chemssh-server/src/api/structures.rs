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
    encode_cws_chunk_header, encode_cws_done, encode_cws_error, encode_cws_header, PositionCodec,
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
    #[serde(default = "default_max_points", alias = "points")]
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
}

#[derive(Debug, Deserialize)]
struct FramesStreamQuery {
    path: String,
    #[serde(default)]
    start: usize,
    #[serde(default)]
    count: Option<usize>,
    #[serde(default = "default_stride")]
    stride: usize,
    #[serde(default)]
    format: Option<String>,
    #[serde(default)]
    force: bool,
    #[serde(default)]
    codec: Option<String>,
    #[serde(default, alias = "chunk")]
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
        .unwrap_or(PositionCodec::Raw)
}

fn accepts_brotli(headers: &HeaderMap) -> bool {
    headers
        .get(axum::http::header::ACCEPT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.split(',').any(|p| p.trim().starts_with("br")))
        .unwrap_or(false)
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
    Query(q): Query<FramesStreamQuery>,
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
    let end_idx = match q.count {
        Some(c) => q.start.saturating_add(c.saturating_mul(stride)).min(total),
        None => total,
    };

    let (tx, rx) = tokio::sync::mpsc::channel::<axum::body::Bytes>(4);
    tokio::task::spawn_blocking(move || {
        let mut cur = start_idx;
        let mut total_sent = 0usize;
        while cur < end_idx {
            if tx.is_closed() {
                return;
            }
            let remaining_steps = (end_idx - cur).div_ceil(stride);
            let take = remaining_steps.min(chunk_size);
            match encode_cwb1_chunk(&reader, &path, cur, take, stride, codec, None) {
                Ok((bin, sent)) => {
                    let b64 = base64::engine::general_purpose::STANDARD.encode(&bin);
                    let evt = format!("event: chunk\ndata: {b64}\n\n");
                    if tx.blocking_send(axum::body::Bytes::from(evt)).is_err() {
                        return;
                    }
                    total_sent += sent;
                    cur = cur.saturating_add(sent.saturating_mul(stride));
                }
                Err(err) => {
                    let evt = format!("event: error\ndata: {}\n\n", err.to_payload());
                    let _ = tx.blocking_send(axum::body::Bytes::from(evt));
                    return;
                }
            }
        }
        let evt = format!("event: done\ndata: {}\n\n", json!({ "n_frames": total_sent }));
        let _ = tx.blocking_send(axum::body::Bytes::from(evt));
    });

    let sse = stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|bytes| (Ok::<_, std::convert::Infallible>(bytes), rx))
    });

    let mut resp = Response::new(Body::from_stream(sse));
    resp.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream; charset=utf-8"),
    );
    resp.headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    Ok(resp)
}

/// Sink that forwards written bytes from a streaming `brotli::CompressorWriter`
/// to a bounded `tokio::sync::mpsc::Sender`.
struct MpscByteWriter {
    tx: tokio::sync::mpsc::Sender<axum::body::Bytes>,
    closed: bool,
}

impl Write for MpscByteWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.closed {
            return Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "client disconnected",
            ));
        }
        if buf.is_empty() {
            return Ok(0);
        }
        // Send in <= 64 KiB frames so downstream starts flushing immediately.
        for chunk in buf.chunks(64 * 1024) {
            if self
                .tx
                .blocking_send(axum::body::Bytes::copy_from_slice(chunk))
                .is_err()
            {
                self.closed = true;
                return Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "client disconnected",
                ));
            }
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

async fn ase_frames_bin_stream(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<FramesStreamQuery>,
) -> AppResult<Response> {
    let chunk_size = q
        .chunk_frames
        .unwrap_or(256)
        .clamp(1, state.settings.viewer.ase.stream_chunk_frames);
    let stride = q.stride.max(1);
    let codec = resolve_codec(q.codec.as_deref());
    let use_brotli = state.settings.compression.brotli.enabled && accepts_brotli(&headers);
    let brotli_level = state.settings.compression.brotli.level.clamp(1, 11);

    let (path, reader, _) = tokio::task::spawn_blocking(move || {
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

    let total = reader.len();
    let start_idx = q.start;
    let end_idx = match q.count {
        Some(c) => q.start.saturating_add(c.saturating_mul(stride)).min(total),
        None => total,
    };

    let (tx, rx) = tokio::sync::mpsc::channel::<axum::body::Bytes>(8);
    tokio::task::spawn_blocking(move || {
        let emit_raw = |bytes: &[u8],
                            br_writer: &mut Option<brotli::CompressorWriter<MpscByteWriter>>,
                            raw_tx: &tokio::sync::mpsc::Sender<axum::body::Bytes>,
                            flush_after: bool|
         -> bool {
            if let Some(w) = br_writer.as_mut() {
                if w.write_all(bytes).is_err() {
                    return false;
                }
                if flush_after && w.flush().is_err() {
                    return false;
                }
                true
            } else {
                if raw_tx.is_closed() {
                    return false;
                }
                for chunk in bytes.chunks(64 * 1024) {
                    if raw_tx
                        .blocking_send(axum::body::Bytes::copy_from_slice(chunk))
                        .is_err()
                    {
                        return false;
                    }
                }
                true
            }
        };

        let emit_owned_bytes = |bytes: Vec<u8>,
                                br_writer: &mut Option<brotli::CompressorWriter<MpscByteWriter>>,
                                raw_tx: &tokio::sync::mpsc::Sender<axum::body::Bytes>,
                                flush_after: bool|
         -> bool {
            if let Some(w) = br_writer.as_mut() {
                if w.write_all(&bytes).is_err() {
                    return false;
                }
                if flush_after && w.flush().is_err() {
                    return false;
                }
                true
            } else {
                if raw_tx.is_closed() {
                    return false;
                }
                let shared = axum::body::Bytes::from(bytes);
                let mut off = 0usize;
                while off < shared.len() {
                    let end = (off + 64 * 1024).min(shared.len());
                    if raw_tx.blocking_send(shared.slice(off..end)).is_err() {
                        return false;
                    }
                    off = end;
                }
                true
            }
        };

        let mut br_writer = use_brotli.then(|| {
            brotli::CompressorWriter::new(
                MpscByteWriter {
                    tx: tx.clone(),
                    closed: false,
                },
                32 * 1024,
                brotli_level,
                22,
            )
        });

        let header = encode_cws_header();
        if !emit_raw(&header, &mut br_writer, &tx, false) {
            return;
        }

        let mut cur = start_idx;
        let mut total_sent = 0usize;
        while cur < end_idx {
            let remaining_steps = (end_idx - cur).div_ceil(stride);
            let take = remaining_steps.min(chunk_size);
            match encode_cwb1_chunk(&reader, &path, cur, take, stride, codec, None) {
                Ok((chunk, sent)) => {
                    match encode_cws_chunk_header(chunk.len()) {
                        Ok(hdr) => {
                            if !emit_raw(&hdr, &mut br_writer, &tx, false)
                                || !emit_owned_bytes(chunk, &mut br_writer, &tx, true)
                            {
                                return;
                            }
                        }
                        Err(err) => {
                            if let Ok(rec) = encode_cws_error("ENCODE_ERROR", &err.to_string()) {
                                let _ = emit_raw(&rec, &mut br_writer, &tx, true);
                            }
                            if let Some(mut w) = br_writer.take() {
                                let _ = w.flush();
                                drop(w);
                            }
                            return;
                        }
                    }
                    total_sent += sent;
                    cur = cur.saturating_add(sent.saturating_mul(stride));
                }
                Err(err) => {
                    if let Ok(rec) = encode_cws_error(&err.code, &err.message) {
                        let _ = emit_raw(&rec, &mut br_writer, &tx, true);
                    }
                    // Finish brotli stream cleanly even on error record.
                    if let Some(mut w) = br_writer.take() {
                        let _ = w.flush();
                        drop(w);
                    }
                    return;
                }
            }
        }

        if let Ok(done_rec) = encode_cws_done(total_sent) {
            let _ = emit_raw(&done_rec, &mut br_writer, &tx, true);
        }
        // Dropping CompressorWriter writes the brotli finish trailer.
        drop(br_writer);
    });

    let body_stream = stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|bytes| (Ok::<_, std::convert::Infallible>(bytes), rx))
    });
    let mut resp = Response::new(Body::from_stream(body_stream));
    if use_brotli {
        resp.headers_mut()
            .insert(CONTENT_ENCODING, HeaderValue::from_static("br"));
        resp.headers_mut()
            .insert(VARY, HeaderValue::from_static("Accept-Encoding"));
    }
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

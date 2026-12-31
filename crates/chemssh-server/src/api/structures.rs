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
use strucio_core::CancelToken;
use strucio_wire::{
    encode_cws_chunk_header, encode_cws_done, encode_cws_error, encode_cws_header, PositionCodec,
};

use crate::error::{AppError, AppResult};
use crate::services::structure_service::{
    encode_cwb1_chunk, encode_cwb1_indices, evaluate_dynamic_display,
    evaluate_dynamic_display_batch, frame_chunk_count, frequencies_json, metrics, open_reader,
    preview, query_fragments, read_frame_chunk, read_single_frame, stream_binary_chunk_count,
    stream_warmup_chunk_count, volume_binary, AseDynamicDisplayBatchRequest,
    AseDynamicDisplayRequest, AseFragmentRequest, BinaryChunkBudget, StreamFrameCursor,
};
use crate::state::AppState;

pub const CWB1_MEDIA_TYPE: &str = "application/vnd.chemssh.structure+bin";
pub const CWS1_MEDIA_TYPE: &str = "application/vnd.chemssh.structure+stream";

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
        .route("/ase/dynamic-display-batch", post(ase_dynamic_display_batch))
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
    512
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
    raw.and_then(|name| {
        if name.trim().eq_ignore_ascii_case("qdelta16-split-v2") {
            Some(PositionCodec::QDelta16)
        } else {
            PositionCodec::parse_name(name)
        }
    })
    .unwrap_or(PositionCodec::Raw)
}

fn accepts_brotli(headers: &HeaderMap) -> bool {
    let mut br_q: Option<f32> = None;
    let mut star_q: Option<f32> = None;
    for header_val in headers.get_all(axum::http::header::ACCEPT_ENCODING) {
        let Ok(s) = header_val.to_str() else { continue };
        for part in s.split(',') {
            let mut segs = part.split(';');
            let Some(name) = segs.next().map(|v| v.trim().to_ascii_lowercase()) else {
                continue;
            };
            let mut q = 1.0_f32;
            for p in segs {
                if let Some((k, v)) = p.trim().split_once('=') {
                    if k.trim().eq_ignore_ascii_case("q") {
                        q = v.trim().parse::<f32>().ok().unwrap_or(0.0).clamp(0.0, 1.0);
                        break;
                    }
                }
            }
            if name == "br" {
                br_q = Some(q);
            } else if name == "*" {
                star_q = Some(q);
            }
        }
    }
    br_q.or(star_q).unwrap_or(0.0) > 0.0
}

struct CancelOnDrop(CancelToken);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

fn flat_error_json(code: &str, message: &str) -> String {
    json!({ "code": code, "message": message }).to_string()
}

async fn get_frequencies(
    State(state): State<Arc<AppState>>,
    Query(q): Query<PathForceQuery>,
) -> AppResult<Response> {
    let cancel = CancelToken::new();
    let _guard = CancelOnDrop(cancel.clone());
    let val = tokio::task::spawn_blocking(move || {
        frequencies_json(&state.security, &state.settings, &q.path, q.force, Some(&cancel))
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
    let cancel = CancelToken::new();
    let _guard = CancelOnDrop(cancel.clone());
    let data = tokio::task::spawn_blocking(move || {
        volume_binary(&state.security, &state.settings, &q.path, q.force, Some(&cancel))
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
    let cancel = CancelToken::new();
    let _guard = CancelOnDrop(cancel.clone());
    let resp = tokio::task::spawn_blocking(move || {
        preview(
            &state.security,
            &state.settings,
            &q.path,
            q.format.as_deref(),
            q.force,
            Some(&cancel),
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
    let cancel = CancelToken::new();
    let _guard = CancelOnDrop(cancel.clone());
    let resp = tokio::task::spawn_blocking(move || {
        metrics(
            &state.security,
            &state.settings,
            &q.path,
            q.format.as_deref(),
            q.force,
            q.max_points,
            Some(&cancel),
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
    let cancel = CancelToken::new();
    let _guard = CancelOnDrop(cancel.clone());
    let resp = tokio::task::spawn_blocking(move || {
        read_single_frame(
            &state.security,
            &state.settings,
            &q.path,
            q.frame_index,
            q.format.as_deref(),
            q.force,
            Some(&cancel),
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
    let cancel = CancelToken::new();
    let _guard = CancelOnDrop(cancel.clone());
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
            Some(&cancel),
        )
    })
    .await
    .map_err(|e| AppError::internal("TASK_JOIN_ERROR", e.to_string()))??;
    Ok(Json(serde_json::to_value(resp).unwrap_or(json!({}))))
}

async fn ase_frames_bin(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<FramesQuery>,
) -> AppResult<Response> {
    let codec = resolve_codec(q.codec.as_deref());
    let is_qdelta = matches!(codec, PositionCodec::QDelta16);
    let use_brotli =
        is_qdelta && state.settings.compression.brotli.enabled && accepts_brotli(&headers);
    let brotli_level = state.settings.compression.brotli.level.clamp(1, 11);
    let stride = q.stride.max(1);
    let requested_count = q.count;
    if requested_count == 0 {
        return Err(AppError::bad_request("INVALID_FRAME_RANGE", "Chunk count must be greater than 0"));
    }
    let budget = BinaryChunkBudget::from(&state.settings);
    let cancel = CancelToken::new();
    let _guard = CancelOnDrop(cancel.clone());
    let (bytes, compressed) = tokio::task::spawn_blocking(move || -> AppResult<(Vec<u8>, bool)> {
        let (path, reader, _) = open_reader(
            &state.security,
            &state.settings,
            &q.path,
            q.format.as_deref(),
            q.force,
            Some(&cancel),
        )?;
        let n_atoms = if reader.len() > 0 {
            match reader.n_atoms_hint() {
                Some(n) => Some(n),
                None => Some(reader.read_frame(q.start.min(reader.len() - 1))?.n_atoms()),
            }
        } else {
            None
        };
        let count = frame_chunk_count(&state.settings, n_atoms, requested_count, false)?;
        let (encoded, _) = encode_cwb1_chunk(
            &reader,
            &path,
            q.start,
            count,
            stride,
            codec,
            budget,
            Some(&cancel),
        )?;
        if use_brotli && encoded.len() >= 1024 && encoded.len() <= 16 * 1024 * 1024 {
            let mut out = Vec::with_capacity(encoded.len() / 2);
            let mut writer = brotli::CompressorWriter::new(&mut out, 32 * 1024, brotli_level, 22);
            if writer.write_all(&encoded).is_ok() && writer.flush().is_ok() {
                drop(writer);
                if out.len() < encoded.len() {
                    return Ok((out, true));
                }
            }
        }
        Ok((encoded, false))
    })
    .await
    .map_err(|e| AppError::internal("TASK_JOIN_ERROR", e.to_string()))??;
    let mut resp = Response::new(Body::from(bytes));
    if is_qdelta {
        resp.headers_mut()
            .insert(VARY, HeaderValue::from_static("Accept-Encoding"));
    }
    if compressed {
        resp.headers_mut()
            .insert(CONTENT_ENCODING, HeaderValue::from_static("br"));
    }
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
    let requested_chunk = q
        .chunk_frames
        .unwrap_or(state.settings.viewer.ase.binary_chunk_frames)
        .clamp(1, state.settings.viewer.ase.stream_chunk_frames);
    let stride = q.stride.max(1);
    let codec = resolve_codec(q.codec.as_deref());
    let budget = BinaryChunkBudget::from(&state.settings);
    let debug_timings = state.settings.server.debug;
    let cancel = CancelToken::new();
    let worker_cancel = cancel.clone();
    let open_cancel = cancel.clone();
    let t_open_0 = std::time::Instant::now();
    let open_state = state.clone();
    let opened = tokio::task::spawn_blocking(move || {
        let (path, reader, _) = open_reader(
            &open_state.security,
            &open_state.settings,
            &q.path,
            q.format.as_deref(),
            q.force,
            Some(&open_cancel),
        )?;
        let n_atoms = if reader.len() > 0 {
            match reader.n_atoms_hint() {
                Some(n) => Some(n),
                None => Some(reader.read_frame(q.start.min(reader.len() - 1))?.n_atoms()),
            }
        } else {
            None
        };
        let chunk_size =
            frame_chunk_count(&open_state.settings, n_atoms, requested_chunk, false)?;
        Ok::<_, AppError>((path, reader, chunk_size))
    })
    .await
    .map_err(|e| AppError::internal("TASK_JOIN_ERROR", e.to_string()))??;
    let t_scan_ms = t_open_0.elapsed().as_secs_f64() * 1000.0;
    let (path, reader, chunk_size) = opened;
    let total = reader.len();
    let start_idx = q.start;

    let (tx, rx) = tokio::sync::mpsc::channel::<axum::body::Bytes>(4);
    tokio::task::spawn_blocking(move || {
        if debug_timings {
            let emit_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs_f64() * 1000.0)
                .unwrap_or(0.0);
            let ready = format!(
                "event: ready\ndata: {}\n\n",
                json!({
                    "t_resolve_ms": 0.0,
                    "t_scan_ms": t_scan_ms,
                    "total_frames": total,
                    "chunk_size": chunk_size,
                    "server_emit_ms": emit_ms,
                })
            );
            if tx.blocking_send(axum::body::Bytes::from(ready)).is_err() {
                return;
            }
        }
        let mut cursor = StreamFrameCursor::new(total, start_idx, stride, q.count);
        let mut sent_any = 0usize;
        while cursor.remaining() > 0 {
            if tx.is_closed() || worker_cancel.is_cancelled() {
                return;
            }
            let indices = cursor.next_chunk(chunk_size);
            if indices.is_empty() {
                break;
            }
            let mut offset = 0;
            while offset < indices.len() {
                let chunk_start = indices[offset];
                let t_pack_0 = std::time::Instant::now();
                match encode_cwb1_indices(
                    &reader,
                    &path,
                    &indices[offset..],
                    stride > 1,
                    codec,
                    budget,
                    Some(&worker_cancel),
                ) {
                    Ok((bin, sent)) => {
                        let t_pack_ms = t_pack_0.elapsed().as_secs_f64() * 1000.0;
                        let t_b64_0 = std::time::Instant::now();
                        let b64 = base64::engine::general_purpose::STANDARD.encode(&bin);
                        let t_b64_ms = t_b64_0.elapsed().as_secs_f64() * 1000.0;
                        if debug_timings {
                            let emit_ms = std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map(|d| d.as_secs_f64() * 1000.0)
                                .unwrap_or(0.0);
                            let meta = format!(
                                "event: meta\ndata: {}\n\n",
                                json!({
                                    "start": chunk_start,
                                    "count": sent,
                                    "t_pack_ms": t_pack_ms,
                                    "t_b64_ms": t_b64_ms,
                                    "server_emit_ms": emit_ms,
                                    "size_b64": b64.len(),
                                    "profile": {},
                                })
                            );
                            if tx.blocking_send(axum::body::Bytes::from(meta)).is_err() {
                                return;
                            }
                        }
                        let evt = format!("event: chunk\ndata: {b64}\n\n");
                        if tx.blocking_send(axum::body::Bytes::from(evt)).is_err() {
                            return;
                        }
                        sent_any += sent;
                        offset += sent;
                    }
                    Err(err) => {
                        if !worker_cancel.is_cancelled() && !tx.is_closed() {
                            let evt = format!(
                                "event: error\ndata: {}\n\n",
                                flat_error_json(&err.code, &err.message)
                            );
                            let _ = tx.blocking_send(axum::body::Bytes::from(evt));
                        }
                        return;
                    }
                }
            }
        }
        let reported_frames = if q.count.is_none() { total } else { sent_any };
        let evt = format!(
            "event: done\ndata: {}\n\n",
            json!({ "n_frames": reported_frames })
        );
        let _ = tx.blocking_send(axum::body::Bytes::from(evt));
    });

    let guard = CancelOnDrop(cancel);
    let sse = stream::unfold((rx, guard), |(mut rx, guard)| async move {
        rx.recv()
            .await
            .map(|bytes| (Ok::<_, std::convert::Infallible>(bytes), (rx, guard)))
    });

    let mut resp = Response::new(Body::from_stream(sse));
    resp.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream; charset=utf-8"),
    );
    resp.headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    resp.headers_mut()
        .insert("x-accel-buffering", HeaderValue::from_static("no"));
    let codec_name = match codec {
        PositionCodec::Raw => "raw",
        PositionCodec::QDelta16 => "qdelta16",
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

/// Sink that forwards written bytes from a streaming `brotli::CompressorWriter`
/// to a bounded `tokio::sync::mpsc::Sender`.
struct MpscByteWriter {
    tx: tokio::sync::mpsc::Sender<axum::body::Bytes>,
    cancel: CancelToken,
    closed: bool,
}

impl Write for MpscByteWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.closed || self.cancel.is_cancelled() {
            self.closed = true;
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
            if self.cancel.is_cancelled()
                || self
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
    let requested_chunk = q
        .chunk_frames
        .unwrap_or(256)
        .clamp(1, state.settings.viewer.ase.stream_chunk_frames);
    let stride = q.stride.max(1);
    let codec = resolve_codec(q.codec.as_deref());
    let is_qdelta = matches!(codec, PositionCodec::QDelta16);
    let use_brotli =
        is_qdelta && state.settings.compression.brotli.enabled && accepts_brotli(&headers);
    let brotli_level = state.settings.compression.brotli.level.clamp(1, 11);
    let budget = BinaryChunkBudget::from(&state.settings);
    let cancel = CancelToken::new();
    let producer_cancel = cancel.clone();
    let writer_cancel = cancel.clone();
    let open_cancel = cancel.clone();

    let (path, reader, chunk_size, warmup_chunk_size) = tokio::task::spawn_blocking(move || {
        let (path, reader, _) = open_reader(
            &state.security,
            &state.settings,
            &q.path,
            q.format.as_deref(),
            q.force,
            Some(&open_cancel),
        )?;
        let n_atoms = if reader.len() > 0 {
            match reader.n_atoms_hint() {
                Some(n) => Some(n),
                None => Some(reader.read_frame(q.start.min(reader.len() - 1))?.n_atoms()),
            }
        } else {
            None
        };
        let chunk_size =
            stream_binary_chunk_count(&state.settings, n_atoms, requested_chunk)?;
        let warmup_chunk_size = if matches!(codec, PositionCodec::Raw) && q.start == 0 && stride == 1
        {
            stream_warmup_chunk_count(n_atoms, chunk_size)
        } else {
            chunk_size
        };
        Ok::<_, AppError>((path, reader, chunk_size, warmup_chunk_size))
    })
    .await
    .map_err(|e| AppError::internal("TASK_JOIN_ERROR", e.to_string()))??;

    let total = reader.len();
    let start_idx = q.start;

    let (tx, rx) = tokio::sync::mpsc::channel::<axum::body::Bytes>(16);
    let (chunk_tx, chunk_rx) =
        std::sync::mpsc::sync_channel::<Result<(Vec<u8>, usize), AppError>>(1);
    let requested_total_count = q.count;

    // Stage 1 (Producer): decode and CWB1-encode at most 1 chunk ahead while Stage 2 drains TCP.
    tokio::task::spawn_blocking(move || {
        let mut cursor = StreamFrameCursor::new(total, start_idx, stride, requested_total_count);
        let mut produced_any = false;
        while cursor.remaining() > 0 {
            if producer_cancel.is_cancelled() {
                return;
            }
            let effective_chunk = if !produced_any && cursor.remaining() > chunk_size {
                warmup_chunk_size
            } else {
                chunk_size
            };
            let indices = cursor.next_chunk(effective_chunk);
            if indices.is_empty() {
                break;
            }
            produced_any = true;
            let mut offset = 0;
            while offset < indices.len() {
                let res = encode_cwb1_indices(
                    &reader,
                    &path,
                    &indices[offset..],
                    stride > 1,
                    codec,
                    budget,
                    Some(&producer_cancel),
                );
                let sent = res.as_ref().map(|(_, count)| *count).unwrap_or_default();
                if chunk_tx.send(res).is_err() || sent == 0 {
                    return;
                }
                offset += sent;
            }
        }
    });

    // Stage 2 (Writer): frame CWS1 records, run optional streaming Brotli, and flush to HTTP body.
    tokio::task::spawn_blocking(move || {
        let emit_raw = |bytes: &[u8],
                            br_writer: &mut Option<brotli::CompressorWriter<MpscByteWriter>>,
                            raw_tx: &tokio::sync::mpsc::Sender<axum::body::Bytes>,
                            flush_after: bool|
         -> bool {
            if writer_cancel.is_cancelled() {
                return false;
            }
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
                    if writer_cancel.is_cancelled()
                        || raw_tx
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
            if writer_cancel.is_cancelled() {
                return false;
            }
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
                    if writer_cancel.is_cancelled() {
                        return false;
                    }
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
                    cancel: writer_cancel.clone(),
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

        let mut total_sent = 0usize;
        for item in chunk_rx {
            if writer_cancel.is_cancelled() {
                return;
            }
            match item {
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

        if writer_cancel.is_cancelled() {
            return;
        }
        let reported_frames = if requested_total_count.is_none() {
            total
        } else {
            total_sent
        };
        if let Ok(done_rec) = encode_cws_done(reported_frames) {
            let _ = emit_raw(&done_rec, &mut br_writer, &tx, true);
        }
        // Dropping CompressorWriter writes the brotli finish trailer.
        drop(br_writer);
    });

    let guard = CancelOnDrop(cancel);
    let body_stream = stream::unfold((rx, guard), |(mut rx, guard)| async move {
        rx.recv()
            .await
            .map(|bytes| (Ok::<_, std::convert::Infallible>(bytes), (rx, guard)))
    });
    let mut resp = Response::new(Body::from_stream(body_stream));
    if is_qdelta {
        resp.headers_mut()
            .insert(VARY, HeaderValue::from_static("Accept-Encoding"));
    }
    if use_brotli {
        resp.headers_mut()
            .insert(CONTENT_ENCODING, HeaderValue::from_static("br"));
    }
    resp.headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static(CWS1_MEDIA_TYPE));
    resp.headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    resp.headers_mut()
        .insert("x-accel-buffering", HeaderValue::from_static("no"));
    let codec_name = match codec {
        PositionCodec::Raw => "raw",
        PositionCodec::QDelta16 => "qdelta16",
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
    let cancel = CancelToken::new();
    let _guard = CancelOnDrop(cancel.clone());
    let resp = tokio::task::spawn_blocking(move || {
        query_fragments(&state.security, &state.settings, &req, Some(&cancel))
    })
    .await
    .map_err(|e| AppError::internal("TASK_JOIN_ERROR", e.to_string()))??;
    Ok(Json(serde_json::to_value(resp).unwrap_or(json!({}))))
}

async fn ase_dynamic_display(
    State(state): State<Arc<AppState>>,
    Json(req): Json<AseDynamicDisplayRequest>,
) -> AppResult<Json<Value>> {
    let cancel = CancelToken::new();
    let _guard = CancelOnDrop(cancel.clone());
    let resp = tokio::task::spawn_blocking(move || {
        evaluate_dynamic_display(&state.security, &state.settings, &req, Some(&cancel))
    })
    .await
    .map_err(|e| AppError::internal("TASK_JOIN_ERROR", e.to_string()))??;
    Ok(Json(serde_json::to_value(resp).unwrap_or(json!({}))))
}

async fn ase_dynamic_display_batch(
    State(state): State<Arc<AppState>>,
    Json(req): Json<AseDynamicDisplayBatchRequest>,
) -> AppResult<Json<Value>> {
    let cancel = CancelToken::new();
    let _guard = CancelOnDrop(cancel.clone());
    let resp = tokio::task::spawn_blocking(move || {
        evaluate_dynamic_display_batch(&state.security, &state.settings, &req, Some(&cancel))
    })
    .await
    .map_err(|e| AppError::internal("TASK_JOIN_ERROR", e.to_string()))??;
    Ok(Json(serde_json::to_value(resp).unwrap_or(json!({}))))
}

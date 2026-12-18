from __future__ import annotations

import asyncio
import base64
import json
import struct
import time
from contextlib import suppress
from typing import TYPE_CHECKING, Annotated, Any, Callable, Optional, TypeVar

import anyio
from fastapi import APIRouter, Depends, Query, Request
from fastapi.responses import JSONResponse, Response, StreamingResponse

from backend.app.core.errors import AppError
from backend.app.dependencies import get_structure_service
from backend.app.middleware.brotli import _accepts_brotli
from backend.app.models.structure import (
    AseDynamicDisplayRequest,
    AseDynamicDisplayResponse,
    AseFragmentRequest,
    AseFragmentResponse,
    AseFrame,
    AseFrameChunkResponse,
    AseMetricsResponse,
    AsePreviewResponse,
)
from backend.app.services.structure_types import (
    STRUCTURE_BINARY_MEDIA_TYPE,
    STRUCTURE_STREAM_MAGIC,
    STRUCTURE_STREAM_MEDIA_TYPE,
    STRUCTURE_STREAM_RECORD_CHUNK,
    STRUCTURE_STREAM_RECORD_DONE,
    STRUCTURE_STREAM_RECORD_ERROR,
    StructureCancellationToken,
    StructureStreamCodec,
)

if TYPE_CHECKING:
    from backend.app.services.structure_service import StructureService
else:
    # The concrete service imports ase/scipy/numpy; keep it out of module import so
    # server startup does not pay that cost. FastAPI only needs a resolvable hint.
    StructureService = Any


router = APIRouter(prefix="/structures", tags=["structures"])
T = TypeVar("T")


def _structure_debug_enabled(request: Request) -> bool:
    settings = getattr(request.app.state, "settings", None)
    server = getattr(settings, "server", None)
    return bool(getattr(server, "debug", False))


async def run_with_disconnect_cancellation(
    request: Request,
    operation: Callable[[StructureCancellationToken], T],
) -> T:
    cancellation = StructureCancellationToken()
    result: T | None = None
    error: Exception | None = None

    async def watch_disconnect() -> None:
        while True:
            if await request.is_disconnected():
                cancellation.cancel()
                return
            await anyio.sleep(0.1)

    async with anyio.create_task_group() as task_group:
        task_group.start_soon(watch_disconnect)
        try:
            result = await anyio.to_thread.run_sync(lambda: operation(cancellation))
        except Exception as exc:
            error = exc
        finally:
            cancellation.cancel()
            task_group.cancel_scope.cancel()

    if error:
        raise error
    return result  # type: ignore[return-value]


@router.get("/frequencies")
async def read_frequencies(
    request: Request, path: str, force: bool = False, service: StructureService = Depends(get_structure_service),
):
    return await run_with_disconnect_cancellation(request, lambda token: JSONResponse(
        service.scientific_preview(path, 'frequencies', force, token), headers={'Cache-Control': 'no-store'},
    ))


@router.get("/volume", response_class=Response)
async def read_volume(
    request: Request, path: str, force: bool = False, service: StructureService = Depends(get_structure_service),
):
    data = await run_with_disconnect_cancellation(
        request, lambda token: service.scientific_preview(path, 'volume', force, token),
    )
    return Response(data, media_type='application/octet-stream', headers={'Cache-Control': 'no-store'})


@router.get("/ase/preview", response_model=AsePreviewResponse)
async def read_ase_preview(
    request: Request,
    path: str,
    format: Optional[str] = Query(default=None),
    force: bool = Query(default=False),
    service: StructureService = Depends(get_structure_service),
) -> AsePreviewResponse:
    return await run_with_disconnect_cancellation(
        request,
        lambda cancellation: service.preview(path, format, force=force, cancellation=cancellation),
    )


@router.get("/ase/metrics", response_model=AseMetricsResponse)
async def read_ase_metrics(
    request: Request,
    path: str,
    format: Optional[str] = Query(default=None),
    force: bool = Query(default=False),
    points: int = Query(default=512, ge=16, le=4096),
    service: StructureService = Depends(get_structure_service),
) -> AseMetricsResponse:
    return await run_with_disconnect_cancellation(
        request,
        lambda cancellation: service.read_metrics(
            path, format, force=force, points=points, cancellation=cancellation,
        ),
    )


@router.get("/ase/frame", response_model=AseFrame)
async def read_ase_frame(
    request: Request,
    path: str,
    index: int = Query(ge=0),
    format: Optional[str] = Query(default=None),
    force: bool = Query(default=False),
    service: StructureService = Depends(get_structure_service),
) -> AseFrame:
    return await run_with_disconnect_cancellation(
        request,
        lambda cancellation: service.read_frame(path, index, format, force=force, cancellation=cancellation),
    )


@router.post("/ase/fragments", response_model=AseFragmentResponse)
async def query_ase_fragments(
    request: Request,
    payload: AseFragmentRequest,
    service: StructureService = Depends(get_structure_service),
) -> AseFragmentResponse:
    return await run_with_disconnect_cancellation(
        request,
        lambda cancellation: service.query_fragments(payload, cancellation=cancellation),
    )


@router.post("/ase/dynamic-display", response_model=AseDynamicDisplayResponse)
async def evaluate_ase_dynamic_display(
    request: Request,
    payload: AseDynamicDisplayRequest,
    service: StructureService = Depends(get_structure_service),
) -> AseDynamicDisplayResponse:
    return await run_with_disconnect_cancellation(
        request,
        lambda cancellation: service.evaluate_dynamic_display(payload, cancellation=cancellation),
    )


@router.get("/ase/frames", response_model=AseFrameChunkResponse)
def read_ase_frame_chunk_json(
    path: str,
    start: int = Query(ge=0),
    count: int = Query(gt=0),
    format: Optional[str] = Query(default=None),
    force: bool = Query(default=False),
    service: StructureService = Depends(get_structure_service),
) -> AseFrameChunkResponse:
    return service.read_frame_chunk_json(path, start, count, format, force=force)


@router.get("/ase/frames.bin")
def read_ase_frame_chunk(
    path: str,
    start: int = Query(ge=0),
    count: int = Query(gt=0),
    format: Optional[str] = Query(default=None),
    force: bool = Query(default=False),
    service: StructureService = Depends(get_structure_service),
) -> Response:
    return Response(
        content=service.read_frame_chunk_binary(path, start, count, format, force=force),
        media_type=STRUCTURE_BINARY_MEDIA_TYPE,
    )


@router.get("/ase/frames.stream")
async def stream_ase_frames(
    request: Request,
    path: str,
    format: Optional[str] = Query(default=None),
    force: bool = Query(default=False),
    chunk: int = Query(default=32, ge=1, le=512),
    service: StructureService = Depends(get_structure_service),
    codec: Annotated[StructureStreamCodec, Query()] = "raw",
    start: Annotated[int, Query(ge=0)] = 0,
    stride: Annotated[int, Query(ge=1, le=10_000)] = 1,
) -> StreamingResponse:
    """SSE stream that pushes binary frame chunks continuously.

    Each SSE event carries a base64-encoded CWB1 binary payload (same format as
    ``/frames.bin``).  The client opens one EventSource connection and receives
    all requested chunks without further requests. Sparse streams include the
    last frame and carry absolute frame indices in each payload.

    Debug-only event types:
      - ``ready``: data is ``{"t_resolve_ms", "t_scan_ms", "total_frames", "chunk_size", "server_emit_ms"}``
      - ``meta``:  data is ``{"start", "count", "t_pack_ms", "t_b64_ms", "server_emit_ms", "size_b64", "profile"}`` (precedes every ``chunk``)

    Always-on event types:
      - ``chunk``: data is base64(CWB1 payload)
      - ``done``:  data is ``{"n_frames": <int>}``
      - ``error``: data is ``{"code": "<str>", "message": "<str>"}``
    """

    async def event_generator():
        cancellation = StructureCancellationToken()
        debug_timings = _structure_debug_enabled(request)

        # Background watcher that cancels on client disconnect.
        async def watch_disconnect() -> None:
            while True:
                if await request.is_disconnected():
                    cancellation.cancel()
                    return
                await anyio.sleep(0.1)

        watch_task = asyncio.create_task(watch_disconnect())

        try:
            # Resolve and scan before emitting chunks so the client receives total frame metadata first.
            t_resolve_0 = time.perf_counter() if debug_timings else 0.0
            try:
                resolved = await anyio.to_thread.run_sync(
                    lambda: service._resolve_structure_file(path, format, force=force),
                )
            except Exception as exc:
                yield _sse_event("error", json.dumps({"code": "RESOLVE_FAILED", "message": str(exc)}))
                return
            t_resolve_ms = (time.perf_counter() - t_resolve_0) * 1000.0 if debug_timings else 0.0

            t_scan_0 = time.perf_counter() if debug_timings else 0.0
            try:
                allow_incomplete = (
                    start == 0 and stride == 1 and not service.stream_requires_complete_summary(resolved, format)
                )
                summary = await anyio.to_thread.run_sync(
                    lambda: service._get_structure_summary(
                        resolved,
                        format,
                        cancellation,
                        allow_incomplete=allow_incomplete,
                    ),
                )
                if not summary.scan_completed and service.stream_requires_complete_summary(resolved, format, summary):
                    summary = await anyio.to_thread.run_sync(
                        lambda: service._get_structure_summary(resolved, format, cancellation, allow_incomplete=False),
                    )
            except Exception as exc:
                yield _sse_event("error", json.dumps({"code": "SCAN_FAILED", "message": str(exc)}))
                return
            t_scan_ms = (time.perf_counter() - t_scan_0) * 1000.0 if debug_timings else 0.0

            n_frames = summary.n_frames
            chunk_size = service.frame_chunk_count(summary, chunk)

            # Initial metadata: backend timing + frame count. Client pairs
            # server_emit_ms with EPOCH_OFFSET_AT_LOAD to compute drift.
            if debug_timings:
                yield _sse_event("ready", json.dumps({
                    "t_resolve_ms": t_resolve_ms,
                    "t_scan_ms": t_scan_ms,
                    "total_frames": n_frames,
                    "chunk_size": chunk_size,
                    "server_emit_ms": time.time() * 1000.0,
                }))

            cursor = start
            while cursor < n_frames:
                if cancellation._event.is_set() or await request.is_disconnected():
                    return

                safe_count, indices = _stream_frame_selection(cursor, n_frames, chunk_size, stride)
                profile = {} if debug_timings else None

                def pack_chunk() -> tuple[int, str, float, float]:
                    cancellation.check()
                    t_pack_0 = time.perf_counter() if debug_timings else 0.0
                    if indices is None:
                        payload = service.stream_frame_chunk_binary(
                            resolved, cursor, safe_count, format, summary, profile=profile, codec=codec,
                        )
                    else:
                        payload = service.stream_selected_frames_binary(resolved, indices, format, summary, codec=codec)
                    cancellation.check()
                    actual_count = _stream_chunk_count(payload, cursor, safe_count, indices)
                    t_pack_ms = (time.perf_counter() - t_pack_0) * 1000.0 if debug_timings else 0.0
                    t_b64_0 = time.perf_counter() if debug_timings else 0.0
                    encoded = base64.b64encode(payload).decode("ascii")
                    t_b64_ms = (time.perf_counter() - t_b64_0) * 1000.0 if debug_timings else 0.0
                    return actual_count, encoded, t_pack_ms, t_b64_ms

                try:
                    actual_count, encoded, t_pack_ms, t_b64_ms = await anyio.to_thread.run_sync(pack_chunk)
                except Exception as exc:
                    if not cancellation._event.is_set() and not await request.is_disconnected():
                        yield _sse_event("error", json.dumps({"code": "CHUNK_FAILED", "message": str(exc)}))
                    return

                if cancellation._event.is_set() or await request.is_disconnected():
                    return
                if debug_timings:
                    yield _sse_event("meta", json.dumps({
                        "start": cursor,
                        "count": actual_count,
                        "t_pack_ms": t_pack_ms,
                        "t_b64_ms": t_b64_ms,
                        "server_emit_ms": time.time() * 1000.0,
                        "size_b64": len(encoded),
                        "profile": profile,
                    }))
                yield _sse_event("chunk", encoded)
                del encoded
                cursor = _next_stream_frame(cursor, actual_count, indices, n_frames, stride)

            if not cancellation._event.is_set() and not await request.is_disconnected():
                yield _sse_event("done", json.dumps({"n_frames": n_frames}))
        finally:
            cancellation.cancel()
            watch_task.cancel()
            with suppress(asyncio.CancelledError):
                await watch_task

    return StreamingResponse(
        event_generator(),
        media_type="text/event-stream",
        headers={
            "Cache-Control": "no-cache",
            "X-Accel-Buffering": "no",
            "X-ChemSSH-Stream-Codec": codec,
            "X-ChemSSH-Stream-Stride": str(stride),
        },
    )


def _sse_event(event: str, data: str) -> str:
    """Format a single SSE event string."""
    return f"event: {event}\ndata: {data}\n\n"


def _stream_frame_selection(start: int, n_frames: int, count: int, stride: int) -> tuple[int, list[int] | None]:
    if stride == 1:
        return min(count, n_frames - start), None
    indices = list(range(start, min(n_frames, start + count * stride), stride))
    if len(indices) < count and indices[-1] < n_frames - 1:
        indices.append(n_frames - 1)
    return len(indices), indices


def _stream_chunk_count(payload: bytes, start: int, count: int, indices: list[int] | None) -> int:
    header_size = struct.unpack_from("<I", payload, 4)[0]
    header = json.loads(payload[8:8 + header_size])
    actual_count = int(header["count"])
    if header["start"] != start or not 0 < actual_count <= count:
        raise AppError("INVALID_FRAME_RANGE", "Stream chunk does not cover the requested frame range", 500)
    if indices is not None and actual_count != count:
        raise AppError("INVALID_FRAME_RANGE", "Sparse stream chunk is incomplete", 500)
    return actual_count


def _next_stream_frame(start: int, count: int, indices: list[int] | None, n_frames: int, stride: int) -> int:
    if indices is None:
        return start + count
    if indices[-1] == n_frames - 1:
        return n_frames
    return min(n_frames - 1, indices[-1] + stride)


def _binary_stream_record(record_type: int, payload: bytes) -> bytes:
    return struct.pack("<BI", record_type, len(payload)) + payload


def _binary_stream_json_record(record_type: int, obj: dict[str, Any]) -> bytes:
    return _binary_stream_record(record_type, json.dumps(obj, separators=(",", ":"), ensure_ascii=False).encode("utf-8"))


@router.get("/ase/frames.bin-stream")
async def stream_ase_frames_binary(
    request: Request,
    path: str,
    format: Optional[str] = Query(default=None),
    force: bool = Query(default=False),
    chunk: int = Query(default=256, ge=1, le=512),
    service: StructureService = Depends(get_structure_service),
    codec: StructureStreamCodec = Query(default="raw"),
    start: int = Query(default=0, ge=0),
    stride: int = Query(default=1, ge=1, le=10_000),
) -> StreamingResponse:
    """Native binary chunk stream (CWS1) with optional quantization and Brotli.

    Wire format:
      - 4-byte stream magic: ``b"CWS1"``
      - Sequence of length-prefixed records: ``<BI`` (``record_type``, ``payload_len``) + ``payload``
        - ``1`` (CHUNK): raw ``CWB1`` binary chunk payload
        - ``2`` (DONE): UTF-8 JSON ``{"n_frames": <int>}``
        - ``3`` (ERROR): UTF-8 JSON ``{"code": "<str>", "message": "<str>"}``
    """

    headers = {
        "Cache-Control": "no-cache",
        "X-Accel-Buffering": "no",
        "X-ChemSSH-Stream-Codec": codec,
        "X-ChemSSH-Stream-Stride": str(stride),
    }
    compressor = None
    if codec == "qdelta16":
        headers["Vary"] = "Accept-Encoding"
        if _accepts_brotli(request.headers.get("accept-encoding", "")):
            try:
                from brotli import Compressor
            except ImportError:
                pass
            else:
                compressor = Compressor(quality=1)
                headers["Content-Encoding"] = "br"

    def compress_parts(*parts: bytes, finish: bool = False) -> bytes:
        # Called by worker threads in record order; no overlapping access to the compressor.
        if compressor is None:
            return b"".join(parts)
        encoded = [compressor.process(part) for part in parts]
        encoded.append(compressor.flush())
        if finish:
            encoded.append(compressor.finish())
        return b"".join(encoded)

    async def terminal_record(record_type: int, data: dict[str, Any]) -> bytes:
        record = _binary_stream_json_record(record_type, data)
        if compressor is None:
            return record
        return await anyio.to_thread.run_sync(lambda: compress_parts(record, finish=True))

    async def byte_generator():
        cancellation = StructureCancellationToken()

        async def watch_disconnect() -> None:
            while True:
                if await request.is_disconnected():
                    cancellation.cancel()
                    return
                await anyio.sleep(0.1)

        watch_task = asyncio.create_task(watch_disconnect())
        prefetch_task: asyncio.Task[tuple[int, bytes]] | None = None

        try:
            yield (
                STRUCTURE_STREAM_MAGIC if compressor is None
                else await anyio.to_thread.run_sync(compress_parts, STRUCTURE_STREAM_MAGIC)
            )
            try:
                resolved = await anyio.to_thread.run_sync(
                    lambda: service._resolve_structure_file(path, format, force=force),
                )
            except Exception as exc:
                yield await terminal_record(
                    STRUCTURE_STREAM_RECORD_ERROR, {"code": "RESOLVE_FAILED", "message": str(exc)},
                )
                return

            try:
                # A resumed or sparse stream promises exact absolute frame indices.
                # Preview-only XYZ summaries extrapolate from a sample and can be approximate.
                allow_incomplete = (
                    start == 0 and stride == 1 and not service.stream_requires_complete_summary(resolved, format)
                )
                summary = await anyio.to_thread.run_sync(
                    lambda: service._get_structure_summary(
                        resolved, format, cancellation, allow_incomplete=allow_incomplete,
                    ),
                )
                if not summary.scan_completed and service.stream_requires_complete_summary(resolved, format, summary):
                    summary = await anyio.to_thread.run_sync(
                        lambda: service._get_structure_summary(resolved, format, cancellation, allow_incomplete=False),
                    )
            except Exception as exc:
                yield await terminal_record(
                    STRUCTURE_STREAM_RECORD_ERROR, {"code": "SCAN_FAILED", "message": str(exc)},
                )
                return

            n_frames = summary.n_frames
            if start >= n_frames:
                if not cancellation._event.is_set() and not await request.is_disconnected():
                    yield await terminal_record(STRUCTURE_STREAM_RECORD_DONE, {"n_frames": n_frames})
                return
            chunk_size = service.stream_binary_chunk_count(summary, chunk)

            def pack_chunk(chunk_start: int) -> tuple[int, bytes]:
                cancellation.check()
                chunk_count, indices = _stream_frame_selection(chunk_start, n_frames, chunk_size, stride)
                if indices is None:
                    payload = service.stream_frame_chunk_binary(
                        resolved, chunk_start, chunk_count, format, summary, use_stream_budget=True, codec=codec,
                    )
                else:
                    payload = service.stream_selected_frames_binary(resolved, indices, format, summary, codec=codec)
                cancellation.check()
                actual_count = _stream_chunk_count(payload, chunk_start, chunk_count, indices)
                next_start = _next_stream_frame(chunk_start, actual_count, indices, n_frames, stride)
                if compressor is not None:
                    record_header = struct.pack("<BI", STRUCTURE_STREAM_RECORD_CHUNK, len(payload))
                    payload = compress_parts(record_header, payload)
                return next_start, payload

            cursor = start
            prefetch_task = asyncio.create_task(anyio.to_thread.run_sync(pack_chunk, cursor))
            while cursor < n_frames:
                if cancellation._event.is_set() or await request.is_disconnected():
                    return
                assert prefetch_task is not None
                try:
                    next_start, payload = await prefetch_task
                except Exception as exc:
                    prefetch_task = None
                    if not cancellation._event.is_set() and not await request.is_disconnected():
                        yield await terminal_record(
                            STRUCTURE_STREAM_RECORD_ERROR, {"code": "CHUNK_FAILED", "message": str(exc)},
                        )
                    return
                prefetch_task = None

                if (
                    next_start < n_frames
                    and not cancellation._event.is_set()
                    and not await request.is_disconnected()
                ):
                    prefetch_task = asyncio.create_task(anyio.to_thread.run_sync(pack_chunk, next_start))

                if cancellation._event.is_set() or await request.is_disconnected():
                    return
                if compressor is None:
                    yield struct.pack("<BI", STRUCTURE_STREAM_RECORD_CHUNK, len(payload))
                yield payload
                del payload
                cursor = next_start

            if not cancellation._event.is_set() and not await request.is_disconnected():
                yield await terminal_record(STRUCTURE_STREAM_RECORD_DONE, {"n_frames": n_frames})
        finally:
            cancellation.cancel()
            if prefetch_task is not None:
                prefetch_task.cancel()
                with suppress(BaseException):
                    await prefetch_task
            watch_task.cancel()
            with suppress(asyncio.CancelledError):
                await watch_task

    return StreamingResponse(
        byte_generator(),
        media_type=STRUCTURE_STREAM_MEDIA_TYPE,
        headers=headers,
    )

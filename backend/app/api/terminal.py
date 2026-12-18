from __future__ import annotations

import asyncio
import json
import logging
from typing import Any

import anyio
from fastapi import APIRouter, Depends, WebSocket, WebSocketDisconnect

from backend.app.core.config import Settings
from backend.app.core.errors import AppError
from backend.app.dependencies import get_client_id_dependency, get_settings_dependency, validate_client_id
from backend.app.models.terminal import (
    CreateTerminalSessionRequest,
    TerminalCloseResponse,
    TerminalSessionListResponse,
    TerminalSessionResponse,
)
from backend.app.services.terminal_service import TerminalSession, terminal_manager


router = APIRouter(prefix="/terminal", tags=["terminal"])
logger = logging.getLogger(__name__)
TERMINAL_READY_PROTOCOL = "chemssh-terminal-ready"


@router.post("/sessions", response_model=TerminalSessionResponse)
def create_terminal_session(
    payload: CreateTerminalSessionRequest,
    settings: Settings = Depends(get_settings_dependency),
    client_id: str = Depends(get_client_id_dependency),
) -> TerminalSessionResponse:
    session = terminal_manager.create_session(
        settings,
        client_id=client_id,
        cwd=payload.cwd,
        shell=payload.shell,
        rows=payload.rows,
        cols=payload.cols,
        vim_compatibility=payload.vim_compatibility,
    )
    return session.to_response()


@router.get("/sessions", response_model=TerminalSessionListResponse)
def list_terminal_sessions(client_id: str = Depends(get_client_id_dependency)) -> TerminalSessionListResponse:
    return TerminalSessionListResponse(items=terminal_manager.list_sessions(client_id))


@router.delete("/sessions/{session_id}", response_model=TerminalCloseResponse)
def close_terminal_session(
    session_id: str,
    client_id: str = Depends(get_client_id_dependency),
) -> TerminalCloseResponse:
    terminal_manager.close_session(session_id, client_id)
    return TerminalCloseResponse()


@router.websocket("/ws/{session_id}")
async def terminal_ws(
    websocket: WebSocket,
    session_id: str,
    settings: Settings = Depends(get_settings_dependency),
) -> None:
    ready_protocol = TERMINAL_READY_PROTOCOL in websocket.scope.get("subprotocols", [])
    await websocket.accept(subprotocol=TERMINAL_READY_PROTOCOL if ready_protocol else None)

    try:
        client_id = validate_client_id(websocket.query_params.get("client_id"))
        if not settings.terminal.enabled:
            raise AppError("TERMINAL_DISABLED", "Terminal is disabled by configuration", 403)
        session = terminal_manager.attach_client(session_id, client_id)
    except AppError as exc:
        await websocket.send_json(_error_message(exc))
        await websocket.close(code=1013 if exc.code == "TERMINAL_SESSION_ATTACHED" else 1008)
        return

    binary_mode = websocket.query_params.get("binary") == "1"
    send_lock = asyncio.Lock()
    tasks: list[asyncio.Task[None]] = []
    try:
        if ready_protocol:
            await websocket.send_json({"type": "ready"})
        tasks.append(asyncio.create_task(_terminal_reader(websocket, session, send_lock, binary_mode=binary_mode)))
        tasks.append(asyncio.create_task(_terminal_receive(websocket, session, send_lock)))
        await asyncio.wait(tasks, return_when=asyncio.FIRST_COMPLETED)
    finally:
        for task in tasks:
            task.cancel()
        with anyio.CancelScope(shield=True):
            try:
                results = await asyncio.gather(*tasks, return_exceptions=True)
                for result in results:
                    if isinstance(result, Exception):
                        logger.warning("Terminal WebSocket task failed", exc_info=result)
            finally:
                await anyio.to_thread.run_sync(terminal_manager.detach_client, session_id, client_id)


async def _terminal_receive(websocket: WebSocket, session: TerminalSession, send_lock: asyncio.Lock) -> None:
    try:
        while True:
            event = await websocket.receive()
            event_type = event.get("type")
            if event_type == "websocket.disconnect":
                break
            raw_bytes = event.get("bytes")
            if raw_bytes is not None:
                text = raw_bytes.decode("utf-8", errors="replace")
                if text:
                    try:
                        await _write_terminal_input(session, text)
                    except AppError as exc:
                        await _send_json(
                            websocket,
                            send_lock,
                            _error_message(exc),
                        )
                continue
            raw_text = event.get("text")
            if raw_text is None:
                continue
            try:
                message = json.loads(raw_text)
            except (ValueError, RecursionError):
                await _send_json(websocket, send_lock, _error_message(AppError("INVALID_MESSAGE", "Invalid terminal JSON message", 400)))
                continue
            await _handle_terminal_message(websocket, send_lock, session, message)
    except WebSocketDisconnect:
        pass


async def _terminal_reader(
    websocket: WebSocket,
    session: TerminalSession,
    send_lock: asyncio.Lock,
    *,
    binary_mode: bool = False,
) -> None:
    try:
        while True:
            alive = await asyncio.to_thread(session.is_alive)
            raw_output, data = await asyncio.to_thread(session.read_output, 16384)
            for event in session.consume_prompt_events():
                await _send_json(websocket, send_lock, event)
            for transfer in session.consume_transfer_requests():
                await _send_json(websocket, send_lock, transfer.to_message())
            if data:
                if binary_mode:
                    await _send_bytes(websocket, send_lock, data.encode("utf-8"))
                else:
                    await _send_json(websocket, send_lock, {"type": "output", "data": data})
            if not alive and not raw_output:
                break
        await _send_json(websocket, send_lock, {"type": "exit", "code": session.provider.exit_code()})
    except asyncio.CancelledError:
        raise
    except (RuntimeError, WebSocketDisconnect):
        return


async def _write_terminal_input(session: TerminalSession, data: str) -> None:
    try:
        await asyncio.to_thread(session.write, data)
    except TimeoutError as exc:
        raise AppError("TERMINAL_WRITE_TIMEOUT", "Terminal input timed out; session remains active", 408) from exc


async def _handle_terminal_message(
    websocket: WebSocket,
    send_lock: asyncio.Lock,
    session: TerminalSession,
    message: Any,
) -> None:
    if not isinstance(message, dict):
        await _send_json(websocket, send_lock, {"type": "error", "code": "INVALID_MESSAGE", "message": "Message must be an object"})
        return

    request_id = None
    try:
        message_type = message.get("type")
        if message_type == "input":
            data = message.get("data", "")
            if not isinstance(data, str):
                raise AppError("INVALID_INPUT", "Terminal input must be a string", 400)
            await _write_terminal_input(session, data)
        elif message_type == "resize":
            await asyncio.to_thread(session.resize, int(message.get("rows", 30)), int(message.get("cols", 120)))
        elif message_type in ("queue_cwd", "sync_cwd"):
            sync_id = message.get("request_id", 0)
            minimum_id = 1 if message_type == "queue_cwd" else 0
            if type(sync_id) is not int or not (minimum_id <= sync_id <= 2**53 - 1):
                raise AppError("INVALID_REQUEST_ID", "Invalid terminal cwd request id", 400)
            request_id = sync_id or None
            path = message.get("path", "")
            if not isinstance(path, str):
                raise AppError("INVALID_PATH", "Terminal cwd path must be a string", 400)
            await asyncio.to_thread(session.sync_cwd, path, sync_id)
        elif message_type == "cancel_cwd":
            sync_id = message.get("request_id")
            if type(sync_id) is not int or not (1 <= sync_id <= 2**53 - 1):
                raise AppError("INVALID_REQUEST_ID", "Invalid terminal cwd request id", 400)
            request_id = sync_id
            cancelled = await asyncio.to_thread(session.cancel_cwd, sync_id)
            await _send_json(websocket, send_lock, {"type": "cwd_sync_cancelled", "request_id": sync_id, "cancelled": cancelled})
        elif message_type == "transfer_result":
            transfer_id = message.get("transfer_id", "")
            if not isinstance(transfer_id, str) or not transfer_id:
                raise AppError("INVALID_TRANSFER", "Terminal transfer id is required", 400)
            success = bool(message.get("success", False))
            result_message = message.get("message")
            if result_message is not None and not isinstance(result_message, str):
                raise AppError("INVALID_TRANSFER", "Terminal transfer message must be a string", 400)
            output = await asyncio.to_thread(session.format_transfer_result, transfer_id, success, result_message)
            await _send_json(
                websocket,
                send_lock,
                {"type": "output", "data": output},
            )
        else:
            raise AppError("INVALID_MESSAGE_TYPE", f"Unsupported terminal message type: {message_type}", 400)
    except AppError as exc:
        await _send_json(websocket, send_lock, _error_message(exc, request_id))
    except Exception as exc:
        await _send_json(
            websocket,
            send_lock,
            _error_message(AppError("TERMINAL_MESSAGE_FAILED", str(exc), 500), request_id),
        )


async def _send_json(websocket: WebSocket, send_lock: asyncio.Lock, payload: dict[str, Any]) -> None:
    async with send_lock:
        await websocket.send_json(payload)


async def _send_bytes(websocket: WebSocket, send_lock: asyncio.Lock, payload: bytes) -> None:
    async with send_lock:
        await websocket.send_bytes(payload)


def _error_message(exc: AppError, request_id: int | None = None) -> dict[str, Any]:
    payload = {"type": "error", "code": exc.code, "message": exc.message}
    return {**payload, "request_id": request_id} if request_id is not None else payload

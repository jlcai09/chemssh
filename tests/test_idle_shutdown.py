from __future__ import annotations

import asyncio
from pathlib import Path

from fastapi.testclient import TestClient

from backend.app.core.config import SecurityConfig, ServerConfig, Settings, WorkspaceConfig
from backend.app.main import create_app
from backend.app.middleware.idle_shutdown import IdleShutdownManager, IdleShutdownMiddleware


def test_idle_shutdown_manager_requests_callback_after_timeout() -> None:
    async def run() -> None:
        called = asyncio.Event()
        manager = IdleShutdownManager(
            timeout_seconds=0.01,
            shutdown_callback=called.set,
            check_interval_seconds=0.001,
        )

        await manager.start()
        try:
            await asyncio.wait_for(called.wait(), timeout=1)
        finally:
            await manager.stop()

    asyncio.run(run())


def test_idle_shutdown_manager_waits_for_active_request() -> None:
    async def run() -> None:
        called = asyncio.Event()
        manager = IdleShutdownManager(
            timeout_seconds=0.01,
            shutdown_callback=called.set,
            check_interval_seconds=0.001,
        )

        await manager.start()
        try:
            await manager.request_started()
            await asyncio.sleep(0.03)
            assert not called.is_set()

            await manager.request_finished()
            await asyncio.wait_for(called.wait(), timeout=1)
        finally:
            await manager.stop()

    asyncio.run(run())


def test_health_endpoint_ignores_idle_shutdown_and_token_auth(tmp_path: Path) -> None:
    settings = Settings(
        server=ServerConfig(idle_shutdown_seconds=60),
        workspace=WorkspaceConfig(root=tmp_path),
        security=SecurityConfig(enable_token=True, token="secret-token"),
    )
    app = create_app(settings)

    with TestClient(app) as client:
        before = app.state.idle_shutdown._last_activity_at
        app.state.idle_shutdown._last_activity_at = before - 30.0
        health_response = client.get("/api/system/health")
        assert health_response.status_code == 200
        assert health_response.json() == {"status": "ok"}
        assert client.head("/api/system/health").status_code == 200
        # Health check must not refresh idle activity timestamp.
        assert app.state.idle_shutdown._last_activity_at == before - 30.0

        # Normal API endpoints remain protected by token auth.
        info_response = client.get("/api/system/info")
        assert info_response.status_code == 401


def test_idle_shutdown_middleware_ignores_health_path() -> None:
    async def run() -> None:
        now = 100.0
        manager = IdleShutdownManager(timeout_seconds=10.0, clock=lambda: now)

        async def dummy_app(scope, receive, send):
            return None

        middleware = IdleShutdownMiddleware(dummy_app, manager=manager)

        now = 105.0
        health_probe = {"type": "http", "method": "GET", "path": "/chemssh/api/system/health", "root_path": "/chemssh"}
        await middleware(health_probe, None, None)  # type: ignore[arg-type]
        assert manager._last_activity_at == 100.0

        await middleware({**health_probe, "method": "POST"}, None, None)  # type: ignore[arg-type]
        assert manager._last_activity_at == 105.0

        now = 107.0
        await middleware({"type": "websocket", "path": "/api/system/health"}, None, None)  # type: ignore[arg-type]
        assert manager._last_activity_at == 107.0

    asyncio.run(run())

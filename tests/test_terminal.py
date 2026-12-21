from __future__ import annotations

import json
import os
import shutil
import socket
import subprocess
import sys
import threading
from pathlib import Path
from time import monotonic
from types import SimpleNamespace

import pytest
from fastapi.testclient import TestClient
from starlette.websockets import WebSocketDisconnect

from backend.app.core.config import SecurityConfig, Settings, TerminalConfig, WorkspaceConfig
from backend.app.core.errors import AppError
from backend.app.core.security import WorkspaceSecurity
from backend.app.main import create_app
from backend.app.providers.terminal.base import TerminalProvider
from backend.app.providers.terminal.launcher_proxy import (
    MAX_BRIDGE_BYTES,
    LauncherProxy,
    bridge_path,
    load_launcher_proxy,
)
from backend.app.providers.terminal.local_pty import _CHEMSSH_CWD_INIT_SH, LocalPtyTerminalProvider, _build_bash_cwd_hook
from backend.app.services.terminal_service import TerminalManager, TerminalSession, terminal_manager, utc_now


CLIENT_A = "client_test_a"
CLIENT_B = "client_test_b"
CLIENT_A_HEADERS = {"X-ChemSSH-Client-Id": CLIENT_A}
CLIENT_B_HEADERS = {"X-ChemSSH-Client-Id": CLIENT_B}


def test_bash_cwd_hook_build_is_gated_to_bash_52(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr("backend.app.providers.terminal.local_pty.sys.platform", "linux")
    monkeypatch.setattr("backend.app.providers.terminal.local_pty.shutil.which", lambda _: "/usr/bin/bash")
    monkeypatch.setattr(
        "backend.app.providers.terminal.local_pty.subprocess.run",
        lambda *args, **kwargs: SimpleNamespace(stdout="5.3"),
    )
    # Exercise the gate without caching the mocked result for real PTY tests.
    assert _build_bash_cwd_hook.__wrapped__() is None


class FakeTerminalProvider(TerminalProvider):
    def __init__(self) -> None:
        self._shell = ""
        self.cwd = ""
        self.rows = 0
        self.cols = 0
        self.writes: list[str] = []
        self.alive = False

    @property
    def shell(self) -> str:
        return self._shell

    def start(self, cwd: str, rows: int, cols: int, shell: str | None = None) -> None:
        self.cwd = cwd
        self.rows = rows
        self.cols = cols
        self._shell = shell or "fake-shell"
        self.alive = True

    def write(self, data: str) -> None:
        self.writes.append(data)

    def read(self, size: int = 4096) -> str:
        return ""

    def resize(self, rows: int, cols: int) -> None:
        self.rows = rows
        self.cols = cols

    def terminate(self) -> None:
        self.alive = False

    def is_alive(self) -> bool:
        return self.alive


def test_terminal_config_defaults() -> None:
    settings = Settings()

    assert settings.terminal.enabled is True
    assert settings.terminal.max_sessions == 4
    assert settings.terminal.default_rows == 30
    assert settings.terminal.default_cols == 120
    assert settings.terminal.allow_sync_cwd is True


def test_windows_powershell_args_configure_interactive_encoding() -> None:
    provider = LocalPtyTerminalProvider()
    provider._shell = "powershell.exe"

    args = provider._shell_args()

    assert "-NoExit" in args
    assert "-NoProfile" in args
    assert "[Console]::InputEncoding" in args[-1]
    assert "Set-PSReadLineOption" in args[-1]


@pytest.mark.parametrize("transport", ["winpty", "subprocess"])
def test_local_windows_write_timeout_does_not_queue_or_close_transport(
    monkeypatch: pytest.MonkeyPatch, transport: str,
) -> None:
    monkeypatch.setattr("backend.app.providers.terminal.local_pty.PTY_WRITE_TIMEOUT_SECONDS", 0.05)
    provider = LocalPtyTerminalProvider()
    writes: list[str | bytes] = []
    drain = threading.Event()

    def write(data: str | bytes) -> int:
        writes.append(data)
        if len(writes) == 1:
            assert drain.wait(timeout=2)
        return len(data)

    if transport == "winpty":
        provider._winpty = SimpleNamespace(write=write, isalive=lambda: True)
        expected = ["first\r", "last\r"]
    else:
        provider._process = SimpleNamespace(stdin=SimpleNamespace(write=write), poll=lambda: None)
        expected = [b"first\n", b"last\n"]

    try:
        with pytest.raises(TimeoutError):
            provider.write("first\r")
        with pytest.raises(TimeoutError):
            provider.write_control("\x03")
        assert provider.is_alive()
        assert writes == expected[:1]
    finally:
        drain.set()

    assert provider._blocking_write_lock.acquire(timeout=2)
    provider._blocking_write_lock.release()
    provider.write("last\r")
    assert writes == expected


def test_terminal_env_drops_inherited_python_activation_state(tmp_path: Path) -> None:
    from backend.app.providers.terminal.local_pty import _clean_inherited_terminal_env

    venv = tmp_path / ".venv"
    conda = tmp_path / "miniconda3" / "envs" / "base"
    normal_bin = tmp_path / "bin"
    for path in (venv / "bin", conda / "bin", normal_bin):
        path.mkdir(parents=True)

    env = _clean_inherited_terminal_env(
        {
            "PATH": os.pathsep.join([str(venv / "bin"), str(conda / "bin"), str(normal_bin)]),
            "PS1": "(.venv) (base) \\u@\\h:\\w\\$ ",
            "VIRTUAL_ENV": str(venv),
            "VIRTUAL_ENV_PROMPT": "(.venv)",
            "VIRTUAL_ENV_DISABLE_PROMPT": "1",
            "CONDA_PREFIX": str(conda),
            "CONDA_DEFAULT_ENV": "base",
            "CONDA_SHLVL": "1",
            "CONDA_CHANGEPS1": "false",
            "PYTHONHOME": str(tmp_path / "python-home"),
            "SHELL": "/bin/bash",
        }
    )

    assert env["PATH"] == str(normal_bin)
    assert "PS1" not in env
    assert "VIRTUAL_ENV" not in env
    assert "VIRTUAL_ENV_PROMPT" not in env
    assert "VIRTUAL_ENV_DISABLE_PROMPT" not in env
    assert "CONDA_PREFIX" not in env
    assert "CONDA_DEFAULT_ENV" not in env
    assert "CONDA_SHLVL" not in env
    assert "CONDA_CHANGEPS1" not in env
    assert "PYTHONHOME" not in env
    assert env["SHELL"] == "/bin/bash"


def _write_launcher_bridge(
    home: Path,
    port: int,
    proxy_url: str,
    *,
    env: dict[str, str] | None = None,
    version: int = 1,
) -> Path:
    path = bridge_path(port, home)
    path.parent.mkdir(parents=True, exist_ok=True)
    payload = {
        "version": version,
        "proxy_url": proxy_url,
        "no_proxy": "localhost,127.0.0.1,::1",
        "env": env
        if env is not None
        else {
            "http_proxy": proxy_url,
            "https_proxy": proxy_url,
            "all_proxy": proxy_url,
            "no_proxy": "localhost,127.0.0.1,::1",
        },
    }
    path.write_text(json.dumps(payload), encoding="utf-8")
    return path


def _listening_proxy_url() -> tuple[socket.socket, str]:
    listener = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    listener.bind(("127.0.0.1", 0))
    listener.listen(1)
    return listener, f"http://127.0.0.1:{listener.getsockname()[1]}"


def test_launcher_proxy_bridge_applies_to_terminal_env(
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
) -> None:
    shim_dir = tmp_path / "shim"
    shim_dir.mkdir()
    monkeypatch.setattr("backend.app.providers.terminal.local_pty.tempfile.mkdtemp", lambda **_: str(shim_dir))

    listener, proxy_url = _listening_proxy_url()
    try:
        _write_launcher_bridge(tmp_path, 8888, proxy_url)
        proxy = load_launcher_proxy(8888, home=tmp_path)
    finally:
        listener.close()

    assert proxy is not None
    assert proxy.proxy_url == proxy_url
    assert proxy.env["http_proxy"] == proxy_url
    assert proxy.env["HTTPS_PROXY"] == proxy_url
    assert proxy.env["no_proxy"] == "localhost,127.0.0.1,::1"

    provider = LocalPtyTerminalProvider()
    provider._shell = "/bin/bash"
    provider.launcher_proxy_env = proxy.env
    env = provider._terminal_env()

    assert env["https_proxy"] == proxy_url

    script = provider._cwd_init_script()
    assert script.startswith(_CHEMSSH_CWD_INIT_SH)
    assert script.index("source /etc/profile") < script.index(f"export http_proxy='{proxy_url}'")
    assert "export NO_PROXY='localhost,127.0.0.1,::1'" in script


def test_terminal_env_drops_proxy_inherited_from_service(
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
) -> None:
    shim_dir = tmp_path / "shim"
    shim_dir.mkdir()
    monkeypatch.setattr("backend.app.providers.terminal.local_pty.tempfile.mkdtemp", lambda **_: str(shim_dir))
    monkeypatch.setenv("http_proxy", "http://127.0.0.1:9999")
    monkeypatch.setenv("NO_PROXY", "example.internal")

    provider = LocalPtyTerminalProvider()
    provider._shell = "/bin/bash"

    env = provider._terminal_env()
    inherited_keys = {key.lower() for key in env}
    assert "http_proxy" not in inherited_keys
    assert "no_proxy" not in inherited_keys

    provider.launcher_proxy_env = {"http_proxy": "http://127.0.0.1:41000"}
    env = provider._terminal_env()
    assert env["http_proxy"] == "http://127.0.0.1:41000"
    assert "no_proxy" not in {key.lower() for key in env}


def test_launcher_proxy_bridge_filters_env_and_fills_defaults(tmp_path: Path) -> None:
    listener, proxy_url = _listening_proxy_url()
    try:
        _write_launcher_bridge(
            tmp_path,
            8888,
            proxy_url,
            env={
                "http_proxy": "http://192.0.2.10:3128",
                "https_proxy": proxy_url,
                "AWS_SECRET_ACCESS_KEY": "token",
                "no_proxy": "example.com",
            },
        )
        proxy = load_launcher_proxy(8888, home=tmp_path)
    finally:
        listener.close()

    assert proxy is not None
    assert proxy.env["http_proxy"] == proxy_url
    assert proxy.env["ALL_PROXY"] == proxy_url
    assert proxy.env["no_proxy"] == "example.com"
    assert "AWS_SECRET_ACCESS_KEY" not in proxy.env


@pytest.mark.parametrize(
    "proxy_url",
    ["http://192.0.2.10:3128", "socks5://127.0.0.1:7890", "http://127.0.0.1:0"],
)
def test_launcher_proxy_bridge_rejects_unsafe_proxy_url(tmp_path: Path, proxy_url: str) -> None:
    _write_launcher_bridge(tmp_path, 8888, proxy_url)

    assert load_launcher_proxy(8888, home=tmp_path) is None


@pytest.mark.parametrize("shape", ["userinfo", "path", "query"])
def test_launcher_proxy_bridge_rejects_urls_that_are_not_bare(tmp_path: Path, shape: str) -> None:
    listener, proxy_url = _listening_proxy_url()
    try:
        port = proxy_url.rsplit(":", 1)[1]
        variants = {
            "userinfo": f"http://user:REPLACE_ME@localhost:{port}",
            "path": f"{proxy_url}/proxy",
            "query": f"{proxy_url}?token=REPLACE_ME",
        }
        _write_launcher_bridge(tmp_path, 8888, variants[shape])

        assert load_launcher_proxy(8888, home=tmp_path) is None
    finally:
        listener.close()


def test_launcher_proxy_bridge_ignores_oversized_file(
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
) -> None:
    listener, proxy_url = _listening_proxy_url()
    try:
        # The payload stays valid and reachable, so only the size guard can
        # reject it: a broken JSON payload would pass this test by accident.
        path = bridge_path(8888, tmp_path)
        path.parent.mkdir(parents=True, exist_ok=True)
        payload = {
            "version": 1,
            "proxy_url": proxy_url,
            "no_proxy": "localhost,127.0.0.1,::1",
            "env": {"http_proxy": proxy_url},
            "pad": "x" * (MAX_BRIDGE_BYTES + 1),
        }
        path.write_text(json.dumps(payload), encoding="utf-8")
        size = path.stat().st_size
        assert size > MAX_BRIDGE_BYTES

        assert load_launcher_proxy(8888, home=tmp_path) is None

        # Raising the limit must accept the very same file, which keeps both
        # directions of this assertion tied to the guard.
        monkeypatch.setattr("backend.app.providers.terminal.launcher_proxy.MAX_BRIDGE_BYTES", size)
        proxy = load_launcher_proxy(8888, home=tmp_path)
        assert proxy is not None
        assert proxy.proxy_url == proxy_url
    finally:
        listener.close()


def test_launcher_proxy_bridge_rejects_stale_endpoint(tmp_path: Path) -> None:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as listener:
        listener.bind(("127.0.0.1", 0))
        closed_port = listener.getsockname()[1]

    _write_launcher_bridge(tmp_path, 8888, f"http://127.0.0.1:{closed_port}")

    assert load_launcher_proxy(8888, home=tmp_path, timeout=0.2) is None


def test_launcher_proxy_bridge_ignores_invalid_files(tmp_path: Path) -> None:
    path = bridge_path(8888, tmp_path)
    path.parent.mkdir(parents=True)
    path.write_text("{not json", encoding="utf-8")
    assert load_launcher_proxy(8888, home=tmp_path) is None

    path.write_text(json.dumps({"version": 2, "proxy_url": "http://127.0.0.1:1234"}), encoding="utf-8")
    assert load_launcher_proxy(8888, home=tmp_path) is None
    assert load_launcher_proxy(9999, home=tmp_path) is None


def test_launcher_proxy_bridge_rejects_symlink(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    path = bridge_path(8888, tmp_path)
    path.parent.mkdir()
    target = tmp_path / "valid.json"
    target.write_text(json.dumps({"version": 1, "proxy_url": "http://127.0.0.1:1234"}), encoding="utf-8")
    try:
        path.symlink_to(target)
    except (OSError, NotImplementedError):
        pytest.skip("symlinks unavailable")
    monkeypatch.setattr("backend.app.providers.terminal.launcher_proxy._reachable", lambda *args: True)
    assert load_launcher_proxy(8888, home=tmp_path) is None


def test_terminal_manager_passes_launcher_proxy_env(
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
) -> None:
    proxy = LauncherProxy(proxy_url="http://127.0.0.1:41234", env={"http_proxy": "http://127.0.0.1:41234"})
    seen: list[int] = []

    def fake_load(port: int) -> LauncherProxy:
        seen.append(port)
        return proxy

    monkeypatch.setattr("backend.app.services.terminal_service.LocalPtyTerminalProvider", FakeTerminalProvider)
    monkeypatch.setattr("backend.app.services.terminal_service.load_launcher_proxy", fake_load)
    settings = Settings(workspace=WorkspaceConfig(root=tmp_path))
    manager = TerminalManager()

    session = manager.create_session(settings, CLIENT_A, None, None, None, None)

    assert seen == [settings.server.port]
    assert getattr(session.provider, "launcher_proxy_env") == proxy.env

    manager.close_session(session.session_id, CLIENT_A)


def test_create_session_reads_launcher_bridge_outside_the_lock(
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
) -> None:
    manager = TerminalManager()
    lock_free: list[bool] = []

    def fake_load(port: int) -> None:
        acquired: list[bool] = []

        def probe() -> None:
            got = manager._lock.acquire(blocking=False)
            acquired.append(got)
            if got:
                manager._lock.release()

        thread = threading.Thread(target=probe)
        thread.start()
        thread.join()
        lock_free.append(acquired[0])
        return None

    monkeypatch.setattr("backend.app.services.terminal_service.LocalPtyTerminalProvider", FakeTerminalProvider)
    monkeypatch.setattr("backend.app.services.terminal_service.load_launcher_proxy", fake_load)
    settings = Settings(workspace=WorkspaceConfig(root=tmp_path))

    session = manager.create_session(settings, CLIENT_A, None, None, None, None)

    assert lock_free == [True], "the launcher bridge must be read outside the session lock"
    assert session.provider.launcher_proxy_env == {}

    manager.close_session(session.session_id, CLIENT_A)


def test_terminal_shims_include_vim_terminal_probe_workaround(
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
) -> None:
    provider = LocalPtyTerminalProvider()

    def fake_mkdtemp(prefix: str) -> str:
        path = tmp_path / prefix.rstrip("-")
        path.mkdir()
        return str(path)

    monkeypatch.setattr("backend.app.providers.terminal.local_pty.tempfile.mkdtemp", fake_mkdtemp)

    shim_dir = provider._ensure_transfer_shims()

    for command in ("vi", "vim"):
        wrapper = shim_dir / command
        assert wrapper.exists()
        content = wrapper.read_text(encoding="utf-8")
        assert "--cmd 'set t_RV= t_u7= t_RF= t_RB= t_RK='" in content
        assert f"real_command=$(command -v {command} 2>/dev/null)" in content


def test_terminal_shims_skip_vim_wrappers_when_compatibility_disabled(
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
) -> None:
    provider = LocalPtyTerminalProvider()
    provider.vim_compatibility = False

    def fake_mkdtemp(prefix: str) -> str:
        path = tmp_path / prefix.rstrip("-")
        path.mkdir()
        return str(path)

    monkeypatch.setattr("backend.app.providers.terminal.local_pty.tempfile.mkdtemp", fake_mkdtemp)

    shim_dir = provider._ensure_transfer_shims()

    assert (shim_dir / "rz").exists()
    assert (shim_dir / "sz").exists()
    assert not (shim_dir / "vi").exists()
    assert not (shim_dir / "vim").exists()


def test_transfer_shim_posix_wrapper_prefers_packaged_executable(
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
) -> None:
    provider = LocalPtyTerminalProvider()

    def fake_mkdtemp(prefix: str) -> str:
        path = tmp_path / prefix.rstrip("-")
        path.mkdir()
        return str(path)

    monkeypatch.setattr("backend.app.providers.terminal.local_pty.tempfile.mkdtemp", fake_mkdtemp)

    shim_dir = provider._ensure_transfer_shims()

    helper = shim_dir / "_chemssh_transfer_shim.py"
    helper_content = helper.read_text(encoding="utf-8")
    wrapper = (shim_dir / "sz").read_text(encoding="utf-8")

    assert helper_content.startswith("from __future__ import annotations\n")
    assert "--terminal-transfer-shim 'download'" in wrapper
    assert "_chemssh_transfer_shim.py" in wrapper
    assert "'download' \"$@\"" in wrapper
    assert str(Path(sys.executable)) in wrapper
    assert "CHEMSSH_TRANSFER_PYTHON" not in wrapper
    assert "command -v python3" not in wrapper


def test_terminal_session_sync_cwd_validates_workspace(tmp_path: Path) -> None:
    provider = FakeTerminalProvider()
    provider.start(str(tmp_path), 24, 80)
    created_at = utc_now()
    session = TerminalSession(
        session_id="term_test",
        client_id=CLIENT_A,
        provider=provider,
        cwd=str(tmp_path),
        created_at=created_at,
        last_active_at=created_at,
        security=WorkspaceSecurity(tmp_path),
        allow_sync_cwd=True,
    )
    subdir = tmp_path / "calc"
    subdir.mkdir()

    with pytest.raises(AppError) as exc:
        session.sync_cwd(str(subdir))

    assert session.cwd == str(tmp_path.resolve())
    assert provider.writes == []
    assert exc.value.code == "TERMINAL_SYNC_UNSUPPORTED"

    with pytest.raises(AppError) as exc:
        session.sync_cwd(str(tmp_path.parent))

    assert exc.value.code == "FORBIDDEN_PATH"


def test_terminal_session_sync_cwd_queues_without_optimistic_update(tmp_path: Path) -> None:
    class QueueCwdProvider(FakeTerminalProvider):
        def __init__(self) -> None:
            super().__init__()
            self.queued_cwds: list[tuple[str, int]] = []

        def queue_cwd(self, path: str, request_id: int) -> bool:
            self.queued_cwds.append((path, request_id))
            return True

    provider = QueueCwdProvider()
    provider.start(str(tmp_path), 24, 80)
    now = utc_now()
    session = TerminalSession(
        session_id="term_test",
        client_id=CLIENT_A,
        provider=provider,
        cwd=str(tmp_path),
        created_at=now,
        last_active_at=now,
        security=WorkspaceSecurity(tmp_path),
        allow_sync_cwd=True,
    )
    first = tmp_path / "first"
    latest = tmp_path / "latest"
    first.mkdir()
    latest.mkdir()

    session.sync_cwd(str(first), 1)
    session.sync_cwd(str(latest), 2)

    assert provider.queued_cwds == [(str(first.resolve()), 1), (str(latest.resolve()), 2)]
    assert provider.writes == []
    assert session.cwd == str(tmp_path.resolve())


def test_terminal_session_extracts_cwd_marker_without_echo(tmp_path: Path) -> None:
    provider = FakeTerminalProvider()
    provider.start(str(tmp_path), 24, 80)
    created_at = utc_now()
    session = TerminalSession(
        session_id="term_test",
        client_id=CLIENT_A,
        provider=provider,
        cwd=str(tmp_path),
        created_at=created_at,
        last_active_at=created_at,
        security=WorkspaceSecurity(tmp_path),
        allow_sync_cwd=True,
    )
    subdir = tmp_path / "calc"
    subdir.mkdir()

    provider.writes.clear()
    provider.read = lambda size=4096: f"before\x1b]633;P;Cwd={subdir}\x07after"  # type: ignore[method-assign]

    assert session.read() == "beforeafter"
    assert session.cwd == str(subdir.resolve())
    assert session.consume_prompt_events() == [{"type": "cwd", "path": str(subdir.resolve())}]
    assert session.consume_prompt_events() == []


def test_terminal_session_emits_command_done_after_user_command(tmp_path: Path) -> None:
    provider = FakeTerminalProvider()
    provider.start(str(tmp_path), 24, 80)
    created_at = utc_now()
    session = TerminalSession(
        session_id="term_test",
        client_id=CLIENT_A,
        provider=provider,
        cwd=str(tmp_path),
        created_at=created_at,
        last_active_at=created_at,
        security=WorkspaceSecurity(tmp_path),
        allow_sync_cwd=True,
    )

    provider.read = lambda size=4096: f"\x1b]633;P;Cwd={tmp_path}\x07"  # type: ignore[method-assign]
    assert session.read() == ""
    assert session.consume_prompt_events() == []

    session.write("touch result.out\r")
    assert session.read() == ""
    assert session.consume_prompt_events() == [{"type": "command_done", "seq": 1, "path": str(tmp_path.resolve())}]


def test_terminal_session_write_timeout_does_not_record_unwritten_command(tmp_path: Path) -> None:
    class TimeoutProvider(FakeTerminalProvider):
        def write(self, data: str) -> None:
            raise TimeoutError("test timeout")

    provider = TimeoutProvider()
    provider.start(str(tmp_path), 24, 80)
    created_at = utc_now()
    session = TerminalSession(
        session_id="term_timeout",
        client_id=CLIENT_A,
        provider=provider,
        cwd=str(tmp_path),
        created_at=created_at,
        last_active_at=created_at,
        security=WorkspaceSecurity(tmp_path),
        allow_sync_cwd=True,
    )

    with pytest.raises(TimeoutError):
        session.write("touch should-not-be-counted\r")

    assert session._entered_command_count == 0
    assert session._shell_prompt_ready is True
    assert session.last_active_at == created_at


def test_terminal_session_does_not_accumulate_command_done_inside_repl(tmp_path: Path) -> None:
    provider = FakeTerminalProvider()
    provider.start(str(tmp_path), 24, 80)
    created_at = utc_now()
    session = TerminalSession(
        session_id="term_test",
        client_id=CLIENT_A,
        provider=provider,
        cwd=str(tmp_path),
        created_at=created_at,
        last_active_at=created_at,
        security=WorkspaceSecurity(tmp_path),
        allow_sync_cwd=True,
    )

    provider.read = lambda size=4096: f"\x1b]633;P;Cwd={tmp_path}\x07"  # type: ignore[method-assign]
    assert session.read() == ""
    assert session.consume_prompt_events() == []

    session.write("python\r")
    session.write("print(1)\r")
    session.write("exit()\r")

    assert session.read() == ""
    [event] = session.consume_prompt_events()
    assert event["seq"] == 1

    assert session.read() == ""
    assert session.consume_prompt_events() == []


def test_terminal_session_emits_command_done_for_pasted_shell_commands(tmp_path: Path) -> None:
    provider = FakeTerminalProvider()
    provider.start(str(tmp_path), 24, 80)
    created_at = utc_now()
    session = TerminalSession(
        session_id="term_test",
        client_id=CLIENT_A,
        provider=provider,
        cwd=str(tmp_path),
        created_at=created_at,
        last_active_at=created_at,
        security=WorkspaceSecurity(tmp_path),
        allow_sync_cwd=True,
    )

    cwd_marker = f"\x1b]633;P;Cwd={tmp_path}\x07"
    provider.read = lambda size=4096: f"{cwd_marker}{cwd_marker}"  # type: ignore[method-assign]
    session.write("touch a.out\r touch b.out\n")

    assert session.read() == ""
    events = session.consume_prompt_events()
    assert [event["seq"] for event in events] == [1, 2]


def test_terminal_manager_enforces_session_limit(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> None:
    monkeypatch.setattr("backend.app.services.terminal_service.LocalPtyTerminalProvider", FakeTerminalProvider)
    settings = Settings(
        workspace=WorkspaceConfig(root=tmp_path),
        terminal=TerminalConfig(max_sessions=1, default_rows=33, default_cols=101),
    )
    manager = TerminalManager()

    session = manager.create_session(settings, CLIENT_A, None, None, None, None)

    assert session.cwd == str(tmp_path.resolve())
    assert session.provider.rows == 33
    assert session.provider.cols == 101

    with pytest.raises(AppError) as exc:
        manager.create_session(settings, CLIENT_A, None, None, None, None)

    assert exc.value.code == "TERMINAL_LIMIT_REACHED"
    other_session = manager.create_session(settings, CLIENT_B, None, None, None, None)
    assert other_session.client_id == CLIENT_B

    manager.close_session(session.session_id, CLIENT_A)
    manager.close_session(other_session.session_id, CLIENT_B)


def test_terminal_manager_passes_vim_compatibility_to_provider(
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
) -> None:
    monkeypatch.setattr("backend.app.services.terminal_service.LocalPtyTerminalProvider", FakeTerminalProvider)
    settings = Settings(workspace=WorkspaceConfig(root=tmp_path))
    manager = TerminalManager()

    session = manager.create_session(settings, CLIENT_A, None, None, None, None, vim_compatibility=False)

    assert getattr(session.provider, "vim_compatibility") is False

    manager.close_session(session.session_id, CLIENT_A)


def test_terminal_manager_releases_session_after_client_disconnect(
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
) -> None:
    monkeypatch.setattr("backend.app.services.terminal_service.LocalPtyTerminalProvider", FakeTerminalProvider)
    settings = Settings(workspace=WorkspaceConfig(root=tmp_path))
    manager = TerminalManager()
    session = manager.create_session(settings, CLIENT_A, None, None, None, None)

    attached = manager.attach_client(session.session_id, CLIENT_A)
    manager.detach_client(session.session_id, CLIENT_A)

    assert attached.clients == 0
    assert attached.is_alive() is False
    assert manager.list_sessions(CLIENT_A) == []


def test_terminal_manager_scopes_sessions_to_client(
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
) -> None:
    monkeypatch.setattr("backend.app.services.terminal_service.LocalPtyTerminalProvider", FakeTerminalProvider)
    settings = Settings(workspace=WorkspaceConfig(root=tmp_path))
    manager = TerminalManager()

    session_a = manager.create_session(settings, CLIENT_A, None, None, None, None)
    session_b = manager.create_session(settings, CLIENT_B, None, None, None, None)

    assert [item.session_id for item in manager.list_sessions(CLIENT_A)] == [session_a.session_id]
    assert [item.session_id for item in manager.list_sessions(CLIENT_B)] == [session_b.session_id]

    with pytest.raises(AppError) as exc:
        manager.close_session(session_b.session_id, CLIENT_A)

    assert exc.value.code == "TERMINAL_SESSION_NOT_FOUND"
    assert session_b.is_alive() is True

    with pytest.raises(AppError) as exc:
        manager.attach_client(session_b.session_id, CLIENT_A)

    assert exc.value.code == "TERMINAL_SESSION_NOT_FOUND"

    manager.close_session(session_a.session_id, CLIENT_A)
    manager.close_session(session_b.session_id, CLIENT_B)


def test_terminal_sessions_api(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> None:
    monkeypatch.setattr("backend.app.services.terminal_service.LocalPtyTerminalProvider", FakeTerminalProvider)
    terminal_manager.sessions.clear()
    settings = Settings(workspace=WorkspaceConfig(root=tmp_path))
    client = TestClient(create_app(settings))

    missing_client = client.get("/api/terminal/sessions")
    assert missing_client.status_code == 400
    assert missing_client.json()["error"]["code"] == "CLIENT_ID_REQUIRED"

    created = client.post(
        "/api/terminal/sessions",
        headers=CLIENT_A_HEADERS,
        json={"cwd": str(tmp_path), "rows": 20, "cols": 80, "vim_compatibility": False},
    )

    assert created.status_code == 200
    session_id = created.json()["session_id"]
    assert getattr(terminal_manager.sessions[session_id].provider, "vim_compatibility") is False

    listed = client.get("/api/terminal/sessions", headers=CLIENT_A_HEADERS)
    assert listed.status_code == 200
    assert any(item["session_id"] == session_id for item in listed.json()["items"])

    other_listed = client.get("/api/terminal/sessions", headers=CLIENT_B_HEADERS)
    assert other_listed.status_code == 200
    assert other_listed.json()["items"] == []

    wrong_client_close = client.delete(f"/api/terminal/sessions/{session_id}", headers=CLIENT_B_HEADERS)
    assert wrong_client_close.status_code == 404

    closed = client.delete(f"/api/terminal/sessions/{session_id}", headers=CLIENT_A_HEADERS)
    assert closed.status_code == 200
    assert closed.json()["success"] is True


def test_terminal_websocket_requires_token_when_enabled(tmp_path: Path) -> None:
    settings = Settings(
        workspace=WorkspaceConfig(root=tmp_path),
        security=SecurityConfig(enable_token=True, token="test-secret"),
    )
    client = TestClient(create_app(settings))

    with pytest.raises(WebSocketDisconnect) as exc:
        with client.websocket_connect(f"/api/terminal/ws/missing?client_id={CLIENT_A}"):
            pass

    assert exc.value.code == 1008


def test_terminal_websocket_preserves_attachment_and_handles_write_timeout(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    writes: list[str] = []

    class TimeoutTerminalProvider(FakeTerminalProvider):
        def write(self, data: str) -> None:
            writes.append(data)
            if len(writes) <= 2:
                raise TimeoutError("test timeout")

    monkeypatch.setattr("backend.app.services.terminal_service.LocalPtyTerminalProvider", TimeoutTerminalProvider)
    ready_protocol = "chemssh-terminal-ready"
    settings = Settings(workspace=WorkspaceConfig(root=tmp_path))
    with TestClient(create_app(settings)) as client:
        created = client.post("/api/terminal/sessions", headers=CLIENT_A_HEADERS, json={})
        assert created.status_code == 200
        session_id = created.json()["session_id"]
        url = f"/api/terminal/ws/{session_id}?client_id={CLIENT_A}&binary=1"
        try:
            with client.websocket_connect(url, subprotocols=[ready_protocol]) as ws:
                assert ws.accepted_subprotocol == ready_protocol
                assert ws.receive_json() == {"type": "ready"}
                ws.send_bytes(b"one")
                assert ws.receive_json()["code"] == "TERMINAL_WRITE_TIMEOUT"
                with client.websocket_connect(url, subprotocols=[ready_protocol]) as duplicate:
                    assert duplicate.accepted_subprotocol == ready_protocol
                    assert duplicate.receive_json()["code"] == "TERMINAL_SESSION_ATTACHED"
                    with pytest.raises(WebSocketDisconnect) as closed:
                        duplicate.receive_json()
                    assert closed.value.code == 1013
                ws.send_json({"type": "input", "data": "two"})
                assert ws.receive_json()["code"] == "TERMINAL_WRITE_TIMEOUT"
                ws.send_bytes(b"three")
                ws.send_json({"type": "invalid"})
                assert ws.receive_json()["code"] == "INVALID_MESSAGE_TYPE"
                assert writes == ["one", "two", "three"]
        finally:
            client.delete(f"/api/terminal/sessions/{session_id}", headers=CLIENT_A_HEADERS)


def test_terminal_websocket_reports_control_timeout_and_continues_reading(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path,
) -> None:
    class ControlTimeoutProvider(FakeTerminalProvider):
        chunks = iter(("rz waiting to receive.**B0100", "shell output"))

        def read(self, size: int = 4096) -> str:
            return next(self.chunks, "")

        def write_control(self, data: str) -> None:
            raise TimeoutError("test interrupt timeout")

    monkeypatch.setattr("backend.app.services.terminal_service.LocalPtyTerminalProvider", ControlTimeoutProvider)
    settings = Settings(workspace=WorkspaceConfig(root=tmp_path))
    with TestClient(create_app(settings)) as client:
        created = client.post("/api/terminal/sessions", headers=CLIENT_A_HEADERS, json={})
        assert created.status_code == 200
        session_id = created.json()["session_id"]
        try:
            with client.websocket_connect(f"/api/terminal/ws/{session_id}?client_id={CLIENT_A}") as ws:
                assert ws.receive_json()["code"] == "TERMINAL_WRITE_TIMEOUT"
                assert ws.receive_json() == {"type": "output", "data": "shell output"}
                ws.send_json({"type": "input", "data": "later input"})
                ws.send_json({"type": "invalid"})
                assert ws.receive_json()["code"] == "INVALID_MESSAGE_TYPE"
                assert terminal_manager.sessions[session_id].provider.writes == ["later input"]
        finally:
            client.delete(f"/api/terminal/sessions/{session_id}", headers=CLIENT_A_HEADERS)


def test_terminal_websocket_correlates_cwd_sync_errors_and_results(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    from queue import Empty, Queue

    class SyncTerminalProvider(FakeTerminalProvider):
        def __init__(self) -> None:
            super().__init__()
            self.output: Queue[str] = Queue()

        def read(self, size: int = 4096) -> str:
            try:
                return self.output.get(timeout=0.02)
            except Empty:
                return ""

        def queue_cwd(self, path: str, request_id: int) -> bool:
            self.output.put(f"\x1b]777;chemssh-cwd-sync;{request_id};applied;{path}\x07")
            return True

    monkeypatch.setattr("backend.app.services.terminal_service.LocalPtyTerminalProvider", SyncTerminalProvider)
    target = tmp_path / "target"
    target.mkdir()
    settings = Settings(workspace=WorkspaceConfig(root=tmp_path))
    with TestClient(create_app(settings)) as client:
        response = client.post("/api/terminal/sessions", headers=CLIENT_A_HEADERS, json={})
        assert response.status_code == 200
        session_id = response.json()["session_id"]
        try:
            with client.websocket_connect(f"/api/terminal/ws/{session_id}?client_id={CLIENT_A}&binary=1") as ws:
                ws.send_json({"type": "queue_cwd", "path": str(tmp_path.parent), "request_id": 1})
                error = ws.receive_json()
                assert (error["type"], error["code"], error["request_id"]) == ("error", "FORBIDDEN_PATH", 1)

                ws.send_json({"type": "queue_cwd", "path": str(target), "request_id": 2})
                assert ws.receive_json() == {"type": "cwd_sync_result", "request_id": 2, "path": str(target.resolve())}

                ws.send_json({"type": "sync_cwd", "path": str(tmp_path)})
                assert ws.receive_json() == {"type": "cwd", "path": str(tmp_path.resolve())}
        finally:
            client.delete(f"/api/terminal/sessions/{session_id}", headers=CLIENT_A_HEADERS)


# ---------------------------------------------------------------------------
# Bidirectional cwd sync: bash --rcfile init script
# ---------------------------------------------------------------------------


def test_terminal_cwd_init_script_contains_expected_snippets() -> None:
    """The Bash init script loads profiles before installing the prompt hooks."""
    from backend.app.providers.terminal.local_pty import _CHEMSSH_CWD_INIT_SH

    assert _CHEMSSH_CWD_INIT_SH
    # Marker fragment emitted by PROMPT_COMMAND (matches backend terminal_service.py parser)
    assert "033]633;P;Cwd=" in _CHEMSSH_CWD_INIT_SH
    assert "PROMPT_COMMAND" in _CHEMSSH_CWD_INIT_SH
    # Preserve login-shell behavior while allowing the marker to run after profiles
    assert "source /etc/profile" in _CHEMSSH_CWD_INIT_SH
    assert "${HOME}/.bash_profile" in _CHEMSSH_CWD_INIT_SH
    assert "${HOME}/.bash_login" in _CHEMSSH_CWD_INIT_SH
    assert "${HOME}/.profile" in _CHEMSSH_CWD_INIT_SH
    assert "__chemssh_apply_pending_cwd" in _CHEMSSH_CWD_INIT_SH
    # Login profiles may rebuild PATH; the shim must be re-asserted afterwards
    assert "${CHEMSSH_TRANSFER_SHIM_DIR}" in _CHEMSSH_CWD_INIT_SH
    assert _CHEMSSH_CWD_INIT_SH.index("source /etc/profile") < _CHEMSSH_CWD_INIT_SH.index(
        "${CHEMSSH_TRANSFER_SHIM_DIR}"
    )
    assert "hash -r" in _CHEMSSH_CWD_INIT_SH


def test_local_pty_emits_cwd_init_script_into_transfer_shim_dir(
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
) -> None:
    """_chemssh_cwd_init_path writes the init script next to the transfer shims and
    reuses it on subsequent calls. terminate() must clean up the script."""
    provider = LocalPtyTerminalProvider()

    def fake_mkdtemp(prefix: str) -> str:
        path = tmp_path / prefix.rstrip("-")
        path.mkdir()
        return str(path)

    monkeypatch.setattr("backend.app.providers.terminal.local_pty.tempfile.mkdtemp", fake_mkdtemp)

    monkeypatch.setattr("backend.app.providers.terminal.local_pty._build_bash_cwd_hook", lambda: None)
    init_path_1 = provider._chemssh_cwd_init_path()
    init_path_2 = provider._chemssh_cwd_init_path()

    assert init_path_1 == init_path_2
    assert init_path_1.exists()
    assert init_path_1.parent == provider._ensure_transfer_shims()
    assert "033]633;P;Cwd=" in init_path_1.read_text(encoding="utf-8")

    provider.terminate()
    assert not init_path_1.exists()


def test_local_pty_env_leaves_prompt_command_to_bash_init(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.setenv("PROMPT_COMMAND", "user_prompt_hook")
    monkeypatch.setattr("backend.app.providers.terminal.local_pty._is_windows", lambda: False)

    provider = LocalPtyTerminalProvider()
    provider._shell = "/bin/bash"
    env = provider._terminal_env()

    assert env["PROMPT_COMMAND"] == "user_prompt_hook"
    provider.terminate()


def test_terminal_env_exports_transfer_shim_dir(
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
) -> None:
    """The rcfile re-asserts PATH after login profiles, so it needs the shim dir."""
    shim_dir = tmp_path / "shim"
    shim_dir.mkdir()
    monkeypatch.setattr("backend.app.providers.terminal.local_pty.tempfile.mkdtemp", lambda **_: str(shim_dir))
    monkeypatch.setattr("backend.app.providers.terminal.local_pty._is_windows", lambda: False)

    provider = LocalPtyTerminalProvider()
    provider._shell = "/bin/bash"
    env = provider._terminal_env()

    assert env["CHEMSSH_TRANSFER_SHIM_DIR"] == str(shim_dir)
    assert env["PATH"].split(os.pathsep)[0] == str(shim_dir)


def test_local_pty_start_uses_rcfile_for_bash_shell(
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
) -> None:
    """Bash is launched with --rcfile <our-init-script> -i; the init script
    emulates login profile loading and then recovers PROMPT_COMMAND."""
    captured: dict[str, object] = {}

    class FakePtyProcessUnicode:
        @staticmethod
        def spawn(argv, **kwargs):
            captured["argv"] = tuple(argv)
            captured["kwargs"] = kwargs
            return None

    monkeypatch.setitem(sys.modules, "ptyprocess", SimpleNamespace(PtyProcessUnicode=FakePtyProcessUnicode))
    monkeypatch.setattr("backend.app.providers.terminal.local_pty._is_windows", lambda: False)
    monkeypatch.setattr("backend.app.providers.terminal.local_pty._build_bash_cwd_hook", lambda: None)

    def fake_mkdtemp(prefix: str) -> str:
        path = tmp_path / prefix.rstrip("-")
        path.mkdir()
        return str(path)

    monkeypatch.setattr("backend.app.providers.terminal.local_pty.tempfile.mkdtemp", fake_mkdtemp)

    provider = LocalPtyTerminalProvider()
    provider.vim_compatibility = False
    provider.start(cwd=str(tmp_path), rows=30, cols=120, shell="/bin/bash")

    argv = captured["argv"]
    assert argv[0] == "/bin/bash"
    assert "-l" not in argv
    assert "--rcfile" in argv
    assert "-i" in argv

    rcfile_path = Path(argv[argv.index("--rcfile") + 1])
    assert rcfile_path.exists()
    init_content = rcfile_path.read_text(encoding="utf-8")
    assert "PROMPT_COMMAND" in init_content
    assert "033]633;P;Cwd=" in init_content
    assert "source /etc/profile" in init_content


def test_local_pty_start_skips_rcfile_for_non_bash_shell(
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
) -> None:
    """Zsh keeps the original -l launch; --rcfile is bash-specific."""
    captured: dict[str, object] = {}

    class FakePtyProcessUnicode:
        @staticmethod
        def spawn(argv, **kwargs):
            captured["argv"] = tuple(argv)
            return None

    monkeypatch.setitem(sys.modules, "ptyprocess", SimpleNamespace(PtyProcessUnicode=FakePtyProcessUnicode))
    monkeypatch.setattr("backend.app.providers.terminal.local_pty._is_windows", lambda: False)

    def fake_mkdtemp(prefix: str) -> str:
        path = tmp_path / prefix.rstrip("-")
        path.mkdir()
        return str(path)

    monkeypatch.setattr("backend.app.providers.terminal.local_pty.tempfile.mkdtemp", fake_mkdtemp)

    provider = LocalPtyTerminalProvider()
    provider.vim_compatibility = False
    provider.start(cwd=str(tmp_path), rows=30, cols=120, shell="/bin/zsh")

    argv = captured["argv"]
    assert argv[0] == "/bin/zsh"
    assert "-l" in argv
    assert "--rcfile" not in argv


@pytest.mark.skipif(sys.platform == "win32", reason="requires a POSIX PTY")
@pytest.mark.parametrize("shell_name", ["bash", "fish"])
def test_shell_prompt_sync_cwd_preserves_draft_and_waits_for_foreground(
    shell_name: str,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    shell = shutil.which(shell_name)
    if shell is None:
        pytest.skip(f"{shell_name} is not installed")

    # Isolate user startup files so this exercises only the ChemSSH prompt hook.
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setenv("XDG_CONFIG_HOME", str(tmp_path / "config"))
    monkeypatch.setenv("XDG_DATA_HOME", str(tmp_path / "data"))
    if shell_name == "bash":
        (tmp_path / ".bash_profile").write_text("PS1='test-shell> '\n", encoding="utf-8")
    else:
        fish_config = tmp_path / "config" / "fish"
        fish_config.mkdir(parents=True)
        (fish_config / "config.fish").write_text(
            "function fish_prompt\n    printf 'test-shell> '\nend\n", encoding="utf-8"
        )
    target = tmp_path / "目标 'one'; two"
    target.mkdir()
    intermediate = tmp_path / "intermediate"
    intermediate.mkdir()
    draft_marker = tmp_path / "draft-command-finished"
    foreground_marker = target / "foreground-command-finished"
    provider = LocalPtyTerminalProvider()
    provider.vim_compatibility = False
    monkeypatch.setattr(provider, "write_control", lambda data: pytest.fail(f"unexpected PTY input: {data!r}"))
    now = utc_now()
    session = TerminalSession(
        session_id=f"term_{shell_name}",
        client_id=CLIENT_A,
        provider=provider,
        cwd=str(tmp_path.resolve()),
        created_at=now,
        last_active_at=now,
        security=WorkspaceSecurity(tmp_path),
        allow_sync_cwd=True,
    )

    def wait_until(predicate, timeout: float = 5.0) -> str:
        output = ""
        deadline = monotonic() + timeout
        while monotonic() < deadline:
            output += session.read()
            if predicate(output):
                return output
        raise AssertionError(f"timed out waiting for shell output; got {output!r}")

    try:
        provider.start(str(tmp_path), 24, 100, shell)
        wait_until(lambda output: "test-shell> " in output)

        session.write("touch draft-ommand-finished")
        wait_until(lambda output: "draft-ommand-finished" in output)
        session.write("\x01" + "\x06" * len("touch draft-"))  # Place the cursor after the hyphen.

        # While the shell editor owns the tty, publish a request. It must not
        # type into, erase, or execute the current draft.
        session.sync_cwd(str(target), 1)
        session.read()
        assert session.cwd == str(tmp_path.resolve())
        assert session.consume_prompt_events() == []
        assert not draft_marker.exists()

        session.write("c\r")
        wait_until(lambda output: session.cwd == str(target.resolve()))
        assert draft_marker.exists()
        assert session.consume_prompt_events() == [
            {"type": "command_done", "seq": 1, "path": str(tmp_path.resolve())},
            {"type": "cwd_sync_result", "request_id": 1, "path": str(target.resolve())},
        ]

        # A running foreground command receives no injected bytes. Once it exits,
        # the next prompt applies the newest queued cwd and reports that cwd.
        session.write(f'echo running; read answer; test "$answer" = finish && touch {foreground_marker.name}\r')
        wait_until(lambda output: "\rrunning\r\n" in output or "\nrunning\r\n" in output)
        session.sync_cwd(str(intermediate), 2)
        session.sync_cwd(str(tmp_path), 3)
        session.read()
        assert session.consume_prompt_events() == []
        assert session.cwd == str(target.resolve())
        assert not foreground_marker.exists()

        session.write("finish\r")
        wait_until(lambda output: session.cwd == str(tmp_path.resolve()))
        assert foreground_marker.exists()
        assert session.consume_prompt_events() == [
            {"type": "command_done", "seq": 2, "path": str(target.resolve())},
            {"type": "cwd_sync_result", "request_id": 3, "path": str(tmp_path.resolve())},
        ]

        # Keep the shell occupied while removing the validated target so the
        # idle hook cannot consume this request before the directory is gone.
        session.write('echo removing; read answer\r')
        wait_until(lambda output: "\rremoving\r\n" in output or "\nremoving\r\n" in output)
        session.sync_cwd(str(intermediate), 4)
        intermediate.rmdir()
        session.write("finish\r")
        events: list[dict] = []

        def received_failed_sync(_output: str) -> bool:
            events.extend(session.consume_prompt_events())
            return any(event.get("request_id") == 4 for event in events)

        wait_until(received_failed_sync)
        assert session.cwd == str(tmp_path.resolve())
        assert events == [
            {"type": "command_done", "seq": 3, "path": str(tmp_path.resolve())},
            {"type": "cwd_sync_result", "request_id": 4, "path": None},
        ]
    finally:
        provider.terminate()


@pytest.mark.skipif(sys.platform != "linux", reason="requires Linux Bash 5.2 and Readline 8.2")
@pytest.mark.parametrize("native_hook", [True, False], ids=["idle", "prompt-fallback"])
def test_bash_cwd_sync_at_empty_prompt(
    native_hook: bool, tmp_path: Path, monkeypatch: pytest.MonkeyPatch,
) -> None:
    bash = shutil.which("bash")
    if bash is None:
        pytest.skip("Bash is not installed")
    if native_hook:
        version = subprocess.check_output([bash, "--noprofile", "--norc", "-c", 'printf "%s.%s" "${BASH_VERSINFO[0]}" "${BASH_VERSINFO[1]}"'], text=True)
        if version != "5.2" or not shutil.which("cc"):
            pytest.skip("requires Bash 5.2 and a C compiler")
    else:
        monkeypatch.setattr("backend.app.providers.terminal.local_pty._build_bash_cwd_hook", lambda: None)

    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setenv("LC_ALL", "C.UTF-8")
    (tmp_path / ".bash_profile").write_text("PS1='test-cwd:\\w> '\n", encoding="utf-8")
    target = tmp_path / "next"
    target.mkdir()
    now = utc_now()
    provider = LocalPtyTerminalProvider()
    provider.vim_compatibility = False
    session = TerminalSession("term_bash_idle", CLIENT_A, provider, str(tmp_path), now, now, WorkspaceSecurity(tmp_path), True)

    def wait_for_text(text: str) -> str:
        output = ""
        deadline = monotonic() + 5
        while text not in output and monotonic() < deadline:
            output += session.read()
        assert text in output, repr(output)
        return output

    try:
        provider.start(str(tmp_path), 24, 100, bash)
        wait_for_text("test-cwd:~> ")
        session.sync_cwd(str(target), 42)
        # The native path has no call to write() or write_control().
        if not native_hook:
            session.read()
            assert session.cwd == str(tmp_path)
            assert session.consume_prompt_events() == []
            session.write("\r")
        output = wait_for_text("test-cwd:~/next> ")
        deadline = monotonic() + 5
        while session.cwd != str(target) and monotonic() < deadline:
            output += session.read()
        events = session.consume_prompt_events()
        if not native_hook:
            assert events.pop(0) == {"type": "command_done", "seq": 1, "path": str(tmp_path)}
        assert events == [{"type": "cwd_sync_result", "request_id": 42, "path": str(target)}]
        assert session.cwd == str(target)
        assert "chemssh-cwd-sync" not in output

        session.write("printf 'actual:%s\\n' \"$PWD\"\r")
        wait_for_text(f"actual:{target}\r\n")
    finally:
        provider.terminate()


@pytest.mark.skipif(sys.platform == "win32", reason="requires a POSIX fish PTY")
def test_fish_cwd_sync_inside_nested_prompt_read(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch,
) -> None:
    fish = shutil.which("fish")
    if fish is None:
        pytest.skip("fish is not installed")

    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setenv("XDG_CONFIG_HOME", str(tmp_path / "config"))
    monkeypatch.setenv("XDG_DATA_HOME", str(tmp_path / "data"))
    fish_config = tmp_path / "config" / "fish"
    fish_config.mkdir(parents=True)
    (fish_config / "config.fish").write_text(
        "function fish_prompt\n"
        "    builtin read -P 'nested> ' answer\n"
        "    printf 'fish-cwd-prompt:%s\\n' $PWD\n"
        "    printf 'test-fish> '\n"
        "end\n",
        encoding="utf-8",
    )
    target = tmp_path / "next"
    target.mkdir()
    now = utc_now()
    provider = LocalPtyTerminalProvider()
    provider.vim_compatibility = False
    session = TerminalSession(
        "term_fish_nested_prompt", CLIENT_A, provider, str(tmp_path), now, now,
        WorkspaceSecurity(tmp_path), True,
    )

    def wait_for_text(text: str) -> str:
        output = ""
        deadline = monotonic() + 5
        while text not in output and monotonic() < deadline:
            output += session.read()
        assert text in output, repr(output)
        return output

    try:
        provider.start(str(tmp_path), 24, 100, fish)
        wait_for_text("nested> ")
        session.sync_cwd(str(target), 71)
        # The hook runs before the user's fish_prompt function; verify the
        # interactive nested read does not corrupt input or lose later sync.
        session.read()
        assert session.cwd == str(tmp_path.resolve())
        assert session.consume_prompt_events() == []

        session.write("continue\r")
        wait_for_text("test-fish> ")
        session.sync_cwd(str(target), 72)
        assert session.consume_prompt_events() == []
        session.write("printf 'shell-cwd:%s\\n' $PWD\r")
        output = wait_for_text(f"shell-cwd:{tmp_path.resolve()}")
        wait_for_text("nested> ")
        assert session.cwd == str(target.resolve())
        assert session.consume_prompt_events() == [
            {"type": "command_done", "seq": 1, "path": str(tmp_path.resolve())},
            {"type": "cwd_sync_result", "request_id": 72, "path": str(target.resolve())},
        ]
    finally:
        provider.terminate()


@pytest.mark.skipif(sys.platform == "win32", reason="requires a POSIX PTY")
def test_fish_command_done_after_deleting_file(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    fish = shutil.which("fish")
    if fish is None:
        pytest.skip("fish is not installed")

    config = tmp_path / "config" / "fish"
    config.mkdir(parents=True)
    (config / "config.fish").write_text(
        "function fish_prompt\n    printf 'test-fish-prompt> '\nend\n", encoding="utf-8"
    )
    monkeypatch.setenv("XDG_CONFIG_HOME", str(config.parent))
    monkeypatch.setenv("XDG_DATA_HOME", str(tmp_path / "data"))
    target = tmp_path / "refresh-probe.txt"
    target.touch()
    provider = LocalPtyTerminalProvider()
    now = utc_now()
    session = TerminalSession(
        session_id="term_fish",
        client_id=CLIENT_A,
        provider=provider,
        cwd=str(tmp_path.resolve()),
        created_at=now,
        last_active_at=now,
        security=WorkspaceSecurity(tmp_path),
        allow_sync_cwd=True,
    )

    try:
        provider.start(str(tmp_path), 24, 80, fish)
        output = ""
        deadline = monotonic() + 5
        while "test-fish-prompt> " not in output and monotonic() < deadline:
            output += session.read()
        assert "test-fish-prompt> " in output
        assert session.consume_prompt_events() == []

        session.write("rm refresh-probe.txt\r")
        events = []
        deadline = monotonic() + 5
        while not events and monotonic() < deadline:
            session.read()
            events = session.consume_prompt_events()
        assert not target.exists()
        assert events == [
            {"type": "command_done", "seq": 1, "path": str(tmp_path.resolve())}
        ]
    finally:
        provider.terminate()


@pytest.mark.skipif(sys.platform == "win32", reason="requires a POSIX PTY")
def test_bash_launches_fish_with_cwd_integration(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    bash = shutil.which("bash")
    if bash is None or shutil.which("fish") is None:
        pytest.skip("bash and fish are required")
    config = tmp_path / "config" / "fish"
    config.mkdir(parents=True)
    (config / "config.fish").write_text(
        "function fish_prompt\n    printf 'nested-fish> '\nend\n", encoding="utf-8"
    )
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setenv("XDG_CONFIG_HOME", str(config.parent))
    monkeypatch.setenv("XDG_DATA_HOME", str(tmp_path / "data"))
    (tmp_path / ".bash_profile").write_text("PS1='outer-bash> '\n", encoding="utf-8")
    target = tmp_path / "target dir"
    target.mkdir()
    provider = LocalPtyTerminalProvider()
    now = utc_now()
    session = TerminalSession(
        "term_nested_fish", CLIENT_A, provider, str(tmp_path.resolve()), now, now,
        security=WorkspaceSecurity(tmp_path), allow_sync_cwd=True,
    )

    def wait_for_prompt(marker: str) -> str:
        output = ""
        deadline = monotonic() + 5
        while marker not in output and monotonic() < deadline:
            output += session.read()
        assert marker in output, repr(output)
        return output

    try:
        provider.start(str(tmp_path), 24, 100, bash)
        wait_for_prompt("outer-bash> ")
        session.write("fish -c 'echo scripted-fish-ok'\r")
        assert "\rscripted-fish-ok\r\n" in wait_for_prompt("outer-bash> ")
        session.consume_prompt_events()

        session.write("fish\r")
        wait_for_prompt("nested-fish> ")
        session.consume_prompt_events()
        session.write("cd -- 'target dir'\r")
        wait_for_prompt("nested-fish> ")
        assert session.consume_prompt_events() == [
            {"type": "cwd", "path": str(target.resolve())},
            {"type": "command_done", "seq": 3, "path": str(target.resolve())},
        ]
        other = tmp_path / "other dir"
        other.mkdir()
        session.sync_cwd(str(other), request_id=73)
        session.write("\r")
        wait_for_prompt("nested-fish> ")
        assert {"type": "cwd_sync_result", "request_id": 73, "path": str(other.resolve())} in session.consume_prompt_events()
        assert session.cwd == str(other.resolve())

        session.write("exit\r")
        wait_for_prompt("outer-bash> ")
        assert session.cwd == str(tmp_path.resolve())
    finally:
        provider.terminate()


def test_sz_escape_flag_does_not_eat_filename(tmp_path: Path) -> None:
    target = tmp_path / "file.txt"
    target.write_text("hello\n", encoding="utf-8")
    now = utc_now()
    session = TerminalSession(
        session_id="term_sz_escape",
        client_id=CLIENT_A,
        provider=FakeTerminalProvider(),
        cwd=str(tmp_path),
        created_at=now,
        last_active_at=now,
        security=WorkspaceSecurity(tmp_path),
        allow_sync_cwd=True,
    )

    assert session._resolve_transfer_download_paths(["sz", "-e", "file.txt"], tmp_path) == [str(target)]
    assert session._resolve_transfer_download_paths(["sz", "--escape", "file.txt"], tmp_path) == [str(target)]


def test_local_pty_read_decodes_split_utf8_and_drains_after_exit(monkeypatch: pytest.MonkeyPatch) -> None:
    read_fd, write_fd = os.pipe()
    try:
        provider = LocalPtyTerminalProvider()
        alive = True
        provider._pty = SimpleNamespace(fd=read_fd, isalive=lambda: alive)

        # Split 3-byte UTF-8 character "中" (e4 b8 ad) across two os.read() calls.
        os.write(write_fd, b"\xe4\xb8")
        assert provider._read_pty(4096) == ""
        os.write(write_fd, b"\xad")
        assert provider._read_pty(4096) == "中"

        # Process exits with unread bytes still buffered on the PTY fd.
        os.write(write_fd, "完成\n".encode("utf-8"))
        os.close(write_fd)
        write_fd = -1
        alive = False

        assert provider._read_pty(4096) == "完成\n"
        assert provider._read_pty(4096) == ""
    finally:
        if write_fd >= 0:
            os.close(write_fd)
        os.close(read_fd)


def test_create_session_falls_back_to_root_when_cwd_missing(
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
) -> None:
    monkeypatch.setattr("backend.app.services.terminal_service.LocalPtyTerminalProvider", FakeTerminalProvider)
    monkeypatch.setattr("backend.app.services.terminal_service.load_launcher_proxy", lambda _port: None)
    settings = Settings(workspace=WorkspaceConfig(root=tmp_path))
    manager = TerminalManager()
    missing_dir = tmp_path / "deleted_sub"

    session = manager.create_session(settings, CLIENT_A, str(missing_dir), None, None, None)

    assert session.cwd == str(tmp_path.resolve())
    manager.close_session(session.session_id, CLIENT_A)


def test_create_session_falls_back_to_root_for_deleted_external_cwd(
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
) -> None:
    monkeypatch.setattr("backend.app.services.terminal_service.LocalPtyTerminalProvider", FakeTerminalProvider)
    monkeypatch.setattr("backend.app.services.terminal_service.load_launcher_proxy", lambda _port: None)
    root = tmp_path / "workspace"
    root.mkdir()
    deleted_external = tmp_path / "elsewhere" / "removed"
    settings = Settings(workspace=WorkspaceConfig(root=root, allow_outside_root=True))
    manager = TerminalManager()

    session = manager.create_session(settings, CLIENT_A, str(deleted_external), None, None, None)

    assert session.cwd == str(root.resolve())
    manager.close_session(session.session_id, CLIENT_A)


def test_create_session_rejects_regular_file_cwd(
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
) -> None:
    monkeypatch.setattr("backend.app.services.terminal_service.LocalPtyTerminalProvider", FakeTerminalProvider)
    monkeypatch.setattr("backend.app.services.terminal_service.load_launcher_proxy", lambda _port: None)
    file_path = tmp_path / "not_a_dir.txt"
    file_path.write_text("hi", encoding="utf-8")
    settings = Settings(workspace=WorkspaceConfig(root=tmp_path))
    manager = TerminalManager()

    with pytest.raises(AppError) as exc_info:
        manager.create_session(settings, CLIENT_A, str(file_path), None, None, None)

    assert exc_info.value.code == "NOT_A_DIRECTORY"
    assert exc_info.value.status_code == 400

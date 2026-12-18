from __future__ import annotations

import base64
import codecs
import json
import locale
import os
import queue
import select
import shutil
import stat
import subprocess
import sys
import tempfile
import threading
import time
from collections.abc import Callable, Sequence
from concurrent.futures import Future, TimeoutError as FutureTimeoutError
from functools import lru_cache
from pathlib import Path
from typing import Any

from backend.app.providers.terminal.base import TerminalProvider
from backend.app.providers.terminal.launcher_proxy import PROXY_ENV_KEYS

TRANSFER_TIMEOUT_SECONDS = 900
PTY_WRITE_TIMEOUT_SECONDS = 2


class LocalPtyTerminalProvider(TerminalProvider):
    def __init__(self) -> None:
        self._shell = ""
        self._pty: Any | None = None
        self._winpty: Any | None = None
        self._process: subprocess.Popen[bytes] | None = None
        self._output_queue: queue.Queue[str] | None = None
        self._reader_thread: threading.Thread | None = None
        self._line_buffer = ""
        self._in_escape_sequence = False
        self._pipe_encoding = locale.getpreferredencoding(False) or "utf-8"
        self._pty_decoder = codecs.getincrementaldecoder("utf-8")("replace")
        self._transfer_shim_dir: Path | None = None
        self._pty_lock = threading.Lock()
        self._pipe_input_lock = threading.Lock()
        self._blocking_write_lock = threading.Lock()
        self._mailbox_lock = threading.Lock()
        self._queued_cwd_id: int | None = None
        self._closed = False
        self.vim_compatibility = True
        self.launcher_proxy_env: dict[str, str] = {}

    @property
    def shell(self) -> str:
        return self._shell

    def start(self, cwd: str, rows: int, cols: int, shell: str | None = None) -> None:
        self._shell = shell or self._default_shell()
        if _is_windows():
            try:
                self._start_winpty(cwd, rows, cols)
            except ImportError:
                self._start_subprocess(cwd)
            return

        from ptyprocess import PtyProcessUnicode

        spawn_args = [self._shell, "-l"]
        if _shell_is_bash(self._shell):
            # Bash only honors --rcfile for interactive non-login shells. The
            # generated rcfile emulates login profile loading, then appends our
            # cwd marker after profiles have had a chance to reset PROMPT_COMMAND.
            init_path = self._chemssh_cwd_init_path()
            spawn_args = [self._shell, "--rcfile", str(init_path), "-i"]
        elif Path(self._shell).name.lower() == "fish":
            # Use fish's prompt event rather than replacing the user's prompt.
            spawn_args += ["--init-command", _CHEMSSH_FISH_PROMPT_HOOK]

        self._pty_decoder.reset()
        self._pty = PtyProcessUnicode.spawn(
            spawn_args,
            cwd=cwd,
            dimensions=(rows, cols),
            env=self._terminal_env(),
        )
        if self._pty is not None and hasattr(self._pty, "fd"):
            os.set_blocking(self._pty.fd, False)

    def _chemssh_cwd_init_path(self) -> Path:
        shim_dir = self._ensure_transfer_shims()
        init_path = shim_dir / "chemssh-cwd-init.sh"
        if not init_path.exists():
            module = _build_bash_cwd_hook()
            if module is not None:
                (shim_dir / "bash-cwd-hook.so").write_bytes(module)
            init_path.write_text(self._cwd_init_script(), encoding="utf-8", newline="\n")
        return init_path

    def _cwd_init_script(self) -> str:
        script = _CHEMSSH_CWD_INIT_SH + _CHEMSSH_BASH_FISH_ENTRY.replace(
            "__CHEMSSH_FISH_INIT_COMMAND__", _shell_quote(_CHEMSSH_FISH_PROMPT_HOOK)
        )
        if not self.launcher_proxy_env:
            return script
        exports = "".join(
            f"export {key}={_shell_quote(value)}\n"
            for key, value in sorted(self.launcher_proxy_env.items())
        )
        # Login profiles run first in the script, so appending wins over them.
        return script + "\n# Launcher local proxy\n" + exports

    def write(self, data: str) -> None:
        if self._pty is not None:
            self._write_pty(data)
            return

        winpty = self._winpty
        if winpty is not None:
            self._write_blocking(lambda: winpty.write(data), PTY_WRITE_TIMEOUT_SECONDS)
            return

        deadline = time.monotonic() + PTY_WRITE_TIMEOUT_SECONDS
        if not self._pipe_input_lock.acquire(timeout=PTY_WRITE_TIMEOUT_SECONDS):
            raise TimeoutError("Terminal input timed out")
        try:
            self._write_subprocess_input(data, deadline)
        finally:
            self._pipe_input_lock.release()

    def write_control(self, data: str) -> None:
        if self._pty is not None:
            self._write_pty(data)
            return

        winpty = self._winpty
        if winpty is not None:
            self._write_blocking(lambda: winpty.write(data), PTY_WRITE_TIMEOUT_SECONDS)
            return

        deadline = time.monotonic() + PTY_WRITE_TIMEOUT_SECONDS
        if not self._pipe_input_lock.acquire(timeout=PTY_WRITE_TIMEOUT_SECONDS):
            raise TimeoutError("Terminal input timed out")
        try:
            self._line_buffer = ""
            self._in_escape_sequence = False
            self._write_subprocess_bytes(data, deadline)
        finally:
            self._pipe_input_lock.release()

    def _write_blocking(self, write: Callable[[], Any], timeout: float) -> None:
        # Windows pipe and WinPTY writes can block inside native code. Allow
        # at most one in-flight write, even after the caller stops waiting.
        if timeout <= 0 or not self._blocking_write_lock.acquire(blocking=False):
            raise TimeoutError("Terminal input timed out")

        result: Future[Any] = Future()

        def run() -> None:
            try:
                value = write()
            except BaseException as exc:
                self._blocking_write_lock.release()
                result.set_exception(exc)
            else:
                self._blocking_write_lock.release()
                result.set_result(value)

        try:
            threading.Thread(target=run, daemon=True).start()
        except BaseException:
            self._blocking_write_lock.release()
            raise
        try:
            result.result(timeout=timeout)
        except FutureTimeoutError as exc:
            raise TimeoutError("Terminal input timed out") from exc

    def _write_pty(self, data: str) -> None:
        with self._pty_lock:
            if self._pty is None:
                return
            fd = os.dup(self._pty.fd)
        try:
            deadline = time.monotonic() + PTY_WRITE_TIMEOUT_SECONDS
            pending = memoryview(data.encode("utf-8", errors="replace"))
            while pending:
                remaining = deadline - time.monotonic()
                if remaining <= 0 or not select.select([], [fd], [], remaining)[1]:
                    raise TimeoutError("Terminal input timed out")
                try:
                    pending = pending[os.write(fd, pending):]
                except BlockingIOError:
                    continue
        finally:
            os.close(fd)

    def queue_cwd(self, path: str, request_id: int) -> bool:
        """Atomically publish a cwd request for a supported shell prompt hook."""
        with self._mailbox_lock:
            if self._closed or self._pty is None or not (_shell_is_bash(self._shell) or Path(self._shell).name.lower() == "fish"):
                return False
            return self._publish_cwd(path, request_id)

    def _publish_cwd(self, path: str, request_id: int) -> bool:
        shim_dir = self._transfer_shim_dir
        if shim_dir is None:
            return False
        pending_path = shim_dir / "pending-cwd"
        fd, temporary_path = tempfile.mkstemp(prefix=".pending-cwd-", dir=shim_dir)
        try:
            with os.fdopen(fd, "wb") as request:
                request.write(f"{request_id}\n".encode("ascii") + os.fsencode(path) + b"\0")
            os.replace(temporary_path, pending_path)
        except BaseException:
            try:
                os.unlink(temporary_path)
            except FileNotFoundError:
                pass
            raise
        self._queued_cwd_id = request_id
        return True

    def cancel_cwd(self, request_id: int) -> bool:
        with self._mailbox_lock:
            if self._transfer_shim_dir is None or self._queued_cwd_id != request_id:
                return False
            self._queued_cwd_id = None
            pending_path = self._transfer_shim_dir / "pending-cwd"
            claimed_paths = tuple(self._transfer_shim_dir.glob(f"pending-cwd.*"))
            try:
                pending_path.unlink()
            except FileNotFoundError:
                # A shell hook may have atomically claimed the request. In that case
                # cancellation cannot promise that the queued cwd will not apply.
                return False
            return not claimed_paths

    def read(self, size: int = 4096) -> str:
        if self._pty is not None:
            return self._read_pty(size)
        if self._winpty is not None:
            return self._read_winpty(size)
        return self._read_subprocess()

    def resize(self, rows: int, cols: int) -> None:
        with self._pty_lock:
            if self._pty is not None and self._pty.isalive():
                self._pty.setwinsize(rows, cols)
            elif self._winpty is not None and self._winpty.isalive():
                self._winpty.setwinsize(rows, cols)

    def terminate(self) -> None:
        with self._mailbox_lock:
            self._closed = True
            self._queued_cwd_id = None
        with self._pty_lock:
            pty, self._pty = self._pty, None
            winpty, self._winpty = self._winpty, None
        if pty is not None:
            try:
                pty.close(force=True)
            except Exception:
                pass

        if winpty is not None:
            try:
                winpty.terminate(force=True)
            except Exception:
                pass

        if self._process is not None:
            if self._process.poll() is None:
                self._process.terminate()
                try:
                    self._process.wait(timeout=2)
                except subprocess.TimeoutExpired:
                    self._process.kill()
                    self._process.wait()
            for pipe in (self._process.stdin, self._process.stdout, self._process.stderr):
                if pipe is not None and not pipe.closed:
                    try:
                        pipe.close()
                    except OSError:
                        pass
            self._process = None

        if self._transfer_shim_dir is not None:
            shutil.rmtree(self._transfer_shim_dir, ignore_errors=True)
            self._transfer_shim_dir = None

    def is_alive(self) -> bool:
        with self._pty_lock:
            if self._pty is not None:
                return bool(self._pty.isalive())
            if self._winpty is not None:
                return bool(self._winpty.isalive())
            process = self._process
        if process is not None:
            return process.poll() is None
        return False

    def exit_code(self) -> int | None:
        if self._pty is not None:
            status = getattr(self._pty, "exitstatus", None)
            if status is not None:
                return int(status)
            signal = getattr(self._pty, "signalstatus", None)
            return None if signal is None else 128 + int(signal)
        if self._winpty is not None:
            status = getattr(self._winpty, "exitstatus", None)
            return None if status is None else int(status)
        if self._process is not None:
            return self._process.poll()
        return None

    def resolve_transfer_ack_path(self, raw_path: str) -> Path | None:
        if self._transfer_shim_dir is None:
            return None
        try:
            path = Path(raw_path).expanduser().resolve()
            shim_dir = self._transfer_shim_dir.resolve()
            if path == shim_dir or shim_dir in path.parents:
                return path
        except OSError:
            return None
        return None

    def _default_shell(self) -> str:
        if _is_windows():
            return (
                shutil.which("pwsh")
                or shutil.which("powershell")
                or os.environ.get("COMSPEC")
                or "cmd.exe"
            )
        return os.environ.get("SHELL") or ("/bin/bash" if Path("/bin/bash").exists() else "/bin/sh")

    def _terminal_env(self) -> dict[str, str]:
        env = _clean_inherited_terminal_env(os.environ.copy())
        shim_dir = self._ensure_transfer_shims()
        path_parts = [str(shim_dir)]
        existing_path = env.get("PATH")
        if existing_path:
            path_parts.append(existing_path)
        env["PATH"] = os.pathsep.join(path_parts)
        env["CHEMSSH_TRANSFER_SHIM"] = "1"
        env["CHEMSSH_TRANSFER_SHIM_DIR"] = str(shim_dir)
        env["CHEMSSH_PENDING_CWD_FILE"] = str(shim_dir / "pending-cwd")
        transfer_executable = _transfer_bundle_executable()
        if transfer_executable is not None:
            env["CHEMSSH_TRANSFER_EXECUTABLE"] = transfer_executable
        # The frontend is xterm.js. A service started from systemd/nohup/an IDE
        # may inherit TERM=dumb or empty, which makes fish (and others) disable
        # autosuggestions, colors and completion pager, so override those.
        if env.get("TERM", "").strip().lower() in {"", "dumb", "unknown"}:
            env["TERM"] = "xterm-256color"
        if not env.get("COLORTERM"):
            env["COLORTERM"] = "truecolor"
        env.setdefault("PYTHONIOENCODING", "utf-8")
        env.setdefault("PYTHONUTF8", "1")
        shell_name = Path(self._shell).name.lower()
        if _is_windows() and "powershell" not in shell_name and not shell_name.startswith("pwsh"):
            env["PROMPT"] = f"$E]633;P;Cwd=$P$E\\{env.get('PROMPT', '$P$G')}"
        # Terminal proxy state comes only from the launcher bridge file. The
        # service may itself carry proxy variables (the launcher exports them for
        # its start command), and after a session stops they point at a closed
        # reverse channel, so drop them before applying the bridge values.
        for key in PROXY_ENV_KEYS:
            env.pop(key, None)
        env.update(self.launcher_proxy_env)
        return env

    def _ensure_transfer_shims(self) -> Path:
        if self._transfer_shim_dir is not None:
            return self._transfer_shim_dir

        directory = Path(tempfile.mkdtemp(prefix="chemssh-terminal-shim-"))
        helper = directory / "_chemssh_transfer_shim.py"
        helper.write_text(_TRANSFER_SHIM_PYTHON, encoding="utf-8", newline="\n")
        for command, direction in (("rz", "upload"), ("sz", "download")):
            script = directory / command
            script.write_text(_posix_transfer_wrapper(direction, helper), encoding="utf-8", newline="\n")
            script.chmod(script.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)

            cmd_script = directory / f"{command}.cmd"
            cmd_script.write_text(_windows_transfer_wrapper(direction, helper), encoding="utf-8", newline="\r\n")
        if self.vim_compatibility:
            for command in ("vi", "vim"):
                script = directory / command
                script.write_text(_posix_vim_wrapper(command), encoding="utf-8", newline="\n")
                script.chmod(script.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)
        self._transfer_shim_dir = directory
        return directory

    def _shell_args(self) -> list[str]:
        args = [self._shell]
        shell_name = Path(self._shell).name.lower()
        if "powershell" not in shell_name and not shell_name.startswith("pwsh"):
            return args

        startup = (
            "[Console]::InputEncoding=[System.Text.UTF8Encoding]::new($false); "
            "[Console]::OutputEncoding=[System.Text.UTF8Encoding]::new($false); "
            "$OutputEncoding=[Console]::OutputEncoding; "
            "try { Set-PSReadLineOption -HistorySaveStyle SaveNothing } catch {}; "
            "$global:__chemssh_original_prompt=(Get-Command prompt -CommandType Function -ErrorAction SilentlyContinue).ScriptBlock; "
            "function global:prompt { "
            "[Console]::Write(\"$([char]27)]633;P;Cwd=$((Get-Location).ProviderPath)$([char]7)\"); "
            "if ($global:__chemssh_original_prompt) { & $global:__chemssh_original_prompt } "
            "else { \"PS $($executionContext.SessionState.Path.CurrentLocation)$('>' * ($nestedPromptLevel + 1)) \" } "
            "}"
        )
        return [
            self._shell,
            "-NoLogo",
            "-NoExit",
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            startup,
        ]

    def _read_pty(self, size: int) -> str:
        with self._pty_lock:
            if self._pty is None:
                return ""
            alive = self._pty.isalive()
            fd = os.dup(self._pty.fd)
        try:
            ready, _, _ = select.select([fd], [], [], 0.1 if alive else 0.0)
            if not ready:
                return "" if alive else self._pty_decoder.decode(b"", final=True)
            data = os.read(fd, size)
        except BlockingIOError:
            return ""
        except (OSError, ValueError):
            return self._pty_decoder.decode(b"", final=True)
        finally:
            os.close(fd)
        if not data:
            return self._pty_decoder.decode(b"", final=True)
        return self._pty_decoder.decode(data)

    def _start_winpty(self, cwd: str, rows: int, cols: int) -> None:
        from winpty import PtyProcess

        self._winpty = PtyProcess.spawn(
            self._shell_args(),
            cwd=cwd,
            env=self._terminal_env(),
            dimensions=(rows, cols),
        )

    def _read_winpty(self, size: int) -> str:
        if self._winpty is None or not self.is_alive():
            return ""

        try:
            return self._winpty.read(size)
        except EOFError:
            return ""

    def _start_subprocess(self, cwd: str) -> None:
        env = self._terminal_env()

        self._output_queue = queue.Queue()
        self._process = subprocess.Popen(
            self._shell_args(),
            cwd=cwd,
            env=env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            bufsize=0,
        )
        self._reader_thread = threading.Thread(target=self._pump_subprocess_output, daemon=True)
        self._reader_thread.start()

    def _write_subprocess_input(self, data: str, deadline: float) -> None:
        if self._process is None or self._process.stdin is None:
            return

        for char in data:
            if self._in_escape_sequence:
                if char.isalpha() or char == "~":
                    self._in_escape_sequence = False
                continue

            if char in ("\x7f", "\b"):
                if self._line_buffer:
                    self._line_buffer = self._line_buffer[:-1]
                    self._echo_subprocess_input("\b \b")
                continue

            if char in ("\r", "\n"):
                command = self._line_buffer + "\n"
                self._line_buffer = ""
                self._echo_subprocess_input("\r\n")
                self._write_subprocess_bytes(command, deadline)
                continue

            if char == "\x03":
                self._line_buffer = ""
                self._echo_subprocess_input("^C\r\n")
                continue

            if char == "\x1b":
                self._in_escape_sequence = True
                continue

            self._line_buffer += char
            self._echo_subprocess_input(char)

    def _write_subprocess_bytes(self, data: str, deadline: float) -> None:
        process = self._process
        if process is None or process.stdin is None:
            return
        stdin = process.stdin
        payload = data.encode(self._pipe_encoding, errors="replace")

        def write() -> None:
            if stdin.write(payload) != len(payload):
                raise TimeoutError("Terminal input was only partially written")

        self._write_blocking(write, deadline - time.monotonic())

    def _echo_subprocess_input(self, data: str) -> None:
        if self._output_queue is not None:
            self._output_queue.put(data)

    def _pump_subprocess_output(self) -> None:
        if self._process is None or self._process.stdout is None or self._output_queue is None:
            return

        while True:
            chunk = self._process.stdout.read(1)
            if not chunk:
                break
            self._output_queue.put(chunk.decode(self._pipe_encoding, errors="replace"))

    def _read_subprocess(self) -> str:
        if self._output_queue is None:
            return ""

        chunks: list[str] = []
        try:
            chunks.append(self._output_queue.get(timeout=0.1))
        except queue.Empty:
            return ""

        while True:
            try:
                chunks.append(self._output_queue.get_nowait())
            except queue.Empty:
                break
        return "".join(chunks)


@lru_cache(maxsize=1)
def _build_bash_cwd_hook() -> bytes | None:
    # Optional: without a compiler or compatible Bash, PROMPT_COMMAND still
    # handles the request at the next main prompt.
    bash = shutil.which("bash")
    if sys.platform != "linux" or bash is None:
        return None
    try:
        bash_info = subprocess.run(
            [bash, "--noprofile", "--norc", "-c",
             'printf "%s.%s" "${BASH_VERSINFO[0]}" "${BASH_VERSINFO[1]}"'],
            stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
            text=True, timeout=2, check=True,
        )
    except (OSError, subprocess.SubprocessError):
        return None
    if bash_info.stdout != "5.2":
        return None
    compiler = shutil.which("cc")
    if not compiler:
        return None
    source = Path(__file__).with_name("bash_cwd_hook.c")
    try:
        with tempfile.TemporaryDirectory(prefix="chemssh-bash-hook-") as directory:
            module = Path(directory) / "bash-cwd-hook.so"
            subprocess.run(
                [compiler, "-std=c11", "-shared", "-fPIC", "-Wl,-z,now,-z,nodelete",
                 "-o", str(module), str(source)],
                stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                timeout=5,
                check=True,
            )
            return module.read_bytes()
    except (OSError, subprocess.SubprocessError):
        return None


_CHEMSSH_CWD_INIT_SH = r'''# chemssh-cwd-init.sh: keep bidirectional cwd sync alive after login profiles run.

# Bash only reads --rcfile for interactive non-login shells. ChemSSH uses this
# file as the interactive startup file, mirrors bash's login profile sequence,
# then installs its prompt hook after those profiles can reset PROMPT_COMMAND.
if [[ -z "${CHEMSSH_BASH_LOGIN_INIT_DONE:-}" ]]; then
    CHEMSSH_BASH_LOGIN_INIT_DONE=1
    if [[ -r /etc/profile ]]; then
        # shellcheck disable=SC1091
        source /etc/profile
    fi

    if [[ -n "${HOME:-}" ]]; then
        for _chemssh_profile in "${HOME}/.bash_profile" "${HOME}/.bash_login" "${HOME}/.profile"; do
            if [[ -r "${_chemssh_profile}" ]]; then
                # shellcheck disable=SC1090
                source "${_chemssh_profile}"
                break
            fi
        done
        unset _chemssh_profile
    fi
fi

# An empty Readline prompt can apply a request without waiting for Enter.
# If the optional native hook cannot load, use PROMPT_COMMAND below.
if [[ ${BASH_VERSINFO[0]} == 5 && ${BASH_VERSINFO[1]} == 2 &&
      -r "${CHEMSSH_TRANSFER_SHIM_DIR:-}/bash-cwd-hook.so" ]]; then
    if builtin enable -f "${CHEMSSH_TRANSFER_SHIM_DIR}/bash-cwd-hook.so" chemssh_cwd_hook 2>/dev/null; then
        builtin chemssh_cwd_hook "$CHEMSSH_PENDING_CWD_FILE" 2>/dev/null
    fi
fi

# Also apply queued changes between commands. Claiming by rename leaves a
# newly published request untouched.
__chemssh_apply_pending_cwd() {
    local pending_file="${CHEMSSH_PENDING_CWD_FILE:-}"
    local claimed_file="${pending_file}.$$"
    local request_id target result=failed
    [[ -n "${pending_file}" && -f "${pending_file}" ]] || return 0
    command mv -- "${pending_file}" "${claimed_file}" 2>/dev/null || return 0
    if { IFS= builtin read -r request_id && IFS= builtin read -r -d '' target; } < "${claimed_file}"; then
        if builtin cd -P -- "${target}" 2>/dev/null; then
            result=applied
        fi
        builtin printf '\033]777;chemssh-cwd-sync;%s;%s;%s\007' "${request_id}" "${result}" "$PWD"
    fi
    command rm -f -- "${claimed_file}"
    return 0
}

# Run after user prompt hooks (including array entries), so their exit-status
# logic is untouched. Report the command's cwd before applying the queued cd.
_chemssh_marker='printf "\033]633;P;Cwd=%s\007" "$PWD"'
_chemssh_sync='__chemssh_apply_pending_cwd'
if [[ "$(declare -p PROMPT_COMMAND 2>/dev/null)" == 'declare -a '* && ${BASH_VERSINFO[0]} -ge 5 ]]; then
    PROMPT_COMMAND+=("${_chemssh_marker}" "${_chemssh_sync}")
else
    PROMPT_COMMAND="${PROMPT_COMMAND:+${PROMPT_COMMAND}"$'\n'"}${_chemssh_marker}; ${_chemssh_sync}"
fi
unset _chemssh_marker _chemssh_sync

# Login profiles and conda/module hooks often rebuild PATH from scratch, which
# pushes the transfer shim behind user-installed lrzsz binaries (e.g. a
# ~/applications/lrzsz build). Re-assert it last so sz/rz keep resolving to the
# ChemSSH wrappers; otherwise native ZMODEM grabs the pty and freezes the tab.
if [[ -n "${CHEMSSH_TRANSFER_SHIM_DIR:-}" && -d "${CHEMSSH_TRANSFER_SHIM_DIR}" ]]; then
    case "${PATH}:" in
        "${CHEMSSH_TRANSFER_SHIM_DIR}:"*) ;;
        *) PATH="${CHEMSSH_TRANSFER_SHIM_DIR}:${PATH}" ;;
    esac
    export PATH
    hash -r 2>/dev/null || true
fi
'''

_CHEMSSH_BASH_FISH_ENTRY = r'''
# A plain interactive fish started from this Bash tab needs its own prompt
# hook. Respect user aliases/functions and leave scripted fish invocations alone.
if ! builtin alias fish &>/dev/null && ! builtin declare -F fish &>/dev/null; then
    function fish {
        if [[ $# == 0 && -t 0 && -t 1 ]]; then
            command fish --init-command __CHEMSSH_FISH_INIT_COMMAND__
        else
            command fish "$@"
        fi
    }
fi
'''

_CHEMSSH_FISH_PROMPT_HOOK = r'''
function __chemssh_sync_and_report_cwd --on-event fish_prompt
    builtin printf '\033]633;P;Cwd=%s\007' "$PWD"
    set -l pending_file "$CHEMSSH_PENDING_CWD_FILE"
    set -l claimed_file "$pending_file.$fish_pid"
    if test -n "$pending_file"; and test -f "$pending_file"
        if command mv -- "$pending_file" "$claimed_file" 2>/dev/null
            begin
                set -l request_id
                set -l target
                if builtin read -l -d '' request_id; and builtin read -lz -d '' target
                    set -l result failed
                    if builtin cd -- "$target" 2>/dev/null
                        set result applied
                    end
                    builtin printf '\033]777;chemssh-cwd-sync;%s;%s;%s\007' "$request_id" "$result" "$PWD"
                end
            end < "$claimed_file"
            command rm -f -- "$claimed_file"
        end
    end
end
'''


_TRANSFER_SHIM_PYTHON = r'''from __future__ import annotations

import base64
import json
import os
import pathlib
import sys
import time


def main() -> int:
    direction = sys.argv[1] if len(sys.argv) > 1 else ""
    command = "rz" if direction == "upload" else "sz"
    ack_dir = pathlib.Path(__file__).resolve().parent / "acks"
    ack_dir.mkdir(parents=True, exist_ok=True)
    ack_path = ack_dir / f"{os.getpid()}-{time.monotonic_ns()}.json"
    argv = [command, *sys.argv[2:]]
    payload = {
        "direction": direction,
        "argv": argv,
        "cwd": os.getcwd(),
        "ack_path": str(ack_path),
    }
    raw = json.dumps(payload, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
    encoded = base64.urlsafe_b64encode(raw).decode("ascii").rstrip("=")
    sys.stdout.write(f"\033]777;chemssh-transfer;{encoded}\007")
    sys.stdout.flush()
    deadline = time.monotonic() + __TRANSFER_TIMEOUT__
    while time.monotonic() < deadline:
        if ack_path.exists():
            try:
                ack = json.loads(ack_path.read_text(encoding="utf-8"))
            except Exception:
                ack = {}
            try:
                ack_path.unlink()
            except OSError:
                pass
            if ack.get("success"):
                return 0
            message = ack.get("message")
            if isinstance(message, str) and message:
                sys.stderr.write(message + "\n")
                sys.stderr.flush()
            return 1
        if not ack_dir.is_dir():
            return 1
        time.sleep(0.1)
    sys.stderr.write("ChemSSH transfer timed out\n")
    sys.stderr.flush()
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
'''.replace("__TRANSFER_TIMEOUT__", str(TRANSFER_TIMEOUT_SECONDS))


def _posix_transfer_wrapper(direction: str, helper: Path) -> str:
    python = _shell_quote(str(Path(sys.executable)))
    helper_arg = _shell_quote(str(helper))
    shim_dir_arg = _shell_quote(str(helper.parent))
    direction_arg = _shell_quote(direction)
    return f"""#!/bin/sh
if [ -n "${{CHEMSSH_TRANSFER_EXECUTABLE:-}}" ] && [ -x "$CHEMSSH_TRANSFER_EXECUTABLE" ]; then
    exec "$CHEMSSH_TRANSFER_EXECUTABLE" --terminal-transfer-shim {direction_arg} {shim_dir_arg} "$@"
fi
exec {python} {helper_arg} {direction_arg} "$@"
"""


def _windows_transfer_wrapper(direction: str, helper: Path) -> str:
    python = str(Path(sys.executable))
    return (
        "@echo off\r\n"
        "if defined CHEMSSH_TRANSFER_EXECUTABLE (\r\n"
        f'  "%CHEMSSH_TRANSFER_EXECUTABLE%" --terminal-transfer-shim {direction} "{helper.parent}" %*\r\n'
        "  exit /b %ERRORLEVEL%\r\n"
        ")\r\n"
        f'"{python}" "{helper}" {direction} %*\r\n'
    )


def run_transfer_shim(direction: str, shim_dir: str, args: Sequence[str]) -> int:
    command = "rz" if direction == "upload" else "sz"
    ack_dir = Path(shim_dir).resolve() / "acks"
    ack_dir.mkdir(parents=True, exist_ok=True)
    ack_path = ack_dir / f"{os.getpid()}-{time.monotonic_ns()}.json"
    argv = [command, *args]
    payload = {
        "direction": direction,
        "argv": argv,
        "cwd": os.getcwd(),
        "ack_path": str(ack_path),
    }
    raw = json.dumps(payload, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
    encoded = base64.urlsafe_b64encode(raw).decode("ascii").rstrip("=")
    sys.stdout.write(f"\033]777;chemssh-transfer;{encoded}\007")
    sys.stdout.flush()
    deadline = time.monotonic() + TRANSFER_TIMEOUT_SECONDS
    while time.monotonic() < deadline:
        if ack_path.exists():
            try:
                ack = json.loads(ack_path.read_text(encoding="utf-8"))
            except Exception:
                ack = {}
            try:
                ack_path.unlink()
            except OSError:
                pass
            if ack.get("success"):
                return 0
            message = ack.get("message")
            if isinstance(message, str) and message:
                sys.stderr.write(message + "\n")
                sys.stderr.flush()
            return 1
        if not ack_dir.is_dir():
            return 1
        time.sleep(0.1)
    sys.stderr.write("ChemSSH transfer timed out\n")
    sys.stderr.flush()
    return 1


def _transfer_bundle_executable() -> str | None:
    executable = Path(sys.executable)
    if executable.name.lower().startswith("python") or not executable.exists():
        return None
    return str(executable)


def _clean_inherited_terminal_env(source: dict[str, str]) -> dict[str, str]:
    """Drop ChemSSH service virtual-env state before starting an interactive shell.

    The user's shell startup files still run afterwards, so environments activated
    from login profiles, files they source such as ~/.bashrc, conda init, etc.
    behave like a normal SSH login. This only prevents the web terminal from
    inheriting the environment that happened to be active when ChemSSH itself
    was launched.
    """
    env = dict(source)
    env_prefixes = _active_python_env_prefixes(env)
    for key in list(env):
        upper_key = key.upper()
        if upper_key in {
            "PS1",
            "VIRTUAL_ENV",
            "VIRTUAL_ENV_PROMPT",
            "VIRTUAL_ENV_DISABLE_PROMPT",
            "__PYVENV_LAUNCHER__",
            "PYTHONHOME",
        }:
            env.pop(key, None)
        elif upper_key.startswith("CONDA_") or upper_key in {"_CE_CONDA", "_CE_M", "_CONDA_ROOT", "_CONDA_EXE"}:
            env.pop(key, None)

    path_value = env.get("PATH")
    if path_value and env_prefixes:
        env["PATH"] = os.pathsep.join(
            part for part in path_value.split(os.pathsep) if not _path_belongs_to_any_prefix(part, env_prefixes)
        )
    return env


def _active_python_env_prefixes(env: dict[str, str]) -> list[Path]:
    prefixes: list[Path] = []
    virtual_env = env.get("VIRTUAL_ENV")
    if virtual_env:
        prefixes.append(Path(virtual_env))
    for key, value in env.items():
        upper_key = key.upper()
        if (upper_key == "CONDA_PREFIX" or upper_key.startswith("CONDA_PREFIX_")) and value:
            prefixes.append(Path(value))
    return prefixes


def _path_belongs_to_any_prefix(path_entry: str, prefixes: Sequence[Path]) -> bool:
    if not path_entry:
        return False
    try:
        path = Path(path_entry).expanduser().resolve(strict=False)
    except OSError:
        return False
    return any(_same_or_child_path(path, prefix) for prefix in prefixes)


def _same_or_child_path(path: Path, prefix: Path) -> bool:
    try:
        resolved_prefix = prefix.expanduser().resolve(strict=False)
    except OSError:
        return False
    if _is_windows():
        path_text = os.path.normcase(str(path))
        prefix_text = os.path.normcase(str(resolved_prefix))
        return path_text == prefix_text or path_text.startswith(prefix_text.rstrip("\\/") + os.sep)
    return path == resolved_prefix or resolved_prefix in path.parents


def _posix_vim_wrapper(command: str) -> str:
    return f"""#!/bin/sh
shim_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
clean_path=
old_ifs=$IFS
IFS=:
for item in $PATH; do
    [ "$item" = "$shim_dir" ] && continue
    if [ -z "$clean_path" ]; then
        clean_path=$item
    else
        clean_path=$clean_path:$item
    fi
done
IFS=$old_ifs
PATH=$clean_path
export PATH

real_command=$(command -v {command} 2>/dev/null)
if [ -z "$real_command" ]; then
    echo "{command}: command not found" >&2
    exit 127
fi

if "$real_command" --version 2>/dev/null | sed -n '1p' | grep -qi 'vim'; then
    exec "$real_command" --cmd 'set t_RV= t_u7= t_RF= t_RB= t_RK=' "$@"
fi

exec "$real_command" "$@"
"""


def _shell_quote(value: str) -> str:
    return "'" + value.replace("'", "'\"'\"'") + "'"


def _shell_is_bash(shell: str) -> bool:
    """Return True for bash-compatible executables that accept --rcfile.

    Other POSIX shells (zsh, fish, ksh, dash) and Windows shells rely on their
    existing startup behavior.
    """
    if _is_windows():
        return False
    return "bash" in Path(shell).name.lower()


def _is_windows() -> bool:
    return os.name == "nt"

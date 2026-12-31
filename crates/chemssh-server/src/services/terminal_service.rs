use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::config::Settings;
use crate::error::{AppError, AppResult};
use crate::middleware::ActiveRequestGuard;
use crate::security::WorkspaceSecurity;
use crate::services::launcher_proxy::{PROXY_ENV_KEYS, load_launcher_proxy};

pub const CWD_MARKER_PREFIX: &str = "\x1b]633;P;Cwd=";
pub const LEGACY_CWD_EVENT_PREFIX: &str = "\x1b]777;chemssh-cwd=";
pub const CWD_SYNC_MARKER_PREFIX: &str = "\x1b]777;chemssh-cwd-sync;";
pub const TRANSFER_EVENT_PREFIX: &str = "\x1b]777;chemssh-transfer;";

pub const TRANSFER_TIMEOUT_SECONDS: u64 = 900;
pub const PTY_WRITE_TIMEOUT: Duration = Duration::from_secs(2);
pub const MAX_JS_SAFE_INT: u64 = (1u64 << 53) - 1;
const MAX_CONTROL_MARKER_BUFFER_BYTES: usize = 256 * 1024;
const MAX_STARTUP_BUFFER_EVENTS: usize = 1024;
// Reserve room for the entire bounded startup backlog plus its exit event.
pub const TERMINAL_EVENT_CAPACITY: usize = MAX_STARTUP_BUFFER_EVENTS + 1;
const MAX_STARTUP_BUFFER_BYTES: usize = 256 * 1024;
const EXIT_REPLAY_WINDOW: Duration = Duration::from_secs(10);
const FIRST_ATTACH_GRACE: Duration = Duration::from_secs(60);
const REATTACH_GRACE: Duration = Duration::from_secs(5 * 60);
const TERMINAL_REAP_INTERVAL: Duration = Duration::from_secs(5);

#[derive(Debug, PartialEq, Eq)]
pub enum TerminalAttachError {
    Unavailable,
    Attached,
}

const ZMODEM_SIGNATURES: &[&str] = &[
    "rz waiting to receive",
    "**B00000000000000",
    "**B0100",
    "**\x18B00000000000000",
    "**\x18B0100",
];

#[derive(Debug, Clone)]
pub struct TerminalTransferRequest {
    pub transfer_id: String,
    pub direction: String,
    pub cwd: String,
    pub argv: Vec<String>,
    pub paths: Vec<String>,
    pub ack_path: Option<String>,
    pub error: Option<String>,
    pub deadline: Instant,
}

impl TerminalTransferRequest {
    pub fn to_message(&self) -> Value {
        let mut payload = serde_json::Map::new();
        payload.insert("type".to_string(), json!("transfer_request"));
        payload.insert("transfer_id".to_string(), json!(self.transfer_id));
        payload.insert("direction".to_string(), json!(self.direction));
        payload.insert("cwd".to_string(), json!(self.cwd));
        payload.insert("argv".to_string(), json!(self.argv));
        if !self.paths.is_empty() {
            payload.insert("paths".to_string(), json!(self.paths));
        }
        if let Some(err) = &self.error {
            payload.insert("error".to_string(), json!(err));
        }
        Value::Object(payload)
    }
}

#[derive(Debug, Clone)]
pub enum TerminalEvent {
    Output(Vec<u8>),
    Cwd(String),
    CwdSyncResult {
        request_id: u64,
        path: Option<String>,
    },
    CommandDone {
        seq: u64,
        path: String,
    },
    TransferRequest(TerminalTransferRequest),
    Error {
        code: String,
        message: String,
    },
    Exit(Option<i32>),
}

#[cfg(any(windows, test))]
fn is_valid_windows_shell_candidate(candidate: &str) -> bool {
    let trimmed = candidate.trim();
    if trimmed.is_empty() {
        return false;
    }
    // Reject POSIX absolute paths such as /bin/bash or /usr/bin/fish inherited from Git/MSYS.
    if trimmed.starts_with('/') && !trimmed.starts_with("//") {
        return false;
    }
    if crate::config::is_windows_absolute_str(trimmed) {
        return Path::new(trimmed).is_file();
    }
    if trimmed.contains('/') || trimmed.contains('\\') {
        return Path::new(trimmed).is_file();
    }
    crate::services::scheduler::command_exists(trimmed)
}

#[cfg(windows)]
fn resolve_command_on_path(name: &str) -> Option<String> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate.to_string_lossy().to_string());
        }
        if candidate.extension().is_none() {
            let exe = dir.join(format!("{name}.exe"));
            if exe.is_file() {
                return Some(exe.to_string_lossy().to_string());
            }
        }
    }
    None
}

pub fn default_shell(configured: Option<&str>) -> String {
    if let Some(s) = configured.map(str::trim).filter(|s| !s.is_empty()) {
        return s.to_string();
    }
    #[cfg(unix)]
    {
        if let Some(s) = std::env::var("SHELL")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|s| !s.is_empty())
        {
            return s;
        }
        if Path::new("/bin/bash").exists() {
            "/bin/bash".to_string()
        } else {
            "/bin/sh".to_string()
        }
    }
    #[cfg(windows)]
    {
        if let Ok(s) = std::env::var("SHELL")
            && is_valid_windows_shell_candidate(&s)
        {
            return s.trim().to_string();
        }
        for candidate in ["pwsh", "powershell"] {
            if let Some(found) = resolve_command_on_path(candidate) {
                return found;
            }
        }
        if let Ok(sys_root) = std::env::var("SystemRoot") {
            let ps = Path::new(&sys_root)
                .join("System32")
                .join("WindowsPowerShell")
                .join("v1.0")
                .join("powershell.exe");
            if ps.is_file() {
                return ps.to_string_lossy().to_string();
            }
        }
        std::env::var("COMSPEC")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "cmd.exe".to_string())
    }
    #[cfg(not(any(unix, windows)))]
    {
        "sh".to_string()
    }
}

fn shell_basename_lower(shell: &str) -> String {
    let name = shell
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(shell)
        .to_ascii_lowercase();
    name.strip_suffix(".exe").unwrap_or(&name).to_string()
}

fn normalize_startup_command(command: Option<&str>) -> AppResult<Option<String>> {
    let Some(command) = command else {
        return Ok(None);
    };
    if command.len() > 16384
        || command
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return Err(AppError::bad_request(
            "INVALID_STARTUP_COMMAND",
            "Invalid terminal startup command",
        ));
    }
    Ok((!command.trim().is_empty()).then(|| command.replace("\r\n", "\n").replace('\r', "\n")))
}

fn shell_is_bash(shell: &str) -> bool {
    shell_basename_lower(shell).contains("bash")
}

fn shell_is_fish(shell: &str) -> bool {
    shell_basename_lower(shell) == "fish"
}

fn shell_supports_cwd_sync(shell: &str) -> bool {
    cfg!(unix) && (shell_is_bash(shell) || shell_is_fish(shell))
}

pub fn format_cd_command_for_shell(shell: &str, path: &Path) -> Option<String> {
    let raw = path.to_string_lossy();
    if raw.contains('\0') || raw.contains('\r') || raw.contains('\n') {
        return None;
    }
    match shell_basename_lower(shell).as_str() {
        "pwsh" | "powershell" => {
            let escaped = raw.replace('\'', "''");
            Some(format!("Set-Location -LiteralPath '{escaped}'\r\n"))
        }
        "cmd" => {
            // Inside double quotes, cmd.exe still expands `%VAR%` and (when delayed expansion is on) `!VAR!`.
            // Reject `"`, `%`, and `!` rather than emitting an unsafe or mis-parsed command.
            if raw.contains('"') || raw.contains('%') || raw.contains('!') {
                return None;
            }
            Some(format!("cd /d \"{raw}\"\r\n"))
        }
        _ => {
            let escaped = raw.replace('\'', "'\\''");
            Some(format!("cd '{escaped}'\n"))
        }
    }
}

fn is_conda_or_venv_env_key(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "PS1"
            | "VIRTUAL_ENV"
            | "VIRTUAL_ENV_PROMPT"
            | "VIRTUAL_ENV_DISABLE_PROMPT"
            | "__PYVENV_LAUNCHER__"
            | "PYTHONHOME"
            | "_CE_CONDA"
            | "_CE_M"
            | "_CONDA_ROOT"
            | "_CONDA_EXE"
    ) || upper.starts_with("CONDA_")
}

fn build_clean_terminal_env(
    proxy_env: Option<&HashMap<String, String>>,
    shim_dir: Option<&Path>,
    transfer_exe: Option<&Path>,
    shell: &str,
) -> (Vec<String>, Vec<(String, OsString)>) {
    let mut env_remove = Vec::new();
    let mut env_prefixes: Vec<PathBuf> = Vec::new();
    let mut current_term = None::<String>;
    let mut current_colorterm = None::<String>;
    let mut has_pythonioencoding = false;
    let mut has_pythonutf8 = false;
    let mut current_path = None::<OsString>;
    let mut current_prompt = None::<String>;

    for (key, value) in std::env::vars_os() {
        let Some(k_str) = key.to_str() else { continue };
        let upper = k_str.to_ascii_uppercase();
        if upper == "VIRTUAL_ENV" || upper == "CONDA_PREFIX" || upper.starts_with("CONDA_PREFIX_") {
            if let Some(s) = value.to_str() {
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    env_prefixes.push(PathBuf::from(trimmed));
                }
            }
        }
        if is_conda_or_venv_env_key(k_str) {
            env_remove.push(k_str.to_string());
            continue;
        }
        match upper.as_str() {
            "TERM" => current_term = value.to_str().map(str::to_string),
            "COLORTERM" => current_colorterm = value.to_str().map(str::to_string),
            "PYTHONIOENCODING" => has_pythonioencoding = true,
            "PYTHONUTF8" => has_pythonutf8 = true,
            "PATH" => current_path = Some(value),
            "PROMPT" => current_prompt = value.to_str().map(str::to_string),
            _ => {}
        }
    }

    for key in PROXY_ENV_KEYS {
        env_remove.push((*key).to_string());
    }

    let mut env_set: Vec<(String, OsString)> = Vec::new();

    // Filter PATH entries belonging to stripped virtualenvs/conda environments.
    let mut path_entries: Vec<PathBuf> = current_path
        .as_deref()
        .map(|p| {
            std::env::split_paths(p)
                .filter(|entry| {
                    if entry.as_os_str().is_empty() {
                        return false;
                    }
                    !env_prefixes
                        .iter()
                        .any(|prefix| path_starts_with_prefix(entry, prefix))
                })
                .collect()
        })
        .unwrap_or_default();

    if let Some(dir) = shim_dir {
        path_entries.insert(0, dir.to_path_buf());
        env_set.push(("CHEMSSH_TRANSFER_SHIM".to_string(), OsString::from("1")));
        env_set.push((
            "CHEMSSH_TRANSFER_SHIM_DIR".to_string(),
            dir.as_os_str().to_os_string(),
        ));
        env_set.push((
            "CHEMSSH_PENDING_CWD_FILE".to_string(),
            dir.join("pending-cwd").into_os_string(),
        ));
        if let Some(exe) = transfer_exe {
            env_set.push((
                "CHEMSSH_TRANSFER_EXECUTABLE".to_string(),
                exe.as_os_str().to_os_string(),
            ));
        }
    }
    if let Ok(joined) = std::env::join_paths(path_entries) {
        env_set.push(("PATH".to_string(), joined));
    }

    let term_needs_default = current_term
        .as_deref()
        .map(|t| {
            let low = t.trim().to_ascii_lowercase();
            low.is_empty() || low == "dumb" || low == "unknown"
        })
        .unwrap_or(true);
    if term_needs_default {
        env_set.push(("TERM".to_string(), OsString::from("xterm-256color")));
    }

    if current_colorterm
        .as_deref()
        .map(|t| t.trim().is_empty())
        .unwrap_or(true)
    {
        env_set.push(("COLORTERM".to_string(), OsString::from("truecolor")));
    }
    if !has_pythonioencoding {
        env_set.push(("PYTHONIOENCODING".to_string(), OsString::from("utf-8")));
    }
    if !has_pythonutf8 {
        env_set.push(("PYTHONUTF8".to_string(), OsString::from("1")));
    }

    if cfg!(windows) && shell_basename_lower(shell) == "cmd" {
        let base_prompt = current_prompt.unwrap_or_else(|| "$P$G".to_string());
        env_set.push((
            "PROMPT".to_string(),
            OsString::from(format!("$E]633;P;Cwd=$P$E\\{base_prompt}")),
        ));
    }

    if let Some(env) = proxy_env {
        for (k, v) in env {
            env_set.push((k.clone(), OsString::from(v)));
        }
    }

    (env_remove, env_set)
}

fn path_starts_with_prefix(entry: &Path, prefix: &Path) -> bool {
    if cfg!(windows) {
        let e = entry
            .to_string_lossy()
            .replace('/', "\\")
            .to_ascii_lowercase();
        let p = prefix
            .to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_ascii_lowercase();
        !p.is_empty() && (e == p || e.starts_with(&format!("{p}\\")))
    } else {
        let e = entry.to_string_lossy();
        let p = prefix.to_string_lossy();
        let p_trim = p.trim_end_matches('/');
        !p_trim.is_empty() && (e == p_trim || e.starts_with(&format!("{p_trim}/")))
    }
}

fn create_transfer_shim_dir(
    vim_compatibility: bool,
) -> Option<(tempfile::TempDir, Option<PathBuf>)> {
    let dir = tempfile::Builder::new()
        .prefix("chemssh-terminal-shim-")
        .tempdir()
        .ok()?;
    let exe = std::env::current_exe().ok();

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Some(exe_path) = exe.as_ref() {
            let dir_quoted = shell_single_quote(&dir.path().to_string_lossy());
            let _ = exe_path;
            for (cmd_name, direction) in [("rz", "upload"), ("sz", "download")] {
                let script_path = dir.path().join(cmd_name);
                let content = format!(
                    "#!/bin/sh\nif [ -n \"${{CHEMSSH_TRANSFER_EXECUTABLE:-}}\" ] && [ -x \"$CHEMSSH_TRANSFER_EXECUTABLE\" ]; then\n    exec \"$CHEMSSH_TRANSFER_EXECUTABLE\" --terminal-transfer-shim '{direction}' {dir_quoted} \"$@\"\nfi\necho \"chemssh transfer shim executable not available\" >&2\nexit 1\n"
                );
                if fs::write(&script_path, content).is_ok() {
                    let _ = fs::set_permissions(&script_path, fs::Permissions::from_mode(0o755));
                }
            }
        }
        if vim_compatibility {
            for cmd_name in ["vi", "vim"] {
                let script_path = dir.path().join(cmd_name);
                let content = build_posix_vim_wrapper(cmd_name);
                if fs::write(&script_path, content).is_ok() {
                    let _ = fs::set_permissions(&script_path, fs::Permissions::from_mode(0o755));
                }
            }
        }
    }

    #[cfg(windows)]
    {
        let _ = vim_compatibility;
        if exe.is_some() {
            let dir_str = dir.path().to_string_lossy().replace('%', "%%");
            for (cmd_name, direction) in [("rz.cmd", "upload"), ("sz.cmd", "download")] {
                let script_path = dir.path().join(cmd_name);
                let content = format!(
                    "@echo off\r\nif not defined CHEMSSH_TRANSFER_EXECUTABLE goto :missing\r\n\"%CHEMSSH_TRANSFER_EXECUTABLE%\" --terminal-transfer-shim {direction} \"{dir_str}\" %*\r\nexit /b %ERRORLEVEL%\r\n:missing\r\necho chemssh transfer shim executable not available 1>&2\r\nexit /b 1\r\n"
                );
                let _ = fs::write(&script_path, content);
            }
        }
    }

    Some((dir, exe))
}

// A scoped PATH helper receives actual argv, never terminal keystrokes.
#[cfg(unix)]
fn install_tmux_startup_shim(
    dir: &Path,
    shell: &str,
    startup: Option<&str>,
    load_bash_profile: bool,
) -> AppResult<()> {
    use std::os::unix::fs::PermissionsExt;
    let startup = startup.unwrap_or_default();
    let (pane, init) = if shell_is_fish(shell) {
        (
            r#"exec "$CHEMSSH_TMUX_SHELL" -l -i --init-command 'eval "$CHEMSSH_TMUX_STARTUP"; set -e CHEMSSH_TMUX_STARTUP'"#,
            startup.to_string(),
        )
    } else if shell_is_bash(shell) {
        let profile = if load_bash_profile {
            r#"if [[ -r /etc/profile ]]; then source /etc/profile; fi
for _profile in "$HOME/.bash_profile" "$HOME/.bash_login" "$HOME/.profile"; do
    if [[ -r "$_profile" ]]; then source "$_profile"; break; fi
done
if [[ ! -r "$HOME/.bash_profile" && ! -r "$HOME/.bash_login" && ! -r "$HOME/.profile" && -r "$HOME/.bashrc" ]]; then source "$HOME/.bashrc"; fi
unset _profile"#
        } else {
            r#"[ ! -r "$HOME/.bashrc" ] || . "$HOME/.bashrc""#
        };
        (
            r#"exec "$CHEMSSH_TMUX_SHELL" -c 'exec "$CHEMSSH_TMUX_SHELL" --rcfile <(printf "%s\n" "$CHEMSSH_TMUX_STARTUP" "unset CHEMSSH_TMUX_STARTUP") -i'"#,
            format!("{profile}\n{startup}"),
        )
    } else if shell_basename_lower(shell) == "zsh" {
        (include_str!("tmux_zsh_pane.sh"), startup.to_string())
    } else if matches!(shell_basename_lower(shell).as_str(), "sh" | "dash" | "ksh") {
        (
            r#"tmp=$(mktemp "${TMPDIR:-/tmp}/chemssh-tmux-init.XXXXXXXX") || exit 1
printf '%s\n' 'rm -f "$CHEMSSH_TMUX_RCFILE"; unset CHEMSSH_TMUX_RCFILE; if [ -n "$CHEMSSH_TMUX_PREVIOUS_ENV" ]; then ENV="$CHEMSSH_TMUX_PREVIOUS_ENV"; export ENV; [ ! -r "$ENV" ] || . "$ENV"; else unset ENV; fi' "$CHEMSSH_TMUX_STARTUP" 'unset CHEMSSH_TMUX_STARTUP CHEMSSH_TMUX_PREVIOUS_ENV' > "$tmp" || { rm -f "$tmp"; exit 1; }
export CHEMSSH_TMUX_RCFILE="$tmp" CHEMSSH_TMUX_PREVIOUS_ENV="${ENV:-}" ENV="$tmp"
exec "$CHEMSSH_TMUX_SHELL" -l -i"#,
            startup.to_string(),
        )
    } else if startup.is_empty() {
        (r#"exec "$CHEMSSH_TMUX_SHELL" -l -i"#, String::new())
    } else {
        ("", String::new())
    };
    let pane = if pane.is_empty() {
        String::new()
    } else {
        format!("export SHELL=\"$CHEMSSH_TMUX_SHELL\"\n{pane}")
    };
    let content = format!(
        "#!/bin/sh\nchemssh_shell={}\nchemssh_startup={}\nchemssh_pane={}\n{}",
        shell_single_quote(shell),
        shell_single_quote(&init),
        shell_single_quote(&pane),
        include_str!("tmux_startup.sh"),
    );
    let path = dir.join("tmux");
    fs::write(&path, content)
        .and_then(|_| fs::set_permissions(&path, fs::Permissions::from_mode(0o755)))
        .map_err(|_| AppError::internal("PTY_INIT_FAILED", "Cannot write tmux startup helper"))
}

#[cfg(any(unix, test))]
fn build_posix_vim_wrapper(command: &str) -> String {
    format!(
        r#"#!/bin/sh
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
"#
    )
}

#[cfg(any(unix, test))]
const FISH_PROMPT_HOOK: &str = r#"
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
"#;

#[cfg(windows)]
fn build_powershell_startup_command() -> String {
    concat!(
        "[Console]::InputEncoding=[System.Text.UTF8Encoding]::new($false); ",
        "[Console]::OutputEncoding=[System.Text.UTF8Encoding]::new($false); ",
        "$OutputEncoding=[Console]::OutputEncoding; ",
        "try { Set-PSReadLineOption -HistorySaveStyle SaveNothing } catch {}; ",
        "$global:__chemssh_original_prompt=(Get-Command prompt -CommandType Function -ErrorAction SilentlyContinue).ScriptBlock; ",
        "function global:prompt { ",
        "[Console]::Write(\"$([char]27)]633;P;Cwd=$((Get-Location).ProviderPath)$([char]7)\"); ",
        "if ($global:__chemssh_original_prompt) { & $global:__chemssh_original_prompt } ",
        "else { \"PS $($executionContext.SessionState.Path.CurrentLocation)$('>' * ($nestedPromptLevel + 1)) \" } ",
        "}"
    )
    .to_string()
}

// =============================================================================
// Incremental UTF-8 decoder (never corrupts multi-byte chars across PTY chunks)
// =============================================================================

#[derive(Debug, Default)]
struct Utf8StreamDecoder {
    pending: Vec<u8>,
}

impl Utf8StreamDecoder {
    fn decode(&mut self, input: &[u8]) -> String {
        if self.pending.is_empty() && std::str::from_utf8(input).is_ok() {
            return String::from_utf8_lossy(input).into_owned();
        }
        let mut combined = Vec::with_capacity(self.pending.len() + input.len());
        combined.extend_from_slice(&self.pending);
        combined.extend_from_slice(input);
        self.pending.clear();

        let mut out = String::with_capacity(combined.len());
        let mut slice = combined.as_slice();
        loop {
            match std::str::from_utf8(slice) {
                Ok(valid) => {
                    out.push_str(valid);
                    break;
                }
                Err(err) => {
                    let valid_up_to = err.valid_up_to();
                    if valid_up_to > 0 {
                        out.push_str(
                            std::str::from_utf8(&slice[..valid_up_to]).unwrap_or_default(),
                        );
                    }
                    if let Some(error_len) = err.error_len() {
                        out.push('\u{FFFD}');
                        slice = &slice[valid_up_to + error_len..];
                    } else {
                        self.pending.extend_from_slice(&slice[valid_up_to..]);
                        break;
                    }
                }
            }
        }
        out
    }

    fn finish(&mut self) -> String {
        if self.pending.is_empty() {
            return String::new();
        }
        let out = String::from_utf8_lossy(&self.pending).into_owned();
        self.pending.clear();
        out
    }
}

// =============================================================================
// Control marker & ZMODEM & transfer protocol state machine
// =============================================================================

struct SessionProtocolState {
    cwd: PathBuf,
    control_marker_buffer: String,
    zmodem_signature_buffer: String,
    native_zmodem_intercepted: bool,
    entered_command_count: usize,
    command_done_seq: u64,
    shell_prompt_ready: bool,
    queued_cwd_id: Option<u64>,
    active_transfers: HashMap<String, TerminalTransferRequest>,
    utf8: Utf8StreamDecoder,
    event_tx: Option<mpsc::Sender<TerminalEvent>>,
    startup_events: VecDeque<TerminalEvent>,
    startup_bytes: usize,
    exited: Option<Option<i32>>,
    clients: usize,
    closing_after_detach: bool,
    unattached_until: Option<Instant>,
    active_guard: Option<ActiveRequestGuard>,
    exited_at: Option<Instant>,
    last_active_at: String,
}

impl SessionProtocolState {
    fn new(cwd: PathBuf, created_at: String) -> Self {
        Self {
            cwd,
            control_marker_buffer: String::new(),
            zmodem_signature_buffer: String::new(),
            native_zmodem_intercepted: false,
            entered_command_count: 0,
            command_done_seq: 0,
            shell_prompt_ready: false,
            queued_cwd_id: None,
            active_transfers: HashMap::new(),
            utf8: Utf8StreamDecoder::default(),
            event_tx: None,
            startup_events: VecDeque::new(),
            startup_bytes: 0,
            exited: None,
            clients: 0,
            closing_after_detach: false,
            unattached_until: Some(Instant::now() + FIRST_ATTACH_GRACE),
            active_guard: None,
            exited_at: None,
            last_active_at: created_at,
        }
    }

    fn touch(&mut self) {
        self.last_active_at = chrono::Utc::now().to_rfc3339();
    }

    fn try_attach(&mut self, tx: mpsc::Sender<TerminalEvent>) -> Result<(), TerminalAttachError> {
        if self.closing_after_detach || self.unattached_expired(Instant::now()) {
            return Err(TerminalAttachError::Unavailable);
        }
        let replay_events = self.startup_events.len() + usize::from(self.exited.is_some());
        if self.clients > 0 || tx.capacity() < replay_events {
            return Err(TerminalAttachError::Attached);
        }
        self.clients = 1;
        self.unattached_until = None;
        self.touch();
        while let Some(ev) = self.startup_events.pop_front() {
            if tx.try_send(ev).is_err() {
                // Fail the connection rather than silently continuing with missing output.
                self.startup_events.clear();
                break;
            }
        }
        self.startup_bytes = 0;
        if let Some(code) = self.exited {
            let _ = tx.try_send(TerminalEvent::Exit(code));
        } else {
            self.event_tx = Some(tx);
        }
        Ok(())
    }

    fn unattached_expired(&self, now: Instant) -> bool {
        self.clients == 0
            && (self.unattached_until.is_some_and(|deadline| now >= deadline)
                || self.exited_at.is_some_and(|time| {
                    now.saturating_duration_since(time) >= EXIT_REPLAY_WINDOW
                }))
    }

    fn claim_for_reap(&mut self, now: Instant) -> bool {
        // Read the current lease and seal it in the same critical section as
        // attach/detach. A stale sweep cannot expire a newer attachment or lease.
        if !self.closing_after_detach && !self.unattached_expired(now) {
            return false;
        }
        self.closing_after_detach = true;
        true
    }

    fn detach(&mut self) {
        if self.clients == 0 {
            return;
        }
        self.clients = 0;
        self.event_tx = None;
        self.unattached_until = Some(Instant::now() + REATTACH_GRACE);
        self.touch();
    }

    fn seal(&mut self) {
        self.closing_after_detach = true;
        self.clients = 0;
        self.event_tx = None;
        self.unattached_until = None;
        self.active_guard.take();
    }

    // A full channel is temporary backpressure, not loss of the attachment.
    // Only the PTY reader publishes events; it can wait outside the state mutex.
    fn prepare_event(
        &mut self,
        mut ev: TerminalEvent,
    ) -> Option<(mpsc::Sender<TerminalEvent>, TerminalEvent)> {
        if self.closing_after_detach {
            return None;
        }
        if let Some(tx) = &self.event_tx {
            match tx.try_send(ev) {
                Ok(()) => return None,
                Err(mpsc::error::TrySendError::Full(ev)) => return Some((tx.clone(), ev)),
                Err(mpsc::error::TrySendError::Closed(unsent)) => ev = unsent,
            }
        }
        // Exit is replayed from the stored exit status, not queued twice.
        if matches!(ev, TerminalEvent::Exit(_)) {
            return None;
        }
        let approx_bytes = match &ev {
            TerminalEvent::Output(b) => b.len(),
            _ => 64,
        };
        while self.startup_events.len() >= MAX_STARTUP_BUFFER_EVENTS
            || self.startup_bytes + approx_bytes > MAX_STARTUP_BUFFER_BYTES
        {
            if let Some(dropped) = self.startup_events.pop_front() {
                let d_bytes = match &dropped {
                    TerminalEvent::Output(b) => b.len(),
                    _ => 64,
                };
                self.startup_bytes = self.startup_bytes.saturating_sub(d_bytes);
            } else {
                break;
            }
        }
        self.startup_bytes += approx_bytes;
        self.startup_events.push_back(ev);
        None
    }

    fn note_user_input(&mut self, data: &str) {
        if data.is_empty() || !self.shell_prompt_ready {
            return;
        }
        let bytes = data.as_bytes();
        let mut command_count = 0usize;
        for (idx, &b) in bytes.iter().enumerate() {
            if b == b'\r' || (b == b'\n' && (idx == 0 || bytes[idx - 1] != b'\r')) {
                command_count += 1;
            }
        }
        if command_count > 0 {
            if self.native_zmodem_intercepted {
                // The recognized prompt has returned and a new command was entered.
                // Do not re-intercept fragments of the prior transfer's signature.
                self.native_zmodem_intercepted = false;
                self.zmodem_signature_buffer.clear();
            }
            self.entered_command_count += command_count;
            self.shell_prompt_ready = false;
        }
    }

    fn process_output_chunk(
        &mut self,
        raw: &[u8],
        security: &WorkspaceSecurity,
    ) -> (Vec<TerminalEvent>, bool) {
        let decoded = self.utf8.decode(raw);
        self.process_decoded_text(&decoded, security)
    }

    fn flush_utf8_tail(&mut self, security: &WorkspaceSecurity) -> (Vec<TerminalEvent>, bool) {
        let tail = self.utf8.finish();
        if tail.is_empty() && self.control_marker_buffer.is_empty() {
            return (Vec::new(), false);
        }
        self.process_decoded_text(&tail, security)
    }

    fn process_decoded_text(
        &mut self,
        data: &str,
        security: &WorkspaceSecurity,
    ) -> (Vec<TerminalEvent>, bool) {
        self.expire_transfers(None, false);
        let mut events = Vec::new();
        let mut send_ctrl_c = false;

        let text = if self.control_marker_buffer.is_empty() {
            data.to_string()
        } else {
            let mut combined = std::mem::take(&mut self.control_marker_buffer);
            combined.push_str(data);
            combined
        };

        let mut visible = String::with_capacity(text.len());
        let mut index = 0usize;
        while index < text.len() {
            let Some((start, prefix)) = find_next_control_marker(&text, index) else {
                let (remaining, pending) = split_possible_marker_prefix(&text[index..]);
                visible.push_str(remaining);
                if pending.len() <= MAX_CONTROL_MARKER_BUFFER_BYTES {
                    self.control_marker_buffer = pending.to_string();
                }
                break;
            };
            visible.push_str(&text[index..start]);
            let value_start = start + prefix.len();
            let bel_end = text[value_start..].find('\x07').map(|o| value_start + o);
            let st_end = text[value_start..].find("\x1b\\").map(|o| value_start + o);
            let Some((end, term_len)) = first_marker_end(bel_end, st_end) else {
                let pending = &text[start..];
                if pending.len() <= MAX_CONTROL_MARKER_BUFFER_BYTES {
                    self.control_marker_buffer = pending.to_string();
                } else {
                    // Guard against unbounded memory if a marker never terminates.
                    visible.push_str(pending);
                }
                break;
            };
            let value = &text[value_start..end];
            if prefix == CWD_MARKER_PREFIX || prefix == LEGACY_CWD_EVENT_PREFIX {
                self.accept_cwd_marker(value, security, &mut events);
            } else if prefix == CWD_SYNC_MARKER_PREFIX {
                self.accept_cwd_sync_marker(value, security, &mut events);
            } else if prefix == TRANSFER_EVENT_PREFIX {
                self.accept_transfer_marker(value, security, &mut events);
            }
            index = end + term_len;
        }

        let filtered = self.filter_native_zmodem(&visible, &mut events, &mut send_ctrl_c);
        if !filtered.is_empty() {
            events.push(TerminalEvent::Output(filtered.into_bytes()));
        }
        (events, send_ctrl_c)
    }

    fn resolve_reported_cwd(
        &self,
        raw_path: &str,
        security: &WorkspaceSecurity,
    ) -> Option<PathBuf> {
        let trimmed = raw_path.trim();
        if trimmed.is_empty() {
            return None;
        }
        let path = security.resolve_path(Some(trimmed)).ok()?;
        if path.is_dir() { Some(path) } else { None }
    }

    fn accept_cwd_marker(
        &mut self,
        raw_path: &str,
        security: &WorkspaceSecurity,
        events: &mut Vec<TerminalEvent>,
    ) {
        let Some(normalized) = self.resolve_reported_cwd(raw_path, security) else {
            return;
        };
        let norm_str = normalized.to_string_lossy().to_string();
        self.shell_prompt_ready = true;
        if normalized != self.cwd {
            self.cwd = normalized;
            events.push(TerminalEvent::Cwd(norm_str.clone()));
            self.touch();
        }
        if self.entered_command_count > 0 {
            self.entered_command_count -= 1;
            self.command_done_seq += 1;
            events.push(TerminalEvent::CommandDone {
                seq: self.command_done_seq,
                path: norm_str,
            });
            self.touch();
        }
    }

    fn accept_cwd_sync_marker(
        &mut self,
        value: &str,
        security: &WorkspaceSecurity,
        events: &mut Vec<TerminalEvent>,
    ) {
        let mut parts = value.splitn(3, ';');
        let (Some(raw_id), Some(result), Some(raw_path)) =
            (parts.next(), parts.next(), parts.next())
        else {
            return;
        };
        if !(1..=16).contains(&raw_id.len()) || !raw_id.bytes().all(|b| b.is_ascii_digit()) {
            return;
        }
        if result != "applied" && result != "failed" {
            return;
        }
        let Ok(request_id) = raw_id.parse::<u64>() else {
            return;
        };
        if request_id > MAX_JS_SAFE_INT {
            return;
        }
        if request_id > 0 && self.queued_cwd_id == Some(request_id) {
            self.queued_cwd_id = None;
        }
        let path = if result == "applied" {
            self.resolve_reported_cwd(raw_path, security)
        } else {
            None
        };
        let path_str = path.as_ref().map(|p| p.to_string_lossy().to_string());
        if let Some(p) = path {
            self.cwd = p;
            self.touch();
        }
        if request_id == 0 {
            if let Some(ps) = path_str {
                events.push(TerminalEvent::Cwd(ps));
            }
            return;
        }
        events.push(TerminalEvent::CwdSyncResult {
            request_id,
            path: path_str,
        });
    }

    fn accept_transfer_marker(
        &mut self,
        encoded_payload: &str,
        security: &WorkspaceSecurity,
        events: &mut Vec<TerminalEvent>,
    ) {
        let trimmed = encoded_payload.trim_end_matches('=');
        let Ok(raw_bytes) = URL_SAFE_NO_PAD.decode(trimmed) else {
            return;
        };
        let Ok(raw_text) = std::str::from_utf8(&raw_bytes) else {
            return;
        };
        let Ok(Value::Object(payload)) = serde_json::from_str::<Value>(raw_text) else {
            return;
        };
        let Some(direction) = payload.get("direction").and_then(|v| v.as_str()) else {
            return;
        };
        if direction != "upload" && direction != "download" {
            return;
        }
        let Some(argv_val) = payload.get("argv").and_then(|v| v.as_array()) else {
            return;
        };
        let mut argv = Vec::with_capacity(argv_val.len());
        for item in argv_val {
            let Some(s) = item.as_str() else { return };
            argv.push(strip_shell_line_ending(s).to_string());
        }
        let raw_cwd = payload
            .get("cwd")
            .and_then(|v| v.as_str())
            .map(strip_shell_line_ending)
            .unwrap_or_else(|| self.cwd.to_str().unwrap_or(""));
        let ack_path = payload
            .get("ack_path")
            .and_then(|v| v.as_str())
            .map(str::to_string);

        let cwd_path = security
            .resolve_path(Some(raw_cwd))
            .unwrap_or_else(|_| self.cwd.clone());

        let transfer_id = format!(
            "transfer_{}",
            &uuid::Uuid::new_v4().simple().to_string()[..12]
        );
        let mut paths = Vec::new();
        let mut error = None;
        if direction == "download" {
            match resolve_transfer_download_paths(&argv, &cwd_path, security) {
                Ok(resolved) => paths = resolved,
                Err(err) => error = Some(err.message),
            }
        }
        let req = TerminalTransferRequest {
            transfer_id: transfer_id.clone(),
            direction: direction.to_string(),
            cwd: cwd_path.to_string_lossy().to_string(),
            argv,
            paths,
            ack_path,
            error,
            deadline: Instant::now() + Duration::from_secs(TRANSFER_TIMEOUT_SECONDS),
        };
        self.active_transfers.insert(transfer_id, req.clone());
        events.push(TerminalEvent::TransferRequest(req));
        self.touch();
    }

    fn filter_native_zmodem(
        &mut self,
        data: &str,
        events: &mut Vec<TerminalEvent>,
        send_ctrl_c: &mut bool,
    ) -> String {
        if data.is_empty() {
            return String::new();
        }
        let mut probe = std::mem::take(&mut self.zmodem_signature_buffer);
        probe.push_str(data);
        let tail_start = probe
            .char_indices()
            .rev()
            .nth(63)
            .map(|(i, _)| i)
            .unwrap_or(0);
        self.zmodem_signature_buffer = probe[tail_start..].to_string();

        if self.native_zmodem_intercepted {
            return data.to_string();
        }
        let lowered = probe.to_ascii_lowercase();
        let matched = ZMODEM_SIGNATURES
            .iter()
            .any(|sig| lowered.contains(&sig.to_ascii_lowercase()));
        if !matched {
            return data.to_string();
        }
        self.native_zmodem_intercepted = true;
        *send_ctrl_c = true;
        if lowered.contains("rz waiting to receive") {
            let transfer_id = format!(
                "transfer_{}",
                &uuid::Uuid::new_v4().simple().to_string()[..12]
            );
            let req = TerminalTransferRequest {
                transfer_id: transfer_id.clone(),
                direction: "upload".to_string(),
                cwd: self.cwd.to_string_lossy().to_string(),
                argv: vec!["rz".to_string()],
                paths: Vec::new(),
                ack_path: None,
                error: None,
                deadline: Instant::now() + Duration::from_secs(TRANSFER_TIMEOUT_SECONDS),
            };
            self.active_transfers.insert(transfer_id, req.clone());
            events.push(TerminalEvent::TransferRequest(req));
            "\r\nchemssh: native rz/ZMODEM was intercepted; opening browser upload instead.\r\n"
                .to_string()
        } else {
            "\r\nchemssh: native sz/ZMODEM was intercepted to avoid a stuck terminal. Use PATH-resolved sz so ChemSSH can receive the requested file list.\r\n".to_string()
        }
    }

    fn expire_transfers(&mut self, shim_dir: Option<&Path>, closing: bool) {
        let now = Instant::now();
        let expired_keys: Vec<String> = self
            .active_transfers
            .iter()
            .filter(|(_, t)| closing || t.deadline <= now)
            .map(|(k, _)| k.clone())
            .collect();
        for key in expired_keys {
            if let Some(transfer) = self.active_transfers.remove(&key)
                && let Some(raw_ack) = transfer.ack_path.as_deref()
            {
                let msg = if closing {
                    "Terminal transfer cancelled"
                } else {
                    "Terminal transfer timed out"
                };
                let _ = write_transfer_ack(shim_dir, raw_ack, false, Some(msg));
            }
        }
    }
}

fn find_next_control_marker(text: &str, start_index: usize) -> Option<(usize, &'static str)> {
    let hay = &text[start_index..];
    let prefixes = [
        CWD_MARKER_PREFIX,
        CWD_SYNC_MARKER_PREFIX,
        TRANSFER_EVENT_PREFIX,
        LEGACY_CWD_EVENT_PREFIX,
    ];
    prefixes
        .iter()
        .filter_map(|p| hay.find(p).map(|off| (start_index + off, *p)))
        .min_by_key(|(pos, _)| *pos)
}

fn split_possible_marker_prefix(text: &str) -> (&str, &str) {
    let prefixes = [
        CWD_MARKER_PREFIX,
        CWD_SYNC_MARKER_PREFIX,
        TRANSFER_EVENT_PREFIX,
        LEGACY_CWD_EVENT_PREFIX,
    ];
    let max_len = prefixes
        .iter()
        .map(|p| p.len())
        .max()
        .unwrap_or(0)
        .saturating_sub(1);
    let tail_start = text.len().saturating_sub(max_len);
    // Walk forward from the earliest UTF-8 char boundary >= tail_start.
    let mut start = tail_start;
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    let mut best: Option<usize> = None;
    for (rel, _) in text[start..].char_indices() {
        let abs = start + rel;
        let suffix = &text[abs..];
        if prefixes.iter().any(|p| p.starts_with(suffix)) {
            best = Some(abs);
            break;
        }
    }
    match best {
        Some(idx) => (&text[..idx], &text[idx..]),
        None => (text, ""),
    }
}

fn first_marker_end(bel_end: Option<usize>, st_end: Option<usize>) -> Option<(usize, usize)> {
    match (bel_end, st_end) {
        (Some(b), Some(s)) if b <= s => Some((b, 1)),
        (Some(_), Some(s)) => Some((s, 2)),
        (Some(b), None) => Some((b, 1)),
        (None, Some(s)) => Some((s, 2)),
        (None, None) => None,
    }
}

fn strip_shell_line_ending(value: &str) -> &str {
    value.trim_end_matches(['\r', '\n'])
}

fn resolve_transfer_download_paths(
    argv: &[String],
    cwd: &Path,
    security: &WorkspaceSecurity,
) -> AppResult<Vec<String>> {
    let mut candidates = Vec::new();
    let mut skip_next = false;
    for arg in argv.iter().skip(1) {
        let arg = strip_shell_line_ending(arg);
        if arg.is_empty() {
            continue;
        }
        if skip_next {
            skip_next = false;
            continue;
        }
        if arg == "-i" || arg == "--input-command" {
            skip_next = true;
            continue;
        }
        if arg.starts_with('-') {
            continue;
        }
        candidates.push(arg.to_string());
    }
    if candidates.is_empty() {
        return Err(AppError::bad_request(
            "TERMINAL_TRANSFER_NO_PATHS",
            "sz did not provide any downloadable paths",
        ));
    }
    let mut paths = Vec::with_capacity(candidates.len());
    for candidate in candidates {
        let raw_path = if Path::new(&candidate).is_absolute() {
            candidate
        } else {
            cwd.join(candidate).to_string_lossy().to_string()
        };
        let path = security.resolve_path(Some(&raw_path))?;
        if !path.exists() {
            return Err(AppError::not_found(
                "FILE_NOT_FOUND",
                format!("File not found: {}", path.display()),
            ));
        }
        paths.push(path.to_string_lossy().to_string());
    }
    Ok(paths)
}

fn resolve_transfer_ack_path(shim_dir: Option<&Path>, raw_ack_path: &str) -> Option<PathBuf> {
    let base = shim_dir?.canonicalize().ok()?;
    let candidate = Path::new(raw_ack_path);
    let parent = candidate.parent()?.canonicalize().ok()?;
    let name = candidate.file_name()?;
    let resolved = parent.join(name);
    if resolved.starts_with(&base) {
        Some(resolved)
    } else {
        None
    }
}

fn write_transfer_ack(
    shim_dir: Option<&Path>,
    raw_ack_path: &str,
    success: bool,
    message: Option<&str>,
) -> AppResult<()> {
    let Some(ack_path) = resolve_transfer_ack_path(shim_dir, raw_ack_path) else {
        return Err(AppError::not_found(
            "TERMINAL_TRANSFER_NOT_FOUND",
            "Terminal transfer acknowledgement is unavailable",
        ));
    };
    let parent = ack_path
        .parent()
        .ok_or_else(|| AppError::bad_request("INVALID_PATH", "Invalid ack path"))?;
    fs::create_dir_all(parent)?;
    let payload = json!({
        "success": success,
        "message": message.unwrap_or(""),
    });
    let mut tmp = tempfile::Builder::new()
        .prefix(".ack-")
        .tempfile_in(parent)?;
    serde_json::to_writer(tmp.as_file_mut(), &payload)
        .map_err(|e| AppError::internal("IO_ERROR", e.to_string()))?;
    tmp.as_file_mut().flush()?;
    tmp.persist(&ack_path)
        .map_err(|e| AppError::from(e.error))?;
    Ok(())
}

// Run this only on the dedicated PTY reader thread. If the receiver goes
// away while waiting, pass the unsent event through the current attachment
// again or place it in the bounded, detached replay buffer.
fn deliver_terminal_event(state: &Mutex<SessionProtocolState>, mut event: TerminalEvent) {
    loop {
        let pending = state.lock().unwrap_or_else(|e| e.into_inner()).prepare_event(event);
        let Some((tx, pending)) = pending else { return };
        match tx.blocking_send(pending) {
            Ok(()) => return,
            Err(mpsc::error::SendError(unsent)) => event = unsent,
        }
    }
}

// =============================================================================
// Unix PTY backend (openpty + O_NONBLOCK + poll + TIOCSWINSZ + setsid/TIOCSCTTY)
// =============================================================================

#[cfg(unix)]
mod platform {
    use super::*;
    use std::fs::File;
    use std::os::fd::{AsFd, AsRawFd, OwnedFd};
    use std::os::unix::process::CommandExt;
    use std::process::{Child, Command, Stdio};

    use nix::ioctl_write_ptr_bad;
    use nix::libc;
    use nix::pty::openpty;
    use nix::sys::signal::{Signal, kill};
    use nix::unistd::Pid;

    ioctl_write_ptr_bad!(tiocswinsz, libc::TIOCSWINSZ, libc::winsize);

    fn write_all_with_timeout(fd: i32, data: &[u8], timeout: Duration) -> AppResult<()> {
        let deadline = Instant::now() + timeout;
        let mut offset = 0usize;
        while offset < data.len() {
            let rc = unsafe {
                libc::write(
                    fd,
                    data[offset..].as_ptr() as *const libc::c_void,
                    data.len() - offset,
                )
            };
            if rc > 0 {
                offset += rc as usize;
                continue;
            }
            if rc == 0 {
                return Err(AppError::internal(
                    "TERMINAL_WRITE_FAILED",
                    "PTY write returned 0",
                ));
            }
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            if err.kind() != std::io::ErrorKind::WouldBlock {
                return Err(AppError::from(err));
            }
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return Err(AppError::new(
                    "TERMINAL_WRITE_TIMEOUT",
                    "Terminal input timed out; session remains active",
                    axum::http::StatusCode::REQUEST_TIMEOUT,
                ));
            };
            let timeout_ms = remaining.as_millis().clamp(1, i32::MAX as u128) as i32;
            let mut pfd = libc::pollfd {
                fd,
                events: libc::POLLOUT,
                revents: 0,
            };
            let prc = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
            if prc < 0 {
                let perr = std::io::Error::last_os_error();
                if perr.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(AppError::from(perr));
            }
            if prc == 0 {
                return Err(AppError::new(
                    "TERMINAL_WRITE_TIMEOUT",
                    "Terminal input timed out; session remains active",
                    axum::http::StatusCode::REQUEST_TIMEOUT,
                ));
            }
        }
        Ok(())
    }

    pub struct TerminalSession {
        pub id: String,
        pub client_id: String,
        pub shell: String,
        pub created_at: String,
        pub pid: Pid,
        master_write: Mutex<File>,
        child: Mutex<Child>,
        closed: AtomicBool,
        state: Mutex<SessionProtocolState>,
        security: WorkspaceSecurity,
        shim_dir: Option<tempfile::TempDir>,
    }

    impl std::fmt::Debug for TerminalSession {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("TerminalSession")
                .field("id", &self.id)
                .field("client_id", &self.client_id)
                .field("shell", &self.shell)
                .field("pid", &self.pid)
                .finish()
        }
    }

    impl TerminalSession {
        pub fn write_input(&self, data: &[u8]) -> AppResult<()> {
            if let Ok(text) = std::str::from_utf8(data) {
                self.state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .note_user_input(text);
            }
            let f = self.master_write.lock().unwrap_or_else(|e| e.into_inner());
            write_all_with_timeout(f.as_raw_fd(), data, PTY_WRITE_TIMEOUT)?;
            self.state.lock().unwrap_or_else(|e| e.into_inner()).touch();
            Ok(())
        }

        pub fn write_control(&self, data: &[u8]) -> AppResult<()> {
            let f = self.master_write.lock().unwrap_or_else(|e| e.into_inner());
            write_all_with_timeout(f.as_raw_fd(), data, PTY_WRITE_TIMEOUT)
        }

        pub fn resize(&self, rows: u16, cols: u16) -> AppResult<()> {
            let rows = rows.clamp(2, 200);
            let cols = cols.clamp(20, 500);
            let ws = libc::winsize {
                ws_row: rows,
                ws_col: cols,
                ws_xpixel: 0,
                ws_ypixel: 0,
            };
            let f = self.master_write.lock().unwrap_or_else(|e| e.into_inner());
            let rc = unsafe { tiocswinsz(f.as_raw_fd(), &ws) };
            if let Err(err) = rc {
                tracing::debug!("TIOCSWINSZ failed: {err}");
            }
            self.state.lock().unwrap_or_else(|e| e.into_inner()).touch();
            Ok(())
        }

        pub fn queue_cwd(&self, path: &Path, request_id: u64) -> AppResult<()> {
            if !shell_supports_cwd_sync(&self.shell) {
                return Err(AppError::bad_request(
                    "TERMINAL_SYNC_UNSUPPORTED",
                    "Terminal cwd sync is only supported for bash and fish sessions",
                ));
            }
            let Some(dir) = self.shim_dir.as_ref().map(|d| d.path()) else {
                return Err(AppError::bad_request(
                    "TERMINAL_SYNC_UNSUPPORTED",
                    "Terminal cwd sync mailbox is unavailable",
                ));
            };
            if !path.is_dir() {
                return Err(AppError::bad_request(
                    "NOT_A_DIRECTORY",
                    format!("Terminal cwd is not a directory: {}", path.display()),
                ));
            }
            let raw = path.to_string_lossy();
            if raw.contains('\0') {
                return Err(AppError::bad_request(
                    "INVALID_PATH",
                    "Terminal cwd path contains null byte",
                ));
            }
            let target = dir.join("pending-cwd");
            let mut tmp = tempfile::Builder::new()
                .prefix(".pending-cwd-")
                .tempfile_in(dir)?;
            let mut buf = format!("{request_id}\n{raw}").into_bytes();
            buf.push(0);
            tmp.as_file_mut().write_all(&buf)?;
            tmp.as_file_mut().flush()?;
            tmp.persist(&target).map_err(|e| AppError::from(e.error))?;
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if request_id > 0 {
                st.queued_cwd_id = Some(request_id);
            }
            st.touch();
            Ok(())
        }

        pub fn cancel_cwd(&self, request_id: u64) -> bool {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.queued_cwd_id != Some(request_id) {
                return false;
            }
            st.queued_cwd_id = None;
            st.touch();
            drop(st);

            let Some(dir) = self.shim_dir.as_ref().map(|d| d.path()) else {
                return false;
            };
            let claimed_exists = fs::read_dir(dir)
                .ok()
                .map(|entries| {
                    entries
                        .flatten()
                        .any(|e| e.file_name().to_string_lossy().starts_with("pending-cwd."))
                })
                .unwrap_or(false);
            let pending_path = dir.join("pending-cwd");
            let existed = pending_path.exists();
            let _ = fs::remove_file(&pending_path);
            existed && !claimed_exists
        }

        pub fn format_transfer_result(
            &self,
            transfer_id: &str,
            success: bool,
            message: Option<&str>,
        ) -> AppResult<String> {
            let shim_dir = self.shim_dir.as_ref().map(|d| d.path());
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.expire_transfers(shim_dir, false);
            let Some(transfer) = st.active_transfers.remove(transfer_id) else {
                return Err(AppError::not_found(
                    "TERMINAL_TRANSFER_NOT_FOUND",
                    "Terminal transfer request not found or expired",
                ));
            };
            st.touch();
            drop(st);

            if let Some(raw_ack) = transfer.ack_path.as_deref() {
                write_transfer_ack(shim_dir, raw_ack, success, message)?;
            }
            let status = if success { "complete" } else { "failed" };
            let suffix = match message.filter(|m| !m.is_empty()) {
                Some(m) => format!(": {m}"),
                None => String::new(),
            };
            Ok(format!(
                "\r\nchemssh transfer {status} ({transfer_id}){suffix}\r\n"
            ))
        }

        pub fn try_attach(&self, tx: mpsc::Sender<TerminalEvent>) -> Result<(), TerminalAttachError> {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if self.closed.load(Ordering::Acquire) {
                return Err(TerminalAttachError::Unavailable);
            }
            st.try_attach(tx)
        }

        pub fn detach(&self) {
            self.state.lock().unwrap_or_else(|e| e.into_inner()).detach();
        }

        pub fn hold_until_exit(&self, guard: ActiveRequestGuard) {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.exited.is_none() && !st.closing_after_detach {
                st.active_guard = Some(guard);
            }
        }

        pub(super) fn claim_for_reap(&self, now: Instant) -> bool {
            self.state.lock().unwrap_or_else(|e| e.into_inner()).claim_for_reap(now)
        }

        pub fn is_alive(&self) -> bool {
            if self.closed.load(Ordering::Acquire) {
                return false;
            }
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.exited.is_some() {
                return false;
            }
            drop(st);
            self.child
                .lock()
                .ok()
                .and_then(|mut c| c.try_wait().ok())
                .map(|s| s.is_none())
                .unwrap_or(false)
        }

        pub fn to_response(&self) -> Value {
            let alive = self.is_alive();
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            json!({
                "session_id": self.id,
                "cwd": st.cwd.to_string_lossy(),
                "shell": self.shell,
                "created_at": self.created_at,
                "last_active_at": st.last_active_at,
                "alive": alive,
                "clients": st.clients,
            })
        }

        pub fn clients(&self) -> usize {
            self.state.lock().unwrap_or_else(|e| e.into_inner()).clients
        }

        pub fn close(&self) {
            if self.closed.swap(true, Ordering::AcqRel) {
                return;
            }
            let shim_dir = self.shim_dir.as_ref().map(|d| d.path());
            {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                st.seal();
                st.expire_transfers(shim_dir, true);
            }
            let mut child = self.child.lock().unwrap_or_else(|e| e.into_inner());
            terminate_child(&mut child, |pid, sig| {
                let _ = kill(Pid::from_raw(pid as i32), sig);
            });
        }
    }

    // The caller holds the child mutex across liveness check, signal, and
    // eventual reap. If the OS exits the child after try_wait(None), the PID
    // cannot be reused until the child is reaped under this same mutex.
    fn terminate_child(child: &mut Child, mut signal: impl FnMut(u32, Signal)) {
        if !matches!(child.try_wait(), Ok(None)) {
            return;
        }
        signal(child.id(), Signal::SIGHUP);
        signal(child.id(), Signal::SIGTERM);
        for _ in 0..10 {
            if !matches!(child.try_wait(), Ok(None)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = child.kill();
        let _ = child.wait();
    }

    #[cfg(test)]
    #[test]
    fn terminal_close_never_signals_reaped_child() {
        let mut child = Command::new("sh").args(["-c", "exit 0"]).spawn().unwrap();
        assert!(child.wait().unwrap().success());
        terminate_child(&mut child, |_, _| panic!("signaled a reaped child"));
    }

    impl Drop for TerminalSession {
        fn drop(&mut self) {
            self.close();
            if let Some(dir) = self.shim_dir.take() {
                let _ = dir.close();
            }
        }
    }

    pub fn spawn_platform_session(
        session_id: String,
        settings: &Settings,
        effective_port: u16,
        client_id: &str,
        cwd: &Path,
        shell_override: Option<&str>,
        startup_command: Option<&str>,
        apply_to_tmux: bool,
        rows: u16,
        cols: u16,
        vim_compatibility: bool,
        security: WorkspaceSecurity,
    ) -> AppResult<Arc<TerminalSession>> {
        let ws = libc::winsize {
            ws_row: rows.clamp(2, 200),
            ws_col: cols.clamp(20, 500),
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        let pty = openpty(Some(&ws), None)
            .map_err(|e| AppError::internal("PTY_ERROR", format!("openpty failed: {e}")))?;

        // openpty opens two descriptors; flag both originals and clone with
        // CLOEXEC so spawned shells only inherit the three stdio descriptors.
        for fd in [pty.master.as_raw_fd(), pty.slave.as_raw_fd()] {
            if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
                return Err(std::io::Error::last_os_error().into());
            }
        }
        let master_fd = pty.master.as_raw_fd();
        let flags = unsafe { libc::fcntl(master_fd, libc::F_GETFL) };
        if flags >= 0 {
            let _ = unsafe { libc::fcntl(master_fd, libc::F_SETFL, flags | libc::O_NONBLOCK) };
        }
        let master_write = File::from(pty.master.as_fd().try_clone_to_owned()?);
        let master_read = File::from(pty.master);
        let slave_fd: OwnedFd = pty.slave;
        let slave_raw = slave_fd.as_raw_fd();
        let slave_in = Stdio::from(slave_fd.as_fd().try_clone_to_owned()?);
        let slave_out = Stdio::from(slave_fd.as_fd().try_clone_to_owned()?);
        let slave_err = Stdio::from(slave_fd.as_fd().try_clone_to_owned()?);

        let shell = default_shell(shell_override.or(settings.terminal.shell.as_deref()));
        let shim_bundle = create_transfer_shim_dir(vim_compatibility);
        let (shim_dir, transfer_exe) = match shim_bundle {
            Some((d, e)) => (Some(d), e),
            None => (None, None),
        };

        if apply_to_tmux {
            let dir = shim_dir.as_ref().ok_or_else(|| {
                AppError::internal("PTY_INIT_FAILED", "Cannot prepare tmux startup helper")
            })?;
            install_tmux_startup_shim(
                dir.path(),
                &shell,
                startup_command,
                settings.terminal.load_bash_profile,
            )?;
        }

        let mut cmd = Command::new(&shell);
        cmd.current_dir(cwd)
            .stdin(slave_in)
            .stdout(slave_out)
            .stderr(slave_err);

        let proxy_env = load_launcher_proxy(effective_port).map(|p| p.env);
        let (env_remove, env_set) = build_clean_terminal_env(
            proxy_env.as_ref(),
            shim_dir.as_ref().map(|d| d.path()),
            transfer_exe.as_deref(),
            &shell,
        );
        for key in env_remove {
            cmd.env_remove(key);
        }
        for (k, v) in env_set {
            cmd.env(k, v);
        }

        if shell_is_bash(&shell) {
            if let Some(dir) = &shim_dir {
                let rc_path = dir.path().join("bashrc");
                let mut rc_content = build_bash_rcfile_content(
                    settings.terminal.load_bash_profile,
                    proxy_env.as_ref(),
                );
                if let Some(command) = startup_command {
                    rc_content.push_str(&format!("\n{command}\n"));
                }
                if fs::write(&rc_path, rc_content).is_ok() {
                    cmd.arg("--rcfile").arg(rc_path).arg("-i");
                } else {
                    if startup_command.is_some() {
                        return Err(AppError::internal(
                            "PTY_INIT_FAILED",
                            "Cannot write Bash startup file",
                        ));
                    }
                    cmd.arg("-l");
                }
            } else if startup_command.is_some() {
                return Err(AppError::internal(
                    "PTY_INIT_FAILED",
                    "Cannot prepare Bash startup file",
                ));
            } else {
                cmd.arg("-l");
            }
        } else if shell_is_fish(&shell) {
            cmd.arg("-l").arg("--init-command").arg(FISH_PROMPT_HOOK);
            if let Some(command) = startup_command {
                // Keep the user's command out of the process argument list.
                let dir = shim_dir.as_ref().ok_or_else(|| {
                    AppError::internal("PTY_INIT_FAILED", "Cannot prepare Fish startup file")
                })?;
                fs::write(dir.path().join("startup.fish"), command).map_err(|_| {
                    AppError::internal("PTY_INIT_FAILED", "Cannot write Fish startup file")
                })?;
                cmd.arg("--init-command")
                    .arg(r#"source "$CHEMSSH_TRANSFER_SHIM_DIR/startup.fish""#);
            }
        } else {
            cmd.arg("-l");
        }

        let slave_for_child = slave_raw;
        unsafe {
            cmd.pre_exec(move || {
                if libc::setsid() < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                let _ = libc::ioctl(slave_for_child, libc::TIOCSCTTY as _, 0);
                Ok(())
            });
        }

        let child = cmd
            .spawn()
            .map_err(|e| AppError::internal("PTY_SPAWN_FAILED", format!("spawn {shell}: {e}")))?;
        drop(slave_fd);

        let pid = Pid::from_raw(child.id() as i32);
        let created_at = chrono::Utc::now().to_rfc3339();
        let session = Arc::new(TerminalSession {
            id: session_id.clone(),
            client_id: client_id.to_string(),
            shell,
            created_at: created_at.clone(),
            pid,
            master_write: Mutex::new(master_write),
            child: Mutex::new(child),
            closed: AtomicBool::new(false),
            state: Mutex::new(SessionProtocolState::new(cwd.to_path_buf(), created_at)),
            security,
            shim_dir,
        });

        let session_weak = Arc::downgrade(&session);
        let thread_label = &session_id[..session_id.len().min(12)];
        std::thread::Builder::new()
            .name(format!("chemssh-pty-{thread_label}"))
            .spawn(move || {
                let mut reader = master_read;
                let read_fd = reader.as_raw_fd();
                let mut buf = [0u8; 8192];
                loop {
                    let mut pfd = libc::pollfd {
                        fd: read_fd,
                        events: libc::POLLIN,
                        revents: 0,
                    };
                    let prc = unsafe { libc::poll(&mut pfd, 1, -1) };
                    if prc < 0 {
                        let err = std::io::Error::last_os_error();
                        if err.kind() == std::io::ErrorKind::Interrupted {
                            continue;
                        }
                        break;
                    }
                    match reader.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            let Some(s) = session_weak.upgrade() else {
                                break;
                            };
                            let (events, send_ctrl_c) = s
                                .state
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .process_output_chunk(&buf[..n], &s.security);
                            if send_ctrl_c {
                                if let Err(err) = s.write_control(b"\x03") {
                                    let ev = if err.code == "TERMINAL_WRITE_TIMEOUT" {
                                        TerminalEvent::Error {
                                            code: err.code,
                                            message: "Terminal interrupt timed out; session remains active".to_string(),
                                        }
                                    } else {
                                        TerminalEvent::Error {
                                            code: err.code,
                                            message: err.message,
                                        }
                                    };
                                    deliver_terminal_event(&s.state, ev);
                                }
                            }
                            for ev in events {
                                deliver_terminal_event(&s.state, ev);
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => continue,
                        Err(_) => break,
                    }
                }
                if let Some(s) = session_weak.upgrade() {
                    let (tail_events, _) = s
                        .state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .flush_utf8_tail(&s.security);
                    let exit_code = loop {
                        let status = s.child.lock().unwrap_or_else(|e| e.into_inner()).try_wait();
                        match status {
                            Ok(Some(status)) => break status.code(),
                            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                            Err(_) => break None,
                        }
                    };
                    let shim_dir = s.shim_dir.as_ref().map(|d| d.path());
                    for ev in tail_events {
                        deliver_terminal_event(&s.state, ev);
                    }
                    {
                        let mut st = s.state.lock().unwrap_or_else(|e| e.into_inner());
                        st.expire_transfers(shim_dir, true);
                        st.exited = Some(exit_code);
                        st.exited_at = Some(Instant::now());
                        st.active_guard.take();
                    }
                    deliver_terminal_event(&s.state, TerminalEvent::Exit(exit_code));
                }
            })
            .map_err(|e| AppError::internal("PTY_THREAD_ERROR", e.to_string()))?;

        Ok(session)
    }
}

// =============================================================================
// Windows ConPTY backend (via portable-pty)
// =============================================================================

#[cfg(windows)]
mod platform {
    use super::*;
    use std::sync::Condvar;

    use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};

    struct ReaderDoneGuard(Arc<(Mutex<bool>, Condvar)>);

    impl Drop for ReaderDoneGuard {
        fn drop(&mut self) {
            let (lock, cvar) = &*self.0;
            let mut done = lock.lock().unwrap_or_else(|e| e.into_inner());
            *done = true;
            cvar.notify_all();
        }
    }

    struct WriteRequest {
        data: Vec<u8>,
        reply: std::sync::mpsc::SyncSender<std::io::Result<()>>,
    }

    struct WriteWorkerState {
        tx: Option<std::sync::mpsc::SyncSender<WriteRequest>>,
        in_flight: Arc<AtomicBool>,
    }

    pub struct TerminalSession {
        pub id: String,
        pub client_id: String,
        pub shell: String,
        pub created_at: String,
        pub pid: Option<u32>,
        master: Mutex<Option<Box<dyn MasterPty + Send>>>,
        writer: Mutex<WriteWorkerState>,
        child: Mutex<Box<dyn Child + Send + Sync>>,
        reader_done: Arc<(Mutex<bool>, Condvar)>,
        closed: AtomicBool,
        state: Mutex<SessionProtocolState>,
        security: WorkspaceSecurity,
        shim_dir: Option<tempfile::TempDir>,
    }

    impl std::fmt::Debug for TerminalSession {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("TerminalSession")
                .field("id", &self.id)
                .field("client_id", &self.client_id)
                .field("shell", &self.shell)
                .field("pid", &self.pid)
                .finish()
        }
    }

    impl TerminalSession {
        fn write_bytes_with_timeout(&self, data: &[u8]) -> AppResult<()> {
            let (reply_tx, reply_rx) = std::sync::mpsc::sync_channel(1);
            {
                let guard = self.writer.lock().unwrap_or_else(|e| e.into_inner());
                if guard.in_flight.load(Ordering::Acquire) {
                    return Err(AppError::new(
                        "TERMINAL_WRITE_TIMEOUT",
                        "Terminal input timed out; session remains active",
                        axum::http::StatusCode::REQUEST_TIMEOUT,
                    ));
                }
                let Some(tx) = guard.tx.as_ref() else {
                    return Err(AppError::bad_request(
                        "TERMINAL_CLOSED",
                        "Terminal session is closed",
                    ));
                };
                guard.in_flight.store(true, Ordering::Release);
                if tx
                    .try_send(WriteRequest {
                        data: data.to_vec(),
                        reply: reply_tx,
                    })
                    .is_err()
                {
                    guard.in_flight.store(false, Ordering::Release);
                    return Err(AppError::new(
                        "TERMINAL_WRITE_TIMEOUT",
                        "Terminal input timed out; session remains active",
                        axum::http::StatusCode::REQUEST_TIMEOUT,
                    ));
                }
            }
            match reply_rx.recv_timeout(PTY_WRITE_TIMEOUT) {
                Ok(res) => res.map_err(AppError::from),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err(AppError::new(
                    "TERMINAL_WRITE_TIMEOUT",
                    "Terminal input timed out; session remains active",
                    axum::http::StatusCode::REQUEST_TIMEOUT,
                )),
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    Err(AppError::bad_request(
                        "TERMINAL_CLOSED",
                        "Terminal session is closed",
                    ))
                }
            }
        }

        pub fn write_input(&self, data: &[u8]) -> AppResult<()> {
            if let Ok(text) = std::str::from_utf8(data) {
                self.state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .note_user_input(text);
            }
            self.write_bytes_with_timeout(data)?;
            self.state.lock().unwrap_or_else(|e| e.into_inner()).touch();
            Ok(())
        }

        pub fn write_control(&self, data: &[u8]) -> AppResult<()> {
            self.write_bytes_with_timeout(data)
        }

        pub fn resize(&self, rows: u16, cols: u16) -> AppResult<()> {
            let rows = rows.clamp(2, 200);
            let cols = cols.clamp(20, 500);
            let guard = self.master.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(master) = guard.as_ref() {
                if let Err(err) = master.resize(PtySize {
                    rows,
                    cols,
                    pixel_width: 0,
                    pixel_height: 0,
                }) {
                    tracing::debug!("ConPTY resize failed: {err}");
                }
            }
            self.state.lock().unwrap_or_else(|e| e.into_inner()).touch();
            Ok(())
        }

        pub fn queue_cwd(&self, _path: &Path, _request_id: u64) -> AppResult<()> {
            Err(AppError::bad_request(
                "TERMINAL_SYNC_UNSUPPORTED",
                "Terminal cwd sync is not supported on Windows shells",
            ))
        }

        pub fn cancel_cwd(&self, _request_id: u64) -> bool {
            false
        }

        pub fn format_transfer_result(
            &self,
            transfer_id: &str,
            success: bool,
            message: Option<&str>,
        ) -> AppResult<String> {
            let shim_dir = self.shim_dir.as_ref().map(|d| d.path());
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.expire_transfers(shim_dir, false);
            let Some(transfer) = st.active_transfers.remove(transfer_id) else {
                return Err(AppError::not_found(
                    "TERMINAL_TRANSFER_NOT_FOUND",
                    "Terminal transfer request not found or expired",
                ));
            };
            st.touch();
            drop(st);

            if let Some(raw_ack) = transfer.ack_path.as_deref() {
                write_transfer_ack(shim_dir, raw_ack, success, message)?;
            }
            let status = if success { "complete" } else { "failed" };
            let suffix = match message.filter(|m| !m.is_empty()) {
                Some(m) => format!(": {m}"),
                None => String::new(),
            };
            Ok(format!(
                "\r\nchemssh transfer {status} ({transfer_id}){suffix}\r\n"
            ))
        }

        pub fn try_attach(&self, tx: mpsc::Sender<TerminalEvent>) -> Result<(), TerminalAttachError> {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if self.closed.load(Ordering::Acquire) {
                return Err(TerminalAttachError::Unavailable);
            }
            st.try_attach(tx)
        }

        pub fn detach(&self) {
            self.state.lock().unwrap_or_else(|e| e.into_inner()).detach();
        }

        pub fn hold_until_exit(&self, guard: ActiveRequestGuard) {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.exited.is_none() && !st.closing_after_detach {
                st.active_guard = Some(guard);
            }
        }

        pub(super) fn claim_for_reap(&self, now: Instant) -> bool {
            self.state.lock().unwrap_or_else(|e| e.into_inner()).claim_for_reap(now)
        }

        pub fn is_alive(&self) -> bool {
            if self.closed.load(Ordering::Acquire) {
                return false;
            }
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.exited.is_some() {
                return false;
            }
            drop(st);
            self.child
                .lock()
                .ok()
                .and_then(|mut c| c.try_wait().ok())
                .map(|s| s.is_none())
                .unwrap_or(false)
        }

        pub fn to_response(&self) -> Value {
            let alive = self.is_alive();
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            json!({
                "session_id": self.id,
                "cwd": st.cwd.to_string_lossy(),
                "shell": self.shell,
                "created_at": self.created_at,
                "last_active_at": st.last_active_at,
                "alive": alive,
                "clients": st.clients,
            })
        }

        pub fn clients(&self) -> usize {
            self.state.lock().unwrap_or_else(|e| e.into_inner()).clients
        }

        pub fn close(&self) {
            if self.closed.swap(true, Ordering::AcqRel) {
                return;
            }
            let shim_dir = self.shim_dir.as_ref().map(|d| d.path());
            {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                st.seal();
                st.expire_transfers(shim_dir, true);
            }
            {
                let mut writer = self.writer.lock().unwrap_or_else(|e| e.into_inner());
                let _ = writer.tx.take();
            }
            let mut exited = false;
            for _ in 0..5 {
                let status = self
                    .child
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .try_wait();
                match status {
                    Ok(Some(_)) => {
                        exited = true;
                        break;
                    }
                    Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                    Err(err) => {
                        tracing::warn!("ConPTY try_wait failed for session {}: {err}", self.id);
                        break;
                    }
                }
            }
            if !exited {
                if let Err(err) = self.child.lock().unwrap_or_else(|e| e.into_inner()).kill() {
                    tracing::warn!("ConPTY child kill failed for session {}: {err}", self.id);
                }
            }
            {
                let mut master = self.master.lock().unwrap_or_else(|e| e.into_inner());
                let _ = master.take();
            }
            if !exited {
                let deadline = Instant::now() + Duration::from_secs(2);
                loop {
                    let status = self
                        .child
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .try_wait();
                    match status {
                        Ok(Some(_)) => break,
                        Ok(None) if Instant::now() < deadline => {
                            std::thread::sleep(Duration::from_millis(20));
                        }
                        _ => break,
                    }
                }
            }
            let (lock, cvar) = &*self.reader_done;
            let mut done = lock.lock().unwrap_or_else(|e| e.into_inner());
            let reader_deadline = Instant::now() + Duration::from_millis(500);
            while !*done {
                let Some(rem) = reader_deadline.checked_duration_since(Instant::now()) else {
                    break;
                };
                let (guard, timeout) = cvar
                    .wait_timeout(done, rem)
                    .unwrap_or_else(|e| e.into_inner());
                done = guard;
                if timeout.timed_out() && !*done {
                    break;
                }
            }
        }
    }

    impl Drop for TerminalSession {
        fn drop(&mut self) {
            if !self.closed.swap(true, Ordering::AcqRel) {
                let _ = self
                    .writer
                    .get_mut()
                    .unwrap_or_else(|e| e.into_inner())
                    .tx
                    .take();
                let child = self.child.get_mut().unwrap_or_else(|e| e.into_inner());
                if !matches!(child.try_wait(), Ok(Some(_))) {
                    let _ = child.kill();
                }
                let _ = self
                    .master
                    .get_mut()
                    .unwrap_or_else(|e| e.into_inner())
                    .take();
            }
            if let Some(dir) = self.shim_dir.take() {
                let _ = dir.close();
            }
        }
    }

    pub fn spawn_platform_session(
        session_id: String,
        settings: &Settings,
        effective_port: u16,
        client_id: &str,
        cwd: &Path,
        shell_override: Option<&str>,
        startup_command: Option<&str>,
        apply_to_tmux: bool,
        rows: u16,
        cols: u16,
        vim_compatibility: bool,
        security: WorkspaceSecurity,
    ) -> AppResult<Arc<TerminalSession>> {
        let _ = apply_to_tmux; // tmux integration is Unix-only.
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows: rows.clamp(2, 200),
                cols: cols.clamp(20, 500),
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| AppError::internal("PTY_ERROR", format!("ConPTY openpty failed: {e}")))?;

        let shell = default_shell(shell_override.or(settings.terminal.shell.as_deref()));
        let shim_bundle = create_transfer_shim_dir(vim_compatibility);
        let (shim_dir, transfer_exe) = match shim_bundle {
            Some((d, e)) => (Some(d), e),
            None => (None, None),
        };

        let mut cmd = CommandBuilder::new(&shell);
        cmd.cwd(cwd);
        let base_name = shell_basename_lower(&shell);
        if base_name.contains("powershell") || base_name.starts_with("pwsh") {
            cmd.args([
                "-NoLogo",
                "-NoExit",
                "-NoProfile",
                "-ExecutionPolicy",
                "Bypass",
                "-Command",
                &format!(
                    "{}\n{}",
                    build_powershell_startup_command(),
                    startup_command.unwrap_or_default()
                ),
            ]);
        }

        let proxy_env = load_launcher_proxy(effective_port).map(|p| p.env);
        let (env_remove, env_set) = build_clean_terminal_env(
            proxy_env.as_ref(),
            shim_dir.as_ref().map(|d| d.path()),
            transfer_exe.as_deref(),
            &shell,
        );
        for key in env_remove {
            cmd.env_remove(key);
        }
        for (k, v) in env_set {
            cmd.env(k, v);
        }

        let child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| AppError::internal("PTY_SPAWN_FAILED", format!("spawn {shell}: {e}")))?;
        drop(pair.slave);

        let reader = pair
            .master
            .try_clone_reader()
            .map_err(|e| AppError::internal("PTY_ERROR", format!("ConPTY reader failed: {e}")))?;
        let mut writer = pair
            .master
            .take_writer()
            .map_err(|e| AppError::internal("PTY_ERROR", format!("ConPTY writer failed: {e}")))?;

        let (write_tx, write_rx) = std::sync::mpsc::sync_channel::<WriteRequest>(1);
        let in_flight = Arc::new(AtomicBool::new(false));
        let worker_busy = Arc::clone(&in_flight);
        let thread_label = &session_id[..session_id.len().min(12)];
        std::thread::Builder::new()
            .name(format!("chemssh-pty-w-{thread_label}"))
            .spawn(move || {
                while let Ok(req) = write_rx.recv() {
                    let res = writer.write_all(&req.data).and_then(|_| writer.flush());
                    // The waiting request may have timed out, but later input can
                    // proceed as soon as the actual write finishes.
                    worker_busy.store(false, Ordering::Release);
                    let _ = req.reply.send(res);
                }
            })
            .map_err(|e| AppError::internal("PTY_THREAD_ERROR", e.to_string()))?;

        let pid = child.process_id();
        let created_at = chrono::Utc::now().to_rfc3339();
        let reader_done = Arc::new((Mutex::new(false), Condvar::new()));
        let session = Arc::new(TerminalSession {
            id: session_id.clone(),
            client_id: client_id.to_string(),
            shell,
            created_at: created_at.clone(),
            pid,
            master: Mutex::new(Some(pair.master)),
            writer: Mutex::new(WriteWorkerState {
                tx: Some(write_tx),
                in_flight,
            }),
            child: Mutex::new(child),
            reader_done: reader_done.clone(),
            closed: AtomicBool::new(false),
            state: Mutex::new(SessionProtocolState::new(cwd.to_path_buf(), created_at)),
            security,
            shim_dir,
        });

        let session_weak = Arc::downgrade(&session);
        std::thread::Builder::new()
            .name(format!("chemssh-pty-{thread_label}"))
            .spawn(move || {
                let _done_guard = ReaderDoneGuard(reader_done);
                let mut reader = reader;
                let mut buf = [0u8; 8192];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            let Some(s) = session_weak.upgrade() else {
                                break;
                            };
                            let (events, send_ctrl_c) = s
                                .state
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .process_output_chunk(&buf[..n], &s.security);
                            if send_ctrl_c {
                                if let Err(err) = s.write_control(b"\x03") {
                                    let ev = TerminalEvent::Error {
                                        code: err.code,
                                        message: err.message,
                                    };
                                    deliver_terminal_event(&s.state, ev);
                                }
                            }
                            for ev in events {
                                deliver_terminal_event(&s.state, ev);
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    }
                }
                if let Some(s) = session_weak.upgrade() {
                    let (tail_events, _) = s
                        .state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .flush_utf8_tail(&s.security);
                    let mut exit_code = None;
                    let deadline = Instant::now() + Duration::from_millis(500);
                    loop {
                        let status = s.child.lock().unwrap_or_else(|e| e.into_inner()).try_wait();
                        match status {
                            Ok(Some(st)) => {
                                exit_code = Some(st.exit_code() as i32);
                                break;
                            }
                            Ok(None) if Instant::now() < deadline => {
                                std::thread::sleep(Duration::from_millis(20));
                            }
                            _ => break,
                        }
                    }
                    let shim_dir = s.shim_dir.as_ref().map(|d| d.path());
                    for ev in tail_events {
                        deliver_terminal_event(&s.state, ev);
                    }
                    {
                        let mut st = s.state.lock().unwrap_or_else(|e| e.into_inner());
                        st.expire_transfers(shim_dir, true);
                        st.exited = Some(exit_code);
                        st.exited_at = Some(Instant::now());
                        st.active_guard.take();
                    }
                    deliver_terminal_event(&s.state, TerminalEvent::Exit(exit_code));
                }
            })
            .map_err(|e| AppError::internal("PTY_THREAD_ERROR", e.to_string()))?;

        Ok(session)
    }
}

pub use platform::TerminalSession;

#[derive(Debug)]
pub struct TerminalManager {
    sessions: Mutex<HashMap<String, Arc<TerminalSession>>>,
    pending_sessions: Mutex<HashMap<String, usize>>,
    max_sessions: usize,
    effective_port: u16,
    reaper_started: AtomicBool,
}

struct PendingTerminalSession<'a> {
    pending: &'a Mutex<HashMap<String, usize>>,
    client_id: &'a str,
}

impl Drop for PendingTerminalSession<'_> {
    fn drop(&mut self) {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(count) = pending.get_mut(self.client_id) {
            *count -= 1;
            if *count == 0 {
                pending.remove(self.client_id);
            }
        }
    }
}

impl TerminalManager {
    pub fn new(max_sessions: usize, effective_port: u16) -> Self {
        Self {
            sessions: Mutex::new(HashMap::new()),
            pending_sessions: Mutex::new(HashMap::new()),
            max_sessions: max_sessions.max(1),
            effective_port,
            reaper_started: AtomicBool::new(false),
        }
    }

    pub fn ensure_reaper(self: &Arc<Self>) {
        if self.reaper_started.swap(true, Ordering::AcqRel) {
            return;
        }
        let manager = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(TERMINAL_REAP_INTERVAL).await;
                let Some(manager) = manager.upgrade() else {
                    break;
                };
                // PTY teardown may block; do not hold the runtime or the
                // manager map lock while waiting for the child process.
                let _ = tokio::task::spawn_blocking(move || {
                    manager.reap_unattached(Instant::now());
                })
                .await;
            }
        });
    }

    fn reserve_session<'a>(&'a self, client_id: &'a str) -> AppResult<PendingTerminalSession<'a>> {
        // Always acquire the live-session lock before the reservation lock.
        let sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        let mut pending = self.pending_sessions.lock().unwrap_or_else(|e| e.into_inner());
        let owned = sessions.values().filter(|s| s.client_id == client_id).count();
        let reserved = pending.get(client_id).copied().unwrap_or_default();
        if owned + reserved >= self.max_sessions {
            return Err(AppError::new(
                "TERMINAL_LIMIT_REACHED",
                format!("Maximum terminal sessions ({}) reached for this client", self.max_sessions),
                axum::http::StatusCode::TOO_MANY_REQUESTS,
            ));
        }
        pending.insert(client_id.to_owned(), reserved + 1);
        Ok(PendingTerminalSession { pending: &self.pending_sessions, client_id })
    }

    fn reap_unattached(&self, now: Instant) {
        let expired: Vec<Arc<TerminalSession>> = {
            let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            let expired_ids: Vec<String> = guard
                .iter()
                .filter(|(_, s)| s.claim_for_reap(now))
                .map(|(id, _)| id.clone())
                .collect();
            expired_ids
                .into_iter()
                .filter_map(|id| guard.remove(&id))
                .collect()
        };
        for s in expired {
            s.close();
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_session(
        &self,
        settings: &Settings,
        client_id: &str,
        cwd: &Path,
        shell_override: Option<&str>,
        startup_command: Option<&str>,
        apply_to_tmux: bool,
        rows: u16,
        cols: u16,
        vim_compatibility: bool,
        security: WorkspaceSecurity,
    ) -> AppResult<Arc<TerminalSession>> {
        if !settings.terminal.enabled {
            return Err(AppError::forbidden(
                "TERMINAL_DISABLED",
                "Terminal is disabled in server configuration",
            ));
        }
        if !cwd.is_dir() {
            return Err(AppError::bad_request(
                "NOT_A_DIRECTORY",
                format!("Terminal cwd is not a directory: {}", cwd.display()),
            ));
        }
        let startup_command = normalize_startup_command(startup_command)?;
        self.reap_unattached(Instant::now());
        let reservation = self.reserve_session(client_id)?;

        let session_id = format!("term_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
        let session = platform::spawn_platform_session(
            session_id.clone(),
            settings,
            self.effective_port,
            client_id,
            cwd,
            shell_override,
            startup_command.as_deref(),
            apply_to_tmux,
            rows,
            cols,
            vim_compatibility,
            security,
        )?;

        // Other interactive shells consume queued input after their login scripts.
        #[cfg(unix)]
        let native_init = shell_is_bash(&session.shell) || shell_is_fish(&session.shell);
        #[cfg(windows)]
        let native_init = {
            let name = shell_basename_lower(&session.shell);
            name.contains("powershell") || name.starts_with("pwsh")
        };
        if !native_init && let Some(command) = startup_command {
            let input = format!("{}\r", command.trim_end_matches('\n').replace('\n', "\r"));
            if let Err(err) = session.write_input(input.as_bytes()) {
                session.close();
                return Err(err);
            }
        }

        {
            let mut sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            sessions.insert(session_id, session.clone());
            drop(reservation);
        }
        Ok(session)
    }

    pub fn get_owned(&self, id: &str, client_id: &str) -> AppResult<Arc<TerminalSession>> {
        let guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        match guard.get(id) {
            Some(s) if s.client_id == client_id => Ok(s.clone()),
            _ => Err(AppError::not_found(
                "TERMINAL_SESSION_NOT_FOUND",
                "Terminal session not found",
            )),
        }
    }

    pub fn list_for_client(&self, client_id: &str) -> Vec<Value> {
        let guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        let mut sessions: Vec<Arc<TerminalSession>> = guard
            .values()
            .filter(|s| s.client_id == client_id)
            .cloned()
            .collect();
        drop(guard);
        sessions.sort_by(|a, b| a.created_at.cmp(&b.created_at));
        sessions.into_iter().map(|s| s.to_response()).collect()
    }

    pub fn session_count(&self) -> usize {
        self.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }

    pub fn remove_owned(&self, id: &str, client_id: &str) -> AppResult<()> {
        let session = {
            let mut sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            match sessions.get(id) {
                Some(s) if s.client_id == client_id => sessions.remove(id),
                _ => {
                    return Err(AppError::not_found(
                        "TERMINAL_SESSION_NOT_FOUND",
                        "Terminal session not found",
                    ));
                }
            }
        };
        if let Some(s) = session {
            s.close();
        }
        Ok(())
    }

    pub fn remove(&self, id: &str) {
        let session = self
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
        if let Some(session) = session {
            session.close();
        }
    }

    pub fn close_all(&self) {
        let all: Vec<Arc<TerminalSession>> = self
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain()
            .map(|(_, v)| v)
            .collect();
        for s in all {
            s.close();
        }
    }
}

#[cfg(any(unix, test))]
fn shell_single_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

#[cfg(any(unix, test))]
fn build_bash_rcfile_content(
    load_bash_profile: bool,
    proxy_env: Option<&HashMap<String, String>>,
) -> String {
    let profile_loader = if load_bash_profile {
        r#"
if [[ -z "${CHEMSSH_BASH_LOGIN_INIT_DONE:-}" ]]; then
    CHEMSSH_BASH_LOGIN_INIT_DONE=1
    if [[ -r /etc/profile ]]; then
        source /etc/profile
    fi
    _chemssh_profile_loaded=0
    if [[ -n "${HOME:-}" ]]; then
        for _chemssh_profile in "${HOME}/.bash_profile" "${HOME}/.bash_login" "${HOME}/.profile"; do
            if [[ -r "${_chemssh_profile}" ]]; then
                _chemssh_profile_loaded=1
                source "${_chemssh_profile}"
                break
            fi
        done
        unset _chemssh_profile
        if [[ "${_chemssh_profile_loaded}" -eq 0 && -r "${HOME}/.bashrc" ]]; then
            source "${HOME}/.bashrc"
        fi
    fi
    unset _chemssh_profile_loaded
fi
"#
    } else {
        r#"
[ -f "$HOME/.bashrc" ] && . "$HOME/.bashrc"
"#
    };

    let mut content = String::from(profile_loader);
    content.push_str(
        r#"__chemssh_apply_pending_cwd() {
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

_chemssh_marker='printf "\033]633;P;Cwd=%s\007" "$PWD"'
_chemssh_sync='__chemssh_apply_pending_cwd'
if [[ "$(declare -p PROMPT_COMMAND 2>/dev/null)" == 'declare -a '* && ${BASH_VERSINFO[0]} -ge 5 ]]; then
    PROMPT_COMMAND+=("${_chemssh_marker}" "${_chemssh_sync}")
else
    PROMPT_COMMAND="${PROMPT_COMMAND:+${PROMPT_COMMAND}"$'\n'"}${_chemssh_marker}; ${_chemssh_sync}"
fi
unset _chemssh_marker _chemssh_sync

if [[ -n "${CHEMSSH_TRANSFER_SHIM_DIR:-}" && -d "${CHEMSSH_TRANSFER_SHIM_DIR}" ]]; then
    case "${PATH}:" in
        "${CHEMSSH_TRANSFER_SHIM_DIR}:"*) ;;
        *) PATH="${CHEMSSH_TRANSFER_SHIM_DIR}:${PATH}" ;;
    esac
    export PATH
    hash -r 2>/dev/null || true
fi
"#,
    );

    let fish_init_quoted = shell_single_quote(FISH_PROMPT_HOOK);
    content.push_str(&format!(
        r#"
if ! builtin alias fish &>/dev/null && ! builtin declare -F fish &>/dev/null; then
    function fish {{
        if [[ $# == 0 && -t 0 && -t 1 ]]; then
            command fish --init-command {fish_init_quoted}
        else
            command fish "$@"
        fi
    }}
fi
"#
    ));

    if let Some(env) = proxy_env {
        for key in PROXY_ENV_KEYS {
            if let Some(val) = env.get(*key)
                && !val.contains('\0')
            {
                content.push_str(&format!("export {key}={}\n", shell_single_quote(val)));
            }
        }
    }
    content
}

/// Helper for `--terminal-transfer-shim <upload|download> <shim_dir> [args...]`
pub fn run_transfer_shim(args: &[String]) -> i32 {
    if args.len() < 2 {
        eprintln!("Usage: chemssh --terminal-transfer-shim <upload|download> <shim_dir> [args...]");
        return 2;
    }
    let direction = &args[0];
    if direction != "upload" && direction != "download" {
        eprintln!("Invalid transfer direction: {direction}");
        return 2;
    }
    let shim_dir = PathBuf::from(&args[1]);
    let command = if direction == "upload" { "rz" } else { "sz" };
    let ack_dir = shim_dir.join("acks");
    if let Err(err) = fs::create_dir_all(&ack_dir) {
        eprintln!("Failed to create transfer ack dir: {err}");
        return 1;
    }
    let ack_path = ack_dir.join(format!(
        "{}-{}.json",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    let mut argv = Vec::with_capacity(1 + args.len().saturating_sub(2));
    argv.push(command.to_string());
    argv.extend(args[2..].iter().cloned());

    let cwd = std::env::current_dir()
        .ok()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| ".".to_string());
    let payload = json!({
        "direction": direction,
        "argv": argv,
        "cwd": cwd,
        "ack_path": ack_path.to_string_lossy(),
    });
    let encoded = match serde_json::to_vec(&payload) {
        Ok(raw) => URL_SAFE_NO_PAD.encode(raw),
        Err(err) => {
            eprintln!("Failed to serialize transfer request: {err}");
            return 1;
        }
    };
    let mut stdout = std::io::stdout();
    if write!(stdout, "\x1b]777;chemssh-transfer;{encoded}\x07").is_err() || stdout.flush().is_err()
    {
        return 1;
    }

    let deadline = Instant::now() + Duration::from_secs(TRANSFER_TIMEOUT_SECONDS);
    while Instant::now() < deadline {
        if !ack_dir.is_dir() {
            return 1;
        }
        if ack_path.exists() {
            let raw = fs::read_to_string(&ack_path).ok();
            let _ = fs::remove_file(&ack_path);
            let Some(raw) = raw else {
                return 1;
            };
            if let Ok(val) = serde_json::from_str::<Value>(&raw) {
                let success = val
                    .get("success")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                if success {
                    return 0;
                }
                if let Some(msg) = val
                    .get("message")
                    .and_then(|v| v.as_str())
                    .filter(|m| !m.is_empty())
                {
                    let _ = writeln!(std::io::stderr(), "{msg}");
                    let _ = std::io::stderr().flush();
                }
                return 1;
            }
            return 1;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = writeln!(std::io::stderr(), "ChemSSH transfer timed out");
    let _ = std::io::stderr().flush();
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_terminal_reservations_enforce_per_client_limit() {
        let manager = TerminalManager::new(1, 12345);
        let reservation = manager.reserve_session("first").unwrap();
        assert_eq!(
            manager.reserve_session("first").err().unwrap().code,
            "TERMINAL_LIMIT_REACHED"
        );
        assert!(manager.reserve_session("second").is_ok());
        drop(reservation);
        assert!(manager.reserve_session("first").is_ok());
    }

    #[test]
    fn sweep_only_claims_the_current_expired_unattached_lease() {
        let mut st = SessionProtocolState::new(PathBuf::from("."), String::new());
        let initial_deadline = st.unattached_until.unwrap();
        assert!(st.try_attach(mpsc::channel(1).0).is_ok());
        assert!(!st.claim_for_reap(initial_deadline));

        st.detach();
        let reconnect_deadline = st.unattached_until.unwrap();
        assert!(reconnect_deadline > initial_deadline);
        assert!(!st.claim_for_reap(initial_deadline));
        assert!(st.try_attach(mpsc::channel(1).0).is_ok());
        assert!(!st.claim_for_reap(reconnect_deadline));

        st.detach();
        let new_deadline = st.unattached_until.unwrap();
        assert!(st.claim_for_reap(new_deadline));
        assert_eq!(
            st.try_attach(mpsc::channel(1).0),
            Err(TerminalAttachError::Unavailable)
        );

        let mut never_attached = SessionProtocolState::new(PathBuf::from("."), String::new());
        never_attached.unattached_until = Some(Instant::now());
        assert_eq!(
            never_attached.try_attach(mpsc::channel(1).0),
            Err(TerminalAttachError::Unavailable)
        );
    }

    #[test]
    fn terminal_queue_backpressures_without_holding_state_or_dropping_output() {
        let state = Arc::new(Mutex::new(SessionProtocolState::new(PathBuf::from("."), String::new())));
        let (tx, mut rx) = mpsc::channel(1);
        assert!(state.lock().unwrap().try_attach(tx).is_ok());
        let (filled, wait_filled) = std::sync::mpsc::channel();
        let producer = {
            let state = state.clone();
            std::thread::spawn(move || {
                deliver_terminal_event(&state, TerminalEvent::Output(vec![1]));
                filled.send(()).unwrap();
                deliver_terminal_event(&state, TerminalEvent::Output(vec![2]));
            })
        };
        wait_filled.recv().unwrap();
        assert_eq!(state.lock().unwrap().clients, 1);
        assert!(matches!(rx.blocking_recv().unwrap(), TerminalEvent::Output(bytes) if bytes == [1]));
        assert!(matches!(rx.blocking_recv().unwrap(), TerminalEvent::Output(bytes) if bytes == [2]));
        producer.join().unwrap();
        let mut st = state.lock().unwrap();
        st.detach();
        assert!(st.try_attach(mpsc::channel(1).0).is_ok());
        st.seal();
        assert_eq!(st.try_attach(mpsc::channel(1).0), Err(TerminalAttachError::Unavailable));
    }

    #[test]
    fn terminal_detach_during_backpressure_replays_unsent_output() {
        let state = Arc::new(Mutex::new(SessionProtocolState::new(PathBuf::from("."), String::new())));
        let (tx, rx) = mpsc::channel(1);
        assert!(state.lock().unwrap().try_attach(tx).is_ok());
        deliver_terminal_event(&state, TerminalEvent::Output(vec![1]));
        let producer = {
            let state = state.clone();
            std::thread::spawn(move || deliver_terminal_event(&state, TerminalEvent::Output(vec![2])))
        };
        drop(rx);
        state.lock().unwrap().detach();
        producer.join().unwrap();
        let (tx, mut rx) = mpsc::channel(1);
        assert!(state.lock().unwrap().try_attach(tx).is_ok());
        assert!(matches!(rx.blocking_recv().unwrap(), TerminalEvent::Output(bytes) if bytes == [2]));
    }

    #[test]
    fn exited_terminal_replays_startup_output_and_exit_once() {
        let mut state = SessionProtocolState::new(PathBuf::from("."), String::new());
        assert!(state.prepare_event(TerminalEvent::Output(b"startup error".to_vec())).is_none());
        state.exited = Some(Some(1));
        assert!(state.prepare_event(TerminalEvent::Exit(Some(1))).is_none());
        assert!(!state.unattached_expired(Instant::now()));
        let (tx, mut rx) = mpsc::channel(TERMINAL_EVENT_CAPACITY);
        assert!(state.try_attach(tx).is_ok());
        assert!(matches!(rx.try_recv().unwrap(), TerminalEvent::Output(bytes) if bytes == b"startup error"));
        assert!(matches!(rx.try_recv().unwrap(), TerminalEvent::Exit(Some(1))));
        assert!(matches!(rx.try_recv(), Err(mpsc::error::TryRecvError::Disconnected)));
    }

    #[test]
    fn bash_rcfile_loads_login_profile_before_prompt_and_proxy() {
        let mut env = HashMap::new();
        env.insert(
            "http_proxy".to_string(),
            "http://127.0.0.1:1080".to_string(),
        );
        env.insert(
            "HTTP_PROXY".to_string(),
            "http://127.0.0.1:1080".to_string(),
        );
        env.insert(
            "no_proxy".to_string(),
            "localhost,127.0.0.1,it's".to_string(),
        );
        env.insert("UNRELATED_VAR".to_string(), "should-not-appear".to_string());
        env.insert("all_proxy".to_string(), "bad\0val".to_string());

        let rc = build_bash_rcfile_content(true, Some(&env));
        let etc_profile_idx = rc
            .find("source /etc/profile")
            .expect("sources /etc/profile");
        let login_loop_idx = rc
            .find("\"${HOME}/.bash_profile\" \"${HOME}/.bash_login\" \"${HOME}/.profile\"")
            .expect("checks login profiles in order");
        let bashrc_fallback_idx = rc
            .find("if [[ \"${_chemssh_profile_loaded}\" -eq 0 && -r \"${HOME}/.bashrc\" ]]; then")
            .expect("falls back to bashrc when no login profile exists");
        let prompt_idx = rc
            .find("PROMPT_COMMAND+=(\"${_chemssh_marker}\" \"${_chemssh_sync}\")")
            .expect("installs bash 5 array-safe prompt command");
        let path_idx = rc
            .find("CHEMSSH_TRANSFER_SHIM_DIR")
            .expect("re-asserts transfer shim PATH");
        let export_idx = rc
            .find("export http_proxy='http://127.0.0.1:1080'\n")
            .expect("exports http_proxy");
        assert!(rc.contains("CHEMSSH_BASH_LOGIN_INIT_DONE"));
        assert!(rc.contains("633;P;Cwd="));
        assert!(rc.contains("__chemssh_apply_pending_cwd"));
        assert!(rc.contains("function fish"));
        assert!(etc_profile_idx < login_loop_idx);
        assert!(login_loop_idx < bashrc_fallback_idx);
        assert!(bashrc_fallback_idx < prompt_idx);
        assert!(prompt_idx < path_idx);
        assert!(path_idx < export_idx);
        assert!(rc.contains("export HTTP_PROXY='http://127.0.0.1:1080'\n"));
        assert!(rc.contains("export no_proxy='localhost,127.0.0.1,it'\\''s'\n"));
        assert!(!rc.contains("UNRELATED_VAR"));
        assert!(!rc.contains("all_proxy"));
    }

    #[test]
    fn bash_rcfile_without_login_profile_reexports_proxy_after_bashrc() {
        let mut env = HashMap::new();
        env.insert(
            "http_proxy".to_string(),
            "http://127.0.0.1:1080".to_string(),
        );

        let rc = build_bash_rcfile_content(false, Some(&env));
        assert!(!rc.contains("/etc/profile"));
        assert!(!rc.contains(".bash_profile"));
        let bashrc_idx = rc.find(". \"$HOME/.bashrc\"").expect("sources bashrc");
        let export_idx = rc
            .find("export http_proxy='http://127.0.0.1:1080'\n")
            .expect("exports http_proxy");
        assert!(export_idx > bashrc_idx);
    }

    #[test]
    fn bash_rcfile_without_proxy_emits_no_proxy_exports() {
        let rc = build_bash_rcfile_content(true, None);
        assert!(rc.contains("source /etc/profile"));
        assert!(rc.contains("${HOME}/.bash_profile"));
        assert!(!rc.contains("export http_proxy"));
        assert!(!rc.contains("export HTTP_PROXY"));
    }

    #[test]
    fn utf8_stream_decoder_handles_split_multibyte_chars() {
        let mut dec = Utf8StreamDecoder::default();
        let text = "hello 中文 🎉";
        let bytes = text.as_bytes();
        let mid = 8; // inside '中'
        let a = dec.decode(&bytes[..mid]);
        let b = dec.decode(&bytes[mid..]);
        let c = dec.finish();
        assert_eq!(format!("{a}{b}{c}"), text);
    }

    #[test]
    fn control_marker_parser_splits_across_chunks_and_emits_events() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let sub = root.join("sub");
        fs::create_dir_all(&sub).unwrap();
        let security = WorkspaceSecurity::new(&root, false);
        let mut st = SessionProtocolState::new(root.clone(), chrono::Utc::now().to_rfc3339());

        let marker = format!("\x1b]633;P;Cwd={}\x07", sub.display());
        let split = 7;
        let (ev1, _) =
            st.process_output_chunk(format!("hi{}", &marker[..split]).as_bytes(), &security);
        assert!(matches!(ev1.as_slice(), [TerminalEvent::Output(b)] if b == b"hi"));

        let (ev2, _) =
            st.process_output_chunk(format!("{}bye", &marker[split..]).as_bytes(), &security);
        assert!(
            ev2.iter()
                .any(|e| matches!(e, TerminalEvent::Cwd(p) if p == &sub.to_string_lossy()))
        );
        assert!(
            ev2.iter()
                .any(|e| matches!(e, TerminalEvent::Output(b) if b == b"bye"))
        );
    }

    #[test]
    fn format_cd_command_handles_posix_powershell_and_cmd() {
        assert_eq!(
            format_cd_command_for_shell("/bin/bash", Path::new("/tmp/a'b")),
            Some("cd '/tmp/a'\\''b'\n".to_string())
        );
        assert_eq!(
            format_cd_command_for_shell(
                r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
                Path::new("D:\\work\\it's dir"),
            ),
            Some("Set-Location -LiteralPath 'D:\\work\\it''s dir'\r\n".to_string())
        );
        assert_eq!(
            format_cd_command_for_shell("pwsh.exe", Path::new("C:\\Users\\demo")),
            Some("Set-Location -LiteralPath 'C:\\Users\\demo'\r\n".to_string())
        );
        assert_eq!(
            format_cd_command_for_shell("cmd.exe", Path::new("C:\\Users\\demo")),
            Some("cd /d \"C:\\Users\\demo\"\r\n".to_string())
        );
        assert_eq!(
            format_cd_command_for_shell("cmd.exe", Path::new("C:\\bad\"dir")),
            None
        );
        assert_eq!(
            format_cd_command_for_shell("cmd.exe", Path::new("C:\\bad\\%VAR%\\dir")),
            None
        );
        assert_eq!(
            format_cd_command_for_shell("cmd.exe", Path::new("C:\\bad\\!VAR!\\dir")),
            None
        );
        assert_eq!(
            format_cd_command_for_shell("cmd.exe", Path::new("C:\\work\\a & b")),
            Some("cd /d \"C:\\work\\a & b\"\r\n".to_string())
        );
        assert_eq!(
            format_cd_command_for_shell("powershell.exe", Path::new("C:\\bad\ndir")),
            None
        );
    }

    #[test]
    fn windows_shell_candidate_rejects_posix_paths() {
        assert!(!is_valid_windows_shell_candidate(""));
        assert!(!is_valid_windows_shell_candidate("/bin/bash"));
        assert!(!is_valid_windows_shell_candidate("/usr/bin/fish"));
    }

    #[test]
    fn startup_command_normalization() {
        assert_eq!(normalize_startup_command(None).unwrap(), None);
        assert_eq!(normalize_startup_command(Some(" \r\n")).unwrap(), None);
        assert_eq!(
            normalize_startup_command(Some("a\r\nb\rc"))
                .unwrap()
                .as_deref(),
            Some("a\nb\nc")
        );
        assert!(normalize_startup_command(Some("a\0b")).is_err());
        assert!(normalize_startup_command(Some(&"a".repeat(16385))).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn terminal_transport_detach_preserves_live_pty_and_idle_guard() {
        use crate::middleware::IdleShutdownManager;

        let workspace = tempfile::tempdir().unwrap();
        let cwd = workspace.path();
        let mut settings = Settings::default();
        settings.terminal.enabled = true;
        let manager = TerminalManager::new(1, 0);
        let idle = Arc::new(IdleShutdownManager::new(1));
        let session = manager.create_session(
            &settings, "test", cwd, Some("sh"), None, false,
            24, 80, false, WorkspaceSecurity::new(cwd, false),
        ).unwrap();
        session.hold_until_exit(idle.begin_request());
        let (tx, rx) = mpsc::channel(TERMINAL_EVENT_CAPACITY);
        assert!(session.try_attach(tx).is_ok());
        session.detach();
        drop(rx);
        assert!(session.is_alive());
        assert_eq!(idle.active_requests(), 1);

        let (tx, _rx) = mpsc::channel(TERMINAL_EVENT_CAPACITY);
        let attached = manager.get_owned(&session.id, "test").unwrap();
        assert!(Arc::ptr_eq(&attached, &session));
        assert!(attached.try_attach(tx).is_ok());
        attached.write_input(b"echo alive > after-reattach\r").unwrap();
        let marker = cwd.join("after-reattach");
        for _ in 0..100 {
            if marker.exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        manager.remove_owned(&session.id, "test").unwrap();
        assert_eq!(fs::read_to_string(marker).unwrap(), "alive\n");
        assert!(!session.is_alive());
        assert_eq!(idle.active_requests(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn refresh_reuses_quota_and_lost_creates_expire_with_idle_guard() {
        use crate::middleware::IdleShutdownManager;

        let workspace = tempfile::tempdir().unwrap();
        let cwd = workspace.path();
        let mut settings = Settings::default();
        settings.terminal.enabled = true;
        let manager = TerminalManager::new(1, 0);
        let idle = Arc::new(IdleShutdownManager::new(1));
        let create = || {
            let session = manager
                .create_session(
                    &settings,
                    "test",
                    cwd,
                    Some("sh"),
                    None,
                    false,
                    24,
                    80,
                    false,
                    WorkspaceSecurity::new(cwd, false),
                )
                .unwrap();
            session.hold_until_exit(idle.begin_request());
            session
        };

        let existing = create();
        for _ in 0..6 {
            let same = manager.get_owned(&existing.id, "test").unwrap();
            let (tx, rx) = mpsc::channel(TERMINAL_EVENT_CAPACITY);
            assert!(Arc::ptr_eq(&same, &existing));
            assert!(same.try_attach(tx).is_ok());
            assert_eq!(manager.session_count(), 1);
            assert_eq!(idle.active_requests(), 1);
            same.detach();
            drop(rx);
        }
        manager.reap_unattached(Instant::now() + FIRST_ATTACH_GRACE);
        assert!(existing.is_alive());
        manager.reap_unattached(Instant::now() + REATTACH_GRACE);
        assert_eq!(manager.session_count(), 0);
        assert_eq!(idle.active_requests(), 0);
        assert!(!existing.is_alive());

        let never_attached = create();
        manager.reap_unattached(Instant::now() + FIRST_ATTACH_GRACE);
        assert_eq!(manager.session_count(), 0);
        assert_eq!(idle.active_requests(), 0);
        assert!(!never_attached.is_alive());
        let replacement = create();
        manager.remove_owned(&replacement.id, "test").unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn startup_command_runs_in_interactive_shell_once() {
        for (shell, init) in [
            ("bash", "export CHEMSSH_TEST_VALUE=ready"),
            ("fish", "set -gx CHEMSSH_TEST_VALUE ready"),
            ("sh", "export CHEMSSH_TEST_VALUE=ready"),
        ] {
            if std::process::Command::new(shell)
                .arg("-c")
                .arg("exit")
                .output()
                .is_err()
            {
                continue;
            }
            let tmp = tempfile::tempdir().unwrap();
            let cwd = tmp.path();
            let mut settings = Settings::default();
            settings.terminal.enabled = true;
            let manager = TerminalManager::new(1, 0);
            let startup = format!("{init}\r\necho once >> '{}'", cwd.join("count").display());
            let session = manager
                .create_session(
                    &settings,
                    "test",
                    cwd,
                    Some(shell),
                    Some(&startup),
                    false,
                    24,
                    80,
                    true,
                    WorkspaceSecurity::new(cwd, false),
                )
                .unwrap();
            let input = format!(
                "echo $CHEMSSH_TEST_VALUE > '{}'\r",
                cwd.join("value").display()
            );
            session.write_input(input.as_bytes()).unwrap();
            for _ in 0..150 {
                if fs::read_to_string(cwd.join("value")).is_ok_and(|s| s == "ready\n") {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            session.close();
            assert_eq!(
                fs::read_to_string(cwd.join("count")).unwrap_or_default(),
                "once\n",
                "{shell}"
            );
            assert_eq!(
                fs::read_to_string(cwd.join("value")).unwrap_or_default(),
                "ready\n",
                "{shell}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn tmux_startup_is_session_local_and_survives_terminal_close() {
        use std::process::Command;
        if Command::new("tmux").arg("-V").output().is_err() {
            return;
        }
        for (shell, init) in [
            ("fish", "set -gx CHEMSSH_TMUX_TEST ready"),
            ("bash", "export CHEMSSH_TMUX_TEST=ready"),
            ("sh", "export CHEMSSH_TMUX_TEST=ready"),
            ("zsh", "export CHEMSSH_TMUX_TEST=ready"),
        ] {
            if Command::new(shell).args(["-c", "exit"]).output().is_err() {
                continue;
            }
            exercise_tmux_startup(shell, init);
        }
    }

    #[cfg(unix)]
    fn exercise_tmux_startup(shell: &str, init: &str) {
        use std::process::Command;
        let tmp = tempfile::tempdir().unwrap();
        let cwd = tmp.path();
        let socket = cwd.join("tmux.sock");
        let tmux = |args: &[&str]| {
            Command::new("tmux")
                .arg("-S")
                .arg(&socket)
                .args(args)
                .output()
                .unwrap()
        };
        // Use an isolated socket and clean it even if assertions fail.
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = Command::new("tmux")
                    .arg("-S")
                    .arg(&self.0)
                    .arg("kill-server")
                    .output();
            }
        }
        let _cleanup = Cleanup(socket.clone());
        assert!(
            tmux(&[
                "-f",
                "/dev/null",
                "new-session",
                "-d",
                "-s",
                "existing",
                "sleep",
                "60"
            ])
            .status
            .success()
        );
        let global = tmux(&["show-options", "-gv", "default-command"]).stdout;
        let existing_default =
            tmux(&["show-options", "-Av", "-t", "existing", "default-command"]).stdout;
        let manager = TerminalManager::new(1, 0);
        let mut settings = Settings::default();
        settings.terminal.enabled = true;
        let count = cwd.join("count");
        let startup = format!(
            "{init}; echo once >> {}",
            shell_single_quote(&count.to_string_lossy())
        );
        let session = manager
            .create_session(
                &settings,
                "tmux-test",
                cwd,
                Some(shell),
                Some(&startup),
                true,
                24,
                80,
                false,
                WorkspaceSecurity::new(cwd, false),
            )
            .unwrap();
        let input = format!(
            "tmux -S {} new-session -d -s scoped\r",
            shell_single_quote(&socket.to_string_lossy())
        );
        session.write_input(input.as_bytes()).unwrap();
        let wait_count = |expected| {
            for _ in 0..150 {
                if fs::read_to_string(&count).is_ok_and(|s| s.lines().count() == expected) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            panic!(
                "expected {expected} startup runs, got {:?}",
                fs::read_to_string(&count)
            );
        };
        wait_count(2); // Outer ChemSSH terminal and first pane.
        assert_eq!(
            tmux(&["show-options", "-gv", "default-command"]).stdout,
            global
        );
        let shell_out = tmux(&["show-options", "-v", "-t", "scoped", "default-shell"]);
        assert!(
            String::from_utf8_lossy(&shell_out.stdout)
                .trim()
                .ends_with(&format!("/{shell}"))
        );
        let marker = cwd.join("pane-env");
        let cmd = format!(
            "echo $CHEMSSH_TMUX_TEST > {}",
            shell_single_quote(&marker.to_string_lossy())
        );
        assert!(
            tmux(&["send-keys", "-t", "scoped", &cmd, "Enter"])
                .status
                .success()
        );
        for _ in 0..150 {
            if fs::read_to_string(&marker).is_ok_and(|s| s == "ready\n") {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(fs::read_to_string(&marker).unwrap(), "ready\n");
        let explicit_marker = cwd.join("explicit");
        let explicit = format!(
            "tmux -S {} new-session -d -s explicit /bin/sh -c {}\r",
            shell_single_quote(&socket.to_string_lossy()),
            shell_single_quote(&format!(
                "touch {}; sleep 30",
                shell_single_quote(&explicit_marker.to_string_lossy())
            ))
        );
        session.write_input(explicit.as_bytes()).unwrap();
        for _ in 0..150 {
            if explicit_marker.exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(explicit_marker.exists());
        assert_eq!(fs::read_to_string(&count).unwrap().lines().count(), 2);
        let attach = format!(
            "tmux -S {} new-session -A -s scoped\r",
            shell_single_quote(&socket.to_string_lossy())
        );
        session.write_input(attach.as_bytes()).unwrap();
        let attached = || {
            String::from_utf8_lossy(&tmux(&["list-clients", "-F", "#{session_name}"]).stdout)
                .lines()
                .any(|line| line == "scoped")
        };
        for _ in 0..150 {
            if attached() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(attached());
        assert_eq!(fs::read_to_string(&count).unwrap().lines().count(), 2);
        assert!(tmux(&["detach-client", "-s", "scoped"]).status.success());
        session.close();
        assert!(
            tmux(&["split-window", "-d", "-t", "scoped"])
                .status
                .success()
        );
        wait_count(3);
        assert!(tmux(&["new-window", "-d", "-t", "scoped"]).status.success());
        wait_count(4);
        assert!(tmux(&["has-session", "-t", "existing"]).status.success());
        assert_eq!(
            tmux(&["show-options", "-Av", "-t", "existing", "default-command"]).stdout,
            existing_default
        );
    }

    #[test]
    fn default_shell_prefers_explicit_config() {
        assert_eq!(default_shell(Some("  /usr/bin/fish  ")), "/usr/bin/fish");
    }

    #[test]
    fn transfer_marker_and_zmodem_interception_work() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let file = root.join("sample.txt");
        fs::write(&file, "ok").unwrap();
        let security = WorkspaceSecurity::new(&root, false);
        let mut st = SessionProtocolState::new(root.clone(), chrono::Utc::now().to_rfc3339());

        let payload = json!({
            "direction": "download",
            "argv": ["sz", "sample.txt"],
            "cwd": root.to_string_lossy(),
        });
        let encoded = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&payload).unwrap());
        let marker = format!("\x1b]777;chemssh-transfer;{encoded}\x1b\\");
        let (evs, ctrl_c) = st.process_output_chunk(marker.as_bytes(), &security);
        assert!(!ctrl_c);
        assert!(evs.iter().any(|e| matches!(
            e,
            TerminalEvent::TransferRequest(req) if req.direction == "download" && req.paths.len() == 1
        )));

        let (z_evs, z_ctrl_c) = st.process_output_chunk(b"rz waiting to receive.", &security);
        assert!(z_ctrl_c);
        assert!(z_evs.iter().any(|e| matches!(
            e,
            TerminalEvent::TransferRequest(req) if req.direction == "upload"
        )));
    }

    #[cfg(windows)]
    #[test]
    fn windows_conpty_session_close_completes_within_timeout() {
        let mut settings = Settings::default();
        settings.terminal.enabled = true;
        let manager = TerminalManager::new(4, 0);
        let cwd = std::env::temp_dir();
        let security = WorkspaceSecurity::new(&cwd, true);
        let session = manager
            .create_session(
                &settings, "win-test", &cwd, None, None, false, 24, 80, true, security,
            )
            .expect("spawn ConPTY session");
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let mgr_id = session.id.clone();
        std::thread::spawn(move || {
            session.close();
            let _ = done_tx.send(());
        });
        done_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("ConPTY close must finish within timeout");
        manager.remove(&mgr_id);
    }
}

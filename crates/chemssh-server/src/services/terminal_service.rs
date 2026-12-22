use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

use nix::ioctl_write_ptr_bad;
use nix::libc;
use nix::pty::openpty;
use nix::sys::signal::{kill, Signal};
use nix::unistd::Pid;
use tokio::sync::mpsc;

use crate::config::Settings;
use crate::error::{AppError, AppResult};
use crate::services::launcher_proxy::{load_launcher_proxy, PROXY_ENV_KEYS};

ioctl_write_ptr_bad!(tiocswinsz, libc::TIOCSWINSZ, libc::winsize);

pub const CWD_EVENT_PREFIX: &str = "\x1b]777;chemssh-cwd=";
pub const TRANSFER_EVENT_PREFIX: &str = "\x1b]777;chemssh-transfer=";

#[derive(Debug, Clone)]
pub enum TerminalEvent {
    Output(Vec<u8>),
    Cwd(String),
    Exit(i32),
}

#[derive(Debug)]
pub struct TerminalSession {
    pub id: String,
    pub client_id: String,
    pub pid: Pid,
    master_write: Mutex<File>,
    child: Mutex<Child>,
    cwd: Mutex<PathBuf>,
    shim_dir: Option<tempfile::TempDir>,
}

impl TerminalSession {
    pub fn write_input(&self, data: &[u8]) -> AppResult<()> {
        let mut f = self.master_write.lock().unwrap_or_else(|e| e.into_inner());
        f.write_all(data)?;
        f.flush()?;
        Ok(())
    }

    pub fn resize(&self, rows: u16, cols: u16) -> AppResult<()> {
        let rows = rows.clamp(1, 500);
        let cols = cols.clamp(1, 1000);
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
        Ok(())
    }

    pub fn current_cwd(&self) -> PathBuf {
        self.cwd.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn set_cwd(&self, path: PathBuf) {
        *self.cwd.lock().unwrap_or_else(|e| e.into_inner()) = path;
    }

    pub fn close(&self) {
        let _ = kill(self.pid, Signal::SIGHUP);
        let _ = kill(self.pid, Signal::SIGTERM);
        if let Ok(mut child) = self.child.lock() {
            for _ in 0..10 {
                if let Ok(Some(_)) = child.try_wait() {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for TerminalSession {
    fn drop(&mut self) {
        let _ = kill(self.pid, Signal::SIGHUP);
        if let Some(dir) = self.shim_dir.take() {
            let _ = dir.close();
        }
    }
}

#[derive(Debug, Clone)]
pub struct PendingSession {
    pub id: String,
    pub client_id: String,
    pub cwd: PathBuf,
    pub rows: u16,
    pub cols: u16,
}

#[derive(Debug)]
pub struct TerminalManager {
    sessions: Mutex<HashMap<String, Arc<TerminalSession>>>,
    pending: Mutex<HashMap<String, PendingSession>>,
    max_sessions: usize,
    effective_port: u16,
}

impl TerminalManager {
    pub fn new(max_sessions: usize, effective_port: u16) -> Self {
        Self {
            sessions: Mutex::new(HashMap::new()),
            pending: Mutex::new(HashMap::new()),
            max_sessions: max_sessions.max(1),
            effective_port,
        }
    }

    pub fn register_pending(&self, spec: PendingSession) {
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(spec.id.clone(), spec);
    }

    pub fn take_pending(&self, id: &str, client_id: &str) -> Option<PendingSession> {
        let mut guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        let matches = guard.get(id).map(|p| p.client_id == client_id).unwrap_or(false);
        if matches {
            guard.remove(id)
        } else {
            None
        }
    }

    pub fn list_for_client(&self, client_id: &str) -> Vec<serde_json::Value> {
        let mut out = Vec::new();
        for s in self.sessions.lock().unwrap_or_else(|e| e.into_inner()).values() {
            if s.client_id == client_id {
                out.push(serde_json::json!({
                    "session_id": s.id,
                    "client_id": s.client_id,
                    "cwd": s.current_cwd().to_string_lossy(),
                    "active": true,
                }));
            }
        }
        for p in self.pending.lock().unwrap_or_else(|e| e.into_inner()).values() {
            if p.client_id == client_id {
                out.push(serde_json::json!({
                    "session_id": p.id,
                    "client_id": p.client_id,
                    "cwd": p.cwd.to_string_lossy(),
                    "active": false,
                }));
            }
        }
        out
    }

    pub fn session_count(&self) -> usize {
        self.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }

    pub fn get(&self, id: &str) -> Option<Arc<TerminalSession>> {
        self.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned()
    }

    pub fn spawn_session(
        &self,
        settings: &Settings,
        client_id: &str,
        cwd: &Path,
        rows: u16,
        cols: u16,
        event_tx: mpsc::UnboundedSender<TerminalEvent>,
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
        {
            let guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            if guard.len() >= self.max_sessions {
                return Err(AppError::new(
                    "TOO_MANY_SESSIONS",
                    format!("Maximum terminal sessions ({}) reached", self.max_sessions),
                    axum::http::StatusCode::TOO_MANY_REQUESTS,
                ));
            }
        }

        let ws = libc::winsize {
            ws_row: rows.clamp(1, 500),
            ws_col: cols.clamp(1, 1000),
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        let pty = openpty(Some(&ws), None)
            .map_err(|e| AppError::internal("PTY_ERROR", format!("openpty failed: {e}")))?;

        let master_fd = pty.master.as_raw_fd();
        let master_dup_fd = unsafe { libc::dup(master_fd) };
        if master_dup_fd < 0 {
            return Err(AppError::internal("PTY_ERROR", "dup(master) failed"));
        }
        let master_read = unsafe { File::from_raw_fd(pty.master.as_raw_fd()) };
        std::mem::forget(pty.master);
        let master_write = unsafe { File::from_raw_fd(master_dup_fd) };

        let slave_fd: OwnedFd = pty.slave;
        let slave_raw = slave_fd.as_raw_fd();
        let slave_in = unsafe { Stdio::from_raw_fd(libc::dup(slave_raw)) };
        let slave_out = unsafe { Stdio::from_raw_fd(libc::dup(slave_raw)) };
        let slave_err = unsafe { Stdio::from_raw_fd(libc::dup(slave_raw)) };

        let shell = settings
            .terminal
            .shell
            .clone()
            .or_else(|| std::env::var("SHELL").ok().filter(|s| !s.is_empty()))
            .unwrap_or_else(|| "/bin/bash".to_string());

        let shim_dir = tempfile::Builder::new()
            .prefix("chemssh-term-")
            .tempdir()
            .ok();

        let mut cmd = Command::new(&shell);
        cmd.current_dir(cwd)
            .stdin(slave_in)
            .stdout(slave_out)
            .stderr(slave_err);

        // Strip inherited proxy vars and inject verified launcher proxy if active.
        for key in PROXY_ENV_KEYS {
            cmd.env_remove(key);
        }
        if let Some(proxy) = load_launcher_proxy(self.effective_port) {
            for (k, v) in proxy.env {
                cmd.env(k, v);
            }
        }
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");

        // Configure lightweight bash rcfile to report CWD via OSC 777.
        if shell.ends_with("bash")
            && let Some(dir) = &shim_dir
        {
            let rc_path = dir.path().join("bashrc");
            let rc_content = r#"
[ -f "$HOME/.bashrc" ] && . "$HOME/.bashrc"
__chemssh_emit_cwd() {
    printf '\033]777;chemssh-cwd=%s\007' "$PWD"
}
if [[ -n "$PROMPT_COMMAND" ]]; then
    PROMPT_COMMAND="__chemssh_emit_cwd;${PROMPT_COMMAND}"
else
    PROMPT_COMMAND="__chemssh_emit_cwd"
fi
"#;
            if fs::write(&rc_path, rc_content).is_ok() {
                cmd.arg("--rcfile").arg(rc_path);
            }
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
        let id = uuid::Uuid::new_v4().to_string();
        let session = Arc::new(TerminalSession {
            id: id.clone(),
            client_id: client_id.to_string(),
            pid,
            master_write: Mutex::new(master_write),
            child: Mutex::new(child),
            cwd: Mutex::new(cwd.to_path_buf()),
            shim_dir,
        });

        self.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.clone(), session.clone());

        let session_weak = Arc::downgrade(&session);
        let sessions_ref = id.clone();
        std::thread::Builder::new()
            .name(format!("chemssh-pty-{}", &id[..8]))
            .spawn(move || {
                let mut reader = master_read;
                let mut buf = [0u8; 8192];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            let chunk = buf[..n].to_vec();
                            if let Some(s) = session_weak.upgrade() {
                                if let Some(cwd_str) = extract_cwd_osc(&chunk) {
                                    s.set_cwd(PathBuf::from(cwd_str.clone()));
                                    let _ = event_tx.send(TerminalEvent::Cwd(cwd_str));
                                }
                            }
                            if event_tx.send(TerminalEvent::Output(chunk)).is_err() {
                                break;
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    }
                }
                let exit_code = session_weak
                    .upgrade()
                    .and_then(|s| s.child.lock().ok().and_then(|mut c| c.wait().ok()))
                    .and_then(|st| st.code())
                    .unwrap_or(-1);
                let _ = event_tx.send(TerminalEvent::Exit(exit_code));
                let _ = sessions_ref;
            })
            .map_err(|e| AppError::internal("PTY_THREAD_ERROR", e.to_string()))?;

        Ok(session)
    }

    pub fn remove_owned(&self, id: &str, client_id: &str) -> AppResult<()> {
        {
            let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(p) = pending.get(id) {
                if p.client_id != client_id {
                    return Err(AppError::forbidden(
                        "FORBIDDEN_SESSION",
                        "Session belongs to another client",
                    ));
                }
                pending.remove(id);
                return Ok(());
            }
        }
        let session = {
            let mut sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            match sessions.get(id) {
                Some(s) if s.client_id != client_id => {
                    return Err(AppError::forbidden(
                        "FORBIDDEN_SESSION",
                        "Session belongs to another client",
                    ));
                }
                Some(_) => sessions.remove(id),
                None => None,
            }
        };
        if let Some(s) = session {
            s.close();
        }
        Ok(())
    }

    pub fn remove(&self, id: &str) {
        if let Some(session) = self
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id)
        {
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

fn extract_cwd_osc(chunk: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(chunk);
    let idx = text.rfind(CWD_EVENT_PREFIX)?;
    let rest = &text[idx + CWD_EVENT_PREFIX.len()..];
    let end = rest.find('\x07')?;
    let path = rest[..end].trim();
    if path.is_empty() {
        None
    } else {
        Some(path.to_string())
    }
}

/// Helper for `--terminal-transfer-shim <upload|download> <shim_dir> [files...]`
pub fn run_transfer_shim(args: &[String]) -> i32 {
    if args.len() < 2 {
        eprintln!("Usage: chemssh --terminal-transfer-shim <upload|download> <shim_dir> [args...]");
        return 2;
    }
    let mode = &args[0];
    let shim_dir = PathBuf::from(&args[1]);
    let request_id = uuid::Uuid::new_v4().to_string();
    let payload = serde_json::json!({
        "request_id": request_id,
        "mode": mode,
        "args": &args[2..],
        "cwd": std::env::current_dir().ok().map(|p| p.to_string_lossy().to_string()),
    });
    println!("\x1b]777;chemssh-transfer={}\x07", payload);
    let result_path = shim_dir.join(format!("result-{request_id}.json"));
    for _ in 0..600 {
        if let Ok(raw) = fs::read_to_string(&result_path) {
            let _ = fs::remove_file(&result_path);
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
                let ok = val.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
                if let Some(msg) = val.get("message").and_then(|v| v.as_str()) {
                    if ok {
                        println!("{msg}");
                    } else {
                        eprintln!("{msg}");
                    }
                }
                return if ok { 0 } else { 1 };
            }
            return 1;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    eprintln!("Timed out waiting for terminal transfer result");
    1
}

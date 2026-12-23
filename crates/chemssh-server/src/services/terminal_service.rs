use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use tokio::sync::mpsc;

use crate::config::Settings;
use crate::error::{AppError, AppResult};
use crate::services::launcher_proxy::{load_launcher_proxy, PROXY_ENV_KEYS};

pub const CWD_EVENT_PREFIX: &str = "\x1b]777;chemssh-cwd=";
pub const TRANSFER_EVENT_PREFIX: &str = "\x1b]777;chemssh-transfer=";

#[derive(Debug, Clone)]
pub enum TerminalEvent {
    Output(Vec<u8>),
    Cwd(String),
    Exit(i32),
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

pub fn default_shell(configured: Option<&str>) -> String {
    if let Some(s) = configured.map(str::trim).filter(|s| !s.is_empty()) {
        return s.to_string();
    }
    #[cfg(unix)]
    {
        std::env::var("SHELL")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "/bin/bash".to_string())
    }
    #[cfg(windows)]
    {
        if let Ok(s) = std::env::var("SHELL")
            && is_valid_windows_shell_candidate(&s)
        {
            return s.trim().to_string();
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

// =============================================================================
// Unix PTY backend (openpty + TIOCSWINSZ + setsid/TIOCSCTTY)
// =============================================================================

#[cfg(unix)]
mod platform {
    use super::*;
    use std::fs::File;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::process::CommandExt;
    use std::process::{Child, Command, Stdio};

    use nix::ioctl_write_ptr_bad;
    use nix::libc;
    use nix::pty::openpty;
    use nix::sys::signal::{kill, Signal};
    use nix::unistd::Pid;

    ioctl_write_ptr_bad!(tiocswinsz, libc::TIOCSWINSZ, libc::winsize);

    #[derive(Debug)]
    pub struct TerminalSession {
        pub id: String,
        pub client_id: String,
        pub shell: String,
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

        pub fn format_cd_command(&self, path: &Path) -> Option<String> {
            format_cd_command_for_shell(&self.shell, path)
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

    pub fn spawn_platform_session(
        settings: &Settings,
        effective_port: u16,
        client_id: &str,
        cwd: &Path,
        rows: u16,
        cols: u16,
        event_tx: mpsc::UnboundedSender<TerminalEvent>,
    ) -> AppResult<Arc<TerminalSession>> {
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

        let shell = default_shell(settings.terminal.shell.as_deref());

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
        let proxy_env = load_launcher_proxy(effective_port).map(|p| p.env);
        if let Some(env) = &proxy_env {
            for (k, v) in env {
                cmd.env(k, v);
            }
        }
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");

        // Configure lightweight bash rcfile to report CWD via OSC 777 and re-apply proxy exports
        // after ~/.bashrc so user profiles cannot override or unset launcher proxy variables.
        if shell.ends_with("bash")
            && let Some(dir) = &shim_dir
        {
            let rc_path = dir.path().join("bashrc");
            let rc_content = build_bash_rcfile_content(proxy_env.as_ref());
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
            shell,
            pid,
            master_write: Mutex::new(master_write),
            child: Mutex::new(child),
            cwd: Mutex::new(cwd.to_path_buf()),
            shim_dir,
        });

        let session_weak = Arc::downgrade(&session);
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
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Condvar;
    use std::time::{Duration, Instant};

    use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};

    struct ReaderDoneGuard(Arc<(Mutex<bool>, Condvar)>);

    impl Drop for ReaderDoneGuard {
        fn drop(&mut self) {
            let (lock, cvar) = &*self.0;
            let mut done = lock.lock().unwrap_or_else(|e| e.into_inner());
            *done = true;
            cvar.notify_all();
        }
    }

    pub struct TerminalSession {
        pub id: String,
        pub client_id: String,
        pub shell: String,
        pub pid: Option<u32>,
        master: Mutex<Option<Box<dyn MasterPty + Send>>>,
        writer: Mutex<Option<Box<dyn Write + Send>>>,
        child: Mutex<Box<dyn Child + Send + Sync>>,
        reader_done: Arc<(Mutex<bool>, Condvar)>,
        closed: AtomicBool,
        cwd: Mutex<PathBuf>,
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
            let mut guard = self.writer.lock().unwrap_or_else(|e| e.into_inner());
            let Some(writer) = guard.as_mut() else {
                return Err(AppError::bad_request(
                    "TERMINAL_CLOSED",
                    "Terminal session is closed",
                ));
            };
            writer.write_all(data)?;
            writer.flush()?;
            Ok(())
        }

        pub fn resize(&self, rows: u16, cols: u16) -> AppResult<()> {
            let rows = rows.clamp(1, 500);
            let cols = cols.clamp(1, 1000);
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
            Ok(())
        }

        pub fn current_cwd(&self) -> PathBuf {
            self.cwd.lock().unwrap_or_else(|e| e.into_inner()).clone()
        }

        pub fn set_cwd(&self, path: PathBuf) {
            *self.cwd.lock().unwrap_or_else(|e| e.into_inner()) = path;
        }

        pub fn format_cd_command(&self, path: &Path) -> Option<String> {
            format_cd_command_for_shell(&self.shell, path)
        }

        pub fn close(&self) {
            if self.closed.swap(true, Ordering::AcqRel) {
                return;
            }
            // Drop writer first to signal EOF to the child stdin pipe.
            {
                let mut writer = self.writer.lock().unwrap_or_else(|e| e.into_inner());
                let _ = writer.take();
            }
            // Poll briefly without holding the child lock across sleeps so the reader thread cannot deadlock.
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
                if let Err(err) = self
                    .child
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .kill()
                {
                    tracing::warn!("ConPTY child kill failed for session {}: {err}", self.id);
                }
            }
            // Close the ConPTY master so the cloned reader thread receives EOF / broken pipe.
            {
                let mut master = self.master.lock().unwrap_or_else(|e| e.into_inner());
                let _ = master.take();
            }
            // Bounded wait for child exit so shutdown / DELETE session can never block forever.
            if !exited {
                let deadline = Instant::now() + Duration::from_secs(2);
                loop {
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
                        Ok(None) if Instant::now() < deadline => {
                            std::thread::sleep(Duration::from_millis(20));
                        }
                        Ok(None) => {
                            tracing::warn!(
                                "Timed out waiting for ConPTY child exit in session {}",
                                self.id
                            );
                            break;
                        }
                        Err(err) => {
                            tracing::warn!(
                                "ConPTY post-kill try_wait failed for session {}: {err}",
                                self.id
                            );
                            break;
                        }
                    }
                }
            }
            // Bounded wait for the reader thread to finish emitting Exit.
            let (lock, cvar) = &*self.reader_done;
            let mut done = lock.lock().unwrap_or_else(|e| e.into_inner());
            let reader_deadline = Instant::now() + Duration::from_millis(500);
            while !*done {
                let Some(rem) = reader_deadline.checked_duration_since(Instant::now()) else {
                    tracing::warn!(
                        "Timed out waiting for ConPTY reader thread in session {}",
                        self.id
                    );
                    break;
                };
                let (guard, timeout) = cvar
                    .wait_timeout(done, rem)
                    .unwrap_or_else(|e| e.into_inner());
                done = guard;
                if timeout.timed_out() && !*done {
                    tracing::warn!(
                        "Timed out waiting for ConPTY reader thread in session {}",
                        self.id
                    );
                    break;
                }
            }
            let _ = exited;
        }
    }

    impl Drop for TerminalSession {
        fn drop(&mut self) {
            if !self.closed.swap(true, Ordering::AcqRel) {
                let _ = self.writer.get_mut().unwrap_or_else(|e| e.into_inner()).take();
                let child = self.child.get_mut().unwrap_or_else(|e| e.into_inner());
                if !matches!(child.try_wait(), Ok(Some(_)))
                    && let Err(err) = child.kill()
                {
                    tracing::debug!("ConPTY drop kill failed for session {}: {err}", self.id);
                }
                let _ = self.master.get_mut().unwrap_or_else(|e| e.into_inner()).take();
            }
            if let Some(dir) = self.shim_dir.take() {
                let _ = dir.close();
            }
        }
    }

    pub fn spawn_platform_session(
        settings: &Settings,
        effective_port: u16,
        client_id: &str,
        cwd: &Path,
        rows: u16,
        cols: u16,
        event_tx: mpsc::UnboundedSender<TerminalEvent>,
    ) -> AppResult<Arc<TerminalSession>> {
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows: rows.clamp(1, 500),
                cols: cols.clamp(1, 1000),
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| AppError::internal("PTY_ERROR", format!("ConPTY openpty failed: {e}")))?;

        let shell = default_shell(settings.terminal.shell.as_deref());
        let mut cmd = CommandBuilder::new(&shell);
        cmd.cwd(cwd);

        // Strip inherited proxy vars and inject verified launcher proxy if active.
        for key in PROXY_ENV_KEYS {
            cmd.env_remove(key);
        }
        if let Some(proxy) = load_launcher_proxy(effective_port) {
            for (k, v) in proxy.env {
                cmd.env(k, v);
            }
        }
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");

        let child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| AppError::internal("PTY_SPAWN_FAILED", format!("spawn {shell}: {e}")))?;
        drop(pair.slave);

        let reader = pair
            .master
            .try_clone_reader()
            .map_err(|e| AppError::internal("PTY_ERROR", format!("ConPTY reader failed: {e}")))?;
        let writer = pair
            .master
            .take_writer()
            .map_err(|e| AppError::internal("PTY_ERROR", format!("ConPTY writer failed: {e}")))?;

        let pid = child.process_id();
        let id = uuid::Uuid::new_v4().to_string();
        let reader_done = Arc::new((Mutex::new(false), Condvar::new()));
        let session = Arc::new(TerminalSession {
            id: id.clone(),
            client_id: client_id.to_string(),
            shell,
            pid,
            master: Mutex::new(Some(pair.master)),
            writer: Mutex::new(Some(writer)),
            child: Mutex::new(child),
            reader_done: reader_done.clone(),
            closed: AtomicBool::new(false),
            cwd: Mutex::new(cwd.to_path_buf()),
            shim_dir: None,
        });

        let session_weak = Arc::downgrade(&session);
        std::thread::Builder::new()
            .name(format!("chemssh-pty-{}", &id[..8]))
            .spawn(move || {
                let _done_guard = ReaderDoneGuard(reader_done);
                let mut reader = reader;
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
                // Bounded wait for exit code so a stuck ConPTY child cannot block thread teardown.
                let mut exit_code = -1;
                if let Some(s) = session_weak.upgrade() {
                    let deadline = Instant::now() + Duration::from_millis(500);
                    loop {
                        let status = s
                            .child
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .try_wait();
                        match status {
                            Ok(Some(st)) => {
                                exit_code = st.exit_code() as i32;
                                break;
                            }
                            Ok(None) if Instant::now() < deadline => {
                                std::thread::sleep(Duration::from_millis(20));
                            }
                            _ => break,
                        }
                    }
                }
                let _ = event_tx.send(TerminalEvent::Exit(exit_code));
            })
            .map_err(|e| AppError::internal("PTY_THREAD_ERROR", e.to_string()))?;

        Ok(session)
    }
}

pub use platform::TerminalSession;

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

        let session = platform::spawn_platform_session(
            settings,
            self.effective_port,
            client_id,
            cwd,
            rows,
            cols,
            event_tx,
        )?;

        self.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(session.id.clone(), session.clone());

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

#[cfg(any(unix, test))]
fn shell_single_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

#[cfg(any(unix, test))]
fn build_bash_rcfile_content(proxy_env: Option<&HashMap<String, String>>) -> String {
    let mut content = String::from(
        r#"
[ -f "$HOME/.bashrc" ] && . "$HOME/.bashrc"
__chemssh_emit_cwd() {
    printf '\033]777;chemssh-cwd=%s\007' "$PWD"
}
if [[ -n "$PROMPT_COMMAND" ]]; then
    PROMPT_COMMAND="__chemssh_emit_cwd;${PROMPT_COMMAND}"
else
    PROMPT_COMMAND="__chemssh_emit_cwd"
fi
"#,
    );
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bash_rcfile_reexports_proxy_after_bashrc() {
        let mut env = HashMap::new();
        env.insert("http_proxy".to_string(), "http://127.0.0.1:1080".to_string());
        env.insert("HTTP_PROXY".to_string(), "http://127.0.0.1:1080".to_string());
        env.insert("no_proxy".to_string(), "localhost,127.0.0.1,it's".to_string());
        env.insert("UNRELATED_VAR".to_string(), "should-not-appear".to_string());
        env.insert("all_proxy".to_string(), "bad\0val".to_string());

        let rc = build_bash_rcfile_content(Some(&env));
        let bashrc_idx = rc.find(". \"$HOME/.bashrc\"").expect("sources bashrc");
        let export_idx = rc
            .find("export http_proxy='http://127.0.0.1:1080'\n")
            .expect("exports http_proxy");
        assert!(export_idx > bashrc_idx);
        assert!(rc.contains("export HTTP_PROXY='http://127.0.0.1:1080'\n"));
        assert!(rc.contains("export no_proxy='localhost,127.0.0.1,it'\\''s'\n"));
        assert!(!rc.contains("UNRELATED_VAR"));
        assert!(!rc.contains("all_proxy"));
    }

    #[test]
    fn bash_rcfile_without_proxy_emits_no_proxy_exports() {
        let rc = build_bash_rcfile_content(None);
        assert!(rc.contains(". \"$HOME/.bashrc\""));
        assert!(!rc.contains("export "));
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
    fn default_shell_prefers_explicit_config() {
        assert_eq!(default_shell(Some("  /usr/bin/fish  ")), "/usr/bin/fish");
    }

    #[cfg(windows)]
    #[test]
    fn windows_conpty_session_close_completes_within_timeout() {
        let mut settings = Settings::default();
        settings.terminal.enabled = true;
        let manager = TerminalManager::new(4, 0);
        let (tx, _rx) = mpsc::unbounded_channel();
        let cwd = std::env::temp_dir();
        let session = manager
            .spawn_session(&settings, "win-test", &cwd, 24, 80, tx)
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

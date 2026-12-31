use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{LazyLock, Mutex};

use regex::Regex;
use serde_json::{json, Value};

use crate::config::{get_install_root, Settings};
use crate::error::{AppError, AppResult};
use crate::security::{normalize_with_real_prefix, path_is_within};

const MANIFEST_NAME: &str = "chemssh-plugin.json";
const STATE_NAME: &str = ".chemssh-plugin-state.json";
const STATE_LOCK_NAME: &str = ".chemssh-plugin-state.lock";

static PLUGIN_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9][a-z0-9_-]*$").expect("valid regex"));
static REQUIREMENT_NAME_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*([A-Za-z0-9_.-]+)").expect("valid regex"));

#[derive(Debug, Clone)]
pub struct DiscoveredPlugin {
    pub id: String,
    pub root: PathBuf,
    pub manifest: Value,
    pub frontend_entry: Option<String>,
}

#[derive(Debug)]
pub struct PluginService {
    enabled: bool,
    directories: Vec<PathBuf>,
    plugins: Mutex<BTreeMap<String, DiscoveredPlugin>>,
}

impl PluginService {
    pub fn new(settings: &Settings) -> Self {
        let mut dirs = Vec::new();
        let default_dir = get_install_root().join("plugins");
        if default_dir.is_dir() {
            dirs.push(default_dir);
        }
        for d in &settings.plugins.directories {
            let resolved = crate::config::resolve_lexical_or_real(d);
            if !dirs.contains(&resolved) {
                dirs.push(resolved);
            }
        }
        let service = Self {
            enabled: settings.plugins.enabled,
            directories: dirs,
            plugins: Mutex::new(BTreeMap::new()),
        };
        service.reload();
        service
    }

    pub fn reload(&self) {
        if !self.enabled {
            if let Ok(mut guard) = self.plugins.lock() {
                guard.clear();
            }
            return;
        }
        let mut map: BTreeMap<String, DiscoveredPlugin> = BTreeMap::new();
        for base in &self.directories {
            let Ok(entries) = fs::read_dir(base) else { continue };
            let mut children: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
            children.sort();
            for path in children {
                if !path.is_dir() {
                    continue;
                }
                let manifest_path = path.join(MANIFEST_NAME);
                let Ok(raw) = fs::read_to_string(&manifest_path) else {
                    continue;
                };
                let Ok(manifest) = serde_json::from_str::<Value>(&raw) else {
                    tracing::warn!("Skipping invalid plugin manifest: {}", manifest_path.display());
                    continue;
                };
                let id = manifest
                    .get("id")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or("");
                if !PLUGIN_ID_RE.is_match(id) {
                    tracing::warn!(
                        "Ignoring plugin with invalid id {:?} at {}",
                        id,
                        manifest_path.display()
                    );
                    continue;
                }
                if map.contains_key(id) {
                    tracing::warn!(
                        "Ignoring duplicate plugin id {} at {}",
                        id,
                        manifest_path.display()
                    );
                    continue;
                }
                if manifest.get("enabled") == Some(&Value::Bool(false)) {
                    continue;
                }
                let frontend_entry = [
                    "/entry/frontend/path",
                    "/dependencies/frontend/bundle",
                    "/dependencies/frontend/dist",
                ]
                .into_iter()
                .find_map(|ptr| {
                    manifest
                        .pointer(ptr)
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                });
                map.insert(
                    id.to_string(),
                    DiscoveredPlugin {
                        id: id.to_string(),
                        root: normalize_with_real_prefix(&path),
                        manifest,
                        frontend_entry,
                    },
                );
            }
        }
        if let Ok(mut guard) = self.plugins.lock() {
            *guard = map;
        }
    }

    pub fn list_plugins(&self) -> Vec<Value> {
        self.reload();
        if !self.enabled {
            return Vec::new();
        }
        let guard = self.plugins.lock().unwrap_or_else(|e| e.into_inner());
        guard.values().map(|p| self.plugin_summary(p)).collect()
    }

    pub fn activate(&self, plugin_id: &str) -> AppResult<Value> {
        self.reload();
        let plugin = self.get_plugin(plugin_id)?;
        self.update_state(&plugin.root, |state| {
            state.insert("active".into(), Value::Bool(true));
        })?;
        Ok(self.runtime_payload(&plugin, true))
    }

    pub fn deactivate(&self, plugin_id: &str) -> AppResult<Value> {
        self.reload();
        let plugin = self.get_plugin(plugin_id)?;
        self.update_state(&plugin.root, |state| {
            state.insert("active".into(), Value::Bool(false));
        })?;
        Ok(self.runtime_payload(&plugin, false))
    }

    pub fn dependency_status(&self, plugin_id: &str) -> AppResult<Value> {
        self.reload();
        let plugin = self.get_plugin(plugin_id)?;
        let state = self.read_state(&plugin.root);
        let backend_type = plugin
            .manifest
            .pointer("/entry/backend/type")
            .and_then(|v| v.as_str())
            .unwrap_or("none");
        let manifest_mode = plugin
            .manifest
            .pointer("/dependencies/python/mode")
            .and_then(|v| v.as_str())
            .unwrap_or("none");
        let override_mode = state
            .pointer("/python_dependencies/mode")
            .and_then(|v| v.as_str());
        let mode = override_mode.unwrap_or(manifest_mode);
        let external_python = state
            .pointer("/python_dependencies/python")
            .and_then(|v| v.as_str())
            .or_else(|| state.get("external_python").and_then(|v| v.as_str()))
            .map(ToOwned::to_owned);
        let (requirements_path, requirements) = self.read_requirements(&plugin);
        let packages: Vec<Value> = requirements
            .iter()
            .map(|name| json!({ "name": name, "version": Value::Null }))
            .collect();
        let satisfied = mode == "none";
        let frontend_mode = plugin.manifest.pointer("/dependencies/frontend/mode")
            .and_then(Value::as_str).unwrap_or("none");
        Ok(json!({
            "id": plugin.id,
            "plugin_id": plugin.id,
            "frontend_mode": frontend_mode,
            "external_python": external_python,
            "status": if backend_type == "python" { "frontend_only" } else { "ready" },
            "python": {
                "mode": mode,
                "manifest_mode": manifest_mode,
                "python": external_python,
                "requirements": requirements_path,
                "packages": packages,
                "missing": requirements,
                "satisfied": satisfied,
            },
            "runtime": "rust",
            "python_backend_supported": false,
            "backend_type": backend_type,
            "message": if backend_type == "python" {
                "Rust backend serves plugin frontend assets; Python plugin backends are not executed in-process."
            } else {
                "Ready"
            }
        }))
    }

    pub fn install_dependencies(
        &self,
        plugin_id: &str,
        _mode: Option<&str>,
        _venv: Option<&str>,
    ) -> AppResult<Value> {
        self.reload();
        let _plugin = self.get_plugin(plugin_id)?;
        Err(AppError::new(
            "PYTHON_PLUGINS_UNSUPPORTED",
            "In-process Python plugin dependency installation is removed in the Rust server.",
            axum::http::StatusCode::NOT_IMPLEMENTED,
        ))
    }

    pub fn configure_external_python(&self, plugin_id: &str, python: &str) -> AppResult<Value> {
        self.reload();
        let plugin = self.get_plugin(plugin_id)?;
        let trimmed = python.trim();
        if trimmed.is_empty() || trimmed.contains('\0') {
            return Err(AppError::bad_request(
                "INVALID_PYTHON_PATH",
                "python path cannot be empty",
            ));
        }
        let expanded = expand_tilde(trimmed);
        let invocation_path = if expanded.is_absolute() {
            expanded
        } else {
            std::env::current_dir()?.join(expanded)
        };
        let resolved = normalize_with_real_prefix(&invocation_path);
        if !resolved.is_file() {
            return Err(AppError::not_found(
                "PLUGIN_EXTERNAL_PYTHON_NOT_FOUND",
                format!("Python executable not found: {python}"),
            ));
        }
        // CPython finds pyvenv.cfg relative to its invocation path. Resolving
        // this last symlink for execution would silently use system Python.
        let probe = Command::new(&invocation_path)
            .args(["-c", "import sys; print(sys.executable)"])
            .current_dir(&plugin.root)
            .output()
            .map_err(|e| {
                AppError::bad_request(
                    "INVALID_PYTHON_PATH",
                    format!("Failed to execute Python candidate: {e}"),
                )
            })?;
        if !probe.status.success() {
            let detail = String::from_utf8_lossy(&probe.stderr).trim().to_string();
            let msg = if detail.is_empty() {
                format!(
                    "Python candidate exited with status {}",
                    probe.status
                )
            } else {
                let truncated: String = detail.chars().take(300).collect();
                format!(
                    "Python candidate failed ({}): {truncated}",
                    probe.status
                )
            };
            return Err(AppError::bad_request("INVALID_PYTHON_PATH", msg));
        }
        self.update_state(&plugin.root, |state| {
            state.insert(
                "python_dependencies".into(),
                json!({
                    "mode": "external",
                    "python": invocation_path.to_string_lossy(),
                }),
            );
            state.remove("external_python");
        })?;
        self.dependency_status(plugin_id)
    }

    pub fn asset_path(&self, plugin_id: &str, rel_asset: Option<&str>) -> AppResult<PathBuf> {
        self.reload();
        let plugin = self.get_plugin(plugin_id)?;
        let index_rel = plugin.frontend_entry.as_deref().ok_or_else(|| {
            AppError::not_found(
                "PLUGIN_ASSET_NOT_FOUND",
                format!("Plugin has no frontend assets: {}", plugin.id),
            )
        })?;
        let index_path = normalize_with_real_prefix(&plugin.root.join(index_rel));
        if !path_is_within(&index_path, &plugin.root) {
            return Err(AppError::forbidden(
                "FORBIDDEN_PLUGIN_ASSET",
                "Plugin asset path is outside the frontend directory",
            ));
        }
        let asset_root = if index_path.is_dir() {
            index_path.clone()
        } else {
            index_path
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| plugin.root.clone())
        };
        let requested_opt = rel_asset.map(str::trim).filter(|s| !s.is_empty());
        let raw_target = match requested_opt {
            Some(requested) => {
                if requested.contains('\0')
                    || requested.starts_with('/')
                    || requested.starts_with('\\')
                {
                    return Err(AppError::bad_request(
                        "INVALID_ASSET_PATH",
                        "Invalid asset path",
                    ));
                }
                asset_root.join(requested)
            }
            None => {
                if index_path.is_dir() {
                    asset_root.join("index.html")
                } else {
                    index_path.clone()
                }
            }
        };
        let target = normalize_with_real_prefix(&raw_target);
        if !path_is_within(&target, &asset_root) {
            return Err(AppError::forbidden(
                "FORBIDDEN_PLUGIN_ASSET",
                "Plugin asset path is outside the frontend directory",
            ));
        }
        if !target.is_file() {
            return Err(AppError::not_found(
                "PLUGIN_ASSET_NOT_FOUND",
                format!(
                    "Plugin asset not found: {}",
                    requested_opt.unwrap_or("index.html")
                ),
            ));
        }
        Ok(target)
    }

    fn read_requirements(&self, plugin: &DiscoveredPlugin) -> (Option<String>, Vec<String>) {
        let Some(rel) = plugin
            .manifest
            .pointer("/dependencies/python/requirements")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return (None, Vec::new());
        };
        let path = normalize_with_real_prefix(&plugin.root.join(rel));
        if !path_is_within(&path, &plugin.root) || !path.is_file() {
            return (None, Vec::new());
        }
        let mut reqs = Vec::new();
        if let Ok(content) = fs::read_to_string(&path) {
            for line in content.lines() {
                let trimmed = line.trim();
                if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('-') {
                    continue;
                }
                if let Some(caps) = REQUIREMENT_NAME_RE.captures(trimmed) {
                    if let Some(name) = caps.get(1) {
                        reqs.push(name.as_str().to_string());
                    }
                }
            }
        }
        (Some(path.to_string_lossy().to_string()), reqs)
    }

    fn get_plugin(&self, plugin_id: &str) -> AppResult<DiscoveredPlugin> {
        let guard = self.plugins.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .get(plugin_id)
            .cloned()
            .ok_or_else(|| AppError::not_found("PLUGIN_NOT_FOUND", format!("Plugin not found: {plugin_id}")))
    }

    fn runtime_payload(&self, plugin: &DiscoveredPlugin, active: bool) -> Value {
        json!({
            "id": plugin.id,
            "active": active,
            "asset_url": format!("/api/plugins/{}/assets", plugin.id),
            "api_base": format!("/api/plugins/{}/api", plugin.id),
            "panels": plugin.manifest.get("panels").cloned().unwrap_or_else(|| json!([])),
            "file_manager": plugin.manifest.get("file_manager").cloned().unwrap_or_else(|| json!({})),
        })
    }

    fn plugin_summary(&self, plugin: &DiscoveredPlugin) -> Value {
        let state = self.read_state(&plugin.root);
        let active = state
            .get("active")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let enabled = plugin
            .manifest
            .get("enabled")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let backend_type = plugin
            .manifest
            .pointer("/entry/backend/type")
            .and_then(|v| v.as_str())
            .unwrap_or("none");
        let asset_url = plugin
            .frontend_entry
            .as_ref()
            .map(|_| format!("/api/plugins/{}/assets", plugin.id));
        json!({
            "id": plugin.id,
            "name": plugin.manifest.get("name").cloned().unwrap_or(json!(plugin.id)),
            "version": plugin.manifest.get("version").cloned().unwrap_or(Value::Null),
            "description": plugin.manifest.get("description").cloned().unwrap_or(Value::Null),
            "enabled": enabled,
            "active": active,
            "backend_type": backend_type,
            "backend_available": backend_type != "python",
            "asset_url": asset_url,
            "api_base": format!("/api/plugins/{}/api", plugin.id),
            "frontend_url": asset_url,
            "panels": plugin.manifest.get("panels").cloned().unwrap_or_else(|| json!([])),
            "file_manager": plugin.manifest.get("file_manager").cloned().unwrap_or_else(|| json!({})),
            "dependencies": plugin.manifest.get("dependencies").cloned().unwrap_or_else(|| json!({})),
        })
    }

    fn read_state(&self, root: &Path) -> Value {
        let path = root.join(STATE_NAME);
        fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .filter(|v: &Value| v.is_object())
            .unwrap_or_else(|| json!({}))
    }

    fn update_state(
        &self,
        root: &Path,
        change: impl FnOnce(&mut serde_json::Map<String, Value>),
    ) -> AppResult<()> {
        // Hold the stable lock for the entire read-modify-publish sequence.
        // The lock lives in a separate inode; replacing the state file must
        // never make another server lock a different inode.
        let _guard = lock_state_file(root)
            .map_err(|e| AppError::internal("PLUGIN_STATE_LOCK_FAILED", e.to_string()))?;
        let mut state = self.read_state(root);
        // read_state() normalizes non-object state to an empty object.
        change(state.as_object_mut().expect("plugin state object"));
        let bytes = serde_json::to_vec_pretty(&state)
            .map_err(|e| AppError::internal("PLUGIN_STATE_ERROR", e.to_string()))?;
        let mut staged = tempfile::Builder::new().prefix(".plugin-state-").tempfile_in(root)?;
        staged.write_all(&bytes)?;
        staged.as_file().sync_all()?;
        staged.persist(root.join(STATE_NAME)).map_err(|e| AppError::from(e.error))?;
        Ok(())
    }
}

#[cfg(unix)]
fn lock_state_file(root: &Path) -> std::io::Result<nix::fcntl::Flock<fs::File>> {
    use std::os::unix::fs::OpenOptionsExt;

    use nix::fcntl::{Flock, FlockArg};
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(root.join(STATE_LOCK_NAME))?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid plugin lock file"));
    }
    Flock::lock(file, FlockArg::LockExclusive)
        .map_err(|(_, err)| std::io::Error::from_raw_os_error(err as i32))
}

#[cfg(windows)]
fn lock_state_file(root: &Path) -> std::io::Result<fs::File> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_OPEN_REPARSE_POINT, LOCKFILE_EXCLUSIVE_LOCK, LockFileEx,
    };
    use windows_sys::Win32::System::IO::OVERLAPPED;

    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(root.join(STATE_LOCK_NAME))?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid plugin lock file"));
    }
    // A synchronous handle blocks until the byte-range lock is obtained.
    // Closing the owned file handle releases it.
    let mut overlap: OVERLAPPED = unsafe { std::mem::zeroed() };
    if unsafe { LockFileEx(file.as_raw_handle(), LOCKFILE_EXCLUSIVE_LOCK, 0, 1, 0, &mut overlap) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(file)
}

fn expand_tilde(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/") {
        if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
            return PathBuf::from(home).join(rest);
        }
    }
    PathBuf::from(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn plugin_updates_serialize_across_independent_service_handles() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().to_path_buf();
        let first = lock_state_file(&root).unwrap();
        let (started, started_rx) = std::sync::mpsc::channel();
        let (done, done_rx) = std::sync::mpsc::channel();
        let worker_root = root.clone();
        let worker = std::thread::spawn(move || {
            let other = PluginService {
                enabled: true,
                directories: Vec::new(),
                plugins: Mutex::new(BTreeMap::new()),
            };
            started.send(()).unwrap();
            other.update_state(&worker_root, |state| {
                state.insert("python".into(), json!("/some/python"));
            }).unwrap();
            done.send(()).unwrap();
        });
        started_rx.recv().unwrap();
        assert!(done_rx.recv_timeout(std::time::Duration::from_millis(50)).is_err());
        fs::write(root.join(STATE_NAME), br#"{"active":true}"#).unwrap();
        drop(first);
        done_rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap();
        worker.join().unwrap();
        let state: Value = serde_json::from_slice(&fs::read(root.join(STATE_NAME)).unwrap()).unwrap();
        assert_eq!(state, json!({"active": true, "python": "/some/python"}));
    }

    #[cfg(unix)]
    #[test]
    fn configuring_interpreter_preserves_venv_link_and_active_state() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("demo");
        fs::create_dir(&root).unwrap();
        fs::write(root.join(MANIFEST_NAME), r#"{"id":"demo","entry":{"backend":{"type":"python"}},"dependencies":{"frontend":{"mode":"bundled"}}}"#).unwrap();
        let executable = dir.path().join("base-python");
        fs::write(&executable, "#!/bin/sh\nprintf '%s\n' \"$0\"\n").unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let venv = dir.path().join("venv/bin");
        fs::create_dir_all(&venv).unwrap();
        let interpreter = venv.join("python");
        std::os::unix::fs::symlink(&executable, &interpreter).unwrap();

        let mut settings = Settings::default();
        settings.plugins.enabled = true;
        settings.plugins.directories = vec![dir.path().to_path_buf()];
        let service = PluginService::new(&settings);
        service.activate("demo").unwrap();
        let status = service.configure_external_python("demo", interpreter.to_str().unwrap()).unwrap();
        assert_eq!(status["status"], "frontend_only");
        assert_eq!(status["frontend_mode"], "bundled");
        assert_eq!(status["external_python"], interpreter.to_str().unwrap());
        assert!(service.read_state(&root)["active"].as_bool().unwrap());
    }

    #[test]
    fn configure_external_python_rejects_non_executable_file_without_saving() {
        let dir = TempDir::new().unwrap();
        let plugin_root = dir.path().join("demo");
        fs::create_dir_all(&plugin_root).unwrap();
        fs::write(
            plugin_root.join(MANIFEST_NAME),
            r#"{"id":"demo","name":"Demo","version":"0.1.0","python_dependencies":{"mode":"external"}}"#,
        )
        .unwrap();
        let fake_py = dir.path().join("not-python.txt");
        fs::write(&fake_py, "hello world").unwrap();

        let mut settings = Settings::default();
        settings.plugins.enabled = true;
        settings.plugins.directories = vec![dir.path().to_path_buf()];
        let svc = PluginService::new(&settings);

        let err = svc
            .configure_external_python("demo", fake_py.to_str().unwrap())
            .unwrap_err();
        assert_eq!(err.code, "INVALID_PYTHON_PATH");
        assert!(!plugin_root.join(STATE_NAME).exists());
    }
}

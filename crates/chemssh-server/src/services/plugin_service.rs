use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{json, Value};

use crate::config::{get_install_root, Settings};
use crate::error::{AppError, AppResult};
use crate::security::normalize_with_real_prefix;

const MANIFEST_NAME: &str = "chemssh-plugin.json";
const STATE_NAME: &str = ".chemssh-plugin-state.json";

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
            return;
        }
        let mut map = BTreeMap::new();
        for base in &self.directories {
            let Ok(entries) = fs::read_dir(base) else { continue };
            for entry in entries.flatten() {
                let path = entry.path();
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
                let Some(id) = manifest
                    .get("id")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let frontend_entry = manifest
                    .pointer("/entry/frontend/path")
                    .and_then(|v| v.as_str())
                    .map(ToOwned::to_owned);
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
        if !self.enabled {
            return Vec::new();
        }
        let guard = self.plugins.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .values()
            .map(|p| self.plugin_summary(p))
            .collect()
    }

    pub fn activate(&self, plugin_id: &str) -> AppResult<Value> {
        let plugin = self.get_plugin(plugin_id)?;
        let mut state = self.read_state(&plugin.root);
        if let Some(obj) = state.as_object_mut() {
            obj.insert("active".into(), Value::Bool(true));
        }
        self.write_state(&plugin.root, &state)?;
        Ok(self.plugin_summary(&plugin))
    }

    pub fn deactivate(&self, plugin_id: &str) -> AppResult<Value> {
        let plugin = self.get_plugin(plugin_id)?;
        let mut state = self.read_state(&plugin.root);
        if let Some(obj) = state.as_object_mut() {
            obj.insert("active".into(), Value::Bool(false));
        }
        self.write_state(&plugin.root, &state)?;
        Ok(self.plugin_summary(&plugin))
    }

    pub fn dependency_status(&self, plugin_id: &str) -> AppResult<Value> {
        let plugin = self.get_plugin(plugin_id)?;
        let state = self.read_state(&plugin.root);
        let backend_type = plugin
            .manifest
            .pointer("/entry/backend/type")
            .and_then(|v| v.as_str())
            .unwrap_or("none");
        let python_deps = plugin.manifest.pointer("/dependencies/python").cloned();
        let frontend_mode = plugin
            .manifest
            .pointer("/dependencies/frontend/mode")
            .and_then(|v| v.as_str())
            .unwrap_or("none");
        let external_python = state
            .get("external_python")
            .and_then(|v| v.as_str())
            .map(ToOwned::to_owned);
        Ok(json!({
            "id": plugin.id,
            "runtime": "rust",
            "python_backend_supported": false,
            "backend_type": backend_type,
            "frontend_mode": frontend_mode,
            "python": python_deps,
            "external_python": external_python,
            "status": if backend_type == "python" { "frontend_only" } else { "ready" },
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
        let _plugin = self.get_plugin(plugin_id)?;
        Err(AppError::new(
            "PYTHON_PLUGINS_UNSUPPORTED",
            "In-process Python plugin dependency installation is removed in the Rust server.",
            axum::http::StatusCode::NOT_IMPLEMENTED,
        ))
    }

    pub fn configure_external_python(&self, plugin_id: &str, python: &str) -> AppResult<Value> {
        let plugin = self.get_plugin(plugin_id)?;
        let trimmed = python.trim();
        if trimmed.is_empty() || trimmed.contains('\0') {
            return Err(AppError::bad_request(
                "INVALID_PYTHON_PATH",
                "python path cannot be empty",
            ));
        }
        let mut state = self.read_state(&plugin.root);
        if let Some(obj) = state.as_object_mut() {
            obj.insert("external_python".into(), Value::String(trimmed.to_string()));
        }
        self.write_state(&plugin.root, &state)?;
        self.dependency_status(plugin_id)
    }

    pub fn asset_path(&self, plugin_id: &str, rel_asset: Option<&str>) -> AppResult<PathBuf> {
        let plugin = self.get_plugin(plugin_id)?;
        let default_entry = plugin
            .frontend_entry
            .as_deref()
            .unwrap_or("frontend/bundle/index.html");
        let requested = rel_asset
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(default_entry);
        if requested.contains('\0') || requested.starts_with('/') || requested.starts_with('\\') {
            return Err(AppError::bad_request("INVALID_ASSET_PATH", "Invalid asset path"));
        }
        let base_dir = if let Some(entry) = rel_asset.filter(|s| !s.trim().is_empty()) {
            let _ = entry;
            let entry_path = Path::new(default_entry);
            entry_path
                .parent()
                .map(|p| plugin.root.join(p))
                .unwrap_or_else(|| plugin.root.clone())
        } else {
            plugin.root.clone()
        };
        let target = normalize_with_real_prefix(&base_dir.join(requested));
        if !crate::security::path_is_within(&target, &plugin.root) {
            return Err(AppError::forbidden(
                "FORBIDDEN_ASSET_PATH",
                "Plugin asset path escapes plugin directory",
            ));
        }
        if !target.is_file() {
            return Err(AppError::not_found("ASSET_NOT_FOUND", "Plugin asset not found"));
        }
        Ok(target)
    }

    fn get_plugin(&self, plugin_id: &str) -> AppResult<DiscoveredPlugin> {
        let guard = self.plugins.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .get(plugin_id)
            .cloned()
            .ok_or_else(|| AppError::not_found("PLUGIN_NOT_FOUND", format!("Unknown plugin: {plugin_id}")))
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
        let frontend_url = plugin.frontend_entry.as_ref().map(|_| {
            format!("/api/plugins/{}/assets", plugin.id)
        });
        json!({
            "id": plugin.id,
            "name": plugin.manifest.get("name").cloned().unwrap_or(json!(plugin.id)),
            "version": plugin.manifest.get("version").cloned().unwrap_or(json!("0.0.0")),
            "description": plugin.manifest.get("description").cloned().unwrap_or(json!("")),
            "enabled": enabled,
            "active": active,
            "backend_type": backend_type,
            "backend_available": backend_type != "python",
            "frontend_url": frontend_url,
            "panels": plugin.manifest.get("panels").cloned().unwrap_or(json!([])),
            "file_manager": plugin.manifest.get("file_manager").cloned().unwrap_or(json!({})),
            "dependencies": plugin.manifest.get("dependencies").cloned().unwrap_or(json!({})),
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

    fn write_state(&self, root: &Path, state: &Value) -> AppResult<()> {
        let path = root.join(STATE_NAME);
        let bytes = serde_json::to_vec_pretty(state)
            .map_err(|e| AppError::internal("PLUGIN_STATE_ERROR", e.to_string()))?;
        fs::write(path, bytes)?;
        Ok(())
    }
}

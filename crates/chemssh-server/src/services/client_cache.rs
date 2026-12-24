use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use chrono::{DateTime, Duration, Utc};
use regex::Regex;
use serde_json::{json, Value};

use crate::config::{get_client_cache_root, Settings};
use crate::error::{AppError, AppResult};

static CLIENT_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_.-]{1,80}$").expect("valid regex"));
static CACHE_SCOPE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_.:-]{1,120}$").expect("valid regex"));

#[derive(Debug, Clone, Default)]
pub struct CleanupResult {
    pub scanned: usize,
    pub removed: usize,
    pub failed: usize,
}

#[derive(Debug, Clone)]
pub struct ClientCacheService {
    enabled: bool,
    root: PathBuf,
    cleanup_offline_days: i64,
    max_bytes: usize,
}

impl ClientCacheService {
    pub fn new(settings: &Settings) -> Self {
        Self {
            enabled: settings.client_cache.enabled,
            root: get_client_cache_root(settings),
            cleanup_offline_days: settings.client_cache.cleanup_offline_days as i64,
            max_bytes: settings.client_cache.max_file_size_kb.saturating_mul(1024),
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn read_cache(&self, client_id: &str, scope: &str) -> AppResult<Value> {
        self.ensure_enabled()?;
        let safe_scope = validate_scope(scope)?;
        let client_dir = self.client_dir(client_id)?;
        let cache_dir = self.scope_dir(&client_dir, safe_scope)?;
        let _ = self.touch_meta(client_id, &client_dir, false)?;
        let preferences =
            self.read_json(&cache_dir.join("preferences.json"), json!({ "version": 1 }))?;
        let boards = self.read_json(
            &cache_dir.join("boards.json"),
            json!({ "version": 1, "activeBoardId": Value::Null, "boards": [] }),
        )?;
        Ok(json!({
            "enabled": true,
            "client_id": client_id,
            "scope": safe_scope,
            "preferences": preferences,
            "boards": boards,
            "updated_at": iso_now(),
        }))
    }

    pub fn write_preferences(
        &self,
        client_id: &str,
        preferences: Value,
        scope: &str,
    ) -> AppResult<Value> {
        self.ensure_enabled()?;
        let safe_scope = validate_scope(scope)?;
        let client_dir = self.client_dir(client_id)?;
        let cache_dir = self.scope_dir(&client_dir, safe_scope)?;
        self.write_json(&cache_dir.join("preferences.json"), &preferences)?;
        let _ = self.touch_meta(client_id, &client_dir, true)?;
        self.read_cache(client_id, safe_scope)
    }

    pub fn write_boards(&self, client_id: &str, boards: Value, scope: &str) -> AppResult<Value> {
        self.ensure_enabled()?;
        let safe_scope = validate_scope(scope)?;
        let client_dir = self.client_dir(client_id)?;
        let cache_dir = self.scope_dir(&client_dir, safe_scope)?;
        self.write_json(&cache_dir.join("boards.json"), &boards)?;
        let _ = self.touch_meta(client_id, &client_dir, true)?;
        self.read_cache(client_id, safe_scope)
    }

    pub fn heartbeat(&self, client_id: &str) -> AppResult<Value> {
        self.ensure_enabled()?;
        let client_dir = self.client_dir(client_id)?;
        let meta = self.touch_meta(client_id, &client_dir, false)?;
        let last_seen = meta
            .get("last_seen_at")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        Ok(json!({
            "client_id": client_id,
            "last_seen_at": last_seen,
        }))
    }

    pub fn clear_cache(&self, client_id: &str) -> AppResult<Value> {
        self.ensure_enabled()?;
        let client_dir = self.client_dir_path(client_id)?;
        let mut removed = false;
        if client_dir.exists() {
            fs::remove_dir_all(&client_dir)?;
            removed = true;
        }
        Ok(json!({
            "success": true,
            "client_id": client_id,
            "removed": removed,
        }))
    }

    pub fn cleanup_stale_clients(&self) -> CleanupResult {
        let mut result = CleanupResult::default();
        if !self.enabled || !self.root.exists() {
            return result;
        }
        let cutoff = Utc::now() - Duration::days(self.cleanup_offline_days);
        let Ok(entries) = fs::read_dir(&self.root) else {
            return result;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if validate_client_id(name).is_err() {
                continue;
            }
            result.scanned += 1;
            if !self.is_stale(&path, cutoff) {
                continue;
            }
            match fs::remove_dir_all(&path) {
                Ok(_) => result.removed += 1,
                Err(_) => result.failed += 1,
            }
        }
        result
    }

    fn ensure_enabled(&self) -> AppResult<()> {
        if !self.enabled {
            return Err(AppError::not_found(
                "CLIENT_CACHE_DISABLED",
                "Client cache is disabled",
            ));
        }
        Ok(())
    }

    fn client_dir_path(&self, client_id: &str) -> AppResult<PathBuf> {
        let id = validate_client_id(client_id)?;
        Ok(self.root.join(id))
    }

    fn client_dir(&self, client_id: &str) -> AppResult<PathBuf> {
        let dir = self.client_dir_path(client_id)?;
        fs::create_dir_all(&dir)?;
        Ok(dir)
    }

    fn scope_dir(&self, client_dir: &Path, scope: &str) -> AppResult<PathBuf> {
        let safe_scope = validate_scope(scope)?;
        if safe_scope == "default" {
            return Ok(client_dir.to_path_buf());
        }
        let dir = client_dir.join("scopes").join(safe_scope);
        fs::create_dir_all(&dir)?;
        Ok(dir)
    }

    fn touch_meta(&self, client_id: &str, client_dir: &Path, saved: bool) -> AppResult<Value> {
        let path = client_dir.join("meta.json");
        let now = iso_now();
        let mut meta = self.read_json(
            &path,
            json!({
                "client_id": client_id,
                "created_at": now,
                "last_seen_at": now,
                "last_saved_at": Value::Null,
            }),
        )?;
        if !meta.is_object() {
            meta = json!({});
        }
        let obj = meta.as_object_mut().expect("object");
        obj.insert("client_id".into(), Value::String(client_id.to_string()));
        obj.entry("created_at")
            .or_insert_with(|| Value::String(now.clone()));
        obj.entry("last_saved_at").or_insert(Value::Null);
        obj.insert("last_seen_at".into(), Value::String(now.clone()));
        if saved {
            obj.insert("last_saved_at".into(), Value::String(now));
        }
        self.write_json(&path, &meta)?;
        Ok(meta)
    }

    fn read_json(&self, path: &Path, default: Value) -> AppResult<Value> {
        let meta = match fs::metadata(path) {
            Ok(m) => m,
            Err(_) => return Ok(default),
        };
        if meta.len() > self.max_bytes as u64 {
            return Err(AppError::payload_too_large(
                "CLIENT_CACHE_TOO_LARGE",
                "Client cache file is too large",
            ));
        }
        let Ok(raw) = fs::read_to_string(path) else {
            return Ok(default);
        };
        Ok(serde_json::from_str(&raw)
            .ok()
            .filter(|v: &Value| v.is_object())
            .unwrap_or(default))
    }

    fn write_json(&self, path: &Path, value: &Value) -> AppResult<()> {
        let encoded = serde_json::to_vec(value)
            .map_err(|e| AppError::internal("CACHE_ENCODE_ERROR", e.to_string()))?;
        if encoded.len() > self.max_bytes {
            return Err(AppError::payload_too_large(
                "CLIENT_CACHE_TOO_LARGE",
                format!(
                    "Client cache payload exceeds {} bytes limit",
                    self.max_bytes
                ),
            ));
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension(format!("tmp.{}", uuid::Uuid::new_v4().simple()));
        fs::write(&tmp, &encoded)?;
        fs::rename(&tmp, path)?;
        Ok(())
    }

    fn is_stale(&self, client_dir: &Path, cutoff: DateTime<Utc>) -> bool {
        let meta = self
            .read_json(&client_dir.join("meta.json"), json!({}))
            .unwrap_or_else(|_| json!({}));
        let ts = meta
            .get("last_seen_at")
            .and_then(|v| v.as_str())
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc));
        match ts {
            Some(dt) => dt < cutoff,
            None => fs::metadata(client_dir)
                .and_then(|m| m.modified())
                .map(|m| DateTime::<Utc>::from(m) < cutoff)
                .unwrap_or(false),
        }
    }
}

pub fn validate_client_id(client_id: &str) -> AppResult<&str> {
    if !CLIENT_ID_RE.is_match(client_id) || client_id == "." || client_id == ".." {
        return Err(AppError::bad_request(
            "INVALID_CLIENT_ID",
            "client_id must match ^[A-Za-z0-9_.-]{1,80}$",
        ));
    }
    Ok(client_id)
}

pub fn validate_scope(scope: &str) -> AppResult<&str> {
    let trimmed = scope.trim();
    if trimmed.is_empty() {
        return Ok("default");
    }
    if !CACHE_SCOPE_RE.is_match(trimmed) || trimmed == "." || trimmed == ".." {
        return Err(AppError::bad_request(
            "INVALID_CLIENT_CACHE_SCOPE",
            "Invalid client cache scope",
        ));
    }
    Ok(trimmed)
}

fn iso_now() -> String {
    Utc::now().to_rfc3339()
}

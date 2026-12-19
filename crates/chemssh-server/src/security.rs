use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;

use crate::config::{expand_user_path, resolve_lexical_or_real};
use crate::error::{AppError, AppResult};

static SCRIPT_NAME_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9._-]+$").expect("valid regex"));
static JOB_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_.-]+$").expect("valid regex"));
static WINDOWS_ABSOLUTE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:[A-Za-z]:[\\/]|[\\/]{2}[^\\/])").expect("valid regex"));

const OUTSIDE_ROOT_HINT: &str =
    "To allow access outside workspace root, set workspace.allow_outside_root: true in config.yaml.";

#[derive(Debug, Clone)]
pub struct WorkspaceSecurity {
    pub root: PathBuf,
    root_platform: Option<&'static str>,
    pub allow_outside_root: bool,
}

impl WorkspaceSecurity {
    pub fn new(root: impl AsRef<Path>, allow_outside_root: bool) -> Self {
        let raw_root = root.as_ref().to_string_lossy().to_string();
        let initial_platform = absolute_path_platform(&raw_root);
        let resolved = resolve_lexical_or_real(root.as_ref());
        let resolved_platform = absolute_path_platform(&resolved.to_string_lossy());
        Self {
            root: resolved,
            root_platform: initial_platform.or(resolved_platform),
            allow_outside_root,
        }
    }

    pub fn resolve_path(&self, raw_path: Option<&str>) -> AppResult<PathBuf> {
        self.resolve_path_with_symlink(raw_path, true)
    }

    pub fn resolve_path_with_symlink(
        &self,
        raw_path: Option<&str>,
        follow_final_symlink: bool,
    ) -> AppResult<PathBuf> {
        let Some(raw) = raw_path else {
            return Ok(self.root.clone());
        };
        let raw_value = raw.trim();
        if raw_value.is_empty() {
            return Ok(self.root.clone());
        }
        if raw_value.contains('\0') {
            return Err(AppError::bad_request(
                "INVALID_PATH",
                "Path contains null byte",
            ));
        }

        let path_platform = absolute_path_platform(raw_value);
        if let (Some(pp), Some(rp)) = (path_platform, self.root_platform)
            && pp != rp
        {
            return Err(AppError::bad_request(
                "INVALID_PATH_PLATFORM",
                format!("Path platform does not match workspace root: {raw}"),
            ));
        }

        let expanded = expand_user_path(Path::new(raw_value));
        let candidate = if expanded.is_absolute() {
            expanded
        } else {
            self.root.join(expanded)
        };

        let resolved = if follow_final_symlink || must_follow_final_component(raw_value, &candidate)
        {
            normalize_with_real_prefix(&candidate)
        } else {
            let parent = candidate.parent().unwrap_or(Path::new("/"));
            let name = candidate.file_name().unwrap_or_default();
            normalize_with_real_prefix(parent).join(name)
        };

        if !self.is_within_root(&resolved) {
            return Err(AppError::forbidden(
                "FORBIDDEN_PATH",
                format!("Path is outside workspace root: {raw}. {OUTSIDE_ROOT_HINT}"),
            ));
        }
        Ok(resolved)
    }

    pub fn is_within_root(&self, path: &Path) -> bool {
        if self.allow_outside_root {
            return true;
        }
        path.starts_with(&self.root)
    }

    pub fn is_allowed(&self, path: &Path) -> bool {
        if self.allow_outside_root {
            return true;
        }
        let resolved = normalize_with_real_prefix(path);
        resolved.starts_with(&self.root)
    }

    pub fn validate_child_name(&self, name: &str, field: &str) -> AppResult<String> {
        if name.is_empty()
            || name == "."
            || name == ".."
            || name.contains('/')
            || name.contains('\\')
            || name.contains('\0')
        {
            return Err(AppError::bad_request(
                "INVALID_NAME",
                format!("Invalid {field}: {name}"),
            ));
        }
        if !SCRIPT_NAME_RE.is_match(name) {
            return Err(AppError::bad_request(
                "INVALID_NAME",
                format!("{field} may contain only letters, numbers, dot, underscore and dash"),
            ));
        }
        Ok(name.to_string())
    }

    pub fn resolve_child(&self, directory: &str, name: &str, field: &str) -> AppResult<PathBuf> {
        let base = self.resolve_path(Some(directory))?;
        let safe = self.validate_child_name(name, field)?;
        let child = normalize_with_real_prefix(&base.join(&safe));
        if !self.is_allowed(&child) {
            return Err(AppError::forbidden(
                "FORBIDDEN_PATH",
                format!("Path is outside workspace root: {name}. {OUTSIDE_ROOT_HINT}"),
            ));
        }
        Ok(child)
    }

    pub fn relative_display(&self, path: &Path) -> String {
        if let Ok(rel) = path.strip_prefix(&self.root) {
            let s = rel.to_string_lossy();
            if s.is_empty() {
                ".".to_string()
            } else {
                s.to_string()
            }
        } else {
            path.to_string_lossy().to_string()
        }
    }
}

pub fn validate_script_name(script: &str) -> AppResult<&str> {
    if script.is_empty()
        || script.contains('/')
        || script.contains('\\')
        || script.contains('\0')
    {
        return Err(AppError::bad_request(
            "INVALID_SCRIPT",
            "script must be a file name, not a path",
        ));
    }
    if !SCRIPT_NAME_RE.is_match(script) {
        return Err(AppError::bad_request(
            "INVALID_SCRIPT",
            "script may contain only letters, numbers, dot, underscore and dash",
        ));
    }
    Ok(script)
}

pub fn validate_job_id(job_id: &str) -> AppResult<&str> {
    if job_id.is_empty() || !JOB_ID_RE.is_match(job_id) {
        return Err(AppError::bad_request(
            "INVALID_JOB_ID",
            format!("Invalid job id: {job_id}"),
        ));
    }
    Ok(job_id)
}

pub fn absolute_path_platform(value: &str) -> Option<&'static str> {
    if WINDOWS_ABSOLUTE_RE.is_match(value) {
        Some("windows")
    } else if value.starts_with('/') {
        Some("posix")
    } else {
        None
    }
}

fn must_follow_final_component(raw_value: &str, candidate: &Path) -> bool {
    let trimmed = raw_value.trim_end_matches(['/', '\\']);
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.ends_with("/.")
        || trimmed.ends_with("\\.")
        || trimmed.ends_with("/..")
        || trimmed.ends_with("\\..")
    {
        return true;
    }
    matches!(
        candidate.components().next_back(),
        None | Some(Component::CurDir | Component::ParentDir | Component::RootDir)
    )
}

/// Resolves symlinks along existing prefixes and lexically collapses `.` / `..` on any missing tail.
pub fn normalize_with_real_prefix(path: &Path) -> PathBuf {
    let lexical = lexical_normalize(path);
    if let Ok(real) = std::fs::canonicalize(&lexical) {
        return real;
    }
    // Check raw path as well in case `..` crossed a symlink.
    if let Ok(real) = std::fs::canonicalize(path) {
        return real;
    }
    let mut existing = lexical.as_path();
    let mut tail = Vec::new();
    while !existing.exists() && std::fs::symlink_metadata(existing).is_err() {
        if let Some(name) = existing.file_name() {
            tail.push(name.to_os_string());
        } else {
            break;
        }
        match existing.parent() {
            Some(p) if !p.as_os_str().is_empty() => existing = p,
            _ => break,
        }
    }
    // Handle broken final symlink cleanly: canonicalize its parent, keep leaf name.
    let base = if existing.symlink_metadata().map(|m| m.file_type().is_symlink()).unwrap_or(false)
        && !existing.exists()
    {
        let parent = existing.parent().unwrap_or(Path::new("/"));
        let name = existing.file_name().unwrap_or_default();
        std::fs::canonicalize(parent)
            .unwrap_or_else(|_| parent.to_path_buf())
            .join(name)
    } else {
        std::fs::canonicalize(existing).unwrap_or_else(|_| existing.to_path_buf())
    };
    let mut out = base;
    for part in tail.into_iter().rev() {
        out.push(part);
    }
    out
}

pub fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

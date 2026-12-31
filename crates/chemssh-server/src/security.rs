use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;

use crate::config::{expand_user_path, resolve_lexical_or_real, strip_windows_verbatim_prefix};
use crate::error::{AppError, AppResult};

static SCRIPT_NAME_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9._-]+$").expect("valid regex"));
// Numeric PBS identifiers (including array parent/subjob/range) and Slurm
// job IDs (including indexed/grouped arrays). Reject option-like IDs and
// bracket expressions outside either scheduler's documented syntax.
static JOB_ID_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:[0-9]+(?:\[(?:[0-9]+(?:-[0-9]+(?::[0-9]+)?)?)?\])?(?:\.[A-Za-z0-9][A-Za-z0-9_.-]*)?|[0-9]+_(?:[0-9]+|\[[0-9]+(?:-[0-9]+)?(?:,[0-9]+(?:-[0-9]+)?)*\])(?:\.[A-Za-z0-9][A-Za-z0-9_.-]*)?)$").expect("valid regex")
});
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
        let raw_value = raw;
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
        path_is_within(path, &self.root)
    }

    pub fn is_allowed(&self, path: &Path) -> bool {
        if self.allow_outside_root {
            return true;
        }
        let resolved = normalize_with_real_prefix(path);
        path_is_within(&resolved, &self.root)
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
        #[cfg(windows)]
        if is_windows_invalid_filename(name) {
            return Err(AppError::bad_request(
                "INVALID_NAME",
                format!("Invalid Windows {field}: {name}"),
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
        let norm_path = strip_windows_verbatim_prefix(path);
        let norm_root = strip_windows_verbatim_prefix(&self.root);
        if let Ok(rel) = norm_path.strip_prefix(&norm_root) {
            let s = rel.to_string_lossy();
            if s.is_empty() {
                ".".to_string()
            } else {
                s.to_string()
            }
        } else {
            norm_path.to_string_lossy().to_string()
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
    let trimmed = raw_value.trim_end_matches(std::path::is_separator);
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.ends_with("/.")
        || (cfg!(windows) && trimmed.ends_with("\\."))
        || trimmed.ends_with("/..")
        || (cfg!(windows) && trimmed.ends_with("\\.."))
    {
        return true;
    }
    matches!(
        candidate.components().next_back(),
        None | Some(Component::CurDir | Component::ParentDir | Component::RootDir)
    )
}

pub fn path_is_within(path: &Path, root: &Path) -> bool {
    let p_norm = strip_windows_verbatim_prefix(path);
    let r_norm = strip_windows_verbatim_prefix(root);
    #[cfg(windows)]
    {
        if let (Some(ps), Some(rs)) = (p_norm.to_str(), r_norm.to_str()) {
            return path_is_within_windows_str(ps, rs);
        }
    }
    p_norm.starts_with(&r_norm)
}

#[cfg(any(windows, test))]
pub fn path_is_within_windows_str(path: &str, root: &str) -> bool {
    use crate::config::strip_windows_verbatim_str;

    fn split_win_components(s: &str) -> Vec<String> {
        let stripped = strip_windows_verbatim_str(s).unwrap_or_else(|| s.to_string());
        let normalized = stripped.replace('/', "\\");
        let is_unc = normalized.starts_with(r"\\");
        let raw_parts: Vec<String> = normalized
            .split('\\')
            .filter(|part| !part.is_empty() && *part != ".")
            .map(|part| part.to_lowercase())
            .collect();
        let (root_len, initial): (usize, Vec<String>) = if is_unc && raw_parts.len() >= 2 {
            let mut out = Vec::with_capacity(raw_parts.len() - 1);
            out.push(format!(r"\\{}\{}", raw_parts[0], raw_parts[1]));
            (1, out)
        } else if raw_parts
            .first()
            .is_some_and(|p| p.len() == 2 && p.as_bytes()[0].is_ascii_alphabetic() && p.as_bytes()[1] == b':')
        {
            (1, vec![raw_parts[0].clone()])
        } else {
            (0, Vec::new())
        };
        let start = if is_unc && raw_parts.len() >= 2 {
            2
        } else if root_len == 1 {
            1
        } else {
            0
        };
        let mut out = initial;
        for part in &raw_parts[start..] {
            if part == ".." {
                if out.len() > root_len {
                    out.pop();
                }
            } else {
                out.push(part.clone());
            }
        }
        out
    }

    let p_parts = split_win_components(path);
    let r_parts = split_win_components(root);
    if r_parts.is_empty() || p_parts.len() < r_parts.len() {
        return false;
    }
    p_parts[..r_parts.len()] == r_parts[..]
}

pub fn is_windows_invalid_filename(name: &str) -> bool {
    if name.ends_with('.') || name.ends_with(' ') {
        return true;
    }
    if name
        .chars()
        .any(|c| matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || (c as u32) < 0x20)
    {
        return true;
    }
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON"
            | "CONIN$"
            | "CONOUT$"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "COM¹"
            | "COM²"
            | "COM³"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
            | "LPT¹"
            | "LPT²"
            | "LPT³"
    )
}

/// Resolves symlinks along existing prefixes and lexically collapses `.` / `..` on any missing tail.
pub fn normalize_with_real_prefix(path: &Path) -> PathBuf {
    let lexical = lexical_normalize(&strip_windows_verbatim_prefix(path));
    if let Ok(real) = std::fs::canonicalize(&lexical) {
        return strip_windows_verbatim_prefix(&real);
    }
    // Check raw path as well in case `..` crossed a symlink.
    if let Ok(real) = std::fs::canonicalize(path) {
        return strip_windows_verbatim_prefix(&real);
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
            .map(|p| strip_windows_verbatim_prefix(&p))
            .unwrap_or_else(|_| strip_windows_verbatim_prefix(parent))
            .join(name)
    } else {
        std::fs::canonicalize(existing)
            .map(|p| strip_windows_verbatim_prefix(&p))
            .unwrap_or_else(|_| strip_windows_verbatim_prefix(existing))
    };
    let mut out = base;
    for part in tail.into_iter().rev() {
        out.push(part);
    }
    strip_windows_verbatim_prefix(&out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_containment_handles_verbatim_and_case() {
        assert!(path_is_within_windows_str(
            r"\\?\C:\Work\Sub\file.xyz",
            r"c:\work"
        ));
        assert!(path_is_within_windows_str(
            r"C:/work/sub",
            r"\\?\C:\Work"
        ));
        assert!(!path_is_within_windows_str(
            r"C:\workspace\file",
            r"C:\work"
        ));
        assert!(path_is_within_windows_str(
            r"\\?\UNC\Server\Share\proj\a",
            r"\\server\share\proj"
        ));
        assert!(path_is_within_windows_str(
            r"C:\Work\Übung\file.xyz",
            r"c:\work\übung"
        ));
        assert!(!path_is_within_windows_str(
            r"C:\work\..\outside",
            r"C:\work"
        ));
        assert!(!path_is_within_windows_str(
            r"\\server\share\proj\..\..\other",
            r"\\server\share\proj"
        ));
    }

    #[test]
    fn windows_invalid_filename_checks_reserved_and_trailing() {
        assert!(is_windows_invalid_filename("CON"));
        assert!(is_windows_invalid_filename("CONIN$"));
        assert!(is_windows_invalid_filename("conout$.txt"));
        assert!(is_windows_invalid_filename("nul.txt"));
        assert!(is_windows_invalid_filename("COM1"));
        assert!(is_windows_invalid_filename("COM¹.txt"));
        assert!(is_windows_invalid_filename("lpt³"));
        assert!(is_windows_invalid_filename("foo."));
        assert!(is_windows_invalid_filename("foo "));
        assert!(is_windows_invalid_filename("bad:name"));
        assert!(!is_windows_invalid_filename("calc.inp"));
        assert!(!is_windows_invalid_filename("console.log"));
    }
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

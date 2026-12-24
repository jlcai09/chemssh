use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

fn deserialize_yaml_bool<'de, D>(deserializer: D) -> std::result::Result<bool, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let val = serde_yaml_ng::Value::deserialize(deserializer)?;
    match val {
        serde_yaml_ng::Value::Bool(b) => Ok(b),
        serde_yaml_ng::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(i != 0)
            } else {
                Err(serde::de::Error::custom(format!("invalid boolean number: {n}")))
            }
        }
        serde_yaml_ng::Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "on" | "yes" | "y" | "1" => Ok(true),
            "false" | "off" | "no" | "n" | "0" => Ok(false),
            _ => Err(serde::de::Error::custom(format!("invalid boolean string: {s:?}"))),
        },
        other => Err(serde::de::Error::custom(format!("expected boolean, got {other:?}"))),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    pub host: String,
    pub port: u16,
    #[serde(deserialize_with = "deserialize_yaml_bool")]
    pub debug: bool,
    pub idle_shutdown_seconds: u64,
    pub cors_origins: Vec<String>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            host: "127.0.0.1".to_string(),
            port: 8888,
            debug: false,
            idle_shutdown_seconds: 0,
            cors_origins: vec![
                "http://127.0.0.1:5173".to_string(),
                "http://localhost:5173".to_string(),
            ],
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WorkspaceConfig {
    pub root: PathBuf,
    #[serde(deserialize_with = "deserialize_yaml_bool")]
    pub allow_outside_root: bool,
    #[serde(deserialize_with = "deserialize_yaml_bool")]
    pub allow_delete: bool,
    pub max_upload_size_mb: u64,
    pub max_read_size_mb: u64,
}

impl Default for WorkspaceConfig {
    fn default() -> Self {
        Self {
            root: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
            allow_outside_root: false,
            allow_delete: true,
            max_upload_size_mb: 500,
            max_read_size_mb: 5,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SchedulerConfig {
    #[serde(rename = "type")]
    pub kind: String,
}

impl Default for SchedulerConfig {
    fn default() -> Self {
        Self {
            kind: "auto".to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AseViewerConfig {
    #[serde(deserialize_with = "deserialize_yaml_bool")]
    pub enabled: bool,
    #[serde(deserialize_with = "deserialize_yaml_bool")]
    pub prefer_binary: bool,
    pub json_round_digits: usize,
    pub max_atoms: usize,
    pub max_frames: usize,
    pub max_indexed_frames: usize,
    pub flashtraj_cache_chunks: usize,
    pub flashtraj_cache_max_mb: usize,
    pub flashtraj_num_threads: usize,
    pub binary_chunk_frames: usize,
    pub stream_chunk_frames: usize,
    pub max_chunk_size_mb: usize,
}

impl Default for AseViewerConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            prefer_binary: true,
            json_round_digits: 6,
            max_atoms: 200_000,
            max_frames: 2_000,
            max_indexed_frames: 10_000_000,
            flashtraj_cache_chunks: 4,
            flashtraj_cache_max_mb: 32,
            flashtraj_num_threads: 2,
            binary_chunk_frames: 128,
            stream_chunk_frames: 256,
            max_chunk_size_mb: 8,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ViewerConfig {
    pub max_file_size_mb: u64,
    pub ase: AseViewerConfig,
}

impl Default for ViewerConfig {
    fn default() -> Self {
        Self {
            max_file_size_mb: 50,
            ase: AseViewerConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SecurityConfig {
    #[serde(deserialize_with = "deserialize_yaml_bool")]
    pub enable_token: bool,
    pub token: String,
}

impl Default for SecurityConfig {
    fn default() -> Self {
        Self {
            enable_token: false,
            token: "change-me".to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LogConfig {
    pub default_tail_lines: usize,
    pub max_tail_lines: usize,
    pub max_tail_bytes_mb: u64,
}

impl Default for LogConfig {
    fn default() -> Self {
        Self {
            default_tail_lines: 20,
            max_tail_lines: 100,
            max_tail_bytes_mb: 5,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TerminalConfig {
    #[serde(deserialize_with = "deserialize_yaml_bool")]
    pub enabled: bool,
    pub shell: Option<String>,
    pub max_sessions: usize,
    pub default_rows: u16,
    pub default_cols: u16,
    #[serde(deserialize_with = "deserialize_yaml_bool")]
    pub allow_sync_cwd: bool,
    #[serde(deserialize_with = "deserialize_yaml_bool")]
    pub load_bash_profile: bool,
}

impl Default for TerminalConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            shell: None,
            max_sessions: 4,
            default_rows: 30,
            default_cols: 120,
            allow_sync_cwd: true,
            load_bash_profile: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct BrotliConfig {
    #[serde(deserialize_with = "deserialize_yaml_bool")]
    pub enabled: bool,
    pub level: u32,
}

impl Default for BrotliConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            level: 1,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct CompressionConfig {
    pub brotli: BrotliConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PluginsConfig {
    #[serde(deserialize_with = "deserialize_yaml_bool")]
    pub enabled: bool,
    pub directories: Vec<PathBuf>,
}

impl Default for PluginsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            directories: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ClientCacheConfig {
    #[serde(deserialize_with = "deserialize_yaml_bool")]
    pub enabled: bool,
    pub directory: Option<PathBuf>,
    pub cleanup_offline_days: u64,
    pub max_file_size_kb: usize,
}

impl Default for ClientCacheConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            directory: None,
            cleanup_offline_days: 14,
            max_file_size_kb: 512,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Settings {
    pub server: ServerConfig,
    pub workspace: WorkspaceConfig,
    pub scheduler: SchedulerConfig,
    pub viewer: ViewerConfig,
    pub security: SecurityConfig,
    pub logs: LogConfig,
    pub terminal: TerminalConfig,
    pub compression: CompressionConfig,
    pub plugins: PluginsConfig,
    pub client_cache: ClientCacheConfig,
}

pub fn is_windows_absolute_str(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        return true;
    }
    if (s.starts_with(r"\\") || s.starts_with("//")) && s.len() > 2 {
        let third = bytes[2];
        return third != b'\\' && third != b'/';
    }
    false
}

/// Converts Windows verbatim prefixes (`\\?\C:\...`, `\\?\UNC\server\share\...`) to ordinary paths.
pub fn strip_windows_verbatim_str(s: &str) -> Option<String> {
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        return Some(format!(r"\\{rest}"));
    }
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        let bytes = rest.as_bytes();
        if bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && (bytes[2] == b'\\' || bytes[2] == b'/')
        {
            return Some(rest.to_string());
        }
    }
    None
}

pub fn strip_windows_verbatim_prefix(path: &Path) -> PathBuf {
    if let Some(s) = path.to_str()
        && let Some(stripped) = strip_windows_verbatim_str(s)
    {
        return PathBuf::from(stripped);
    }
    path.to_path_buf()
}

#[cfg(any(windows, test))]
fn select_windows_home_dir(
    userprofile: Option<std::ffi::OsString>,
    homedrive: Option<std::ffi::OsString>,
    homepath: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    if let Some(profile) = userprofile.filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(profile));
    }
    if let (Some(drive), Some(path)) = (
        homedrive.filter(|v| !v.is_empty()),
        homepath.filter(|v| !v.is_empty()),
    ) {
        let mut combined = drive;
        combined.push(path);
        if combined.to_str().is_some_and(is_windows_absolute_str) {
            return Some(PathBuf::from(combined));
        }
    }
    if let Some(h) = home.filter(|v| !v.is_empty())
        && h.to_str().is_some_and(is_windows_absolute_str)
    {
        return Some(PathBuf::from(h));
    }
    None
}

pub fn home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        select_windows_home_dir(
            std::env::var_os("USERPROFILE"),
            std::env::var_os("HOMEDRIVE"),
            std::env::var_os("HOMEPATH"),
            std::env::var_os("HOME"),
        )
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    }
}

pub fn expand_user_path(path: &Path) -> PathBuf {
    if let Some(s) = path.to_str() {
        if s == "~" {
            if let Some(home) = home_dir() {
                return home;
            }
        } else if let Some(rest) = s.strip_prefix("~/").or_else(|| {
            if cfg!(windows) {
                s.strip_prefix("~\\")
            } else {
                None
            }
        }) {
            if let Some(home) = home_dir() {
                return home.join(rest);
            }
        }
    }
    path.to_path_buf()
}

pub fn resolve_lexical_or_real(path: &Path) -> PathBuf {
    let expanded = expand_user_path(path);
    let abs = if expanded.is_absolute() {
        expanded
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(expanded)
    };
    if let Ok(real) = std::fs::canonicalize(&abs) {
        return strip_windows_verbatim_prefix(&real);
    }
    // Walk up until an existing ancestor can be canonicalized, then re-attach tail.
    let mut existing = abs.as_path();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    while !existing.exists() {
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
    let mut base = std::fs::canonicalize(existing)
        .map(|p| strip_windows_verbatim_prefix(&p))
        .unwrap_or_else(|_| strip_windows_verbatim_prefix(existing));
    for part in tail.into_iter().rev() {
        let s = part.to_string_lossy();
        if s == "." {
            continue;
        } else if s == ".." {
            base.pop();
        } else {
            base.push(part);
        }
    }
    base
}

fn env_truthy(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on" | "debug"
    )
}

pub fn get_install_root() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        // When run from target/debug/chemssh or target/release/chemssh, repo root is parents[2].
        let mut cur = exe.parent();
        for _ in 0..4 {
            if let Some(dir) = cur {
                if dir.join("frontend").join("dist").is_dir() || dir.join("plugins").is_dir() {
                    return dir.to_path_buf();
                }
                cur = dir.parent();
            }
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

pub fn get_client_cache_root(settings: &Settings) -> PathBuf {
    settings
        .client_cache
        .directory
        .clone()
        .unwrap_or_else(|| get_install_root().join("cache"))
}

impl Settings {
    pub fn load(config_path: Option<&Path>, workspace_root: Option<&Path>) -> Result<Self> {
        let mut settings = if let Some(path) = config_path {
            let resolved = resolve_lexical_or_real(path);
            let raw = std::fs::read_to_string(&resolved)
                .with_context(|| format!("Failed to read config file: {}", resolved.display()))?;
            let value: serde_yaml_ng::Value = serde_yaml_ng::from_str(&raw)
                .with_context(|| format!("Failed to parse YAML config: {}", resolved.display()))?;
            if value.is_null() {
                Self::default()
            } else if value.is_mapping() {
                serde_yaml_ng::from_value(value)
                    .with_context(|| format!("Invalid config schema in {}", resolved.display()))?
            } else {
                bail!("Config file must contain a YAML mapping: {}", resolved.display());
            }
        } else {
            Self::default()
        };

        let env_root = std::env::var("CHEMSSH_WORKSPACE")
            .ok()
            .filter(|s| !s.trim().is_empty());
        if let Some(root) = workspace_root {
            settings.workspace.root = root.to_path_buf();
        } else if let Some(root) = env_root {
            settings.workspace.root = PathBuf::from(root);
        }

        if let Ok(env_debug) = std::env::var("CHEMSSH_DEBUG")
            && !env_debug.trim().is_empty()
        {
            settings.server.debug = env_truthy(&env_debug);
        }

        settings.normalize_and_validate()?;
        Ok(settings)
    }

    pub fn normalize_and_validate(&mut self) -> Result<()> {
        self.workspace.root = resolve_lexical_or_real(&self.workspace.root);
        self.scheduler.kind = self.scheduler.kind.trim().to_ascii_lowercase();
        if !matches!(self.scheduler.kind.as_str(), "auto" | "slurm" | "pbs") {
            bail!("scheduler.type must be one of: auto, slurm, pbs");
        }
        if self.security.enable_token && self.security.token.is_empty() {
            bail!("security.token cannot be empty when security.enable_token is True");
        }
        self.viewer.ase.json_round_digits = self.viewer.ase.json_round_digits.min(8);
        self.viewer.ase.binary_chunk_frames = self.viewer.ase.binary_chunk_frames.clamp(1, 512);
        self.viewer.ase.stream_chunk_frames = self.viewer.ase.stream_chunk_frames.clamp(1, 512);
        self.viewer.ase.max_chunk_size_mb = self.viewer.ase.max_chunk_size_mb.clamp(1, 64);
        self.viewer.ase.max_indexed_frames = self.viewer.ase.max_indexed_frames.max(1);
        self.compression.brotli.level = self.compression.brotli.level.clamp(1, 11);
        self.client_cache.cleanup_offline_days = self.client_cache.cleanup_offline_days.max(1);
        self.client_cache.max_file_size_kb = self.client_cache.max_file_size_kb.max(16);
        self.terminal.shell = self
            .terminal
            .shell
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        if let Some(dir) = &self.client_cache.directory {
            self.client_cache.directory = Some(resolve_lexical_or_real(dir));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_windows_verbatim_prefixes() {
        assert_eq!(
            strip_windows_verbatim_str(r"\\?\C:\Users\demo"),
            Some(r"C:\Users\demo".to_string())
        );
        assert_eq!(
            strip_windows_verbatim_str(r"\\?\UNC\server\share\work"),
            Some(r"\\server\share\work".to_string())
        );
        assert_eq!(strip_windows_verbatim_str(r"C:\Users\demo"), None);
        assert_eq!(strip_windows_verbatim_str("/home/demo"), None);
    }

    #[test]
    fn windows_home_prefers_native_vars_over_posix_home() {
        let picked = select_windows_home_dir(
            Some("C:\\Users\\alice".into()),
            Some("C:".into()),
            Some("\\Users\\fallback".into()),
            Some("/home/alice".into()),
        );
        assert_eq!(picked, Some(PathBuf::from(r"C:\Users\alice")));

        let fallback_drive = select_windows_home_dir(
            None,
            Some("D:".into()),
            Some("\\home\\bob".into()),
            Some("/home/bob".into()),
        );
        assert_eq!(fallback_drive, Some(PathBuf::from(r"D:\home\bob")));

        let malformed_drive_relative = select_windows_home_dir(
            None,
            Some("D:".into()),
            Some("home\\bob".into()),
            None,
        );
        assert_eq!(malformed_drive_relative, None);

        let ignore_posix = select_windows_home_dir(None, None, None, Some("/home/msys".into()));
        assert_eq!(ignore_posix, None);

        let allow_native_home =
            select_windows_home_dir(None, None, None, Some(r"C:\Users\native".into()));
        assert_eq!(allow_native_home, Some(PathBuf::from(r"C:\Users\native")));
    }

    #[test]
    fn terminal_load_bash_profile_defaults_true_and_parses_bool() {
        let omitted: Settings = serde_yaml_ng::from_str("terminal:\n  enabled: true\n").unwrap();
        assert!(omitted.terminal.load_bash_profile);

        let disabled: Settings =
            serde_yaml_ng::from_str("terminal:\n  load_bash_profile: false\n").unwrap();
        assert!(!disabled.terminal.load_bash_profile);

        let enabled_str: Settings =
            serde_yaml_ng::from_str("terminal:\n  load_bash_profile: \"yes\"\n").unwrap();
        assert!(enabled_str.terminal.load_bash_profile);

        let disabled_str: Settings =
            serde_yaml_ng::from_str("terminal:\n  load_bash_profile: \"off\"\n").unwrap();
        assert!(!disabled_str.terminal.load_bash_profile);
    }
}

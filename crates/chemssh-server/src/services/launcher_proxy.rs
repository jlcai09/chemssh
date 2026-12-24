use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Read;
use std::net::{IpAddr, TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::time::Duration;

use serde_json::Value;
use url::Url;

pub const BRIDGE_VERSION: i64 = 1;
pub const BRIDGE_DIR_NAME: &str = ".chemssh-launcher";
pub const CONNECT_TIMEOUT: Duration = Duration::from_millis(500);
pub const MAX_BRIDGE_BYTES: usize = 64 * 1024;

const PROXY_URL_KEYS: &[&str] = &["http_proxy", "https_proxy", "all_proxy"];
pub const PROXY_ENV_KEYS: &[&str] = &[
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "no_proxy",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
];

#[derive(Debug, Clone)]
pub struct LauncherProxy {
    pub proxy_url: String,
    pub env: HashMap<String, String>,
}

pub fn bridge_path(port: u16, home: Option<PathBuf>) -> PathBuf {
    let base = home
        .or_else(crate::config::home_dir)
        .unwrap_or_else(|| {
            if cfg!(windows) {
                PathBuf::from(".")
            } else {
                PathBuf::from("/")
            }
        });
    base.join(BRIDGE_DIR_NAME)
        .join(format!("terminal-proxy-{port}.json"))
}

/// Fail-open launcher proxy bridge loader. Never logs file payload.
pub fn load_launcher_proxy(port: u16) -> Option<LauncherProxy> {
    load_launcher_proxy_from(port, None, CONNECT_TIMEOUT)
}

pub fn load_launcher_proxy_from(
    port: u16,
    home: Option<PathBuf>,
    timeout: Duration,
) -> Option<LauncherProxy> {
    let path = bridge_path(port, home);
    let file = open_regular_bridge_file(&path)?;
    let mut payload = Vec::with_capacity(MAX_BRIDGE_BYTES.min(4096));
    let mut handle = file.take((MAX_BRIDGE_BYTES + 1) as u64);
    handle.read_to_end(&mut payload).ok()?;
    if payload.len() > MAX_BRIDGE_BYTES {
        tracing::info!(
            "Ignoring launcher proxy bridge {}: exceeds {} byte limit",
            path.display(),
            MAX_BRIDGE_BYTES
        );
        return None;
    }
    let text = std::str::from_utf8(&payload).ok()?;
    let raw: Value = serde_json::from_str(text).ok()?;
    let obj = raw.as_object()?;
    if obj.get("version").and_then(|v| v.as_i64()) != Some(BRIDGE_VERSION) {
        tracing::info!("Ignoring launcher proxy bridge {}: unsupported payload version", path.display());
        return None;
    }
    let (proxy_url, host, proxy_port) =
        parse_loopback_proxy(obj.get("proxy_url").and_then(|v| v.as_str())?)?;
    if !is_reachable(&host, proxy_port, timeout) {
        tracing::info!(
            "Launcher proxy bridge {} is stale: {} is unreachable",
            path.display(),
            proxy_url
        );
        return None;
    }
    let no_proxy = obj
        .get("no_proxy")
        .and_then(|v| v.as_str())
        .filter(|s| !s.contains('\0'))
        .map(str::trim)
        .unwrap_or("")
        .to_string();

    Some(LauncherProxy {
        env: build_proxy_env(obj.get("env"), &proxy_url, &no_proxy),
        proxy_url,
    })
}

fn parse_loopback_proxy(value: &str) -> Option<(String, String, u16)> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parsed = Url::parse(trimmed).ok()?;
    if parsed.scheme() != "http" {
        return None;
    }
    let host = parsed.host_str()?.to_string();
    let port = parsed.port_or_known_default()?;
    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || (!parsed.path().is_empty() && parsed.path() != "/")
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return None;
    }
    // Reject explicit trailing slash too since launcher writes bare http://<loopback>:<port>.
    if trimmed.ends_with('/') {
        return None;
    }
    if port == 0 || !is_loopback(&host) {
        return None;
    }
    Some((trimmed.to_string(), host, port))
}

fn is_loopback(host: &str) -> bool {
    let unbracketed = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = unbracketed.parse::<IpAddr>() {
        return ip.is_loopback();
    }
    unbracketed.eq_ignore_ascii_case("localhost")
}

fn is_reachable(host: &str, port: u16, timeout: Duration) -> bool {
    let Ok(addrs) = (host, port).to_socket_addrs() else {
        return false;
    };
    for addr in addrs {
        if let Ok(_stream) = TcpStream::connect_timeout(&addr, timeout) {
            return true;
        }
    }
    false
}

fn open_regular_bridge_file(path: &std::path::Path) -> Option<File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)
            .ok()?;
        let meta = file.metadata().ok()?;
        if !meta.file_type().is_file() {
            tracing::info!(
                "Ignoring launcher proxy bridge {}: not a regular file",
                path.display()
            );
            return None;
        }
        Some(file)
    }
    #[cfg(not(unix))]
    {
        let meta = fs::symlink_metadata(path).ok()?;
        if !meta.file_type().is_file() {
            tracing::info!(
                "Ignoring launcher proxy bridge {}: not a regular file",
                path.display()
            );
            return None;
        }
        File::open(path).ok()
    }
}

fn build_proxy_env(raw: Option<&Value>, proxy_url: &str, no_proxy: &str) -> HashMap<String, String> {
    let mut env = HashMap::new();
    if let Some(map) = raw.and_then(|v| v.as_object()) {
        for (k, v) in map {
            if !PROXY_ENV_KEYS.contains(&k.as_str()) {
                continue;
            }
            let Some(s) = v.as_str() else { continue };
            if s.contains('\0') {
                continue;
            }
            let lower = k.to_ascii_lowercase();
            if PROXY_URL_KEYS.contains(&lower.as_str()) && s.trim() != proxy_url {
                continue;
            }
            env.insert(k.clone(), s.to_string());
        }
    }
    for key in PROXY_URL_KEYS {
        env.entry((*key).to_string())
            .or_insert_with(|| proxy_url.to_string());
        env.entry(key.to_ascii_uppercase())
            .or_insert_with(|| proxy_url.to_string());
    }
    if !no_proxy.is_empty() {
        env.entry("no_proxy".to_string())
            .or_insert_with(|| no_proxy.to_string());
        env.entry("NO_PROXY".to_string())
            .or_insert_with(|| no_proxy.to_string());
    }
    env
}

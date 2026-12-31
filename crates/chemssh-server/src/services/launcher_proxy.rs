use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Read;
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::time::Duration;

use serde_json::Value;
use url::{Host, Url};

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
    let base = home.or_else(crate::config::home_dir).unwrap_or_else(|| {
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
        tracing::info!(
            "Ignoring launcher proxy bridge {}: unsupported payload version",
            path.display()
        );
        return None;
    }
    let Some((proxy_url, addr)) = obj
        .get("proxy_url")
        .and_then(Value::as_str)
        .and_then(parse_loopback_proxy)
    else {
        tracing::info!("Ignoring launcher proxy bridge: invalid proxy URL");
        return None;
    };
    let no_proxy = match obj.get("no_proxy") {
        None => "",
        Some(Value::String(value)) if !value.contains('\0') => value.trim(),
        _ => {
            tracing::info!("Ignoring launcher proxy bridge: invalid no_proxy");
            return None;
        }
    };
    let Some(env) = build_proxy_env(obj.get("env"), &proxy_url, no_proxy) else {
        tracing::info!("Ignoring launcher proxy bridge: invalid environment");
        return None;
    };
    if !reachable_loopback(addr, timeout) {
        tracing::info!("Ignoring launcher proxy bridge: loopback endpoint is unreachable");
        return None;
    }
    Some(LauncherProxy { env, proxy_url })
}

enum LoopbackEndpoint {
    Ip(SocketAddr),
    Localhost(u16),
}

fn parse_loopback_proxy(value: &str) -> Option<(String, LoopbackEndpoint)> {
    let trimmed = value.trim();
    let parsed = Url::parse(trimmed).ok()?;
    // URL normalization erases an explicit default :80, so parse the port
    // from the input authority, then validate host syntax through the URL.
    let raw_authority = trimmed.strip_prefix("http://")?;
    let (_, port_str) = raw_authority.rsplit_once(':')?;
    if !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let port: u16 = port_str.parse().ok()?;
    if parsed.scheme() != "http"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || raw_authority.contains('@')
        || raw_authority.contains('/')
        || raw_authority.contains('\\')
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || port == 0
    {
        return None;
    }
    let endpoint = match parsed.host()? {
        Host::Ipv4(ip) if ip.is_loopback() => {
            LoopbackEndpoint::Ip(SocketAddr::new(ip.into(), port))
        }
        Host::Ipv6(ip) if ip.is_loopback() => {
            LoopbackEndpoint::Ip(SocketAddr::new(ip.into(), port))
        }
        Host::Domain(name) if name.eq_ignore_ascii_case("localhost") => {
            LoopbackEndpoint::Localhost(port)
        }
        _ => return None,
    };
    Some((trimmed.to_owned(), endpoint))
}

fn reachable_loopback(endpoint: LoopbackEndpoint, timeout: Duration) -> bool {
    match endpoint {
        LoopbackEndpoint::Ip(addr) => TcpStream::connect_timeout(&addr, timeout).is_ok(),
        LoopbackEndpoint::Localhost(port) => {
            ("localhost", port)
                .to_socket_addrs()
                .is_ok_and(|mut addrs| {
                    addrs.any(|addr| {
                        addr.ip().is_loopback()
                            && TcpStream::connect_timeout(&addr, timeout).is_ok()
                    })
                })
        }
    }
}

fn open_regular_bridge_file(path: &std::path::Path) -> Option<File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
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

fn build_proxy_env(
    raw: Option<&Value>,
    proxy_url: &str,
    no_proxy: &str,
) -> Option<HashMap<String, String>> {
    let mut env = HashMap::new();
    if let Some(raw) = raw {
        let map = raw.as_object()?;
        for (k, v) in map {
            if !PROXY_ENV_KEYS.contains(&k.as_str()) {
                return None;
            }
            let value = v.as_str()?.trim();
            if value.contains('\0') {
                return None;
            }
            let lower = k.to_ascii_lowercase();
            if PROXY_URL_KEYS.contains(&lower.as_str()) && value != proxy_url {
                return None;
            }
            env.insert(k.clone(), value.to_owned());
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
    Some(env)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxy_url_requires_explicit_port_and_accepts_ipv6_loopback() {
        assert!(parse_loopback_proxy("http://127.0.0.1").is_none());
        assert!(parse_loopback_proxy("http://127.0.0.1:80/").is_none());
        assert!(parse_loopback_proxy("http://localhost:80").is_some());
        assert!(matches!(
            parse_loopback_proxy("http://[::1]:1234").map(|(_, endpoint)| endpoint),
            Some(LoopbackEndpoint::Ip(addr)) if addr == "[::1]:1234".parse().unwrap()
        ));
    }

    #[test]
    fn malformed_environment_rejects_entire_bridge() {
        let endpoint = "http://127.0.0.1:8080";
        assert!(
            build_proxy_env(
                Some(&serde_json::json!({"UNSUPPORTED": "example"})),
                endpoint,
                ""
            )
            .is_none()
        );
        assert!(
            build_proxy_env(Some(&serde_json::json!({"HTTP_PROXY": 4})), endpoint, "").is_none()
        );
        assert!(
            build_proxy_env(
                Some(&serde_json::json!({"NO_PROXY": "before\0after"})),
                endpoint,
                ""
            )
            .is_none()
        );
        assert_eq!(
            build_proxy_env(None, endpoint, "localhost").unwrap()["HTTP_PROXY"],
            endpoint
        );
    }
}

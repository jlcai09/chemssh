use std::net::{IpAddr, Ipv6Addr, SocketAddr, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Result;
use clap::{Parser, ValueEnum};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tracing_subscriber::EnvFilter;

use chemssh_server::build_app;
use chemssh_server::config::Settings;
use chemssh_server::services::terminal_service::run_transfer_shim;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum ReuseExistingMode {
    Auto,
    Never,
    #[value(name = "any-chemssh")]
    AnyChemssh,
}

#[derive(Debug, Parser)]
#[command(name = "chemssh", version, about = "ChemSSH Rust server")]
struct Cli {
    #[arg(long)]
    config: Option<PathBuf>,

    #[arg(long)]
    workspace_root: Option<PathBuf>,

    #[arg(long)]
    host: Option<String>,

    #[arg(long)]
    port: Option<u16>,

    #[arg(long, value_enum)]
    reuse_existing: Option<ReuseExistingMode>,

    #[arg(long)]
    check_port: bool,

    #[arg(long)]
    reload: bool,

    #[arg(long, default_value = "info")]
    log_level: String,

    #[arg(long)]
    debug: bool,

    #[arg(long, num_args = 2.., allow_hyphen_values = true)]
    terminal_transfer_shim: Option<Vec<String>>,
}

#[derive(Debug, Clone)]
struct ExistingChemSSHServer {
    url: String,
    workspace_root: Option<String>,
}

#[derive(Debug, Clone)]
struct PortProbeResult {
    occupied: bool,
    chemssh: Option<ExistingChemSSHServer>,
    detail: Option<String>,
}

fn parse_ip_host(host: &str) -> Option<IpAddr> {
    let trimmed = host.trim();
    if let Some(inner) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        return inner.parse::<Ipv6Addr>().ok().map(IpAddr::V6);
    }
    trimmed.parse::<IpAddr>().ok()
}

fn parse_bind_addr(host: &str, port: u16) -> Result<SocketAddr> {
    let trimmed = host.trim();
    if let Some(ip) = parse_ip_host(trimmed) {
        return Ok(SocketAddr::new(ip, port));
    }
    (trimmed, port)
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| anyhow::anyhow!("Could not resolve bind host: {trimmed}"))
}

fn probe_host(host: &str) -> String {
    match host.trim() {
        "" | "0.0.0.0" => "127.0.0.1".to_string(),
        "::" => "::1".to_string(),
        other => other.to_string(),
    }
}

fn host_for_url(host: &str) -> String {
    let inner = host.trim_start_matches('[').trim_end_matches(']');
    if inner.contains(':') {
        format!("[{inner}]")
    } else {
        inner.to_string()
    }
}

fn server_url(host: &str, port: u16) -> String {
    let client = probe_host(host);
    format!("http://{}:{port}", host_for_url(&client))
}

fn probe_addrs_for_host(host: &str, port: u16) -> Vec<SocketAddr> {
    if let Some(ip) = parse_ip_host(host) {
        return match ip {
            IpAddr::V4(v4) if v4.is_unspecified() => {
                vec![SocketAddr::new(IpAddr::from([127, 0, 0, 1]), port)]
            }
            IpAddr::V6(v6) if v6.is_unspecified() => vec![
                SocketAddr::new(IpAddr::from([0, 0, 0, 0, 0, 0, 0, 1]), port),
                SocketAddr::new(IpAddr::from([127, 0, 0, 1]), port),
            ],
            other => vec![SocketAddr::new(other, port)],
        };
    }
    if let Ok(addrs) = (host.trim(), port).to_socket_addrs() {
        let collected: Vec<SocketAddr> = addrs.collect();
        if !collected.is_empty() {
            return collected;
        }
    }
    vec![SocketAddr::new(IpAddr::from([127, 0, 0, 1]), port)]
}

fn same_workspace(left: Option<&str>, right: &Path) -> bool {
    let Some(left_str) = left.filter(|s| !s.trim().is_empty()) else {
        return false;
    };
    let left_path = Path::new(left_str);
    let left_canon = std::fs::canonicalize(left_path).unwrap_or_else(|_| left_path.to_path_buf());
    let right_canon = std::fs::canonicalize(right).unwrap_or_else(|_| right.to_path_buf());
    left_canon == right_canon
}

fn decode_chunked(raw_body: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < raw_body.len() {
        let Some(rel_end) = raw_body[pos..].windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let size_line = std::str::from_utf8(&raw_body[pos..pos + rel_end]).unwrap_or("");
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        let size = match usize::from_str_radix(size_hex, 16) {
            Ok(n) => n,
            Err(_) => break,
        };
        pos += rel_end + 2;
        if size == 0 {
            break;
        }
        let end = (pos + size).min(raw_body.len());
        out.extend_from_slice(&raw_body[pos..end]);
        pos = end.saturating_add(2);
    }
    out
}

async fn probe_existing_server(host: &str, port: u16, token: Option<&str>) -> PortProbeResult {
    let addrs = probe_addrs_for_host(host, port);
    let mut connected_addr = None;
    for addr in addrs {
        let connect_timeout = if addr.ip().is_loopback() {
            Duration::from_millis(150)
        } else {
            Duration::from_millis(1000)
        };
        if tokio::task::spawn_blocking(move || TcpStream::connect_timeout(&addr, connect_timeout))
            .await
            .ok()
            .and_then(|r| r.ok())
            .is_some()
        {
            connected_addr = Some(addr);
            break;
        }
    }
    let Some(addr) = connected_addr else {
        return PortProbeResult {
            occupied: false,
            chemssh: None,
            detail: None,
        };
    };

    let base_url = server_url(host, port);
    let identity_url = format!("{base_url}/api/system/identity");
    let client_host = probe_host(host);
    let host_header = format!("{}:{port}", host_for_url(&client_host));
    let mut req = format!(
        "GET /api/system/identity HTTP/1.1\r\nHost: {host_header}\r\nAccept: application/json\r\nConnection: close\r\n"
    );
    if let Some(tok) = token.filter(|t| !t.is_empty()) {
        req.push_str(&format!("Authorization: Bearer {tok}\r\n"));
    }
    req.push_str("\r\n");

    let io_res = tokio::time::timeout(Duration::from_millis(1000), async move {
        let mut stream = tokio::net::TcpStream::connect(addr).await?;
        stream.write_all(req.as_bytes()).await?;
        stream.flush().await?;
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).await?;
        Ok::<Vec<u8>, std::io::Error>(raw)
    })
    .await;

    let raw = match io_res {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(e)) => {
            return PortProbeResult {
                occupied: true,
                chemssh: None,
                detail: Some(e.to_string()),
            };
        }
        Err(_) => {
            return PortProbeResult {
                occupied: true,
                chemssh: None,
                detail: Some(format!("Timed out probing {identity_url}")),
            };
        }
    };

    let Some(sep) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
        return PortProbeResult {
            occupied: true,
            chemssh: None,
            detail: Some(format!("Invalid HTTP response from {identity_url}")),
        };
    };
    let head = String::from_utf8_lossy(&raw[..sep]);
    let status: u16 = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    if status != 200 {
        return PortProbeResult {
            occupied: true,
            chemssh: None,
            detail: Some(format!("HTTP {status} from {identity_url}")),
        };
    }

    let is_chunked = head.lines().any(|l| {
        let lower = l.to_ascii_lowercase();
        lower.starts_with("transfer-encoding:") && lower.contains("chunked")
    });
    let body_bytes = if is_chunked {
        decode_chunked(&raw[sep + 4..])
    } else {
        raw[sep + 4..].to_vec()
    };
    let payload: serde_json::Value = match serde_json::from_slice(&body_bytes) {
        Ok(v) => v,
        Err(e) => {
            return PortProbeResult {
                occupied: true,
                chemssh: None,
                detail: Some(e.to_string()),
            };
        }
    };

    if payload.get("app").and_then(|v| v.as_str()) != Some("chemssh") {
        return PortProbeResult {
            occupied: true,
            chemssh: None,
            detail: Some(format!("{identity_url} did not return a ChemSSH identity")),
        };
    }

    let workspace_root = payload
        .get("workspace_root")
        .and_then(|v| v.as_str())
        .map(ToOwned::to_owned);
    PortProbeResult {
        occupied: true,
        chemssh: Some(ExistingChemSSHServer {
            url: base_url,
            workspace_root,
        }),
        detail: None,
    }
}

fn evaluate_existing_server(
    probe: &PortProbeResult,
    mode: ReuseExistingMode,
    host: &str,
    port: u16,
    workspace_root: &Path,
) -> std::result::Result<Option<ExistingChemSSHServer>, String> {
    if !probe.occupied {
        return Ok(None);
    }
    if mode == ReuseExistingMode::Never {
        return Err(format!(
            "Port {port} on {host} is occupied and --reuse-existing is never."
        ));
    }
    let Some(existing) = &probe.chemssh else {
        let mut message = format!(
            "Port {port} on {host} is occupied, but it is not a reusable ChemSSH server."
        );
        if let Some(detail) = &probe.detail {
            message.push_str(&format!(" Detail: {detail}"));
        }
        return Err(message);
    };
    if mode == ReuseExistingMode::Auto
        && !same_workspace(existing.workspace_root.as_deref(), workspace_root)
    {
        return Err(format!(
            "Port {port} on {host} is already used by ChemSSH, but with a different workspace: {}. Current workspace: {}. Use --reuse-existing any-chemssh only if you intentionally want to connect to it.",
            existing.workspace_root.as_deref().unwrap_or("<unknown>"),
            workspace_root.display()
        ));
    }
    Ok(Some(existing.clone()))
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    if let Some(shim_args) = cli.terminal_transfer_shim {
        std::process::exit(run_transfer_shim(&shim_args));
    }

    if cli.debug {
        // Safe: called before constructing the Tokio runtime or spawning any threads.
        unsafe {
            std::env::set_var("CHEMSSH_DEBUG", "1");
        }
    }

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async_main(cli))
}

async fn async_main(cli: Cli) -> Result<()> {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new(cli.log_level.clone()));
    tracing_subscriber::fmt().with_env_filter(filter).init();

    if cli.reload {
        tracing::warn!("--reload is a no-op in the compiled Rust server binary");
    }

    let reuse_mode = cli.reuse_existing.unwrap_or(if cli.debug {
        ReuseExistingMode::Never
    } else {
        ReuseExistingMode::Auto
    });

    let mut settings = Settings::load(cli.config.as_deref(), cli.workspace_root.as_deref())?;
    if let Some(host) = cli.host {
        settings.server.host = host;
    }
    if let Some(port) = cli.port {
        settings.server.port = port;
    }
    if cli.debug {
        settings.server.debug = true;
    }

    let host = settings.server.host.clone();
    let port = settings.server.port;
    let workspace_root = settings.workspace.root.clone();
    let probe_token = if settings.security.enable_token {
        Some(settings.security.token.as_str())
    } else {
        None
    };

    if cli.check_port {
        let probe = probe_existing_server(&host, port, probe_token).await;
        match evaluate_existing_server(&probe, reuse_mode, &host, port, &workspace_root) {
            Ok(None) => {
                println!("Port {port} on {host} is available.");
                return Ok(());
            }
            Ok(Some(existing)) => {
                println!("Port {port} on {host} is used by a reusable ChemSSH server.");
                println!("URL: {}", existing.url);
                if let Some(ws) = existing.workspace_root {
                    println!("Workspace: {ws}");
                }
                return Ok(());
            }
            Err(msg) => {
                eprintln!("{msg}");
                std::process::exit(1);
            }
        }
    }

    let probe = probe_existing_server(&host, port, probe_token).await;
    match evaluate_existing_server(&probe, reuse_mode, &host, port, &workspace_root) {
        Ok(None) => {}
        Ok(Some(existing)) => {
            println!(
                "ChemSSH is already running at {}; reusing the existing server.",
                existing.url
            );
            if let Some(ws) = existing.workspace_root {
                println!("Workspace: {ws}");
            }
            return Ok(());
        }
        Err(msg) => {
            eprintln!("chemssh: {msg}");
            std::process::exit(1);
        }
    }

    let addr = parse_bind_addr(&host, port)?;
    let listener = tokio::net::TcpListener::bind(addr).await?;
    let bound_addr = listener.local_addr()?;
    let effective_port = bound_addr.port();

    let (app, state) = build_app(settings, effective_port);
    let _cleanup = state.client_cache.cleanup_stale_clients();
    let idle = state.idle_shutdown.clone();
    let term = &state.terminal_manager;

    tracing::info!(
        "ChemSSH Rust server v{} listening on http://{}",
        env!("CARGO_PKG_VERSION"),
        bound_addr
    );

    let shutdown = async move {
        let ctrl_c = async {
            let _ = tokio::signal::ctrl_c().await;
        };
        #[cfg(unix)]
        let terminate = async {
            if let Ok(mut sig) =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            {
                sig.recv().await;
            }
        };
        #[cfg(not(unix))]
        let terminate = std::future::pending::<()>();

        tokio::select! {
            _ = ctrl_c => {},
            _ = terminate => {},
            _ = idle.wait_for_idle() => {},
        }
    };

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown)
        .await?;
    term.close_all();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_bind_addr_supports_ipv4_ipv6_and_bracketed_ipv6() {
        assert_eq!(
            parse_bind_addr("127.0.0.1", 8888).unwrap(),
            "127.0.0.1:8888".parse().unwrap()
        );
        assert_eq!(
            parse_bind_addr("::1", 8888).unwrap(),
            "[::1]:8888".parse().unwrap()
        );
        assert_eq!(
            parse_bind_addr("[::1]", 8888).unwrap(),
            "[::1]:8888".parse().unwrap()
        );
        assert_eq!(
            parse_bind_addr("::", 8888).unwrap(),
            "[::]:8888".parse().unwrap()
        );
        assert!(parse_bind_addr("[127.0.0.1]", 8888).is_err());
        let localhost_addr = parse_bind_addr("localhost", 8888).unwrap();
        assert!(localhost_addr.ip().is_loopback());
        assert_eq!(localhost_addr.port(), 8888);
    }

    #[test]
    fn probe_addrs_handles_unspecified_and_bracketed_hosts() {
        assert_eq!(
            probe_addrs_for_host("0.0.0.0", 8888),
            vec!["127.0.0.1:8888".parse().unwrap()]
        );
        assert_eq!(
            probe_addrs_for_host("::", 8888),
            vec![
                "[::1]:8888".parse().unwrap(),
                "127.0.0.1:8888".parse().unwrap()
            ]
        );
        assert_eq!(
            probe_addrs_for_host("[::1]", 8888),
            vec!["[::1]:8888".parse().unwrap()]
        );
        assert_eq!(
            probe_addrs_for_host("::1", 8888),
            vec!["[::1]:8888".parse().unwrap()]
        );
    }
}

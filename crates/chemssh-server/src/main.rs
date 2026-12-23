use std::net::{IpAddr, Ipv6Addr, SocketAddr, TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::time::Duration;

use anyhow::Result;
use clap::{Parser, ValueEnum};
use tracing_subscriber::EnvFilter;

use chemssh_server::build_app;
use chemssh_server::config::Settings;
use chemssh_server::services::terminal_service::run_transfer_shim;

#[derive(Debug, Clone, Copy, ValueEnum)]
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

    #[arg(long, value_enum, default_value = "auto")]
    reuse_existing: ReuseExistingMode,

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

fn port_in_use(host: &str, port: u16) -> bool {
    probe_addrs_for_host(host, port)
        .into_iter()
        .any(|addr| TcpStream::connect_timeout(&addr, Duration::from_millis(250)).is_ok())
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();

    if let Some(shim_args) = cli.terminal_transfer_shim {
        std::process::exit(run_transfer_shim(&shim_args));
    }

    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new(cli.log_level.clone()));
    tracing_subscriber::fmt().with_env_filter(filter).init();

    if cli.reload {
        tracing::warn!("--reload is a no-op in the compiled Rust server binary");
    }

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

    if cli.check_port {
        let busy = port_in_use(&host, port);
        println!(
            "{}",
            serde_json::json!({
                "host": host,
                "port": port,
                "in_use": busy,
            })
        );
        return Ok(());
    }

    if port_in_use(&host, port) {
        match cli.reuse_existing {
            ReuseExistingMode::Never => {
                anyhow::bail!("Port {host}:{port} is already in use");
            }
            ReuseExistingMode::Auto | ReuseExistingMode::AnyChemssh => {
                tracing::info!("Existing server detected on {host}:{port} (reuse mode)");
            }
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

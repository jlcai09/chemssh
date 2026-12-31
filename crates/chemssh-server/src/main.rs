use std::net::{IpAddr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};

use anyhow::Result;
use clap::{Parser, ValueEnum};
use tracing_subscriber::EnvFilter;

use chemssh_server::build_app;
use chemssh_server::config::Settings;
use chemssh_server::services::terminal_service::run_transfer_shim;

mod instance_control;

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

#[derive(Clone)]
struct ExistingChemSSHServer {
    url: String,
    workspace_root: Option<String>,
    pid: u32,
    auth_required: bool,
    address: SocketAddr,
    connection_key: Option<String>,
}

#[derive(Clone)]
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
        "::" | "[::]" => "::1".to_string(),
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

fn same_workspace(left: Option<&str>, right: &Path) -> bool {
    let Some(left_str) = left.filter(|s| !s.trim().is_empty()) else {
        return false;
    };
    let left_path = Path::new(left_str);
    let left_canon = std::fs::canonicalize(left_path).unwrap_or_else(|_| left_path.to_path_buf());
    let right_canon = std::fs::canonicalize(right).unwrap_or_else(|_| right.to_path_buf());
    left_canon == right_canon
}

async fn probe_existing_server(host: &str, addr: SocketAddr) -> PortProbeResult {
    // Only reached after a real bind reports a collision. No TCP identity
    // probe is made and no credential is sent to the listener.
    let identity = instance_control::probe(addr).await;
    PortProbeResult {
        occupied: true,
        detail: identity.is_none().then(|| {
            "No owner-verified ChemSSH instance is registered for this listener.".to_string()
        }),
        chemssh: identity.map(|identity| ExistingChemSSHServer {
            url: server_url(host, addr.port()),
            workspace_root: Some(identity.workspace_root),
            pid: identity.pid,
            auth_required: identity.auth_required,
            address: identity.address,
            connection_key: identity.connection_key,
        }),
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
        let mut message =
            format!("Port {port} on {host} is occupied, but it is not a reusable ChemSSH server.");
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

#[derive(PartialEq, Eq, serde::Serialize)]
struct CheckPortReport {
    status: &'static str,
    in_use: bool,
    reusable: bool,
    workspace_root: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    existing_workspace_root: Option<String>,
    identity_verified: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    existing_pid: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    existing_auth_required: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    checked_address: Option<SocketAddr>,
    #[serde(skip_serializing_if = "Option::is_none")]
    existing_address: Option<SocketAddr>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dial_address: Option<SocketAddr>,
    #[serde(skip_serializing_if = "Option::is_none")]
    connection_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
}

impl CheckPortReport {
    fn available(workspace_root: String) -> Self {
        Self {
            status: "available",
            in_use: false,
            reusable: false,
            workspace_root: Some(workspace_root),
            existing_workspace_root: None,
            identity_verified: false,
            existing_pid: None,
            existing_auth_required: None,
            checked_address: None,
            existing_address: None,
            dial_address: None,
            connection_key: None,
            detail: None,
        }
    }

    fn occupied(
        workspace_root: String,
        existing: Option<ExistingChemSSHServer>,
        detail: String,
    ) -> Self {
        Self {
            status: "occupied",
            in_use: true,
            reusable: false,
            workspace_root: Some(workspace_root),
            existing_workspace_root: existing.as_ref().and_then(|id| id.workspace_root.clone()),
            identity_verified: existing.is_some(),
            existing_pid: existing.as_ref().map(|id| id.pid),
            existing_auth_required: existing.as_ref().map(|id| id.auth_required),
            checked_address: None,
            existing_address: existing.as_ref().map(|id| id.address),
            dial_address: None,
            connection_key: existing.and_then(|id| id.connection_key),
            detail: Some(detail),
        }
    }

    fn error(detail: String) -> Self {
        Self {
            status: "error",
            in_use: false,
            reusable: false,
            workspace_root: None,
            existing_workspace_root: None,
            identity_verified: false,
            existing_pid: None,
            existing_auth_required: None,
            checked_address: None,
            existing_address: None,
            dial_address: None,
            connection_key: None,
            detail: Some(detail),
        }
    }

    fn exit_code(&self) -> i32 {
        i32::from(self.status != "available" && !self.reusable)
    }
}

async fn check_port(
    host: &str,
    port: u16,
    workspace_root: &Path,
    mode: ReuseExistingMode,
) -> CheckPortReport {
    // Probe the actual bind address, not just its loopback counterpart. A listener
    // on a specific interface can block a wildcard bind without being visible there.
    let addr = match parse_bind_addr(host, port) {
        Ok(addr) => addr,
        Err(err) => return CheckPortReport::error(err.to_string()),
    };
    let requested_root = workspace_root.to_string_lossy().into_owned();
    match tokio::net::TcpListener::bind(addr).await {
        Ok(_) => {
            let mut report = CheckPortReport::available(requested_root);
            report.checked_address = Some(addr);
            return report;
        }
        Err(err) if err.kind() == std::io::ErrorKind::AddrInUse => {}
        Err(err) => return CheckPortReport::error(format!("Could not bind {addr}: {err}")),
    }

    // Check-only callers can learn owner-verified identity even when reuse
    // policy says never. The outcome remains occupied and non-reusable.
    let probe = probe_existing_server(host, addr).await;
    let mut report = match evaluate_existing_server(&probe, mode, host, port, workspace_root) {
        Ok(Some(existing)) => CheckPortReport {
            status: "reusable",
            in_use: true,
            reusable: true,
            workspace_root: Some(requested_root),
            existing_workspace_root: existing.workspace_root,
            identity_verified: true,
            existing_pid: Some(existing.pid),
            existing_auth_required: Some(existing.auth_required),
            checked_address: None,
            existing_address: Some(existing.address),
            dial_address: None,
            connection_key: existing.connection_key,
            detail: None,
        },
        Ok(None) => CheckPortReport::occupied(
            requested_root,
            None,
            format!("Port {port} on {host} is occupied."),
        ),
        Err(detail) => CheckPortReport::occupied(requested_root, probe.chemssh, detail),
    };
    report.checked_address = Some(addr);
    report
}

fn address_covers(bound: SocketAddr, dial: SocketAddr) -> bool {
    dial.port() == bound.port()
        && dial.is_ipv4() == bound.is_ipv4()
        && !dial.ip().is_unspecified()
        && (bound == dial || bound.ip().is_unspecified())
}

fn complete_launcher_report(report: &mut CheckPortReport, target: Option<&str>) {
    // Never print the private proof key in ordinary CLI output. The launcher
    // opts in only for its captured, authenticated SSH exec response and
    // independently names the destination its tunnel will actually dial.
    let Some(target) = target else {
        report.connection_key = None;
        return;
    };
    let dial = target.to_socket_addrs().ok().and_then(|addrs| {
        addrs.into_iter().find(|dial| {
            report.checked_address.is_some_and(|bind| address_covers(bind, *dial))
                && report.existing_address.is_none_or(|bind| address_covers(bind, *dial))
        })
    });
    if dial.is_none() {
        *report = CheckPortReport::error(
            "ChemSSH start command address does not match the Launcher connection target".into(),
        );
    } else {
        report.dial_address = dial;
    }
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
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(cli.log_level.clone()));
    if cli.check_port {
        tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_writer(std::io::stderr)
            .init();
    } else {
        tracing_subscriber::fmt().with_env_filter(filter).init();
    }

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
    if cli.check_port {
        let mut report = check_port(&host, port, &workspace_root, reuse_mode).await;
        let target = std::env::var("CHEMSSH_LAUNCHER_TARGET").ok();
        // Keep bind errors as reported rather than masking them as mismatches.
        if report.status != "error" {
            complete_launcher_report(&mut report, target.as_deref());
        }
        #[cfg(any(unix, windows))]
        if std::env::var("CHEMSSH_LAUNCHER_STOP").ok().as_deref() == Some("1") {
            use std::io::Read;
            let mut received = String::new();
            std::io::stdin().take(64).read_to_string(&mut received)?;
            let key = received.trim_end_matches(['\r', '\n']);
            if target.is_none() || report.dial_address.is_none()
                || report.connection_key.as_deref() != Some(key)
            {
                anyhow::bail!("ChemSSH instance changed or lacks owner proof; no process was stopped");
            }
            let address = report.existing_address
                .ok_or_else(|| anyhow::anyhow!("there is no owner-verified ChemSSH to stop"))?;
            instance_control::request_stop(address, key).await?;
            // Do not include the key or the ordinary in-use exit status.
            println!("ChemSSH instance acknowledged stop.");
            return Ok(());
        }
        // Legacy launchers recognize this wording only for a reusable instance.
        if report.reusable {
            eprintln!("Port {port} on {host} is used by a reusable ChemSSH server.");
        } else if let Some(detail) = &report.detail {
            eprintln!("{detail}");
        }
        println!("{}", serde_json::to_string(&report)?);
        if report.exit_code() != 0 {
            std::process::exit(report.exit_code());
        }
        return Ok(());
    }

    let addr = parse_bind_addr(&host, port)?;
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(listener) => listener,
        Err(err) if err.kind() == std::io::ErrorKind::AddrInUse => {
            let probe = if reuse_mode == ReuseExistingMode::Never {
                PortProbeResult {
                    occupied: true,
                    chemssh: None,
                    detail: None,
                }
            } else {
                probe_existing_server(&host, addr).await
            };
            match evaluate_existing_server(&probe, reuse_mode, &host, port, &workspace_root) {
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
                Ok(None) => return Err(err.into()),
                Err(msg) => {
                    eprintln!("chemssh: {msg}");
                    std::process::exit(1);
                }
            }
        }
        Err(err) => return Err(err.into()),
    };
    let bound_addr = listener.local_addr()?;
    let effective_port = bound_addr.port();
    let owner_stop = tokio_util::sync::CancellationToken::new();
    #[cfg(any(unix, windows))]
    let mut proof_key = None;
    #[cfg(any(unix, windows))]
    let _instance_registration = {
        use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
        let key = instance_control::connection_key().ok();
        let identity = instance_control::InstanceIdentity {
            app: "chemssh".to_owned(),
            address: bound_addr,
            pid: std::process::id(),
            workspace_root: workspace_root.to_string_lossy().into_owned(),
            auth_required: settings.security.enable_token,
            connection_key: key.map(|key| URL_SAFE_NO_PAD.encode(key)),
        };
        match instance_control::register(identity, owner_stop.clone()) {
            Ok(registration) => {
                proof_key = key;
                Some(registration)
            },
            Err(err) => {
                tracing::warn!(
                    "Could not register owner-only local instance; protected Launcher access and automatic reuse disabled: {err}"
                );
                None
            }
        }
    };

    let (app, state) = build_app(settings, effective_port);
    #[cfg(any(unix, windows))]
    let app = if let Some(key) = proof_key { instance_control::with_connection_proof(app, key) } else { app };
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
            _ = owner_stop.cancelled() => {},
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

    #[cfg(unix)]
    #[tokio::test]
    async fn launcher_proof_and_stop_are_bound_to_owner_instance_and_address() {
        use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let stop = tokio_util::sync::CancellationToken::new();
        let key = URL_SAFE_NO_PAD.encode([7; 32]);
        let _registration = instance_control::register(instance_control::InstanceIdentity {
            app: "chemssh".into(),
            address,
            pid: std::process::id(),
            workspace_root: workspace.path().to_string_lossy().into_owned(),
            auth_required: false,
            connection_key: Some(key.clone()),
        }, stop.clone()).unwrap();

        let port = address.port();
        let mut wrong_ip = check_port("127.0.0.1", port, workspace.path(), ReuseExistingMode::Auto).await;
        complete_launcher_report(&mut wrong_ip, Some(&format!("127.0.0.2:{port}")));
        assert_eq!(wrong_ip.status, "error");
        assert!(wrong_ip.connection_key.is_none());
        let wrong_port = if port == u16::MAX { port - 1 } else { port + 1 };
        let mut wrong_port_report = check_port("127.0.0.1", port, workspace.path(), ReuseExistingMode::Auto).await;
        complete_launcher_report(&mut wrong_port_report, Some(&format!("127.0.0.1:{wrong_port}")));
        assert_eq!(wrong_port_report.status, "error");
        let mut ordinary = check_port("127.0.0.1", port, workspace.path(), ReuseExistingMode::Auto).await;
        complete_launcher_report(&mut ordinary, None);
        assert_eq!(ordinary.status, "reusable");
        assert!(!serde_json::to_string(&ordinary).unwrap().contains("connection_key"));
        let mut intended = check_port("127.0.0.1", port, workspace.path(), ReuseExistingMode::Auto).await;
        complete_launcher_report(&mut intended, Some(&address.to_string()));
        assert_eq!(intended.dial_address, Some(address));
        assert_eq!(intended.connection_key.as_deref(), Some(key.as_str()));

        assert!(instance_control::request_stop(address, &URL_SAFE_NO_PAD.encode([8; 32])).await.is_err());
        assert!(!stop.is_cancelled());
        instance_control::request_stop(address, &key).await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(1), stop.cancelled()).await.unwrap();
    }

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

    #[tokio::test]
    async fn port_check_never_contacts_an_unregistered_listener() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let report = check_port(
            "127.0.0.1",
            addr.port(),
            workspace.path(),
            ReuseExistingMode::Auto,
        )
        .await;
        assert_eq!(report.status, "occupied");
        assert!(!report.identity_verified);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(30), listener.accept())
                .await
                .is_err()
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn owner_verified_protected_workspace_can_be_reused_without_bearer() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let registration = instance_control::register(instance_control::InstanceIdentity {
            app: "chemssh".into(),
            address: addr,
            pid: std::process::id(),
            workspace_root: workspace.path().to_string_lossy().into_owned(),
            auth_required: true,
            connection_key: None,
        }, tokio_util::sync::CancellationToken::new())
        .unwrap();
        let report = check_port(
            "127.0.0.1",
            addr.port(),
            workspace.path(),
            ReuseExistingMode::Auto,
        )
        .await;
        assert!(report.reusable && report.identity_verified);
        assert_eq!(report.existing_pid, Some(std::process::id()));
        assert_eq!(report.existing_auth_required, Some(true));
        let report = check_port(
            "127.0.0.1",
            addr.port(),
            workspace.path(),
            ReuseExistingMode::Never,
        )
        .await;
        assert!(report.identity_verified && !report.reusable);
        assert_eq!(report.status, "occupied");
        assert_eq!(report.exit_code(), 1);
        let report = check_port(
            "127.0.0.1",
            addr.port(),
            other.path(),
            ReuseExistingMode::Auto,
        )
        .await;
        assert!(!report.reusable);
        let report = check_port(
            "127.0.0.1",
            addr.port(),
            other.path(),
            ReuseExistingMode::AnyChemssh,
        )
        .await;
        assert!(report.reusable);
        assert_eq!(report.workspace_root.as_deref(), other.path().to_str());
        assert_eq!(
            report.existing_workspace_root.as_deref(),
            workspace.path().to_str()
        );
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(30), listener.accept())
                .await
                .is_err()
        );
        drop(registration);
        let report = check_port(
            "127.0.0.1",
            addr.port(),
            workspace.path(),
            ReuseExistingMode::Auto,
        )
        .await;
        assert!(!report.reusable);
    }
}

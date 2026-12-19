use std::net::{IpAddr, SocketAddr, TcpStream};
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

fn port_in_use(host: &str, port: u16) -> bool {
    let ip: IpAddr = host
        .parse()
        .unwrap_or(IpAddr::from([127, 0, 0, 1]));
    let probe_ip = if ip.is_unspecified() {
        IpAddr::from([127, 0, 0, 1])
    } else {
        ip
    };
    TcpStream::connect_timeout(&SocketAddr::new(probe_ip, port), Duration::from_millis(250)).is_ok()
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

    let addr: SocketAddr = format!("{host}:{port}").parse()?;
    let listener = tokio::net::TcpListener::bind(addr).await?;
    let effective_port = listener.local_addr()?.port();

    let (app, state) = build_app(settings, effective_port);
    let _cleanup = state.client_cache.cleanup_stale_clients();
    let idle = state.idle_shutdown.clone();
    let term = &state.terminal_manager;

    tracing::info!(
        "ChemSSH Rust server v{} listening on http://{}:{}",
        env!("CARGO_PKG_VERSION"),
        host,
        effective_port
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

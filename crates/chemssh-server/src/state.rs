use std::path::PathBuf;
use std::sync::Arc;

use tokio::sync::Semaphore;

use crate::config::{get_install_root, Settings};
use crate::middleware::IdleShutdownManager;
use crate::security::WorkspaceSecurity;
use crate::services::client_cache::ClientCacheService;
use crate::services::plugin_service::PluginService;
use crate::services::terminal_service::TerminalManager;

#[derive(Debug)]
pub struct AppState {
    pub settings: Settings,
    pub security: WorkspaceSecurity,
    pub client_cache: ClientCacheService,
    pub plugin_service: PluginService,
    pub terminal_manager: Arc<TerminalManager>,
    pub idle_shutdown: Arc<IdleShutdownManager>,
    pub sem_structure_reads: Arc<Semaphore>,
    pub sem_structure_streams: Arc<Semaphore>,
    pub sem_vasp_stats: Arc<Semaphore>,
    pub frontend_dist: Option<PathBuf>,
}

impl AppState {
    pub fn new(settings: Settings, effective_port: u16) -> Arc<Self> {
        let security =
            WorkspaceSecurity::new(&settings.workspace.root, settings.workspace.allow_outside_root);
        let client_cache = ClientCacheService::new(&settings);
        let plugin_service = PluginService::new(&settings);
        let terminal_manager = Arc::new(TerminalManager::new(settings.terminal.max_sessions, effective_port));
        let idle_shutdown = Arc::new(IdleShutdownManager::new(settings.server.idle_shutdown_seconds));
        let dist_candidate = get_install_root().join("frontend").join("dist");
        let frontend_dist = dist_candidate
            .is_dir()
            .then_some(dist_candidate);

        Arc::new(Self {
            settings,
            security,
            client_cache,
            plugin_service,
            terminal_manager,
            idle_shutdown,
            sem_structure_reads: Arc::new(Semaphore::new(2)),
            sem_structure_streams: Arc::new(Semaphore::new(2)),
            sem_vasp_stats: Arc::new(Semaphore::new(1)),
            frontend_dist,
        })
    }
}

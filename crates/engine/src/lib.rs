use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
pub use zeronium_proto::{EngineInfo, HarnessId, WorkspaceScope};
use zeronium_rpc::{RpcError, RpcReply, RpcService, methods};

use zeronium_sync::DocsStore;

pub mod acp_registry;
pub mod agent_accounts;
pub mod bot_projects;

pub fn build_id() -> &'static str {
    static ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ID.get_or_init(|| {
        let built = std::env::current_exe()
            .and_then(std::fs::metadata)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());
        format!("{}.{built}", env!("ZERONIUM_GIT_COMMIT"))
    })
}

/// Canonical SHA-256 digest of the built-in plugins and SDK inventory embedded
/// into this engine binary at compile time (`crates/engine/build.rs`).
pub fn builtin_plugins_digest() -> &'static str {
    plugins::EMBEDDED_BUILTIN_PLUGINS_DIGEST
}
mod change_request_store;
pub mod change_requests;
mod chat_context;
mod chat_persistence;
pub mod citations;
pub mod commands;
pub mod commit_credit;
pub mod delegation;
pub mod deferred;
pub mod desktop_notify;
pub mod device_stats;
pub mod diff_sync;
pub mod doc_host;
mod fs_watch;
mod git_tree;
pub mod harness_updates;
pub mod app_updates;
pub(crate) mod home_index;
pub mod instance_lock;
pub mod keep_running;
pub mod heap;
pub mod managed;
pub mod mcp_servers;
mod model_catalogs;
pub mod peer_mesh;
mod plugin_agents;
pub mod plugins;
pub mod profile;
pub mod project_actions;
pub mod registry;
pub mod remote_terminals;
pub mod repos;
pub mod rpc;
pub mod run_journal;
pub mod self_schedule;
pub mod secret_requests;
pub mod sessions;
pub mod source_control;
pub mod spaces;
pub mod terminals;
pub mod titles;
pub mod tool_output;
mod transcript_history;
mod upload_push;
pub mod uploads;
pub mod voice;
pub mod workspace_files;
pub mod workspace_host;
pub mod workspace_search;
mod worktree_settings;

pub use agent_accounts::{AgentAccounts, AgentAccountsConfig};
pub use change_requests::{ChangeRequestCacheKey, CheckoutChangeRequests};
pub use diff_sync::{
    CheckoutDiffSync, DiffFileTextPair, DiffSnapshot, TreeSnapshot, TurnSnapshot,
    capture_commit_diff, capture_diff, capture_diff_against, capture_turn_diff,
    discard_working_tree, merge_base, read_diff_file_text, snapshot_tree, working_diff_base,
};
pub use doc_host::{ChatDocHandle, DocHost, DocHostConfig};
pub use instance_lock::InstanceLock;
pub use mcp_servers::McpServers;
pub use profile::EngineProfile;
pub use project_actions::ProjectActionsStore;
pub use registry::{HarnessDescriptor, HarnessRegistry, default_registry};
pub use repos::{CheckoutIdentity, Repos, worktree_branch_from_title};
pub use rpc::EngineRpc;
pub use run_journal::{JournalError, RunJournal};
pub use sessions::{JournaledEvent, SessionsEngine, SteerOutcome};
pub use source_control::{
    BranchHeadContext, ChangeRequestError, ChangeRequestProvider, ChangeRequestResolution,
    ChangeRequestResolver, CheckoutChangeRequestLookup, CheckoutSourceContext, GitHubCli,
    GitRemote, parse_git_remote,
};
pub use spaces::SpacesSync;
pub use terminals::Terminals;
pub use titles::TitleGenerator;
pub use citations::CitationAttributor;
pub use uploads::{AttachmentChunk, Uploads};
pub use workspace_files::WorkspaceFiles;
pub use workspace_host::{WORKSPACE_DOC_ID, WorkspaceHost, WorkspaceHostConfig};
pub use workspace_search::WorkspaceSearch;
pub use zeronium_preview::Scope as PreviewScope;

pub(crate) const LEGACY_UNKNOWN_DEVICE_NAME: &str = "unknown-device";

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("doc: {0}")]
    Doc(#[from] zeronium_doc::DocError),
    #[error("journal: {0}")]
    Journal(#[from] run_journal::JournalError),
    #[error("store: {0}")]
    Store(#[from] zeronium_sync::StoreError),
    #[error("harness: {0}")]
    Harness(#[from] zeronium_harness::HarnessError),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Other(String),
}

pub(crate) fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

pub(crate) fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

pub fn device_platform() -> String {
    std::env::consts::OS.to_string()
}

pub(crate) fn write_private_atomic(path: &Path, bytes: &[u8]) -> Result<(), EngineError> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(dir)?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let temp: PathBuf = dir.join(format!(
        ".{name}.tmp-{}-{}",
        std::process::id(),
        new_id()
    ));
    let result = (|| -> std::io::Result<()> {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result.map_err(Into::into)
}

#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub data_dir: PathBuf,
    pub ipc_port: u16,
    pub peer_port: u16,
    pub default_harness: HarnessId,
}

pub struct EngineCore {
    pub sessions: SessionsEngine,
    pub doc_host: DocHost,
    pub workspace: WorkspaceHost,
    pub registry: Arc<HarnessRegistry>,
    pub repos: Repos,
    pub workspace_files: WorkspaceFiles,
    pub terminals: Terminals,
    pub commands: commands::Commands,
    pub remote_terminals: remote_terminals::RemoteTerminals,
    pub project_actions: ProjectActionsStore,
    pub previews: zeronium_preview::PreviewService,
    pub change_requests: CheckoutChangeRequests,
    pub diff_sync: CheckoutDiffSync,
    pub spaces_sync: SpacesSync,
    pub uploads: Uploads,
    pub agent_accounts: AgentAccounts,
    pub harness_updates: harness_updates::HarnessUpdateCoordinator,
    pub app_updates: app_updates::AppUpdates,
    pub device_id: String,
    pub viewport_focus: desktop_notify::ViewportFocus,
    pub plugins: plugins::Plugins,
    pub mcp_servers: Arc<mcp_servers::McpServers>,
    pub bot_projects: bot_projects::BotProjects,
    workspace_scope: WorkspaceScope,
    links: std::sync::Mutex<Option<Arc<zeronium_rpc::LinkCache>>>,
    peer_node: std::sync::Mutex<Option<zeronium_peer::PeerNode>>,
    peer_mesh: std::sync::Mutex<Option<peer_mesh::PeerMesh>>,
    _agent_ledger: zeronium_harness::process::registry::Attachment,
    _instance_lock: InstanceLock,
}

impl EngineCore {
    pub fn assemble(
        data_dir: &Path,
        registry: Arc<HarnessRegistry>,
        default_harness: HarnessId,
    ) -> Result<Self, EngineError> {
        let profile = EngineProfile::local(data_dir)?;
        Self::assemble_with_profile(profile, registry, default_harness)
    }

    pub fn assemble_with_profile(
        profile: EngineProfile,
        registry: Arc<HarnessRegistry>,
        default_harness: HarnessId,
    ) -> Result<Self, EngineError> {
        let data_dir = profile.device_root();
        std::fs::create_dir_all(data_dir)?;
        let lock = InstanceLock::acquire(data_dir)?;
        Self::assemble_with_profile_locked(profile, registry, default_harness, lock)
    }

    pub fn assemble_with_profile_locked(
        profile: EngineProfile,
        registry: Arc<HarnessRegistry>,
        default_harness: HarnessId,
        lock: InstanceLock,
    ) -> Result<Self, EngineError> {
        let data_dir = profile.device_root();
        std::fs::create_dir_all(data_dir)?;
        let agent_ledger = zeronium_harness::process::registry::attach(data_dir);
        zeronium_harness::process::registry::sweep_in_background(data_dir);
        let device_id = load_or_create_device_id(data_dir)?;
        registry.load_prefs(data_dir);
        let store = Arc::new(DocsStore::open(profile.store_root())?);
        let journal = Arc::new(RunJournal::open(profile.store_root().join("journals"))?);
        let sessions = SessionsEngine::new(device_id.clone(), journal, registry.clone());
        sessions.set_delegations(delegation::Delegations::open(profile.store_root()));
        let doc_host = DocHost::new(
            store.clone(),
            DocHostConfig {
                device_id: device_id.clone(),
                default_harness,
            },
        );
        let workspace = WorkspaceHost::open(
            store,
            WorkspaceHostConfig {
                device_id: device_id.clone(),
                device_name: local_device_name(&device_id),
                platform: device_platform(),
                org_id: profile.org_id().to_string(),
                user_id: profile.user_id().to_string(),
            },
        )?;
        doc_host.set_workspace(workspace.clone());
        doc_host.set_sessions(sessions.clone());
        sessions.follow_chat_deletions(workspace.watch_chats());
        let plugins = plugins::Plugins::new(data_dir, &device_id);
        plugins.set_workspace(workspace.clone());
        {
            let (workspace, device_id) = (workspace.clone(), device_id.clone());
            plugins.set_folders(move || {
                let chats = workspace.read_chats().unwrap_or_default();
                let spaces = workspace.read_spaces().unwrap_or_default();
                let mut folders: Vec<String> = chats
                    .into_iter()
                    .filter(|c| c.device_id == device_id)
                    .filter_map(|c| c.cwd)
                    .chain(spaces.into_iter().filter(|s| s.device_id == device_id).map(|s| s.path))
                    .filter(|f| !f.is_empty())
                    .collect();
                folders.sort();
                folders.dedup();
                folders
            });
        }
        let viewport_focus = desktop_notify::ViewportFocus::default();
        {
            let (data_dir, focus) = (data_dir.to_path_buf(), viewport_focus.clone());
            plugins.set_notifier(move |source, title, body, session| {
                let title: String = title.lines().next().unwrap_or_default().trim().chars().take(120).collect();
                desktop_notify::post_for(&data_dir, &focus, source, &title, body, session).to_owned()
            });
        }
        sessions.set_plugins(plugins.clone());
        let mcp_servers = mcp_servers::McpServers::new(&profile, data_dir, &device_id);
        sessions.set_mcp_servers(mcp_servers.clone());
        let bot_projects = bot_projects::BotProjects::open(
            data_dir,
            profile.store_root(),
            &device_id,
            workspace.clone(),
        );
        {
            let bots = bot_projects.clone();
            mcp_servers.set_project_scope(Arc::new(move |chat_id| bots.mcp_scope(chat_id)));
        }
        sessions.set_bot_projects(bot_projects.clone());
        if let Some(bin_dir) = managed::ensure_cli_shim(data_dir) {
            zeronium_harness::set_zeronium_cli_bin_dir(bin_dir);
            sessions.set_cli_shim_ready(true);
        } else {
            sessions.set_cli_shim_ready(false);
        }
        sessions.set_doc_host(doc_host.clone());
        match sessions.recover_stale() {
            Ok(0) => {}
            Ok(recovered) => tracing::info!(recovered, "stale sessions recovered on boot"),
            Err(err) => tracing::error!(error = %err, "stale-session recovery failed"),
        }
        doc_host.boot_recovery_finished();
        doc_host.spawn_transcript_salvage(profile.store_root().join("journals"));
        let repos = Repos::new(data_dir, &device_id);
        sessions.set_scratch_root(repos.scratch_root());
        {
            let secrets = secret_requests::SecretFiles::open(data_dir);
            sessions.set_secret_files(secrets.clone());
            if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                let secrets = Arc::downgrade(&secrets);
                runtime.spawn(async move {
                    let mut every = tokio::time::interval(std::time::Duration::from_secs(60 * 60));
                    every.tick().await;
                    loop {
                        every.tick().await;
                        let Some(secrets) = secrets.upgrade() else { break };
                        tokio::task::spawn_blocking(move || secrets.sweep()).await.ok();
                    }
                });
            }
        }
        doc_host.set_repos(repos.clone());
        let change_requests = CheckoutChangeRequests::start(repos.clone(), &device_id);
        let workspace_files = WorkspaceFiles::new(repos.clone(), workspace.clone(), device_id.clone());
        let terminals = Terminals::new();
        sessions.track_terminal_activity(terminals.clone(), workspace.clone());
        delegation::Supervisor {
            tasks: sessions.delegations(),
            sessions: sessions.clone(),
            doc_host: doc_host.clone(),
            workspace: workspace.clone(),
        }
        .spawn();
        let commands = commands::Commands::default();
        commands.follow_chats(workspace.watch_chats());
        let project_actions = ProjectActionsStore::open(profile.store_root())?;
        doc_host.set_project_action_runtime(project_actions.clone(), terminals.clone());
        let previews = zeronium_preview::PreviewService::new(
            profile.store_root().join("previews.json"),
            device_id.clone(),
            local_device_name(&device_id),
        )
        .map_err(|e| EngineError::Other(e.to_string()))?;
        previews.serve_streams(
            terminals::link::SERVICE_PREFIX,
            Arc::new(terminals::link::Service::new(terminals.clone())),
        );
        let uploads = Uploads::from_root_with_fallback(profile.uploads_root(), None);
        doc_host.set_uploads(uploads.clone());
        let agent_accounts_config = AgentAccountsConfig::detect(data_dir);
        let codex_home = agent_accounts_config.codex_home.clone();
        sessions.set_generated_images(uploads.clone(), codex_home.join("generated_images"));
        let agent_accounts =
            AgentAccounts::with_callback_routes(agent_accounts_config, previews.callback_routes());
        registry.set_account_environment(Arc::new(agent_accounts::PinRunEnvironment(
            agent_accounts.clone(),
        )));
        {
            let agents = plugins.agents().clone();
            agent_accounts.set_pin_hook(Arc::new(move |harness, chat| {
                let agents = agents.clone();
                Box::pin(async move { agents.preparing(harness, &chat).await })
            }));
        }
        plugins.agents().set_host(Arc::new(plugin_agents::EngineAgentHost {
            accounts: agent_accounts.clone(),
            registry: registry.clone(),
            data_dir: repos.data_dir().to_path_buf(),
            workspace: workspace.clone(),
            sessions: sessions.clone(),
            doc_host: doc_host.clone(),
            default_harness,
        }));
        plugins.follow_agents(
            agent_accounts.watch_snapshots(),
            sessions.watch_sessions(),
            workspace.watch_chats(),
        );
        acp_registry::start(data_dir, &registry);
        let harness_updates =
            harness_updates::HarnessUpdateCoordinator::new(data_dir, registry.clone());
        harness_updates.start();
        let app_updates = app_updates::AppUpdates::new(data_dir);
        app_updates.start();
        sessions.set_titles(TitleGenerator::new(
            workspace.clone(),
            registry.clone(),
            repos.clone(),
        ));
        sessions.set_citations(CitationAttributor::new(registry.clone()));
        let diff_sync = CheckoutDiffSync::start(repos.clone(), workspace.clone(), &device_id);
        let turn_diff = diff_sync.clone();
        sessions.set_turn_listener(Arc::new(move |chat_id, cwd| {
            turn_diff.note_turn_start(chat_id, cwd);
        }));
        let spaces_sync = SpacesSync::start(repos.clone(), workspace.clone(), &device_id);
        plugins.start();
        Ok(Self {
            sessions,
            doc_host,
            workspace,
            registry,
            repos,
            workspace_files,
            terminals,
            commands,
            remote_terminals: Default::default(),
            project_actions,
            previews,
            change_requests,
            diff_sync,
            spaces_sync,
            uploads,
            agent_accounts,
            harness_updates,
            app_updates,
            device_id,
            plugins,
            mcp_servers,
            bot_projects,
            workspace_scope: profile.scope(),
            links: std::sync::Mutex::new(None),
            peer_node: std::sync::Mutex::new(None),
            peer_mesh: std::sync::Mutex::new(None),
            viewport_focus,
            _agent_ledger: agent_ledger,
            _instance_lock: lock,
        })
    }

    pub fn workspace_scope(&self) -> WorkspaceScope {
        self.workspace_scope
    }

    pub fn set_links(&self, links: Arc<zeronium_rpc::LinkCache>) {
        self.doc_host.set_links(links.clone());
        self.plugins.set_links(links.clone());
        *self
            .links
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(links);
    }

    pub fn links(&self) -> Option<Arc<zeronium_rpc::LinkCache>> {
        self.links
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub fn set_peer_node(&self, node: zeronium_peer::PeerNode) {
        *self
            .peer_node
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(node);
    }

    pub fn peer_node(&self) -> Option<zeronium_peer::PeerNode> {
        self.peer_node
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub fn set_peer_mesh(&self, mesh: peer_mesh::PeerMesh) {
        *self
            .peer_mesh
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(mesh);
    }

    pub fn peer_mesh(&self) -> Option<peer_mesh::PeerMesh> {
        self.peer_mesh
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub async fn dial_device(
        &self,
        device_id: &str,
    ) -> Result<Arc<zeronium_rpc::RpcClient>, EngineError> {
        let links = self
            .links()
            .ok_or_else(|| EngineError::Other("peer links unavailable (offline)".into()))?;
        links
            .client(device_id)
            .await
            .map_err(|e| EngineError::Other(e.to_string()))
    }

    pub fn rpc_service(&self) -> Arc<EngineRpc> {
        let mut rpc = EngineRpc::new(
            self.sessions.clone(),
            self.doc_host.clone(),
            self.workspace.clone(),
            self.registry.clone(),
            self.repos.clone(),
            self.workspace_files.clone(),
            self.terminals.clone(),
            self.project_actions.clone(),
            self.change_requests.clone(),
            self.diff_sync.clone(),
            self.uploads.clone(),
            self.agent_accounts.clone(),
            self.workspace_scope,
        )
        .with_previews(self.previews.clone())
        .with_remote_terminals(self.remote_terminals.clone())
        .with_commands(self.commands.clone())
        .with_harness_updates(self.harness_updates.clone())
        .with_app_updates(self.app_updates.clone())
        .with_viewport_focus(self.viewport_focus.clone())
        .with_plugins(self.plugins.clone())
        .with_mcp_servers(self.mcp_servers.clone())
        .with_bot_projects(self.bot_projects.clone());
        if let Some(links) = self.links() {
            rpc = rpc.with_links(links);
        }
        if let Some(peer_node) = self.peer_node() {
            rpc = rpc.with_peer_node(peer_node);
        }
        Arc::new(rpc)
    }

    pub async fn shutdown(&self) {
        if let Some(mesh) = self
            .peer_mesh
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            mesh.shutdown();
        }
        self.peer_node
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        self.plugins.shutdown().await;
        self.mcp_servers.shutdown();
        self.previews.shutdown().await;
        self.harness_updates.shutdown().await;
        self.app_updates.shutdown().await;
        self.doc_host.pause_all_queues();
        self.sessions.shutdown().await;
        self.terminals.shutdown();
        self.commands.shutdown().await;
        self.sessions.stop_activity_projection().await;
        self.agent_accounts.shutdown();
        self.change_requests.shutdown();
        self.diff_sync.shutdown().await;
        self.workspace_files.shutdown().await;
        self.spaces_sync.shutdown().await;
        self.doc_host.shutdown_workers().await;
        self.doc_host.flush_all();
        self.workspace.shutdown();
        self.doc_host.checkpoint_store();
        self.sessions.clear_doc_host();
    }
}

pub struct Engine {
    pub config: EngineConfig,
}

pub struct EngineRuntime {
    core: EngineCore,
    notifier: std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
}

struct HeadlessRpc {
    inner: Arc<dyn RpcService>,
    stop_tx: tokio::sync::mpsc::UnboundedSender<()>,
}

#[async_trait]
impl RpcService for HeadlessRpc {
    async fn handle(&self, method: &str, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        if method != methods::STOP_ENGINE {
            return self.inner.handle(method, params).await;
        }

        let stop_tx = self.stop_tx.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            let _ = stop_tx.send(());
        });
        RpcReply::value(&serde_json::json!({ "ok": true }))
    }
}

impl EngineRuntime {
    pub fn core(&self) -> &EngineCore {
        &self.core
    }

    pub fn workspace_scope(&self) -> WorkspaceScope {
        self.core.workspace_scope()
    }

    pub async fn shutdown(&self) {
        self.stop_notifier();
        self.core.previews.stop();
        if let Some(links) = self.core.links() {
            links.disconnect_all();
        }
        self.core.shutdown().await;
    }

    fn stop_notifier(&self) {
        if let Some(task) = self
            .notifier
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            task.abort();
        }
    }
}

impl Drop for EngineRuntime {
    fn drop(&mut self) {
        self.stop_notifier();
    }
}

impl Engine {
    pub fn new(config: EngineConfig) -> Self {
        Self { config }
    }

    pub fn engine_info(
        config: &EngineConfig,
        workspace_scope: WorkspaceScope,
    ) -> Result<EngineInfo, EngineError> {
        std::fs::create_dir_all(&config.data_dir)?;
        Ok(EngineInfo {
            device_id: load_or_create_device_id(&config.data_dir)?,
            workspace_scope,
            cursor_sdk_version: Some(zeronium_harness::CursorHarness::sdk_version().into()),
            capabilities: {
                let mut capabilities = zeronium_proto::capabilities::current();
                if desktop_notify::enabled() {
                    capabilities
                        .push(zeronium_proto::capabilities::DESKTOP_NOTIFICATIONS_V1.to_string());
                }
                capabilities
            },
            build: Some(crate::build_id().to_owned()),
        })
    }

    pub async fn assemble_runtime(
        config: &EngineConfig,
        profile: EngineProfile,
    ) -> anyhow::Result<EngineRuntime> {
        Self::assemble_runtime_inner(config, profile, None, None, None).await
    }

    pub async fn assemble_runtime_with_lock(
        config: &EngineConfig,
        profile: EngineProfile,
        lock: InstanceLock,
    ) -> anyhow::Result<EngineRuntime> {
        Self::assemble_runtime_inner(config, profile, Some(lock), None, None).await
    }

    pub async fn assemble_runtime_with_peer_config(
        config: &EngineConfig,
        profile: EngineProfile,
        registry: Arc<HarnessRegistry>,
        peer_config: zeronium_peer::PeerNodeConfig,
    ) -> anyhow::Result<EngineRuntime> {
        Self::assemble_runtime_inner(
            config,
            profile,
            None,
            Some(registry),
            Some(peer_config),
        )
        .await
    }

    async fn assemble_runtime_inner(
        config: &EngineConfig,
        profile: EngineProfile,
        lock: Option<InstanceLock>,
        registry_override: Option<Arc<HarnessRegistry>>,
        peer_config_override: Option<zeronium_peer::PeerNodeConfig>,
    ) -> anyhow::Result<EngineRuntime> {
        // Zeronium operates strictly local-first + direct P2P.
        zeronium_sync::net_path::spawn_path_monitor();

        let device_root = profile.device_root().to_path_buf();
        let registry = registry_override.unwrap_or_else(|| Arc::new(default_registry()));
        let core = match lock {
            Some(lock) => EngineCore::assemble_with_profile_locked(
                profile,
                registry,
                config.default_harness,
                lock,
            )?,
            None => EngineCore::assemble_with_profile(
                profile,
                registry,
                config.default_harness,
            )?,
        };
        core.registry
            .set_commit_credit(Arc::new(commit_credit::CommitCredit::open(
                &config.data_dir,
                false,
            )));
        let preview_chats = core.workspace.watch_chats();
        let preview_device = core.device_id.clone();
        let preview_terminals = core.terminals.clone();
        let preview_sessions = core.sessions.clone();
        let projects = Arc::new(move || zeronium_preview::Scope {
            chats: preview_chats
                .borrow()
                .iter()
                .filter(|chat| chat.device_id == preview_device)
                .filter_map(|chat| Some((chat.id.clone(), std::path::PathBuf::from(chat.cwd.clone()?))))
                .collect(),
            terminals: preview_terminals.chats(),
            reserved_ports: zeronium_harness::agent_ports::reserved(),
            live: preview_sessions.active_count() > 0 || preview_terminals.any_open(),
        });
        {
            let previews = core.previews.clone();
            let mut sessions = core.sessions.watch_sessions();
            let mut terminals = core.terminals.watch_opened();
            let mut chats = core.workspace.watch_chats();
            let device = core.device_id.clone();
            let folders = move |chats: &[zeronium_proto::Chat]| -> Vec<(String, Option<String>)> {
                chats
                    .iter()
                    .filter(|chat| chat.device_id == device)
                    .map(|chat| (chat.id.clone(), chat.cwd.clone()))
                    .collect()
            };
            let mut served = folders(&chats.borrow_and_update());
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        changed = sessions.changed() => if changed.is_err() { break },
                        changed = terminals.changed() => if changed.is_err() { break },
                        changed = chats.changed() => {
                            if changed.is_err() { break }
                            let now = folders(&chats.borrow_and_update());
                            if now == served { continue }
                            served = now;
                        }
                    }
                    previews.rescan();
                }
            });
        }
        tokio::task::yield_now().await;
        core.previews.start(projects).await?;

        // Direct P2P transport node (mTLS QUIC + TLS/TCP fallback, multi-route LAN + Tailscale).
        let peer_cfg = peer_config_override.unwrap_or_else(|| {
            let mut cfg = zeronium_peer::PeerNodeConfig::new(
                device_root.clone(),
                core.device_id.clone(),
                local_device_name(&core.device_id),
                device_platform(),
            );
            cfg.port = config.peer_port;
            cfg
        });
        let peer_node = match zeronium_peer::PeerNode::start(peer_cfg.clone()).await {
            Ok(node) => node,
            Err(err) if peer_cfg.port != 0 => {
                tracing::warn!(
                    port = peer_cfg.port,
                    error = %err,
                    "preferred peer port unavailable; falling back to ephemeral port"
                );
                let mut fallback = peer_cfg;
                fallback.port = 0;
                zeronium_peer::PeerNode::start(fallback).await?
            }
            Err(err) => return Err(err),
        };
        let links = zeronium_rpc::LinkCache::from_peer_node(peer_node.clone());
        let links_for_presence = links.clone();
        core.workspace
            .set_peer_alive_hook(Arc::new(move |device_id: &str| {
                links_for_presence.reset_cooldown(device_id);
            }));
        core.set_links(links);
        core.set_peer_node(peer_node.clone());
        let rpc_service: Arc<dyn RpcService> = core.rpc_service();
        let mesh = peer_mesh::PeerMesh::start(
            peer_node,
            core.workspace.clone(),
            core.doc_host.clone(),
            core.previews.clone(),
            core.terminals.clone(),
            rpc_service,
        );
        core.set_peer_mesh(mesh);

        tracing::info!(
            device_id = %core.device_id,
            peer_port = core.peer_node().map(|n| n.port()).unwrap_or(0),
            "engine core assembled (direct P2P mode)"
        );
        zeronium_harness::acp::prewarm_managed_adapters();

        let notifier = desktop_notify::enabled()
            .then(|| desktop_notify::spawn(&core, config.data_dir.clone()));
        Ok(EngineRuntime {
            core,
            notifier: std::sync::Mutex::new(notifier),
        })
    }

    pub async fn run(self) -> anyhow::Result<()> {
        let config = self.config;
        tracing::info!(data_dir = %config.data_dir.display(), "engine starting");
        sessions::expect_ipc_port(true);

        std::fs::create_dir_all(&config.data_dir)?;
        let profile = EngineProfile::local(&config.data_dir)?;

        let runtime = Self::assemble_runtime(&config, profile).await?;

        let (stop_tx, mut stop_rx) = tokio::sync::mpsc::unbounded_channel();
        let service: Arc<dyn RpcService> = Arc::new(HeadlessRpc {
            inner: runtime.core().rpc_service(),
            stop_tx,
        });
        let server = serve_ipc(config.ipc_port, &config.data_dir, service).await?;
        runtime
            .core()
            .sessions
            .set_ipc_token_file(zeronium_rpc::ipc_auth::agent_token_path(&config.data_dir));
        if let Err(err) = runtime
            .core()
            .sessions
            .serve_mcp_endpoint(runtime.core().rpc_service())
            .await
        {
            tracing::warn!(error = %err, "agent MCP endpoint not served; agents get `zeronium mcp`");
        }
        runtime.core().sessions.set_ipc_port(config.ipc_port);
        let corruption_watch = watch_store_corruption(
            runtime.core().doc_host.store().path().to_path_buf(),
        );

        tokio::select! {
            result = shutdown_signal() => result?,
            requested = stop_rx.recv() => {
                if requested.is_some() {
                    tracing::info!("headless shutdown requested over IPC");
                }
            }
        }
        tracing::info!("shutting down");
        corruption_watch.abort();
        server.abort();
        runtime.shutdown().await;
        Ok(())
    }
}

fn watch_store_corruption(store: PathBuf) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            if zeronium_sync::corruption_seen() {
                zeronium_sync::request_store_check(&store);
                tracing::error!("the docs store is damaged; it's rebuilt on the next start");
                return;
            }
        }
    })
}

async fn shutdown_signal() -> std::io::Result<()> {
    #[cfg(unix)]
    {
        let mut sigterm =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        tokio::select! {
            result = tokio::signal::ctrl_c() => result,
            _ = sigterm.recv() => Ok(()),
        }
    }
    #[cfg(not(unix))]
    {
        tokio::signal::ctrl_c().await
    }
}

pub async fn serve_ipc(
    port: u16,
    data_dir: &Path,
    service: std::sync::Arc<dyn zeronium_rpc::RpcService>,
) -> std::io::Result<tokio::task::JoinHandle<()>> {
    let tokens = zeronium_rpc::ipc_auth::issue_tokens(data_dir)?;
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await.map_err(|err| {
        if err.kind() == std::io::ErrorKind::AddrInUse {
            std::io::Error::new(err.kind(), format!("another program is using port {port}"))
        } else {
            err
        }
    })?;
    tracing::info!(port, "IPC server listening");
    Ok(tokio::spawn(zeronium_rpc::serve_ws_listener_scoped(
        listener, service, tokens,
    )))
}

fn local_device_name(device_id: &str) -> String {
    select_local_device_name(
        [
            std::env::var("ZERONIUM_DEVICE_NAME").ok(),
            native_friendly_device_name(),
            std::env::var("HOSTNAME").ok(),
            gethostname::gethostname().into_string().ok(),
            std::fs::read_to_string("/etc/hostname").ok(),
        ],
        device_id,
        std::env::consts::OS,
    )
}

fn select_local_device_name(
    candidates: impl IntoIterator<Item = Option<String>>,
    device_id: &str,
    platform: &str,
) -> String {
    candidates
        .into_iter()
        .flatten()
        .map(|name| name.trim().to_string())
        .find(|name| !name.is_empty())
        .unwrap_or_else(|| {
            let platform = match platform {
                "macos" => "macOS",
                "windows" => "Windows",
                "linux" => "Linux",
                _ => "Local",
            };
            let short_id: String = device_id.chars().take(8).collect();
            format!("{platform} device {short_id}")
        })
}

#[cfg(target_os = "macos")]
fn native_friendly_device_name() -> Option<String> {
    let output = std::process::Command::new("/usr/sbin/scutil")
        .args(["--get", "ComputerName"])
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(not(target_os = "macos"))]
fn native_friendly_device_name() -> Option<String> {
    #[cfg(target_os = "windows")]
    return std::env::var("COMPUTERNAME").ok();

    #[cfg(not(target_os = "windows"))]
    None
}

#[cfg(all(test, windows))]
mod identity_lock_retry_tests {
    use super::*;

    #[test]
    fn acquire_retries_through_sharing_violations() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("device-id.lock");

        {
            use std::os::windows::fs::OpenOptionsExt;
            let holder = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .share_mode(0)
                .open(&path)
                .unwrap();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(50));
                drop(holder);
            });
        }

        let lock = DeviceIdentityLock::acquire(dir.path());
        assert!(
            lock.is_ok(),
            "acquire did not retry through the sharing violation"
        );
    }
}

#[cfg(test)]
mod device_name_tests {
    use super::select_local_device_name;

    fn name(candidates: &[Option<&str>], device_id: &str, platform: &str) -> String {
        select_local_device_name(
            candidates
                .iter()
                .map(|candidate| candidate.map(str::to_string)),
            device_id,
            platform,
        )
    }

    #[test]
    fn explicit_override_wins_and_is_trimmed() {
        assert_eq!(
            name(
                &[Some("  Studio Mac  "), Some("system-host")],
                "17bc0aa2-rest",
                "macos"
            ),
            "Studio Mac"
        );
    }

    #[test]
    fn native_friendly_name_wins_over_hostnames() {
        assert_eq!(
            name(
                &[
                    None,
                    Some("MacBook Pro de Jose"),
                    None,
                    Some("MacBook-Pro.local"),
                ],
                "17bc0aa2-rest",
                "macos"
            ),
            "MacBook Pro de Jose"
        );
    }

    #[test]
    fn windows_computer_name_is_used_when_present() {
        assert_eq!(
            name(
                &[None, Some("DESKTOP-123"), Some("shell-host")],
                "17bc0aa2-rest",
                "windows"
            ),
            "DESKTOP-123"
        );
    }

    #[test]
    fn blank_candidates_are_ignored() {
        assert_eq!(
            name(
                &[Some("  "), None, Some("\n"), Some("linux-box")],
                "17bc0aa2-rest",
                "linux"
            ),
            "linux-box"
        );
    }

    #[test]
    fn final_fallback_is_platform_specific_and_distinct() {
        assert_eq!(
            name(&[None, Some(" ")], "17bc0aa2-rest", "linux"),
            "Linux device 17bc0aa2"
        );
    }
}

fn load_or_create_device_id(data_dir: &Path) -> Result<String, EngineError> {
    std::fs::create_dir_all(data_dir)?;
    let _identity_lock = DeviceIdentityLock::acquire(data_dir)?;
    let path = data_dir.join("device-id");
    let recovering_empty = match std::fs::read_to_string(&path) {
        Ok(id) if !id.trim().is_empty() => return Ok(id.trim().to_string()),
        Ok(_) => true,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
        Err(err) => return Err(err.into()),
    };

    let id = new_id();
    let temp_path = data_dir.join(format!(
        ".device-id.tmp-{}-{}",
        std::process::id(),
        new_id()
    ));
    let write_result = (|| -> Result<(), EngineError> {
        let mut temp = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)?;
        temp.write_all(id.as_bytes())?;
        temp.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_result {
        let _ = std::fs::remove_file(&temp_path);
        return Err(err);
    }

    let publish_result = if recovering_empty {
        match std::fs::read_to_string(&path) {
            Ok(id) if !id.trim().is_empty() => {
                let _ = std::fs::remove_file(&temp_path);
                return Ok(id.trim().to_string());
            }
            Ok(_) => replace_empty_device_id(&temp_path, &path),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                std::fs::hard_link(&temp_path, &path)
            }
            Err(err) => Err(err),
        }
    } else {
        std::fs::hard_link(&temp_path, &path)
    };
    let _ = std::fs::remove_file(&temp_path);
    match publish_result {
        Ok(()) => Ok(id),
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            let winner = std::fs::read_to_string(&path)?;
            if winner.trim().is_empty() {
                Err(EngineError::Other(format!(
                    "invalid device identity {}: file is empty",
                    path.display()
                )))
            } else {
                Ok(winner.trim().to_string())
            }
        }
        Err(err) => Err(err.into()),
    }
}

struct DeviceIdentityLock {
    _file: std::fs::File,
}

impl DeviceIdentityLock {
    fn acquire(data_dir: &Path) -> Result<Self, EngineError> {
        let path = data_dir.join("device-id.lock");
        let mut options = std::fs::OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);

        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.share_mode(0);
            let mut retries = 200;
            let file = loop {
                match options.open(&path) {
                    Ok(file) => break file,
                    Err(err)
                        if (err.raw_os_error()
                            == Some(
                                windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION as i32,
                            )
                            || err.kind() == std::io::ErrorKind::PermissionDenied)
                            && retries > 0 =>
                    {
                        retries -= 1;
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    Err(err) => return Err(err.into()),
                }
            };
            return Ok(Self { _file: file });
        }

        #[cfg(not(windows))]
        let file = options.open(&path)?;

        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            loop {
                if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } == 0 {
                    break;
                }
                let err = std::io::Error::last_os_error();
                if err.raw_os_error() != Some(libc::EINTR) {
                    return Err(err.into());
                }
            }
        }

        #[cfg(not(windows))]
        Ok(Self { _file: file })
    }
}

fn replace_empty_device_id(temp_path: &Path, path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        std::fs::rename(temp_path, path)
    }
    #[cfg(not(unix))]
    {
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
        std::fs::hard_link(temp_path, path)
    }
}

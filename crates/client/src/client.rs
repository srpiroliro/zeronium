use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::Duration;

use chrono::{TimeZone, Utc};
use tokio_util::sync::CancellationToken;
use zeronium_doc::RegistryDoc;
use zeronium_proto::{Chat, ChatConfig, SidebarPinChange, SidebarSectionChange};

use crate::attachments::{self, AttachmentCache};
use crate::catalog::{self, HarnessInfo, ModelInfo};
use crate::config::{ClientConfig, Credentials};
use crate::connectivity::{
    Connectivity, ConnectivityState, ConnectivityTracker, RawConnectivity, SendState,
};
use crate::demo::DemoHost;
use crate::error::{ClientError, Result};
use crate::events::{ClientEvent, ClientListener, EventPump};
use crate::live::LiveBackend;
use crate::rpc::{FolderListing, ProgressFn, QUEUED_ATTACHMENTS_MIN, RepoRef, capability};
use crate::session::{HostCapabilities, OutgoingAttachment, RoomState, SessionCore, SessionHandle};
use crate::workspace::{SearchHit, WorkspaceSnapshot, WorkspaceStore};
use crate::{lock, now_ms, read, write};

const ATTACHMENT_CACHE_BYTES: usize = 48 * 1024 * 1024;
/// The clock while something counts seconds: a send waiting on its host, a
/// connectivity change inside its grace, a viewed chat still loading.
const TICK: Duration = Duration::from_secs(1);
/// The clock otherwise: time labels ("now", "3m") and presence expiry move
/// in tens of seconds, and every real change arrives as an event anyway.
fn idle_tick() -> Duration {
    crate::energy::pick(Duration::from_secs(15), Duration::from_secs(30))
}
pub const WARM_SESSION_CAP: usize = 6;
pub const PRELOAD_CAP: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionTarget {
    Project { space_id: String },
    Projectless { device_id: String },
}

#[derive(Debug, Clone, PartialEq)]
pub struct NewSession {
    pub target: SessionTarget,
    pub config: Option<ChatConfig>,
    pub branch: Option<String>,
    pub cwd: Option<String>,
    pub title: Option<String>,
}

pub(crate) enum Backend {
    Demo(Arc<DemoHost>),
    Live(Box<LiveBackend>),
}

pub(crate) struct ClientInner {
    pub(crate) config: ClientConfig,
    pub(crate) credentials: Credentials,
    pub(crate) events: Arc<EventPump>,
    pub(crate) workspace: WorkspaceStore,
    pub(crate) attachment_cache: AttachmentCache,
    backend: OnceLock<Backend>,
    sessions: Mutex<HashMap<String, Arc<SessionCore>>>,
    pub(crate) cancel: CancellationToken,
    connectivity_tracker: Mutex<ConnectivityTracker>,
    connectivity: RwLock<Connectivity>,
    path_online: AtomicBool,
    foreground: AtomicBool,
    synced: AtomicBool,
    /// A workspace recompute was skipped in the background; foreground
    /// catches up.
    workspace_stale: AtomicBool,
    ticker_wake: Arc<tokio::sync::Notify>,
    ticker_fast: AtomicBool,
    pub(crate) harness_catalogs: Mutex<HashMap<String, Vec<HarnessInfo>>>,
    pub(crate) remote_terminals: zeronium_term_link::remote::RemoteTerminals,
    pub(crate) terminals_wake: Arc<tokio::sync::Notify>,
}

impl Drop for ClientInner {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl ClientInner {
    pub(crate) fn backend(&self) -> &Backend {
        self.backend.get().expect("backend initialized")
    }

    pub(crate) fn demo(&self) -> Option<&Arc<DemoHost>> {
        match self.backend() {
            Backend::Demo(demo) => Some(demo),
            Backend::Live(_) => None,
        }
    }

    pub(crate) fn is_demo(&self) -> bool {
        self.demo().is_some()
    }

    pub(crate) fn live(&self) -> Option<&LiveBackend> {
        match self.backend.get()? {
            Backend::Live(live) => Some(live),
            Backend::Demo(_) => None,
        }
    }

    pub(crate) fn session_core(&self, chat_id: &str) -> Option<Arc<SessionCore>> {
        lock(&self.sessions).get(chat_id).cloned()
    }

    pub(crate) fn cores(&self) -> Vec<Arc<SessionCore>> {
        lock(&self.sessions).values().cloned().collect()
    }

    pub(crate) fn network_online(&self) -> bool {
        self.path_online.load(Ordering::Acquire)
    }

    pub(crate) fn is_foreground(&self) -> bool {
        self.foreground.load(Ordering::Acquire)
    }

    pub(crate) fn recompute_workspace(self: &Arc<Self>) {
        // Nobody sees the workspace while the app is in the background
        // (presence ticks, registry heartbeats): derive it once on return.
        if !self.foreground.load(Ordering::Acquire) && !self.is_demo() {
            self.workspace_stale.store(true, Ordering::Release);
            return;
        }
        self.workspace_stale.store(false, Ordering::Release);
        let send_states: HashMap<String, SendState> = self
            .cores()
            .iter()
            .filter_map(|core| core.send_state().map(|s| (core.chat_id.clone(), s)))
            .collect();
        let synced = self.synced.load(Ordering::Acquire);
        if let Some(revision) =
            self.workspace
                .recompute(&self.config.device_id, &send_states, synced)
        {
            self.events.workspace(revision);
            for core in self.cores() {
                core.refresh();
            }
        }
    }

    pub(crate) fn after_registry_write(self: &Arc<Self>) {
        if let Backend::Live(live) = self.backend() {
            live.registry_written();
        }
        self.recompute_workspace();
    }

    pub(crate) fn registry_changed(self: &Arc<Self>) {
        let Some(live) = self.live() else { return };
        let posture = live.registry_posture();
        if posture.synced {
            self.synced.store(true, Ordering::Release);
            match self
                .workspace
                .mutate(|doc| doc.reconcile_sidebar_pins(true))
            {
                Ok(true) => live.registry_written(),
                Ok(false) => {}
                Err(err) => tracing::warn!(error = %err, "sidebar pin reconcile failed"),
            }
        }
        live.mark_registry_dirty();
        if let Some(presence) = live.presence() {
            self.adopt_presence(live, presence);
        }
        self.recompute_connectivity();
        self.recompute_workspace();
        self.reconcile_change_request_watches();
        // A chat row may have arrived (its room can open now) or a host may
        // have started or stopped asking a question: let each chat re-check.
        for core in self.cores() {
            core.wake_keeper();
        }
    }

    pub(crate) fn presence_fresh(&self, device: &str) -> bool {
        self.workspace
            .presence()
            .get(device)
            .is_some_and(|at| now_ms() - at < crate::connectivity::PRESENCE_FRESH_MS)
    }

    fn adopt_presence(&self, live: &LiveBackend, presence: HashMap<String, i64>) -> bool {
        let (changed, back) = self.workspace.adopt_presence(presence, now_ms());
        for device in &back {
            live.relay.peer_alive(device);
        }
        changed
    }

    pub(crate) fn reconcile_change_request_watches(self: &Arc<Self>) {
        let Some(live) = self.live() else { return };
        if !self.foreground.load(Ordering::Acquire) {
            live.relay.stop_watches();
            return;
        }
        let (state, _) = self.workspace.state();
        let targets = state
            .chats
            .iter()
            .filter(|c| !c.archived && c.parent_chat_id.is_none())
            .filter_map(|c| {
                let source = c.source_context.as_ref()?;
                let branch = source.branch.trim();
                (!branch.is_empty() && !source.repo_root.is_empty()).then(|| {
                    crate::live::relay::WatchKey {
                        device_id: c.device_id.clone(),
                        cwd: source.repo_root.clone(),
                        branch: branch.to_owned(),
                    }
                })
            })
            .collect();
        live.relay.reconcile_watches(self, targets);
    }

    pub(crate) fn registry_write<R>(
        self: &Arc<Self>,
        f: impl FnOnce(&mut RegistryDoc) -> std::result::Result<R, zeronium_doc::DocError>,
    ) -> Result<R> {
        let result = self.workspace.mutate(f)?;
        self.after_registry_write();
        Ok(result)
    }

    pub(crate) fn mark_seen(self: &Arc<Self>, chat_id: &str) {
        let _ = self.registry_write(|doc| doc.set_chat_seen(chat_id, Utc::now()));
    }

    fn raw_connectivity(&self) -> RawConnectivity {
        match self.live() {
            None => RawConnectivity {
                path_offline: !self.network_online(),
                registry_connected: true,
                registry_retry_at_ms: None,
                last_failure: None,
                chat_rooms: Vec::new(),
            },
            Some(live) => {
                let posture = live.registry_posture();
                RawConnectivity {
                    path_offline: !self.network_online(),
                    registry_connected: posture.connected,
                    registry_retry_at_ms: posture.retry_at_ms,
                    last_failure: posture.last_failure,
                    chat_rooms: live.peer_mesh().chat_room_states(),
                }
            }
        }
    }

    pub(crate) fn recompute_connectivity(self: &Arc<Self>) {
        let raw = self.raw_connectivity();
        self.recompute_connectivity_with(&raw, now_ms());
    }

    fn recompute_connectivity_if_needed(self: &Arc<Self>, now: i64) {
        let raw = self.raw_connectivity();
        if !lock(&self.connectivity_tracker).needs_compute(&raw, now) {
            return;
        }
        self.recompute_connectivity_with(&raw, now);
    }

    fn recompute_connectivity_with(self: &Arc<Self>, raw: &RawConnectivity, now: i64) {
        let (next, settling) = {
            let mut tracker = lock(&self.connectivity_tracker);
            let next = tracker.compute(raw, now);
            (next, tracker.awaiting_grace(now))
        };
        if settling {
            self.wake_ticker();
        }
        let changed = {
            let mut current = write(&self.connectivity);
            if *current == next {
                false
            } else {
                *current = next.clone();
                true
            }
        };
        if changed {
            self.events.ordered(ClientEvent::ConnectivityChanged(next));
            for core in self.cores() {
                core.refresh();
            }
            if let Some(demo) = self.demo()
                && self.network_online()
            {
                demo.network_recovered();
            }
        }
    }

    pub(crate) fn connectivity(&self) -> Connectivity {
        read(&self.connectivity).clone()
    }

    pub(crate) fn chat_delivery_degraded(&self, chat_id: &str) -> bool {
        let connectivity = self.connectivity();
        if connectivity.state == ConnectivityState::Offline {
            return true;
        }
        if connectivity.degraded_chats.iter().any(|c| c == chat_id) {
            return true;
        }
        if !matches!(
            connectivity.state,
            ConnectivityState::Connected | ConnectivityState::Disabled
        ) {
            return true;
        }
        self.workspace
            .snapshot()
            .session(chat_id)
            .is_some_and(|row| !row.device_online)
    }

    pub(crate) fn room_state(&self, chat_id: &str) -> RoomState {
        let connectivity = self.connectivity();
        let degraded = connectivity.degraded_chats.iter().any(|c| c == chat_id);
        let live_room = self.live().and_then(|live| {
            live.peer_mesh()
                .chat_room_states()
                .into_iter()
                .find(|(id, _, _)| id == chat_id)
        });
        let connected = match live_room {
            Some((_, conn, _)) => conn && connectivity.state != ConnectivityState::Offline,
            None => connectivity.state != ConnectivityState::Offline,
        };
        let retry_at_ms = live_room
            .and_then(|(_, _, retry)| retry)
            .or(connectivity.retry_at_ms);
        RoomState {
            connected,
            retry_at_ms,
            degraded,
        }
    }

    pub(crate) fn host_capabilities(
        &self,
        device_id: &str,
        harness: Option<&str>,
    ) -> HostCapabilities {
        let workspace = self.workspace.snapshot();
        let Some(device) = workspace.device(device_id) else {
            return HostCapabilities::default();
        };
        let has = |cap: &str| device.capabilities.iter().any(|c| c == cap);
        let mid_turn_steering = harness.and_then(|harness| {
            lock(&self.harness_catalogs)
                .get(device_id)
                .and_then(|list| list.iter().find(|h| h.id == harness))
                .and_then(HarnessInfo::mid_turn_steering)
        });
        HostCapabilities {
            message_queue: has(capability::MESSAGE_QUEUE_V1),
            queue_actions: has(capability::MESSAGE_QUEUE_ACTIONS_V1),
            queue_attachments: has(capability::MESSAGE_QUEUE_ATTACHMENTS_V1),
            clean_attachment_text: has(capability::MESSAGE_QUEUE_CLEAN_ATTACHMENT_TEXT_V1),
            queue_edit_lease: has(capability::MESSAGE_QUEUE_EDIT_LEASE_V1),
            queued_attachments: device
                .version
                .as_deref()
                .and_then(zeronium_proto::version_triple)
                .is_some_and(|v| v >= QUEUED_ATTACHMENTS_MIN),
            mid_turn_steering,
            provider_switch: has(capability::PROVIDER_SWITCH_V1),
        }
    }

    pub(crate) fn stage_attachments(
        &self,
        chat_id: &str,
        device_id: &str,
        attachments: &[OutgoingAttachment],
    ) -> Result<Vec<String>> {
        if let Some(too_big) = attachments
            .iter()
            .find(|a| a.data.len() > attachments::MAX_ATTACHMENT_BYTES)
        {
            return Err(ClientError::InvalidArgument(format!(
                "{} is larger than 24 MB",
                too_big.name
            )));
        }
        attachments
            .iter()
            .map(|attachment| {
                let upload_id = crate::new_id();
                let name = attachments::upload_file_name(&attachment.name);
                let reference = attachments::pending_ref(&upload_id, &name);
                if let Some(live) = self.live() {
                    let meta = crate::live::escort::StashMeta {
                        upload_id: upload_id.clone(),
                        chat_id: chat_id.to_owned(),
                        host_device_id: device_id.to_owned(),
                        name: name.clone(),
                        created_at_ms: now_ms(),
                    };
                    live.escorts
                        .stash(&meta, &attachment.data)
                        .map_err(|e| ClientError::Storage(e.to_string()))?;
                }
                self.attachment_cache
                    .put(device_id, &reference, Arc::new(attachment.data.clone()));
                Ok(reference)
            })
            .collect()
    }

    pub(crate) fn after_command(self: &Arc<Self>, core: &Arc<SessionCore>, has_attachments: bool) {
        match self.backend() {
            Backend::Demo(demo) => demo.on_command(&core.chat_id),
            Backend::Live(live) => {
                if has_attachments {
                    live.escorts.respawn_chat(self, &core.chat_id);
                }
            }
        }
    }

    pub(crate) async fn host_rpc(
        self: &Arc<Self>,
        device_id: &str,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value> {
        match self.backend() {
            Backend::Demo(demo) => demo.host_rpc(device_id, method, params).await,
            Backend::Live(live) => live.relay.call(device_id, method, params).await,
        }
    }

    pub(crate) async fn host_subscribe(
        self: &Arc<Self>,
        device_id: &str,
        method: &str,
        params: serde_json::Value,
    ) -> Result<crate::host_stream::HostStream> {
        match self.backend() {
            Backend::Demo(demo) => demo.host_subscribe(device_id, method, params).await,
            Backend::Live(live) => live
                .relay
                .subscribe(device_id, method, params)
                .await
                .map(crate::host_stream::HostStream::Live),
        }
    }

    pub(crate) fn kick_room(&self, _chat_id: &str) {
        if let Some(live) = self.live() {
            live.kick();
        }
    }

    pub(crate) fn evict_sessions(&self) {
        let evicted: Vec<Arc<SessionCore>> = {
            let mut sessions = lock(&self.sessions);
            let mut idle: Vec<(i64, String)> = sessions
                .values()
                .filter(|core| {
                    !core.view_attached()
                        && !core.has_pending_sends()
                        && !core.unsynced()
                        && !core.snapshot().streaming
                })
                .map(|core| (core.touched_ms(), core.chat_id.clone()))
                .collect();
            if idle.len() <= WARM_SESSION_CAP {
                return;
            }
            idle.sort();
            let excess = idle.len() - WARM_SESSION_CAP;
            idle.into_iter()
                .take(excess)
                .filter_map(|(_, chat_id)| {
                    tracing::debug!(chat = %chat_id, "evicting warm session");
                    sessions.remove(&chat_id)
                })
                .collect()
        };
        // Evicting stops the chat's sync (an evicted chat used to keep
        // importing every delta and re-syncing on each reconnect); dropping
        // the core may flush its snapshot, so do it off the caller's thread.
        for core in &evicted {
            core.close_room();
        }
        if !evicted.is_empty() {
            crate::runtime::shared().spawn_blocking(move || drop(evicted));
        }
    }

    /// How soon the clock needs to tick again.
    fn tick_interval(&self) -> Duration {
        let counting = self.cores().iter().any(|core| {
            core.has_pending_sends() || (core.view_attached() && core.snapshot().entries.is_empty())
        }) || lock(&self.connectivity_tracker).awaiting_grace(now_ms());
        if counting { TICK } else { idle_tick() }
    }

    /// Something started counting seconds (a send, a loading view, a
    /// connectivity grace): bring the next tick forward if the clock is slow.
    pub(crate) fn wake_ticker(&self) {
        if !self.ticker_fast.swap(true, Ordering::AcqRel) {
            self.ticker_wake.notify_one();
        }
    }

    fn tick(self: &Arc<Self>) {
        let now = now_ms();
        let mut presence_changed = false;
        if let Some(live) = self.live()
            && let Some(presence) = live.presence()
        {
            presence_changed = self.adopt_presence(live, presence);
        }
        self.recompute_connectivity_if_needed(now);
        let synced = self.synced.load(Ordering::Acquire);
        if presence_changed || self.workspace.needs_recompute(now, synced) {
            self.recompute_workspace();
        }
        for core in self.cores() {
            if core.has_pending_sends() {
                core.refresh();
            } else if core.composer_needs_time_tick(self, now) {
                core.recompute_composer(self);
            }
        }
    }
}

#[derive(Clone)]
pub struct Client {
    pub(crate) inner: Arc<ClientInner>,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client")
            .field("device_id", &self.inner.config.device_id)
            .field("demo", &self.inner.is_demo())
            .finish()
    }
}

impl Client {
    pub async fn voice_transport(
        &self,
        device_id: &str,
    ) -> Result<Arc<zeronium_voice_session::RpcTransport>> {
        let live = self.inner.live().ok_or_else(|| {
            ClientError::Unsupported("remote voice requires a connected account".into())
        })?;
        live.relay.voice_transport(device_id).await
    }
    pub fn voice_cancellation(&self) -> CancellationToken {
        self.inner.cancel.child_token()
    }

    pub fn new(
        config: ClientConfig,
        credentials: Credentials,
        listener: Arc<dyn ClientListener>,
    ) -> Result<Self> {
        if config.device_id.trim().is_empty() {
            return Err(ClientError::InvalidArgument("device_id is required".into()));
        }
        let events = EventPump::new(listener);
        if !credentials.is_demo() {
            // The app reports resumes itself (`on_foreground`); without this
            // a task polls the clock every second to spot a suspend.
            zeronium_sync::wake::use_os_wake_events();
        }
        let (registry, store) = if credentials.is_demo() {
            let mut registry = RegistryDoc::new(config.device_id.clone());
            registry.set_local_only(true);
            (registry, None)
        } else {
            let (store, registry) = LiveBackend::open(&config.data_dir, &config.device_id)?;
            (registry, Some(store))
        };
        let inner = Arc::new(ClientInner {
            workspace: WorkspaceStore::new(registry),
            events: events.clone(),
            attachment_cache: AttachmentCache::new(ATTACHMENT_CACHE_BYTES),
            backend: OnceLock::new(),
            sessions: Mutex::new(HashMap::new()),
            cancel: CancellationToken::new(),
            connectivity_tracker: Mutex::new(ConnectivityTracker::default()),
            connectivity: RwLock::new(Connectivity {
                state: if credentials.is_demo() {
                    ConnectivityState::Connected
                } else {
                    ConnectivityState::Reconnecting
                },
                ..Default::default()
            }),
            path_online: AtomicBool::new(true),
            foreground: AtomicBool::new(true),
            synced: AtomicBool::new(false),
            workspace_stale: AtomicBool::new(false),
            ticker_wake: Arc::new(tokio::sync::Notify::new()),
            ticker_fast: AtomicBool::new(true),
            harness_catalogs: Mutex::new(HashMap::new()),
            remote_terminals: Default::default(),
            terminals_wake: Arc::new(tokio::sync::Notify::new()),
            credentials: credentials.clone(),
            config,
        });
        let backend = match &credentials {
            Credentials::Demo(options) => {
                let demo = DemoHost::new(&inner, options.clone());
                demo.seed(&inner)?;
                inner.synced.store(true, Ordering::Release);
                Backend::Demo(demo)
            }
            Credentials::Peer => Backend::Live(Box::new({
                inner.synced.store(true, Ordering::Release);
                catalog::DiskCatalog::new(&inner.config.data_dir).warm_labels();
                LiveBackend::new(
                    &inner,
                    store.ok_or_else(|| ClientError::Internal("docs store missing".into()))?,
                )?
            })),
        };
        let _ = inner.backend.set(backend);
        events.start(inner.cancel.clone());
        inner.recompute_workspace();
        match inner.backend() {
            Backend::Demo(demo) => demo.start(&inner, inner.cancel.clone()),
            Backend::Live(live) => {
                live.start(&inner);
                inner.recompute_connectivity();
            }
        }
        if !inner.is_demo() {
            zeronium_sync::wake::set_resting(false);
        }
        let ticker = Arc::downgrade(&inner);
        let cancel = inner.cancel.clone();
        let wake = inner.ticker_wake.clone();
        crate::runtime::shared().spawn(async move {
            let mut wait = TICK;
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => return,
                    _ = tokio::time::sleep(wait) => {}
                    _ = wake.notified() => {}
                }
                let Some(inner) = ticker.upgrade() else {
                    return;
                };
                if inner.foreground.load(Ordering::Acquire) {
                    inner.tick();
                    wait = inner.tick_interval();
                } else {
                    // Backgrounded: nothing ticks until on_foreground wakes us.
                    wait = Duration::from_secs(3600);
                }
                inner.ticker_fast.store(wait == TICK, Ordering::Release);
            }
        });
        Ok(Self { inner })
    }

    pub fn config(&self) -> &ClientConfig {
        &self.inner.config
    }

    pub fn is_demo(&self) -> bool {
        self.inner.is_demo()
    }

    pub fn device_id(&self) -> &str {
        &self.inner.config.device_id
    }

    pub fn user_id(&self) -> &str {
        self.inner.credentials.user_id()
    }

    pub fn org_id(&self) -> &str {
        self.inner.credentials.org_id()
    }

    pub fn shutdown(&self) {
        match self.inner.backend() {
            Backend::Demo(demo) => demo.stop(),
            Backend::Live(live) => {
                live.flush_registry(&self.inner);
                live.stop();
            }
        }
        self.inner.cancel.cancel();
        lock(&self.inner.sessions).clear();
        self.inner.attachment_cache.clear();
    }

    pub fn workspace(&self) -> Arc<WorkspaceSnapshot> {
        self.inner.workspace.snapshot()
    }

    pub fn connectivity(&self) -> Connectivity {
        self.inner.connectivity()
    }

    pub fn session_config(&self, chat_id: &str) -> Option<ChatConfig> {
        self.inner.workspace.chat(chat_id).and_then(|c| c.config)
    }

    pub fn search(&self, query: &str, limit: usize) -> Vec<SearchHit> {
        self.workspace().search(query, limit)
    }

    pub fn create_session(&self, new: NewSession) -> Result<String> {
        let (state, _) = self.inner.workspace.state();
        let id = crate::new_id();
        let now = Utc::now();
        let (device_id, space_id, cwd) = match &new.target {
            SessionTarget::Project { space_id } => {
                let space = state
                    .spaces
                    .iter()
                    .find(|s| &s.id == space_id)
                    .ok_or_else(|| ClientError::NotFound(space_id.clone()))?;
                (
                    space.device_id.clone(),
                    Some(space.id.clone()),
                    new.cwd.clone().unwrap_or_else(|| space.path.clone()),
                )
            }
            SessionTarget::Projectless { device_id } => {
                let host = state
                    .devices
                    .iter()
                    .find(|d| &d.id == device_id)
                    .ok_or_else(|| ClientError::NotFound(device_id.clone()))?;
                if matches!(host.platform.as_str(), "ios" | "ipados") {
                    return Err(ClientError::InvalidArgument(
                        "that device can't host sessions".into(),
                    ));
                }
                let cwd = if host
                    .capabilities
                    .iter()
                    .any(|c| c == crate::rpc::capability::PROJECTLESS_SCRATCH_V1)
                {
                    zeronium_proto::projectless::scratch_cwd(&id, now)
                } else {
                    "~".to_owned()
                };
                (device_id.clone(), None, cwd)
            }
        };
        let chat = Chat {
            id,
            device_id,
            title: new.title.filter(|t| !t.trim().is_empty()),
            archived: false,
            cwd: Some(cwd),
            branch: new.branch,
            checkout_id: None,
            source_context: None,
            config: new.config,
            last_message_preview: None,
            last_message_at: None,
            created_at: now,
            harness_session_id: None,
            harness_session_cwd: None,
            harness_session_harness: None,
            space_id,
            last_seen_at: None,
            room_gen: Some(2),
            parent_chat_id: None,
            child_kind: None,
            sleep: None,
        };
        let id = chat.id.clone();
        self.inner.registry_write(|doc| doc.upsert_chat(&chat))?;
        if let Some(live) = self.inner.live() {
            live.note_local_chat(&id);
        }
        self.forward_outbound_only_mutate(&chat.device_id, {
            let mut m = serde_json::json!({
                "op": "createChat",
                "chatId": id,
                "deviceId": chat.device_id,
            });
            if let Some(space_id) = &chat.space_id {
                m["spaceId"] = serde_json::json!(space_id);
            }
            if let Some(config) = &chat.config {
                m["config"] = serde_json::json!(config);
            }
            if let Some(branch) = &chat.branch {
                m["branch"] = serde_json::json!(branch);
            }
            if let Some(cwd) = &chat.cwd {
                m["cwd"] = serde_json::json!(cwd);
            }
            m
        });
        if let Some(title) = &chat.title {
            self.forward_outbound_only_mutate(
                &chat.device_id,
                serde_json::json!({ "op": "renameChat", "chatId": id, "title": title }),
            );
        }
        Ok(id)
    }

    fn forward_outbound_only_mutate(&self, device_id: &str, params: serde_json::Value) {
        let Some(live) = self.inner.live() else {
            return;
        };
        if !live.peer_mesh().node().is_outbound_only(device_id) {
            return;
        }
        let inner = self.inner.clone();
        let target = device_id.to_owned();
        crate::runtime::shared().spawn(async move {
            if let Err(err) = inner
                .host_rpc(&target, zeronium_rpc::methods::MUTATE, params)
                .await
            {
                tracing::debug!(peer = %target, error = %err, "outbound-only mutate forward failed");
            }
        });
    }

    pub fn create_side_chat(&self, parent_id: &str) -> Result<String> {
        let parent = self
            .inner
            .workspace
            .chat(parent_id)
            .ok_or_else(|| ClientError::NotFound(parent_id.to_owned()))?;
        let root = parent.parent_chat_id.clone().unwrap_or_else(|| parent.id.clone());
        let mut chat = parent;
        chat.id = crate::new_id();
        chat.parent_chat_id = Some(root);
        chat.title = None;
        chat.archived = false;
        chat.created_at = Utc::now();
        chat.last_message_at = None;
        chat.last_message_preview = None;
        chat.last_seen_at = None;
        chat.harness_session_id = None;
        chat.harness_session_cwd = None;
        chat.harness_session_harness = None;
        chat.room_gen = Some(2);
        let id = chat.id.clone();
        self.inner.registry_write(|doc| doc.upsert_chat(&chat))?;
        if let Some(live) = self.inner.live() {
            live.note_local_chat(&id);
        }
        self.forward_outbound_only_mutate(&chat.device_id, {
            let mut m = serde_json::json!({
                "op": "createChat",
                "chatId": id,
                "deviceId": chat.device_id,
            });
            if let Some(space_id) = &chat.space_id {
                m["spaceId"] = serde_json::json!(space_id);
            }
            if let Some(config) = &chat.config {
                m["config"] = serde_json::json!(config);
            }
            if let Some(branch) = &chat.branch {
                m["branch"] = serde_json::json!(branch);
            }
            if let Some(cwd) = &chat.cwd {
                m["cwd"] = serde_json::json!(cwd);
            }
            m
        });
        if let Some(title) = &chat.title {
            self.forward_outbound_only_mutate(
                &chat.device_id,
                serde_json::json!({ "op": "renameChat", "chatId": id, "title": title }),
            );
        }
        Ok(id)
    }

    pub async fn fork_side_chat(&self, source_id: &str) -> Result<String> {
        let source = self
            .inner
            .workspace
            .chat(source_id)
            .ok_or_else(|| ClientError::NotFound(source_id.to_owned()))?;
        let parent = source.parent_chat_id.clone().unwrap_or_else(|| source.id.clone());
        let chat_id = crate::new_id();
        let reply = self
            .inner
            .host_rpc(
                &source.device_id,
                zeronium_rpc::methods::FORK_SIDE_CHAT,
                serde_json::json!({
                    "chatId": chat_id,
                    "sourceChatId": source.id,
                    "parentChatId": parent,
                }),
            )
            .await?;
        match serde_json::from_value::<Chat>(reply) {
            Ok(chat) => {
                if self.inner.workspace.chat(&chat.id).is_none() {
                    self.inner.registry_write(|doc| doc.upsert_chat(&chat))?;
                    if let Some(live) = self.inner.live() {
                        live.note_local_chat(&chat.id);
                    }
                }
                Ok(chat.id)
            }
            Err(_) => Ok(chat_id),
        }
    }

    fn chat_write(
        &self,
        chat_id: &str,
        f: impl FnOnce(&mut RegistryDoc) -> std::result::Result<bool, zeronium_doc::DocError>,
    ) -> Result<()> {
        if self.inner.registry_write(f)? {
            Ok(())
        } else {
            Err(ClientError::NotFound(chat_id.to_owned()))
        }
    }

    pub fn archive_session(&self, chat_id: &str) -> Result<()> {
        let device_id = self.inner.workspace.chat(chat_id).map(|c| c.device_id);
        self.chat_write(chat_id, |doc| doc.set_chat_archived(chat_id, true))?;
        if let Some(device_id) = device_id {
            self.forward_outbound_only_mutate(
                &device_id,
                serde_json::json!({ "op": "setChatArchived", "chatId": chat_id, "archived": true }),
            );
        }
        Ok(())
    }

    pub fn unarchive_session(&self, chat_id: &str) -> Result<()> {
        let device_id = self.inner.workspace.chat(chat_id).map(|c| c.device_id);
        self.chat_write(chat_id, |doc| doc.set_chat_archived(chat_id, false))?;
        if let Some(device_id) = device_id {
            self.forward_outbound_only_mutate(
                &device_id,
                serde_json::json!({ "op": "setChatArchived", "chatId": chat_id, "archived": false }),
            );
        }
        Ok(())
    }

    pub fn sleep_session(&self, chat_id: &str, until_ms: Option<i64>) -> Result<()> {
        let until = match until_ms {
            Some(at) => Some(
                Utc.timestamp_millis_opt(at)
                    .single()
                    .ok_or_else(|| ClientError::InvalidArgument("sleep: no such time".into()))?,
            ),
            None => None,
        };
        let device_id = self.inner.workspace.chat(chat_id).map(|c| c.device_id);
        self.chat_write(chat_id, |doc| doc.set_chat_sleep(chat_id, until, Utc::now()))?;
        if let Some(device_id) = device_id {
            self.forward_outbound_only_mutate(
                &device_id,
                serde_json::json!({ "op": "setChatSleep", "chatId": chat_id, "until": until_ms }),
            );
        }
        Ok(())
    }

    pub async fn stop_waiting(&self, chat_id: &str) -> Result<bool> {
        let chat = self
            .inner
            .workspace
            .chat(chat_id)
            .ok_or_else(|| ClientError::NotFound(chat_id.to_owned()))?;
        let reply = self
            .inner
            .host_rpc(
                &chat.device_id,
                zeronium_rpc::methods::STOP_WAITING,
                serde_json::json!({ "chatId": chat_id }),
            )
            .await?;
        Ok(reply["stopped"].as_bool().unwrap_or(false))
    }

    /// Sends the values for a `request_secret` card straight to the chat's device. They never
    /// go through the chat; the card then shows "Saved" there.
    pub async fn answer_secret_request(
        &self,
        chat_id: &str,
        request_id: &str,
        values: std::collections::BTreeMap<String, String>,
    ) -> Result<()> {
        let chat = self
            .inner
            .workspace
            .chat(chat_id)
            .ok_or_else(|| ClientError::NotFound(chat_id.to_owned()))?;
        self.inner
            .host_rpc(
                &chat.device_id,
                zeronium_rpc::methods::ANSWER_SECRET_REQUEST,
                serde_json::json!({ "chatId": chat_id, "requestId": request_id, "values": values }),
            )
            .await?;
        Ok(())
    }

    pub fn rename_session(&self, chat_id: &str, title: &str) -> Result<()> {
        let device_id = self.inner.workspace.chat(chat_id).map(|c| c.device_id);
        let trimmed = title.trim();
        self.chat_write(chat_id, |doc| doc.rename_chat(chat_id, trimmed))?;
        if let Some(device_id) = device_id {
            self.forward_outbound_only_mutate(
                &device_id,
                serde_json::json!({ "op": "renameChat", "chatId": chat_id, "title": trimmed }),
            );
        }
        Ok(())
    }

    pub fn mark_seen(&self, chat_id: &str) {
        self.inner.mark_seen(chat_id);
    }

    pub fn set_session_config(&self, chat_id: &str, config: &ChatConfig) -> Result<()> {
        let device_id = self.inner.workspace.chat(chat_id).map(|c| c.device_id);
        if let Some(chat) = self.inner.workspace.chat(chat_id)
            && chat
                .config
                .as_ref()
                .is_some_and(|current| current.harness != config.harness)
            && !self
                .inner
                .host_capabilities(&chat.device_id, None)
                .provider_switch
        {
            return Err(ClientError::Unsupported(
                "This chat's computer needs a newer Zeronium to switch provider.".into(),
            ));
        }
        self.chat_write(chat_id, |doc| doc.set_chat_config(chat_id, config))?;
        if let Some(device_id) = device_id {
            self.forward_outbound_only_mutate(
                &device_id,
                serde_json::json!({ "op": "setChatConfig", "chatId": chat_id, "config": config }),
            );
        }
        Ok(())
    }

    pub fn delete_session(&self, chat_id: &str) -> Result<()> {
        let device_id = self.inner.workspace.chat(chat_id).map(|c| c.device_id);
        self.chat_write(chat_id, |doc| doc.delete_chat(chat_id))?;
        self.forget_local_session(chat_id);
        if let Some(device_id) = device_id {
            self.forward_outbound_only_mutate(
                &device_id,
                serde_json::json!({ "op": "deleteChat", "chatId": chat_id }),
            );
        }
        Ok(())
    }

    fn forget_local_session(&self, chat_id: &str) {
        let core = lock(&self.inner.sessions).remove(chat_id);
        if let Some(core) = &core {
            core.close_room();
        }
        drop(core);
        if let Some(live) = self.inner.live()
            && let Err(err) = live.store.delete_snapshot(chat_id)
        {
            tracing::debug!(error = %err, "local chat snapshot delete failed");
        }
    }

    pub async fn switch_session_ref(&self, chat_id: &str, reference: RepoRef) -> Result<()> {
        let chat = self
            .inner
            .workspace
            .chat(chat_id)
            .ok_or_else(|| ClientError::NotFound(chat_id.to_owned()))?;
        let cwd = chat
            .cwd
            .clone()
            .ok_or_else(|| ClientError::InvalidArgument("session has no working folder".into()))?;
        if let Some(worktree) = reference.worktree_path.clone() {
            if worktree != cwd {
                self.inner.registry_write(|doc| {
                    doc.set_chat_cwd(chat_id, &worktree)?;
                    doc.set_chat_branch(chat_id, &reference.name)
                })?;
            }
            return Ok(());
        }
        self.switch_ref(&chat.device_id, &cwd, &reference.name)
            .await?;
        self.inner
            .registry_write(|doc| doc.set_chat_branch(chat_id, &reference.name))?;
        Ok(())
    }

    fn pin_change(&self, change: SidebarPinChange) -> Result<()> {
        if !self.workspace().pins_ready {
            return Err(ClientError::Unsupported("pins are not synced yet".into()));
        }
        self.inner
            .registry_write(|doc| doc.change_sidebar_pin(&change))
    }

    pub fn pin_session(&self, chat_id: &str) -> Result<()> {
        let after = self
            .inner
            .workspace
            .state()
            .1
            .and_then(|p| p.pinned_session_ids.last().cloned())
            .filter(|last| last != chat_id);
        self.pin_change(SidebarPinChange::Pin {
            session_id: chat_id.to_owned(),
            after,
            before: None,
        })
    }

    pub fn pin_session_at(
        &self,
        chat_id: &str,
        after: Option<String>,
        before: Option<String>,
    ) -> Result<()> {
        self.pin_change(SidebarPinChange::Pin {
            session_id: chat_id.to_owned(),
            after,
            before,
        })
    }

    pub fn unpin_session(&self, chat_id: &str) -> Result<()> {
        self.pin_change(SidebarPinChange::Unpin {
            session_id: chat_id.to_owned(),
        })
    }

    pub fn move_pin(
        &self,
        chat_id: &str,
        after: Option<String>,
        before: Option<String>,
    ) -> Result<()> {
        self.pin_change(SidebarPinChange::Move {
            session_id: chat_id.to_owned(),
            after,
            before,
        })
    }

    fn section_change(&self, change: SidebarSectionChange) -> Result<()> {
        self.pin_change(SidebarPinChange::Section { change })
    }

    pub fn create_section(&self, name: &str) -> Result<String> {
        let id = crate::new_id();
        self.section_change(SidebarSectionChange::Create {
            id: id.clone(),
            name: name.trim().to_owned(),
        })?;
        Ok(id)
    }

    pub fn rename_section(&self, section_id: &str, name: &str) -> Result<()> {
        self.section_change(SidebarSectionChange::Rename {
            id: section_id.to_owned(),
            name: name.trim().to_owned(),
        })
    }

    pub fn delete_section(&self, section_id: &str) -> Result<()> {
        self.section_change(SidebarSectionChange::Delete {
            id: section_id.to_owned(),
        })
    }

    pub fn set_section_collapsed(&self, section_id: &str, collapsed: bool) -> Result<()> {
        self.section_change(SidebarSectionChange::Collapse {
            id: section_id.to_owned(),
            collapsed,
        })
    }

    pub fn assign_section(&self, chat_id: &str, section_id: Option<String>) -> Result<()> {
        self.place_session(chat_id, section_id, None, None)
    }

    pub fn place_session(
        &self,
        chat_id: &str,
        section_id: Option<String>,
        after: Option<String>,
        before: Option<String>,
    ) -> Result<()> {
        self.section_change(SidebarSectionChange::Assign {
            session_id: chat_id.to_owned(),
            section_id,
            after,
            before,
        })
    }

    pub async fn create_project(
        &self,
        device_id: &str,
        path: &str,
        git_detected: bool,
    ) -> Result<String> {
        let (state, _) = self.inner.workspace.state();
        if let Some(existing) = state
            .spaces
            .iter()
            .find(|s| s.device_id == device_id && s.path == path)
        {
            return Ok(existing.id.clone());
        }
        let space = zeronium_proto::Space {
            id: crate::new_id(),
            device_id: device_id.to_owned(),
            path: path.to_owned(),
            name: None,
            git_detected,
            git_checked_at: None,
            checkout_id: None,
            repository_id: None,
            github_repo: None,
            icon: None,
            created_at: Utc::now(),
            kind: Default::default(),
        };
        let id = space.id.clone();
        if let Some(live) = self.inner.live() {
            let asked = live
                .relay
                .call(
                    device_id,
                    zeronium_rpc::methods::MUTATE,
                    serde_json::json!({
                        "op": "createSpace",
                        "spaceId": id,
                        "deviceId": device_id,
                        "path": path,
                        "gitDetected": git_detected,
                    }),
                )
                .await;
            match asked {
                Ok(_) => {
                    for _ in 0..50 {
                        if self
                            .inner
                            .workspace
                            .state()
                            .0
                            .spaces
                            .iter()
                            .any(|s| s.id == id)
                        {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                    return Ok(id);
                }
                Err(err) => {
                    tracing::info!(error = %err, "createSpace via host failed; writing locally")
                }
            }
        }
        self.inner.registry_write(|doc| doc.upsert_space(&space))?;
        Ok(id)
    }

    pub fn rename_project(&self, space_id: &str, name: Option<&str>) -> Result<()> {
        let device_id = self
            .inner
            .workspace
            .state()
            .0
            .spaces
            .iter()
            .find(|s| s.id == space_id)
            .map(|s| s.device_id.clone());
        let name = name.map(str::trim).filter(|n| !n.is_empty());
        if self
            .inner
            .registry_write(|doc| doc.rename_space(space_id, name))?
        {
            if let Some(device_id) = device_id {
                self.forward_outbound_only_mutate(
                    &device_id,
                    serde_json::json!({ "op": "renameSpace", "spaceId": space_id, "name": name }),
                );
            }
            Ok(())
        } else {
            Err(ClientError::NotFound(space_id.to_owned()))
        }
    }

    pub fn delete_project(&self, space_id: &str) -> Result<()> {
        let device_id = self
            .inner
            .workspace
            .state()
            .0
            .spaces
            .iter()
            .find(|s| s.id == space_id)
            .map(|s| s.device_id.clone());
        let deleted = self.inner.registry_write(|doc| doc.delete_space(space_id))?;
        let mut sessions = lock(&self.inner.sessions);
        for chat_id in deleted.chat_ids {
            sessions.remove(&chat_id);
        }
        if let Some(device_id) = device_id {
            self.forward_outbound_only_mutate(
                &device_id,
                serde_json::json!({ "op": "deleteSpace", "spaceId": space_id }),
            );
        }
        Ok(())
    }

    pub fn open_session(&self, chat_id: &str) -> Result<SessionHandle> {
        if let Some(core) = self.inner.session_core(chat_id) {
            return Ok(SessionHandle { core });
        }
        if self.inner.workspace.chat(chat_id).is_none() {
            return Err(ClientError::NotFound(chat_id.to_owned()));
        }
        let (doc, hydrated) = match self.inner.backend() {
            Backend::Demo(demo) => (demo.session_doc(chat_id)?, true),
            Backend::Live(live) => {
                let local = crate::live::persister::load_local(&live.store, chat_id);
                (local.doc, local.had_content || live.is_local_chat(chat_id))
            }
        };
        let core = SessionCore::new(chat_id, &self.inner, doc);
        let core = {
            let mut sessions = lock(&self.inner.sessions);
            sessions
                .entry(chat_id.to_owned())
                .or_insert_with(|| core.clone())
                .clone()
        };
        if hydrated {
            core.set_hydrated();
        }
        // The room (live doc sync) opens when a view attaches or something
        // else needs the chat; until then it shows its saved copy.
        core.ensure_room(&self.inner);
        core.touch();
        core.refresh_now();
        if let Some(demo) = self.inner.demo() {
            demo.session_opened(&core);
        }
        self.inner.evict_sessions();
        Ok(SessionHandle { core })
    }

    pub fn session(&self, chat_id: &str) -> Option<SessionHandle> {
        self.inner
            .session_core(chat_id)
            .map(|core| SessionHandle { core })
    }

    pub fn close_session(&self, chat_id: &str) {
        if let Some(handle) = self.session(chat_id) {
            handle.set_view_attached(false);
        }
        self.inner.evict_sessions();
    }

    pub async fn list_harnesses(&self, device_id: &str) -> Vec<HarnessInfo> {
        let list = match self.inner.backend() {
            Backend::Demo(demo) => {
                crate::providers::with_demo_toggles(true, demo.list_harnesses(device_id).await)
            }
            Backend::Live(live) => {
                let cache = catalog::DiskCatalog::new(&self.inner.config.data_dir);
                let reply = live
                    .relay
                    .call(
                        device_id,
                        zeronium_rpc::methods::LIST_HARNESSES,
                        serde_json::json!({}),
                    )
                    .await
                    .and_then(|v| {
                        serde_json::from_value::<Vec<HarnessInfo>>(v)
                            .map_err(|e| ClientError::HostError(e.to_string()))
                    });
                match reply {
                    Ok(list) => {
                        let list: Vec<HarnessInfo> =
                            list.into_iter().filter(|h| h.id != "mock").collect();
                        cache.put_harnesses(device_id, &list);
                        list
                    }
                    Err(err) => {
                        tracing::debug!(device = %device_id, error = %err, "ListHarnesses failed; using cache");
                        cache
                            .harnesses(device_id)
                            .unwrap_or_else(catalog::fallback_harnesses)
                    }
                }
            }
        };
        lock(&self.inner.harness_catalogs).insert(device_id.to_owned(), list.clone());
        self.inner.recompute_workspace();
        for core in self.inner.cores() {
            core.recompute_composer(&self.inner);
        }
        list
    }

    pub async fn list_models(&self, device_id: &str, harness: &str) -> Vec<ModelInfo> {
        match self.inner.backend() {
            Backend::Demo(demo) => demo.list_models(harness).await,
            Backend::Live(live) => {
                let cache = catalog::DiskCatalog::new(&self.inner.config.data_dir);
                let reply = live
                    .relay
                    .call(
                        device_id,
                        zeronium_rpc::methods::LIST_MODELS,
                        serde_json::json!({ "harness": harness }),
                    )
                    .await
                    .and_then(|v| {
                        serde_json::from_value::<Vec<ModelInfo>>(v)
                            .map_err(|e| ClientError::HostError(e.to_string()))
                    });
                match reply {
                    Ok(list) if !list.is_empty() => {
                        let list = catalog::normalize_models(harness, list);
                        cache.put_models(device_id, harness, &list);
                        self.inner.recompute_workspace();
                        list
                    }
                    _ => match cache.models(device_id, harness) {
                        Some(list) => {
                            catalog::learn_labels(harness, &list);
                            list
                        }
                        None => catalog::fallback_models(harness),
                    },
                }
            }
        }
    }

    pub async fn list_refs(&self, device_id: &str, repo_path: &str) -> Result<Vec<RepoRef>> {
        match self.inner.backend() {
            Backend::Demo(demo) => demo.list_refs(repo_path).await,
            Backend::Live(live) => {
                let value = live
                    .relay
                    .call(
                        device_id,
                        zeronium_rpc::methods::LIST_REFS,
                        serde_json::json!({ "repoPath": repo_path }),
                    )
                    .await?;
                serde_json::from_value(value).map_err(|e| ClientError::HostError(e.to_string()))
            }
        }
    }

    /// The MCP servers and skills a chat's agent carries, asked of the device
    /// that runs the chat. Display only.
    pub async fn chat_context(&self, device_id: &str, chat_id: &str) -> Result<zeronium_proto::ChatContext> {
        match self.inner.backend() {
            Backend::Demo(_) => Ok(demo_chat_context()),
            Backend::Live(live) => {
                let value = live
                    .relay
                    .call(
                        device_id,
                        zeronium_rpc::methods::GET_CHAT_CONTEXT,
                        serde_json::json!({ "chatId": chat_id }),
                    )
                    .await?;
                serde_json::from_value(value).map_err(|e| ClientError::HostError(e.to_string()))
            }
        }
    }

    pub async fn search_files(
        &self,
        device_id: &str,
        chat_id: Option<String>,
        space_id: Option<String>,
        query: &str,
    ) -> Result<Vec<zeronium_proto::FileSearchMatch>> {
        match self.inner.backend() {
            Backend::Demo(_) => {
                const FILES: &[&str] = &[
                    "crates/mobile/src/layout/mod.rs",
                    "crates/mobile/src/layout/markdown.rs",
                    "crates/mobile/src/layout/rows.rs",
                    "crates/text/src/layout.rs",
                    "crates/text/src/prepare.rs",
                    "crates/markdown/src/parser.rs",
                    "apps/ios/Zeronium/Transcript/TranscriptListView.swift",
                    "apps/ios/Zeronium/Composer/ComposerBar.swift",
                    "docs/mobile-rewrite.md",
                    "README.md",
                ];
                let q = query.to_lowercase();
                Ok(FILES
                    .iter()
                    .filter(|p| q.is_empty() || p.to_lowercase().contains(&q))
                    .map(|p| zeronium_proto::FileSearchMatch {
                        path: (*p).to_owned(),
                        is_dir: false,
                    })
                    .collect())
            }
            Backend::Live(live) => {
                let value = live
                    .relay
                    .call(
                        device_id,
                        zeronium_rpc::methods::SEARCH_FILES,
                        serde_json::json!({ "query": query, "chatId": chat_id, "spaceId": space_id }),
                    )
                    .await?;
                serde_json::from_value(value).map_err(|e| ClientError::HostError(e.to_string()))
            }
        }
    }

    pub async fn list_folders(
        &self,
        device_id: &str,
        path: Option<String>,
    ) -> Result<FolderListing> {
        match self.inner.backend() {
            Backend::Demo(demo) => demo.list_folders(device_id, path).await,
            Backend::Live(live) => {
                let params = match path.filter(|p| !p.is_empty()) {
                    Some(path) => serde_json::json!({ "path": path }),
                    None => serde_json::json!({}),
                };
                let value = live
                    .relay
                    .call(device_id, zeronium_rpc::methods::LIST_FOLDERS, params)
                    .await?;
                serde_json::from_value(value).map_err(|e| ClientError::HostError(e.to_string()))
            }
        }
    }

    pub async fn switch_ref(&self, device_id: &str, repo_path: &str, ref_name: &str) -> Result<()> {
        match self.inner.backend() {
            Backend::Demo(demo) => demo.switch_ref(repo_path, ref_name).await,
            Backend::Live(live) => live
                .relay
                .call(
                    device_id,
                    zeronium_rpc::methods::SWITCH_REF,
                    serde_json::json!({ "repoPath": repo_path, "refName": ref_name }),
                )
                .await
                .map(|_| ()),
        }
    }

    pub async fn create_worktree(
        &self,
        device_id: &str,
        space_id: &str,
        repo_path: &str,
        branch: &str,
    ) -> Result<String> {
        match self.inner.backend() {
            Backend::Demo(demo) => demo.create_worktree(repo_path, branch).await,
            Backend::Live(live) => {
                let mut params = serde_json::json!({ "repoPath": repo_path, "branch": branch });
                if !space_id.is_empty() {
                    params["spaceId"] = serde_json::Value::String(space_id.to_owned());
                }
                let value = live
                    .relay
                    .call(device_id, zeronium_rpc::methods::CREATE_WORKTREE, params)
                    .await?;
                value
                    .get("path")
                    .and_then(|p| p.as_str())
                    .map(str::to_owned)
                    .ok_or_else(|| ClientError::HostError("CreateWorktree returned no path".into()))
            }
        }
    }

    pub async fn upload_attachment(
        &self,
        device_id: &str,
        name: &str,
        data: Vec<u8>,
        progress: Option<ProgressFn>,
    ) -> Result<String> {
        if data.len() > attachments::MAX_ATTACHMENT_BYTES {
            return Err(ClientError::InvalidArgument(format!(
                "{name} is larger than 24 MB"
            )));
        }
        match self.inner.backend() {
            Backend::Demo(demo) => {
                demo.upload(&self.inner, device_id, name, data, progress)
                    .await
            }
            Backend::Live(live) => {
                let upload_id = crate::new_id();
                let file_name = attachments::upload_file_name(name);
                let path = live
                    .relay
                    .upload(device_id, &upload_id, &file_name, &data, progress)
                    .await?;
                self.inner
                    .attachment_cache
                    .put(device_id, &path, Arc::new(data));
                Ok(path)
            }
        }
    }

    pub async fn read_attachment(&self, device_id: &str, path: &str) -> Result<Arc<Vec<u8>>> {
        if let Some(hit) = self.inner.attachment_cache.get(device_id, path) {
            return Ok(hit);
        }
        let bytes = match self.inner.backend() {
            Backend::Demo(demo) => demo.read_attachment(path)?,
            Backend::Live(live) => Arc::new(live.relay.read_attachment(device_id, path).await?),
        };
        self.inner
            .attachment_cache
            .put(device_id, path, bytes.clone());
        Ok(bytes)
    }

    /// A project's picture from its own folder, as desktop shows it when the project
    /// has no emoji: read from the project's device. `None` when its folder has none
    /// (or there is no such project); an error when the device can't be asked.
    pub async fn project_artwork(&self, space_id: &str) -> Result<Option<Vec<u8>>> {
        let live = match self.inner.backend() {
            Backend::Demo(demo) => return Ok(demo.project_artwork(space_id)),
            Backend::Live(live) => live,
        };
        let Some(device_id) = self.workspace().project(space_id).map(|p| p.device_id.clone()) else {
            return Ok(None);
        };
        live.relay.project_artwork(&device_id, space_id).await
    }

    pub fn set_network_online(&self, online: bool) {
        let was = self.inner.path_online.swap(online, Ordering::AcqRel);
        if !self.inner.is_demo() {
            zeronium_sync::wake::set_path_online(online);
        }
        if let Some(live) = self.inner.live() {
            // Offline parks every peer supervisor instead of redialing on a timer; coming
            // back online is one (coalesced) network change that redials at once.
            live.peer_mesh().set_path_online(online);
        }
        if was != online {
            self.inner.recompute_connectivity();
            if online {
                self.inner.terminals_wake.notify_waiters();
            }
        }
    }

    pub fn network_path_changed(&self) {
        if let Some(live) = self.inner.live() {
            let _rt = crate::runtime::shared().enter();
            live.kick();
        }
        self.inner.terminals_wake.notify_waiters();
    }

    pub fn warm_direct(&self, chat_id: &str) {
        if let Ok(device) = self.chat_host(chat_id)
            && let Some(live) = self.inner.live()
        {
            live.peer_mesh().warm_peer(&device);
        }
        if let Some(core) = self.inner.session_core(chat_id) {
            core.retry_sync(&self.inner);
        }
    }

    pub fn on_foreground(&self) {
        self.inner.foreground.store(true, Ordering::Release);
        if !self.inner.is_demo() {
            zeronium_sync::wake::set_resting(false);
            // iOS suspends the process instead of sleeping the machine: this
            // is the "system resumed" signal backoffs wait on.
            zeronium_sync::wake::notify_wake();
        }
        self.inner.terminals_wake.notify_waiters();
        if let Some(live) = self.inner.live() {
            let _rt = crate::runtime::shared().enter();
            live.store.mark_running();
            // Redial after a background pause; otherwise verify live links in ≤ 3 s and
            // retry offline peers. (A network change while away arrives as its own event.)
            live.peer_mesh().resume();
            live.relay.clear_unsupported();
            self.inner.reconcile_change_request_watches();
        }
        self.inner.workspace.mark_dirty();
        self.inner.tick();
        self.inner.ticker_wake.notify_one();
    }

    pub fn on_background(&self) {
        self.inner.foreground.store(false, Ordering::Release);
        if let Some(live) = self.inner.live() {
            live.relay.stop_watches();
            live.flush_registry(&self.inner);
            for core in self.inner.cores() {
                core.flush();
            }
            // Everything is saved: a kill while suspended isn't a crash, so
            // the next launch skips the database check.
            live.store.mark_clean();
        }
    }

    pub fn on_background_idle(&self) {
        if self.inner.is_demo() || self.inner.foreground.load(Ordering::Acquire) {
            return;
        }
        zeronium_sync::wake::set_resting(true);
        if let Some(live) = self.inner.live() {
            live.relay.release();
            // Nothing left to deliver: close every link and stop dialing until foreground,
            // rather than letting iOS freeze them half-open.
            live.peer_mesh().pause();
        }
    }

    /// Warm the first front-page chats from their saved copies so opening one
    /// is instant. Local only: they don't sync until someone opens them, and
    /// the loading happens off the caller's (main) thread.
    pub fn preload_sessions(&self) {
        let workspace = self.workspace();
        let front = &workspace.front;
        let ids: Vec<String> = front
            .pinned
            .iter()
            .chain(front.sections.iter().flat_map(|s| s.sessions.iter()))
            .chain(front.recent.iter())
            .filter(|row| row.room_gen >= 2)
            .take(PRELOAD_CAP)
            .map(|row| row.id.clone())
            .collect();
        let client = self.clone();
        crate::runtime::shared().spawn_blocking(move || {
            for id in ids {
                if client.inner.session_core(&id).is_none() {
                    let _ = client.open_session(&id);
                }
            }
        });
    }

    pub fn open_session_ids(&self) -> Vec<String> {
        let mut cores = self.inner.cores();
        cores.sort_by_key(|c| std::cmp::Reverse(c.touched_ms()));
        cores.iter().map(|c| c.chat_id.clone()).collect()
    }

    fn peer_node(&self) -> Result<zeronium_peer::PeerNode> {
        self.inner
            .live()
            .map(|live| live.peer_mesh().node().clone())
            .ok_or_else(|| ClientError::Unsupported("direct peer transport is not active".into()))
    }

    pub async fn peer_info(&self) -> Result<zeronium_peer::LocalPeerInfo> {
        let node = self.peer_node()?;
        node.refresh_local_routes().await;
        Ok(node.local_info())
    }

    pub async fn create_pairing(
        &self,
        ttl_secs: Option<u64>,
        label: Option<String>,
    ) -> Result<zeronium_peer::PairingBundle> {
        self.create_pairing_with_access(ttl_secs, label, zeronium_peer::PeerAccess::Full)
            .await
    }

    pub async fn create_pairing_with_access(
        &self,
        ttl_secs: Option<u64>,
        label: Option<String>,
        access: zeronium_peer::PeerAccess,
    ) -> Result<zeronium_peer::PairingBundle> {
        let node = self.peer_node()?;
        node.create_pairing_with_access(ttl_secs.map(Duration::from_secs), label, access)
            .await
            .map_err(|e| ClientError::Internal(e.to_string()))
    }

    pub async fn redeem_pairing(&self, uri: &str) -> Result<zeronium_peer::TrustedPeer> {
        self.redeem_pairing_with_access(uri, zeronium_peer::PeerAccess::Full)
            .await
    }

    pub async fn redeem_pairing_with_access(
        &self,
        uri: &str,
        access: zeronium_peer::PeerAccess,
    ) -> Result<zeronium_peer::TrustedPeer> {
        let bundle = zeronium_peer::PairingBundle::parse_uri(uri)
            .map_err(|e| ClientError::InvalidArgument(format!("invalid pairing URI: {e}")))?;
        let node = self.peer_node()?;
        node.redeem_pairing_with_access(&bundle, access)
            .await
            .map_err(|e| ClientError::Network(e.to_string()))
    }

    pub fn set_peer_access(
        &self,
        device_id: &str,
        access: zeronium_peer::PeerAccess,
    ) -> Result<zeronium_peer::TrustedPeer> {
        let node = self.peer_node()?;
        node.set_peer_access(device_id, access)
            .map_err(|e| ClientError::Storage(e.to_string()))?
            .ok_or_else(|| ClientError::NotFound(format!("peer `{device_id}` not found")))
    }

    pub fn list_peers(&self) -> Vec<zeronium_peer::PeerSnapshot> {
        self.peer_node()
            .map(|node| node.snapshots())
            .unwrap_or_default()
    }

    pub fn add_peer_route(
        &self,
        device_id: &str,
        addr: &str,
        port: Option<u16>,
    ) -> Result<zeronium_peer::TrustedPeer> {
        let node = self.peer_node()?;
        let route = zeronium_peer::PeerRoute::from_addr_str(
            addr,
            port.unwrap_or(zeronium_peer::DEFAULT_PEER_PORT),
            false,
        )
        .map_err(|e| ClientError::InvalidArgument(e.to_string()))?;
        node.add_peer_route(device_id, route)
            .map_err(|e| ClientError::Storage(e.to_string()))?
            .ok_or_else(|| ClientError::NotFound(format!("peer `{device_id}` not found")))
    }

    pub fn remove_peer_route(
        &self,
        device_id: &str,
        route_id: &str,
    ) -> Result<zeronium_peer::TrustedPeer> {
        let node = self.peer_node()?;
        node.remove_peer_route(device_id, route_id)
            .map_err(|e| ClientError::Storage(e.to_string()))?
            .ok_or_else(|| ClientError::NotFound(format!("peer `{device_id}` not found")))
    }

    pub fn remove_peer(&self, device_id: &str) -> Result<bool> {
        let node = self.peer_node()?;
        node.remove_peer(device_id)
            .map_err(|e| ClientError::Storage(e.to_string()))
    }

    pub fn retry_peer(&self, device_id: &str) {
        if let Ok(node) = self.peer_node() {
            node.retry_peer(device_id);
        }
    }

    pub fn remote_previews(&self) -> HashMap<String, Vec<zeronium_proto::PreviewService>> {
        self.inner
            .live()
            .map(|live| live.peer_mesh().remote_previews())
            .unwrap_or_default()
    }

    pub async fn fetch_peer_blob(&self, device_id: &str, blob_ref: &str) -> Result<Vec<u8>> {
        let mesh = self
            .inner
            .live()
            .map(|live| live.peer_mesh().clone())
            .ok_or_else(|| ClientError::Unsupported("direct peer transport is not active".into()))?;
        mesh.fetch_blob(device_id, blob_ref)
            .await
            .map_err(ClientError::Network)
    }

    pub async fn open_peer_preview_stream(
        &self,
        device_id: &str,
        service: &str,
    ) -> Result<zeronium_peer::PeerStream> {
        let mesh = self
            .inner
            .live()
            .map(|live| live.peer_mesh().clone())
            .ok_or_else(|| ClientError::Unsupported("direct peer transport is not active".into()))?;
        mesh.open_preview_stream(device_id, service)
            .await
            .map_err(|e| ClientError::Network(e.to_string()))
    }
}

/// What demo mode's chats carry: a few servers in each state and skills from
/// every place they can come from.
fn demo_chat_context() -> zeronium_proto::ChatContext {
    use zeronium_proto::{
        ChatContext, ChatContextServer as Server, ChatContextSkill as Skill, ChatServerSource,
        ChatServerState as State, SkillScope, ToolDelivery,
    };
    let server = |id: &str, name: &str, account: Option<&str>, state: State, delivery: ToolDelivery, tools: Option<u32>| Server {
        id: id.into(),
        name: name.into(),
        account: account.map(Into::into),
        preset: Some(id.into()),
        source: ChatServerSource::Settings,
        state,
        delivery,
        tools,
    };
    let skill = |name: &str, scope: SkillScope, source: &str, description: &str| Skill {
        name: name.into(),
        description: description.into(),
        scope,
        source: source.into(),
    };
    ChatContext {
        harness: "claude-code".into(),
        zeronium: ToolDelivery::OnDemand,
        servers: vec![
            server("linear", "Linear", Some("Work"), State::Ready, ToolDelivery::OnDemand, Some(23)),
            server("context7", "Context7", None, State::Ready, ToolDelivery::OnDemand, Some(2)),
            server("sentry", "Sentry", None, State::Off, ToolDelivery::None, None),
            server("notion", "Notion", Some("Personal"), State::NeedsSignIn, ToolDelivery::None, None),
        ],
        skills: vec![
            skill("prior-art-research", SkillScope::Project, ".agents/skills", "Investigate how other ADEs and open-source projects solve a problem before building it."),
            skill("upstream-sync", SkillScope::Project, ".agents/skills", "Analyze, triage and selectively integrate upstream changes."),
            skill("release-notes", SkillScope::Personal, "~/.claude/skills", "Draft release notes from merged pull requests since the last tag."),
            skill("tidy", SkillScope::Personal, "~/.claude/skills", "Clean up imports, dead code and formatting in the files you touched."),
            skill("code-review", SkillScope::Plugin, "review", "Review the current diff for correctness bugs at a chosen effort level."),
            skill("dataviz", SkillScope::Plugin, "design", "Charts, dashboards and data visualizations that read as one system."),
            skill("simplify", SkillScope::Plugin, "review", "Review changed code for reuse, simplification and efficiency."),
        ],
        harness_servers_hidden: true,
    }
}

pub(crate) fn ms(at: i64) -> chrono::DateTime<Utc> {
    Utc.timestamp_millis_opt(at)
        .single()
        .unwrap_or_else(Utc::now)
}

#[cfg(test)]
fn newly_fresh(before: &HashMap<String, i64>, after: &HashMap<String, i64>, now: i64) -> Vec<String> {
    let fresh = |at: i64| now - at < crate::connectivity::PRESENCE_FRESH_MS;
    after
        .iter()
        .filter(|(device, at)| fresh(**at) && !before.get(*device).is_some_and(|b| fresh(*b)))
        .map(|(device, _)| device.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_counts_as_back_only_when_it_turns_fresh() {
        let fresh = crate::connectivity::PRESENCE_FRESH_MS;
        let now = 10 * fresh;
        let before = HashMap::from([("stale".to_string(), now - 2 * fresh), ("up".to_string(), now - 1)]);
        let after = HashMap::from([
            ("stale".to_string(), now),
            ("up".to_string(), now),
            ("new".to_string(), now),
            ("old".to_string(), now - 2 * fresh),
        ]);
        let mut back = newly_fresh(&before, &after, now);
        back.sort();
        assert_eq!(back, vec!["new".to_string(), "stale".to_string()]);
    }

    #[test]
    fn demo_replica_is_local_only_and_never_queues() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = ClientConfig::new(dir.path());
        config.device_id = "ios-test".into();
        let client = Client::new(
            config,
            Credentials::Demo(Default::default()),
            Arc::new(crate::events::NullListener),
        )
        .unwrap();
        let chat_id = client
            .inner
            .workspace
            .mutate(|doc| doc.read_chats())
            .unwrap()
            .into_iter()
            .find(|c| c.parent_chat_id.is_none())
            .expect("seeded chat")
            .id;
        for i in 0..20 {
            client
                .rename_session(&chat_id, &format!("title {i}"))
                .unwrap();
        }
        let (pending, title) = client.inner.workspace.mutate(|doc| {
            (
                doc.pending_len(),
                doc.chat(&chat_id).unwrap().unwrap().title,
            )
        });
        assert_eq!(pending, 0);
        assert_eq!(title.as_deref(), Some("title 19"));
    }
}

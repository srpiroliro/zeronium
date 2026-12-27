use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use chrono::Utc;
use tokio::sync::watch;

use zeronium_doc::{DeletedSpace, REGISTRY_DOC_ID, RegistryDoc, WorkspaceDoc};
use zeronium_proto::projectless;
use zeronium_proto::{Chat, ChatConfig, Device, HarnessId, Session, SidebarPreferencesState, Space};
use zeronium_sync::DocsStore;

use crate::{EngineError, now_ms};

pub const WORKSPACE_DOC_ID: &str = "workspace2";
const LEGACY_WORKSPACE_DOC_ID: &str = "workspace";

const PRESENCE_FRESH_MS: i64 = 45_000;
const SNAPSHOT_DEBOUNCE_MS: u64 = 1_000;
const REMOTE_SNAPSHOT_DEBOUNCE_MS: u64 = 30_000;

fn new_projectless_cwd(
    chat_id: &str,
    requested: Option<&str>,
    created_at: chrono::DateTime<Utc>,
) -> String {
    match requested.map(str::trim) {
        Some(cwd) if projectless::is_scratch_cwd(cwd) => cwd.to_string(),
        _ => projectless::scratch_cwd(chat_id, created_at),
    }
}

fn device_capabilities() -> Vec<String> {
    zeronium_proto::capabilities::current()
}

#[derive(Debug, Clone)]
pub struct WorkspaceHostConfig {
    pub device_id: String,
    pub device_name: String,
    pub platform: String,
    pub org_id: String,
    pub user_id: String,
}

#[derive(Debug, Clone, Default)]
pub struct PeerSyncChange {
    pub seq: u64,
    pub source_peer: Option<String>,
}

#[derive(Debug, Clone, Copy)]
pub struct PeerApplyOutcome {
    pub changed: bool,
    pub before_seq: u64,
    pub after_seq: u64,
    pub local_write: bool,
}

struct WorkspaceHostInner {
    store: Arc<DocsStore>,
    config: WorkspaceHostConfig,
    reg: Arc<Mutex<RegistryDoc>>,
    chats_tx: watch::Sender<Vec<Chat>>,
    devices_tx: watch::Sender<Vec<Device>>,
    sessions_tx: watch::Sender<Vec<Session>>,
    spaces_tx: watch::Sender<Vec<Space>>,
    sidebar_preferences_tx: watch::Sender<SidebarPreferencesState>,
    registry_synced_tx: watch::Sender<bool>,
    changed_tx: watch::Sender<u64>,
    peer_changed_tx: watch::Sender<PeerSyncChange>,
    presence_seen: Mutex<std::collections::HashMap<String, i64>>,
    peer_online: Mutex<std::collections::HashSet<String>>,
    claimed: Mutex<std::collections::HashSet<String>>,
    peer_alive: Mutex<Option<PeerAliveHook>>,
    local_unsaved: AtomicBool,
    registry_base: Mutex<Option<RegistryBase>>,
    published: Mutex<Option<PublishedVersions>>,
    #[cfg(test)]
    snapshot_saves: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    whole_saves: std::sync::atomic::AtomicUsize,
}

struct RegistryBase {
    token: u64,
    base_bytes: usize,
    delta_bytes: usize,
    delta_rows: usize,
}

const REGISTRY_DELTA_MIN_BUDGET: usize = 1024 * 1024;
const REGISTRY_DELTA_ROWS: usize = 512;
const REGISTRY_COMPACT_WHEN_QUIET: std::time::Duration =
    std::time::Duration::from_secs(if cfg!(test) { 2 } else { 30 });
const REGISTRY_COMPACT_AT_MOST_EVERY: std::time::Duration =
    std::time::Duration::from_secs(if cfg!(test) { 5 } else { 300 });

#[derive(Clone, Copy, PartialEq, Eq)]
struct PublishedVersions {
    chats: u64,
    sessions: u64,
    devices: u64,
    spaces: u64,
}

pub(crate) fn load_registry(store: &DocsStore, device_id: &str) -> Result<Option<RegistryDoc>, EngineError> {
    let Some((base, chain, tail)) = store.load_row_deltas(REGISTRY_DOC_ID)? else {
        return Ok(None);
    };
    let (doc, clean) = RegistryDoc::from_saved(&base, &chain, &tail, device_id)
        .map_err(|e| EngineError::Other(format!("registry snapshot load failed: {e}")))?;
    if !clean {
        tracing::warn!("registry deltas stop early; the next save is whole");
    }
    Ok(Some(doc))
}

pub type PeerAliveHook = Arc<dyn Fn(&str) + Send + Sync>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredHarnessSession {
    pub session_id: String,
    pub cwd: Option<String>,
    pub harness: Option<HarnessId>,
}

#[derive(Clone)]
pub struct WorkspaceHost {
    inner: Arc<WorkspaceHostInner>,
}

impl WorkspaceHost {
    pub fn open(store: Arc<DocsStore>, config: WorkspaceHostConfig) -> Result<Self, EngineError> {
        let stored = load_registry(&store, &config.device_id)?;
        let mut doc = match stored {
            Some(doc) => doc,
            None => {
                let mut doc = RegistryDoc::new(&config.device_id);
                match store.load_snapshot(WORKSPACE_DOC_ID) {
                    Ok(Some(bytes)) => {
                        let raw = loro::LoroDoc::new();
                        match raw.import(&bytes) {
                            Ok(_) => {
                                let legacy = WorkspaceDoc::from_doc(raw);
                                match legacy.read_all() {
                                    Ok(state) => match doc.seed_from_workspace(&state) {
                                        Ok(rows) => {
                                            tracing::info!(
                                                rows,
                                                "migrated legacy workspace doc into the registry"
                                            );
                                        }
                                        Err(err) => {
                                            tracing::warn!(error = %err, "workspace migration seed failed");
                                        }
                                    },
                                    Err(err) => {
                                        tracing::warn!(error = %err, "legacy workspace read failed; starting empty");
                                    }
                                }
                            }
                            Err(err) => {
                                tracing::warn!(error = %err, "legacy workspace import failed; starting empty");
                            }
                        }
                    }
                    Ok(None) => {}
                    Err(err) => {
                        tracing::warn!(error = %err, "legacy workspace snapshot load failed; starting empty");
                    }
                }
                doc
            }
        };
        doc.set_local_only(true);
        store.delete_snapshot(LEGACY_WORKSPACE_DOC_ID).ok();

        let now = Utc::now();
        let existing = doc
            .read_devices()?
            .into_iter()
            .find(|d| d.id == config.device_id);
        doc.upsert_device(&Device {
            id: config.device_id.clone(),
            name: device_name_on_boot(
                existing.as_ref().map(|device| device.name.as_str()),
                &config.device_name,
            ),
            platform: config.platform.clone(),
            last_seen_at: Some(now),
            created_at: existing.and_then(|d| d.created_at).or(Some(now)),
            version: Some(env!("CARGO_PKG_VERSION").to_string()),
            cursor_sdk_version: Some(zeronium_harness::CursorHarness::sdk_version().into()),
            capabilities: device_capabilities(),
        })?;

        let state = doc.read_all()?;
        let (chats_tx, _) = watch::channel(state.chats);
        let (devices_tx, _) = watch::channel(state.devices);
        let (sessions_tx, _) = watch::channel(state.sessions);
        let (spaces_tx, _) = watch::channel(state.spaces);
        let preferences = doc.sidebar_preferences();
        let (sidebar_preferences_tx, _) = watch::channel(SidebarPreferencesState {
            revision: 0,
            synced: false,
            initialized: preferences.is_some(),
            sections: preferences
                .as_ref()
                .map(|p| p.sections.clone())
                .unwrap_or_default(),
            profiles: preferences
                .as_ref()
                .map(|p| p.profiles.clone())
                .unwrap_or_default(),
            pinned_session_ids: preferences
                .map(|preferences| preferences.pinned_session_ids)
                .unwrap_or_default(),
        });
        let (changed_tx, changed_rx) = watch::channel(0u64);
        let (peer_changed_tx, _) = watch::channel(PeerSyncChange::default());

        let host = Self {
            inner: Arc::new(WorkspaceHostInner {
                store,
                config,
                reg: Arc::new(Mutex::new(doc)),
                chats_tx,
                devices_tx,
                sessions_tx,
                spaces_tx,
                sidebar_preferences_tx,
                registry_synced_tx: watch::Sender::new(true),
                changed_tx,
                peer_changed_tx,
                presence_seen: Mutex::new(std::collections::HashMap::new()),
                peer_online: Mutex::new(std::collections::HashSet::new()),
                claimed: Mutex::default(),
                peer_alive: Mutex::new(None),
                local_unsaved: AtomicBool::new(false),
                registry_base: Mutex::new(None),
                published: Mutex::new(None),
                #[cfg(test)]
                snapshot_saves: std::sync::atomic::AtomicUsize::new(0),
                #[cfg(test)]
                whole_saves: std::sync::atomic::AtomicUsize::new(0),
            }),
        };
        if let Err(error) = host.inner.persist(true) {
            tracing::warn!(%error, "registry snapshot save failed");
        }
        let store = host.inner.store.clone();
        tokio::task::spawn_blocking(move || store.reclaim_free_space());
        tokio::spawn(workspace_task(Arc::downgrade(&host.inner), changed_rx));
        Ok(host)
    }

    pub fn set_peer_alive_hook(&self, hook: PeerAliveHook) {
        *lock(&self.inner.peer_alive) = Some(hook);
    }

    pub fn watch_changed(&self) -> watch::Receiver<u64> {
        self.inner.changed_tx.subscribe()
    }

    pub fn watch_peer_changed(&self) -> watch::Receiver<PeerSyncChange> {
        self.inner.peer_changed_tx.subscribe()
    }

    pub fn peer_clock_digest(&self) -> std::collections::HashMap<String, String> {
        self.read(|doc| doc.peer_clock_digest())
    }

    pub fn peer_clock_digest_for_device(
        &self,
        device_id: &str,
    ) -> std::collections::HashMap<String, String> {
        self.read(|doc| doc.peer_clock_digest_for_device(device_id))
    }

    pub fn export_rows_newer_than(
        &self,
        known_digest: &std::collections::HashMap<String, String>,
    ) -> Vec<zeronium_doc::RowOp> {
        self.read(|doc| doc.export_rows_newer_than(known_digest))
    }

    pub fn export_rows_all_with_seq(
        &self,
        known_digest: &std::collections::HashMap<String, String>,
    ) -> (u64, Vec<zeronium_doc::RowOp>) {
        self.read(|doc| doc.export_rows_all_with_seq(known_digest))
    }

    pub fn export_rows_ahead_of(&self, ops: &[zeronium_doc::RowOp]) -> Vec<zeronium_doc::RowOp> {
        self.read(|doc| doc.export_rows_ahead_of(ops))
    }

    pub fn export_rows_since(
        &self,
        since_seq: u64,
        known_digest: &std::collections::HashMap<String, String>,
    ) -> (u64, Vec<zeronium_doc::RowOp>) {
        self.read(|doc| doc.export_rows_since(since_seq, known_digest))
    }

    pub fn apply_peer_ops(&self, ops: &[zeronium_doc::RowOp]) -> bool {
        self.apply_peer_ops_from(None, ops).changed
    }

    pub fn apply_peer_ops_from(
        &self,
        source_peer: Option<&str>,
        ops: &[zeronium_doc::RowOp],
    ) -> PeerApplyOutcome {
        self.apply_peer_ops_internal(source_peer, ops, false)
    }

    /// Apply incoming registry ops from an `OutboundOnly` peer, strictly scoped to rows
    /// owned by `source_peer`.
    pub fn apply_peer_ops_scoped_from(
        &self,
        source_peer: &str,
        ops: &[zeronium_doc::RowOp],
    ) -> PeerApplyOutcome {
        self.apply_peer_ops_internal(Some(source_peer), ops, true)
    }

    fn apply_peer_ops_internal(
        &self,
        source_peer: Option<&str>,
        ops: &[zeronium_doc::RowOp],
        scoped: bool,
    ) -> PeerApplyOutcome {
        if ops.is_empty() {
            let seq = self.read(|doc| doc.peer_sync_seq());
            return PeerApplyOutcome {
                changed: false,
                before_seq: seq,
                after_seq: seq,
                local_write: false,
            };
        }
        let outcome = {
            let mut doc = lock(&self.inner.reg);
            let before_seq = doc.peer_sync_seq();
            let applied = match (scoped, source_peer) {
                (true, Some(peer_id)) => doc.apply_peer_ops_scoped(peer_id, ops),
                _ => doc.apply_peer_ops(ops),
            };
            // Never let a stale remote tombstone from a previous unpair delete this
            // device's own row when two devices re-pair.
            let (changed, local_write) = if doc.device_deleted(&self.inner.config.device_id) {
                let _ = upsert_local_device_locked(&mut doc, &self.inner.config);
                (true, true)
            } else {
                (applied, false)
            };
            let after_seq = doc.peer_sync_seq();
            PeerApplyOutcome {
                changed,
                before_seq,
                after_seq,
                local_write,
            }
        };
        if outcome.changed {
            self.inner.local_unsaved.store(true, Ordering::Release);
            let notify_source = if outcome.local_write { None } else { source_peer };
            self.inner.bump_changed_with_source(notify_source);
            self.inner.publish();
        }
        outcome
    }

    /// Re-upsert this engine's own device row with a fresh HLC so re-pairing with a peer
    /// that previously unpaired and tombstoned us restores this device cleanly on both sides.
    pub fn refresh_local_device(&self) {
        if let Err(err) = self.mutate(|doc| upsert_local_device_locked(doc, &self.inner.config)) {
            tracing::warn!(error = %err, "local device refresh failed");
        }
    }

    pub fn note_peer_online(&self, device_id: &str) {
        if device_id == self.inner.config.device_id {
            return;
        }
        lock(&self.inner.peer_online).insert(device_id.to_owned());
        lock(&self.inner.presence_seen).insert(device_id.to_owned(), now_ms());
        self.inner.publish_presence();
    }

    pub fn note_peer_offline(&self, device_id: &str) {
        lock(&self.inner.peer_online).remove(device_id);
        lock(&self.inner.presence_seen).remove(device_id);
        self.inner.publish_presence();
    }

    pub fn refresh_online_peers_presence(&self) {
        let now = now_ms();
        let online: Vec<String> = lock(&self.inner.peer_online).iter().cloned().collect();
        if online.is_empty() {
            return;
        }
        {
            let mut seen = lock(&self.inner.presence_seen);
            for id in &online {
                seen.insert(id.clone(), now);
            }
        }
        self.inner.publish_presence();
    }

    pub fn any_peer_online(&self) -> bool {
        !lock(&self.inner.peer_online).is_empty()
    }

    #[doc(hidden)]
    pub fn upsert_device_row(&self, device: &Device) {
        if let Err(err) = self.mutate(|doc| doc.upsert_device(device)) {
            tracing::warn!(error = %err, "device row upsert failed");
        }
    }

    pub fn peer_liveness(&self, device_id: &str) -> zeronium_rpc::PeerLiveness {
        use zeronium_rpc::PeerLiveness::{Dark, Live, Unknown};
        if device_id == self.inner.config.device_id {
            return Live;
        }
        if self.read(|doc| doc.device_deleted(device_id)) {
            return Dark;
        }
        if lock(&self.inner.peer_online).contains(device_id) {
            return Live;
        }
        if self.read(|doc| {
            doc.read_devices()
                .unwrap_or_default()
                .into_iter()
                .any(|d| d.id == device_id)
        }) {
            Dark
        } else {
            Unknown
        }
    }

    pub fn device_id(&self) -> &str {
        &self.inner.config.device_id
    }

    pub fn watch_registry_synced(&self) -> watch::Receiver<bool> {
        self.inner.registry_synced_tx.subscribe()
    }

    pub fn registry_synced(&self) -> bool {
        true
    }

    pub fn org_id(&self) -> &str {
        &self.inner.config.org_id
    }

    fn mutate<R>(&self, f: impl FnOnce(&mut RegistryDoc) -> R) -> R {
        let result = f(&mut lock(&self.inner.reg));
        self.inner.local_unsaved.store(true, Ordering::Release);
        self.inner.bump_changed();
        result
    }

    fn read<R>(&self, f: impl FnOnce(&RegistryDoc) -> R) -> R {
        f(&lock(&self.inner.reg))
    }

    pub fn chat(&self, chat_id: &str) -> Result<Option<Chat>, EngineError> {
        Ok(self.read(|doc| doc.chat(chat_id))?)
    }

    pub fn parent_unknown(&self, chat_id: &str) -> bool {
        lock(&self.inner.claimed).contains(chat_id)
            && !self.read(|doc| doc.chat_parent_recorded(chat_id))
    }

    pub fn space(&self, space_id: &str) -> Result<Option<Space>, EngineError> {
        Ok(self.read(|doc| doc.space(space_id))?)
    }

    pub fn read_chats(&self) -> Result<Vec<Chat>, EngineError> {
        Ok(self.read(|doc| doc.read_chats())?)
    }

    pub fn read_devices(&self) -> Result<Vec<Device>, EngineError> {
        Ok(self.read(|doc| doc.read_devices())?)
    }

    pub fn read_sessions(&self) -> Result<Vec<Session>, EngineError> {
        Ok(self.read(|doc| doc.read_sessions())?)
    }

    pub fn change_sidebar_pin(
        &self,
        change: &zeronium_proto::SidebarPinChange,
    ) -> Result<(), EngineError> {
        self.mutate(|doc| Ok::<_, EngineError>(doc.change_sidebar_pin(change)?))?;
        if matches!(
            change,
            zeronium_proto::SidebarPinChange::Section {
                change: zeronium_proto::SidebarSectionChange::Import { .. }
            }
        ) {
            self.inner.persist(true)?;
        }
        Ok(())
    }

    pub fn watch_chats(&self) -> watch::Receiver<Vec<Chat>> {
        self.inner.chats_tx.subscribe()
    }

    pub fn watch_devices(&self) -> watch::Receiver<Vec<Device>> {
        self.inner.devices_tx.subscribe()
    }

    pub fn watch_session_rows(&self) -> watch::Receiver<Vec<Session>> {
        self.inner.sessions_tx.subscribe()
    }

    pub fn watch_spaces(&self) -> watch::Receiver<Vec<Space>> {
        self.inner.spaces_tx.subscribe()
    }

    pub fn watch_sidebar_preferences(&self) -> watch::Receiver<SidebarPreferencesState> {
        self.inner.sidebar_preferences_tx.subscribe()
    }

    pub fn sidebar_preferences_snapshot(&self) -> SidebarPreferencesState {
        let doc = lock(&self.inner.reg);
        self.inner.publish_sidebar_preferences(&doc, true);
        self.inner.sidebar_preferences_tx.borrow().clone()
    }

    pub fn merged_sessions(&self, local: &watch::Receiver<Vec<Session>>) -> Vec<Session> {
        merge_sessions(
            &self.inner.config.device_id,
            &self.inner.sessions_tx.borrow(),
            &local.borrow(),
        )
    }

    pub fn merged_sessions_watch(
        &self,
        local: watch::Receiver<Vec<Session>>,
    ) -> watch::Receiver<Vec<Session>> {
        let mut rows = self.watch_session_rows();
        let mut local = local;
        let device_id = self.inner.config.device_id.clone();
        let (tx, rx) = watch::channel(merge_sessions(&device_id, &rows.borrow(), &local.borrow()));
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    changed = rows.changed() => if changed.is_err() { break },
                    changed = local.changed() => if changed.is_err() { break },
                }
                let merged = merge_sessions(
                    &device_id,
                    &rows.borrow_and_update(),
                    &local.borrow_and_update(),
                );
                if tx.send(merged).is_err() {
                    break;
                }
            }
        });
        rx
    }

    pub fn chat_deleted(&self, chat_id: &str) -> bool {
        self.read(|doc| doc.chat_deleted(chat_id))
    }

    pub fn is_host(&self, chat_id: &str) -> bool {
        match self.read(|doc| doc.chat(chat_id)) {
            Ok(Some(chat)) => chat.device_id == self.inner.config.device_id,
            Ok(None) => true,
            Err(err) => {
                tracing::warn!(chat = %chat_id, error = %err, "registry chat read failed");
                true
            }
        }
    }

    pub fn claim_chat(&self, chat_id: &str, cwd: Option<&str>) -> Result<(), EngineError> {
        if self.read(|doc| doc.chat(chat_id))?.is_some() {
            return Ok(());
        }
        if self.chat_deleted(chat_id) {
            return Ok(());
        }
        let now = Utc::now();
        let (cwd, space_id) = match cwd {
            Some(cwd) if projectless::is_projectless_cwd(Some(cwd)) => {
                (Some(new_projectless_cwd(chat_id, Some(cwd), now)), None)
            }
            Some(cwd) => (Some(cwd.to_string()), Some(self.space_for_path(cwd)?)),
            None => (None, None),
        };
        self.mutate(|doc| doc.claim_chat(chat_id, cwd.as_deref(), space_id.as_deref(), now));
        lock(&self.inner.claimed).insert(chat_id.to_owned());
        Ok(())
    }

    fn space_for_path(&self, path: &str) -> Result<String, EngineError> {
        let device_id = &self.inner.config.device_id;
        let spaces = self.read(|doc| doc.read_spaces())?;
        if let Some(space) = spaces
            .iter()
            .find(|s| s.device_id == *device_id && s.path == path)
        {
            return Ok(space.id.clone());
        }
        let root = linked_worktree_root(std::path::Path::new(path));
        if let Some(root) = root.as_deref()
            && let Some(space) = spaces.iter().find(|s| {
                s.device_id == *device_id
                    && (s.path == root || same_file::is_same_file(&s.path, root).unwrap_or(false))
            })
        {
            return Ok(space.id.clone());
        }
        let space = Space {
            id: crate::new_id(),
            device_id: device_id.clone(),
            path: root.unwrap_or_else(|| path.to_string()),
            name: None,
            git_detected: false,
            git_checked_at: None,
            checkout_id: None,
            repository_id: None,
            github_repo: None,
            icon: None,
            created_at: Utc::now(),
            kind: Default::default(),
        };
        self.mutate(|doc| doc.upsert_space(&space))?;
        Ok(space.id)
    }

    pub fn chat_config(&self, chat_id: &str) -> Option<ChatConfig> {
        match self.read(|doc| doc.chat(chat_id)) {
            Ok(chat) => chat.and_then(|c| c.config),
            Err(err) => {
                tracing::warn!(chat = %chat_id, error = %err, "registry chat read failed");
                None
            }
        }
    }

    pub fn note_message(&self, chat_id: &str, text: &str) {
        let text = zeronium_proto::annotation::annotation_display(text);
        let preview: String = text.chars().take(120).collect();
        let result = self.claim_chat(chat_id, None).and_then(|_| {
            self.mutate(|doc| doc.set_chat_last_message(chat_id, &preview, Utc::now()))
                .map_err(EngineError::from)
        });
        if let Err(err) = result {
            tracing::warn!(chat = %chat_id, error = %err, "registry last-message write failed");
        }
    }

    pub fn set_chat_harness_session(
        &self,
        chat_id: &str,
        session_id: &str,
        cwd: &str,
        harness: Option<HarnessId>,
    ) {
        let slug = harness.map(HarnessId::as_str);
        match self.mutate(|doc| doc.set_chat_harness_session(chat_id, session_id, cwd, slug)) {
            Ok(_) => {}
            Err(err) => {
                tracing::warn!(chat = %chat_id, error = %err, "registry harness-session write failed");
            }
        }
    }

    pub fn chat_harness_session(&self, chat_id: &str) -> Option<StoredHarnessSession> {
        match self.read(|doc| doc.chat(chat_id)) {
            Ok(chat) => {
                let chat = chat?;
                let id = chat.harness_session_id?;
                Some(StoredHarnessSession {
                    session_id: id,
                    cwd: chat.harness_session_cwd,
                    harness: chat
                        .harness_session_harness
                        .as_deref()
                        .and_then(HarnessId::from_slug),
                })
            }
            Err(err) => {
                tracing::warn!(chat = %chat_id, error = %err, "registry chat read failed");
                None
            }
        }
    }

    pub fn record_session(&self, session: &Session) {
        if self.chat_deleted(&session.chat_id) {
            return;
        }
        if let Err(err) = self.mutate(|doc| doc.upsert_session(session)) {
            tracing::warn!(chat = %session.chat_id, error = %err, "registry session write failed");
        }
    }

    pub fn create_chat(
        &self,
        chat_id: &str,
        space_id: Option<&str>,
        device_id: Option<&str>,
        config: Option<ChatConfig>,
        cwd: Option<String>,
    ) -> Result<(), EngineError> {
        self.create_chat_with_parent(chat_id, space_id, device_id, config, cwd, None)
    }

    pub fn create_chat_with_parent(
        &self,
        chat_id: &str,
        space_id: Option<&str>,
        device_id: Option<&str>,
        config: Option<ChatConfig>,
        cwd: Option<String>,
        parent_chat_id: Option<String>,
    ) -> Result<(), EngineError> {
        self.create_chat_hosted(
            chat_id,
            space_id,
            device_id,
            None,
            config,
            cwd,
            parent_chat_id,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_chat_hosted(
        &self,
        chat_id: &str,
        space_id: Option<&str>,
        device_id: Option<&str>,
        host: Option<&str>,
        config: Option<ChatConfig>,
        cwd: Option<String>,
        parent_chat_id: Option<String>,
        child_kind: Option<zeronium_proto::ChildKind>,
    ) -> Result<(), EngineError> {
        if self.read(|doc| doc.chat(chat_id))?.is_some() {
            return Ok(());
        }
        let space = match space_id {
            Some(space_id) => match self.read(|doc| doc.space(space_id))? {
                Some(space) => Some(space),
                None => return Err(EngineError::Other(format!("no such space: {space_id}"))),
            },
            None => None,
        };
        let host_device = match (&space, device_id, host) {
            (_, _, Some(host)) => host.to_string(),
            (Some(space), _, None) => space.device_id.clone(),
            (None, Some(device_id), _) => device_id.to_string(),
            (None, None, _) => {
                return Err(EngineError::Other(
                    "createChat needs a spaceId or a deviceId".into(),
                ));
            }
        };
        let created_at = Utc::now();
        let cwd = match &space {
            Some(space) => cwd.unwrap_or_else(|| space.path.clone()),
            None if projectless::is_projectless_cwd(cwd.as_deref()) => {
                if self.hosts_scratch_folders(&host_device)? {
                    new_projectless_cwd(chat_id, cwd.as_deref(), created_at)
                } else {
                    "~".to_string()
                }
            }
            None => cwd.unwrap_or_default(),
        };
        let parent = parent_chat_id.filter(|p| !p.trim().is_empty());
        self.mutate(|doc| {
            doc.upsert_chat(&Chat {
                id: chat_id.to_string(),
                device_id: host_device.clone(),
                title: None,
                archived: false,
                cwd: Some(cwd),
                branch: None,
                checkout_id: None,
                source_context: None,
                config,
                last_message_preview: None,
                last_message_at: None,
                created_at: Utc::now(),
                harness_session_id: None,
                room_gen: Some(2),
                harness_session_cwd: None,
                harness_session_harness: None,
                space_id: space.as_ref().map(|s| s.id.clone()),
                last_seen_at: None,
                child_kind: child_kind.filter(|_| parent.is_some()),
                parent_chat_id: parent,
                sleep: None,
            })
        })?;
        Ok(())
    }

    fn hosts_scratch_folders(&self, device_id: &str) -> Result<bool, EngineError> {
        if device_id == self.inner.config.device_id {
            return Ok(true);
        }
        Ok(self.read_devices()?.iter().any(|device| {
            device.id == device_id
                && device
                    .capabilities
                    .iter()
                    .any(|c| c == zeronium_proto::capabilities::PROJECTLESS_SCRATCH_V1)
        }))
    }

    pub fn create_space(
        &self,
        space_id: &str,
        device_id: &str,
        path: &str,
        name: Option<String>,
        git_detected: bool,
    ) -> Result<(), EngineError> {
        self.create_space_of_kind(
            space_id,
            device_id,
            path,
            name,
            git_detected,
            zeronium_proto::SpaceKind::Folder,
        )
    }

    pub fn create_space_of_kind(
        &self,
        space_id: &str,
        device_id: &str,
        path: &str,
        name: Option<String>,
        git_detected: bool,
        kind: zeronium_proto::SpaceKind,
    ) -> Result<(), EngineError> {
        let spaces = self.read(|doc| doc.read_spaces())?;
        if spaces
            .iter()
            .any(|s| s.id == space_id || (s.device_id == device_id && s.path == path))
        {
            return Ok(());
        }
        self.mutate(|doc| {
            doc.upsert_space(&Space {
                id: space_id.to_string(),
                device_id: device_id.to_string(),
                path: path.to_string(),
                name,
                git_detected,
                git_checked_at: None,
                checkout_id: None,
                repository_id: None,
                github_repo: None,
                icon: None,
                created_at: Utc::now(),
                kind,
            })
        })?;
        Ok(())
    }

    pub fn rename_space(&self, space_id: &str, name: Option<&str>) -> Result<bool, EngineError> {
        Ok(self.mutate(|doc| doc.rename_space(space_id, name))?)
    }

    pub fn set_space_icon(&self, space_id: &str, icon: Option<&zeronium_proto::SpaceIcon>) -> Result<bool, EngineError> {
        Ok(self.mutate(|doc| doc.set_space_icon(space_id, icon))?)
    }

    pub fn delete_space(&self, space_id: &str) -> Result<DeletedSpace, EngineError> {
        Ok(self.mutate(|doc| doc.delete_space(space_id))?)
    }

    pub fn set_chat_sleep(
        &self,
        chat_id: &str,
        until: Option<chrono::DateTime<Utc>>,
    ) -> Result<bool, EngineError> {
        Ok(self.mutate(|doc| doc.set_chat_sleep(chat_id, until, Utc::now()))?)
    }

    pub fn wake_chat(&self, chat_id: &str, at: chrono::DateTime<Utc>) -> Result<bool, EngineError> {
        Ok(self.mutate(|doc| doc.wake_chat(chat_id, at))?)
    }

    pub fn mark_chat_seen(
        &self,
        chat_id: &str,
        at: chrono::DateTime<Utc>,
    ) -> Result<bool, EngineError> {
        Ok(self.mutate(|doc| doc.set_chat_seen(chat_id, at))?)
    }

    pub fn set_space_git(
        &self,
        space_id: &str,
        detected: bool,
        checkout_id: Option<&str>,
        repository_id: Option<&str>,
        github_repo: Option<&str>,
    ) -> Result<bool, EngineError> {
        match self.read(|doc| doc.space(space_id))? {
            Some(space) if space.device_id == self.inner.config.device_id => {
                Ok(self.mutate(|doc| {
                    doc.set_space_git(
                        space_id,
                        detected,
                        checkout_id,
                        repository_id,
                        github_repo,
                        Utc::now(),
                    )
                })?)
            }
            Some(space) => {
                tracing::warn!(
                    space = %space_id, owner = %space.device_id,
                    "refusing git stamp on space owned by another device"
                );
                Ok(false)
            }
            None => Ok(false),
        }
    }

    pub fn read_spaces(&self) -> Result<Vec<Space>, EngineError> {
        Ok(self.read(|doc| doc.read_spaces())?)
    }

    pub fn rename_chat(&self, chat_id: &str, title: &str) -> Result<bool, EngineError> {
        Ok(self.mutate(|doc| doc.rename_chat(chat_id, title))?)
    }

    pub fn set_chat_activity(
        &self,
        chat_id: &str,
        last_message_at: Option<i64>,
        created_at: Option<i64>,
    ) -> Result<bool, EngineError> {
        Ok(self.mutate(|doc| doc.set_chat_activity(chat_id, last_message_at, created_at))?)
    }

    pub fn set_chat_host(&self, chat_id: &str, device_id: &str) -> Result<bool, EngineError> {
        Ok(self.mutate(|doc| doc.set_chat_host(chat_id, device_id))?)
    }

    pub fn import_chat_row(&self, chat: &Chat) -> Result<(), EngineError> {
        Ok(self.mutate(|doc| doc.upsert_chat(chat))?)
    }

    pub fn import_space_row(&self, space: &Space) -> Result<(), EngineError> {
        Ok(self.mutate(|doc| doc.upsert_space(space))?)
    }

    pub fn set_chat_room_gen(&self, chat_id: &str, room_gen: u32) -> Result<bool, EngineError> {
        Ok(self.mutate(|doc| doc.set_chat_room_gen(chat_id, room_gen))?)
    }

    pub fn set_chat_archived(&self, chat_id: &str, archived: bool) -> Result<bool, EngineError> {
        Ok(self.mutate(|doc| doc.set_chat_archived(chat_id, archived))?)
    }

    pub fn set_chat_config(&self, chat_id: &str, config: &ChatConfig) -> Result<bool, EngineError> {
        Ok(self.mutate(|doc| doc.set_chat_config(chat_id, config))?)
    }

    pub fn delete_chat(&self, chat_id: &str) -> Result<bool, EngineError> {
        Ok(self.mutate(|doc| doc.delete_chat(chat_id))?)
    }

    pub fn rename_device(&self, device_id: &str, name: &str) -> Result<bool, EngineError> {
        Ok(self.mutate(|doc| doc.rename_device(device_id, name))?)
    }

    pub fn delete_device(&self, device_id: &str) -> Result<bool, EngineError> {
        Ok(self.mutate(|doc| doc.delete_device(device_id))?)
    }

    pub fn set_chat_branch(&self, chat_id: &str, branch: &str) -> Result<bool, EngineError> {
        Ok(self.mutate(|doc| doc.set_chat_branch(chat_id, branch))?)
    }

    pub fn set_chat_source_context(
        &self,
        chat_id: &str,
        context: &zeronium_proto::ConversationSourceContext,
    ) -> Result<bool, EngineError> {
        Ok(self.mutate(|doc| doc.set_chat_source_context(chat_id, context))?)
    }

    pub fn set_chat_cwd(&self, chat_id: &str, cwd: &str) -> Result<bool, EngineError> {
        Ok(self.mutate(|doc| doc.set_chat_cwd(chat_id, cwd))?)
    }

    pub fn set_chat_checkout(&self, chat_id: &str, checkout_id: &str) -> Result<bool, EngineError> {
        Ok(self.mutate(|doc| doc.set_chat_checkout(chat_id, checkout_id))?)
    }

    pub fn flush(&self) {
        self.inner.save_compacted();
    }

    pub fn shutdown(&self) {
        let now = Utc::now();
        let device_id = self.inner.config.device_id.clone();
        if let Err(err) = self.mutate(|doc| doc.set_device_last_seen(&device_id, now)) {
            tracing::warn!(error = %err, "device lastSeenAt stamp failed");
        }
        self.inner.save_compacted();
    }
}

impl WorkspaceHostInner {
    fn bump_changed(&self) {
        self.bump_changed_with_source(None);
    }

    fn bump_changed_with_source(&self, source_peer: Option<&str>) {
        self.changed_tx.send_modify(|v| *v = v.wrapping_add(1));
        let source = source_peer.map(str::to_owned);
        self.peer_changed_tx.send_modify(|c| {
            c.seq = c.seq.wrapping_add(1);
            c.source_peer = source;
        });
    }

    fn publish(&self) {
        self.publish_lists(false);
    }

    fn publish_presence(&self) {
        let devices = lock(&self.reg).read_devices();
        match devices {
            Ok(mut devices) => {
                self.overlay_presence(&mut devices);
                publish_if_changed(&self.devices_tx, devices);
            }
            Err(err) => tracing::warn!(error = %err, "registry read failed"),
        }
    }

    fn publish_lists(&self, clock_tick: bool) {
        let mut published = lock(&self.published);
        let mut doc = lock(&self.reg);
        let now = PublishedVersions {
            chats: doc.kind_version(zeronium_doc::KIND_CHATS),
            sessions: doc.kind_version(zeronium_doc::KIND_SESSIONS),
            devices: doc.kind_version(zeronium_doc::KIND_DEVICES),
            spaces: doc.kind_version(zeronium_doc::KIND_SPACES)
                .wrapping_add(doc.kind_version(zeronium_doc::KIND_REPOSITORY_LOOKS)),
        };
        let last = *published;
        let changed = |pick: fn(&PublishedVersions) -> u64| last.is_none_or(|last| pick(&last) != pick(&now));
        let chats = changed(|v| v.chats).then(|| doc.read_chats());
        let sessions = changed(|v| v.sessions).then(|| doc.read_sessions());
        let devices = (clock_tick || changed(|v| v.devices)).then(|| doc.read_devices());
        let spaces = changed(|v| v.spaces).then(|| doc.read_spaces());
        let reconciled = match &chats {
            Some(Ok(chats)) => {
                doc.reconcile_sidebar_pins_with(true, chats.iter().map(|c| c.id.as_str()))
            }
            Some(Err(_)) => doc.reconcile_sidebar_pins(true),
            None => {
                let current = self.chats_tx.borrow();
                doc.reconcile_sidebar_pins_with(true, current.iter().map(|c| c.id.as_str()))
            }
        };
        match reconciled {
            Ok(true) => {
                self.local_unsaved.store(true, Ordering::Release);
                self.bump_changed();
            }
            Ok(false) => {}
            Err(error) => tracing::warn!(%error, "sidebar pin cleanup failed"),
        }
        self.publish_sidebar_preferences(&doc, true);
        drop(doc);
        let mut failed = false;
        match chats {
            Some(Ok(chats)) => publish_if_changed(&self.chats_tx, chats),
            Some(Err(err)) => {
                failed = true;
                tracing::warn!(error = %err, "registry read failed");
            }
            None => {}
        }
        match devices {
            Some(Ok(mut devices)) => {
                self.overlay_presence(&mut devices);
                if clock_tick {
                    self.devices_tx.send_replace(devices);
                } else {
                    publish_if_changed(&self.devices_tx, devices);
                }
            }
            Some(Err(err)) => {
                failed = true;
                tracing::warn!(error = %err, "registry read failed");
            }
            None => {}
        }
        match sessions {
            Some(Ok(sessions)) => publish_if_changed(&self.sessions_tx, sessions),
            Some(Err(err)) => {
                failed = true;
                tracing::warn!(error = %err, "registry read failed");
            }
            None => {}
        }
        match spaces {
            Some(Ok(spaces)) => publish_if_changed(&self.spaces_tx, spaces),
            Some(Err(err)) => {
                failed = true;
                tracing::warn!(error = %err, "registry read failed");
            }
            None => {}
        }
        *published = (!failed).then_some(now);
    }

    fn publish_sidebar_preferences(&self, doc: &RegistryDoc, synced: bool) {
        let preferences = doc.sidebar_preferences();
        let initialized = preferences.is_some();
        let (pins, sections, profiles) = preferences
            .map(|p| (p.pinned_session_ids, p.sections, p.profiles))
            .unwrap_or_default();
        self.sidebar_preferences_tx.send_if_modified(|current| {
            let synced = synced || current.synced;
            if current.synced == synced
                && current.initialized == initialized
                && current.pinned_session_ids == pins
                && current.sections == sections
                && current.profiles == profiles
            {
                return false;
            }
            *current = SidebarPreferencesState {
                revision: current.revision + 1,
                synced,
                initialized,
                pinned_session_ids: pins,
                sections,
                profiles,
            };
            true
        });
    }

    fn overlay_presence(&self, devices: &mut [Device]) {
        let mut alive_peers: Vec<String> = Vec::new();
        {
            let now = now_ms();
            let mut live_map: std::collections::HashMap<String, i64> =
                std::collections::HashMap::new();
            live_map.insert(self.config.device_id.clone(), now);
            for peer_id in lock(&self.peer_online).iter() {
                live_map.insert(peer_id.clone(), now);
            }
            let mut seen = lock(&self.presence_seen);
            for device in devices.iter_mut() {
                let live = live_map.get(&device.id).copied();
                let cached = seen.get(&device.id).copied();
                let Some(ms) = live.into_iter().chain(cached).max() else {
                    continue;
                };
                seen.insert(device.id.clone(), ms);
                if let Some(at) = chrono::DateTime::<Utc>::from_timestamp_millis(ms)
                    && device.last_seen_at.is_none_or(|prev| prev < at)
                {
                    device.last_seen_at = Some(at);
                }
                if device.id != self.config.device_id && now.saturating_sub(ms) < PRESENCE_FRESH_MS
                {
                    alive_peers.push(device.id.clone());
                }
            }
        }
        if alive_peers.is_empty() {
            return;
        }
        let hook = lock(&self.peer_alive).clone();
        if let Some(hook) = hook {
            for id in &alive_peers {
                hook(id);
            }
        }
    }

    fn save_snapshot(&self) {
        if let Err(error) = self.persist(false) {
            tracing::warn!(%error, "registry snapshot save failed");
        }
    }

    fn row_deltas_outstanding(&self) -> bool {
        lock(&self.registry_base).as_ref().is_some_and(|base| base.delta_rows > 0)
    }

    fn save_compacted(&self) {
        if let Err(error) = self.persist(true) {
            tracing::warn!(%error, "registry snapshot save failed");
        }
    }

    fn persist(&self, compact: bool) -> Result<usize, EngineError> {
        let mut doc = lock(&self.reg);
        let had_local = self.local_unsaved.swap(false, Ordering::AcqRel);
        let mut base = lock(&self.registry_base);
        let failed = |error: zeronium_sync::StoreError| {
            EngineError::Other(format!("registry snapshot save failed: {error}"))
        };
        let saved = (|| -> Result<usize, EngineError> {
            if !compact
                && let Some(state) = base.as_mut()
                && state.delta_bytes < state.base_bytes.max(REGISTRY_DELTA_MIN_BUDGET)
                && state.delta_rows < REGISTRY_DELTA_ROWS
                && let Some(delta) = doc.delta_bytes()?
            {
                if self
                    .store
                    .append_row_delta(REGISTRY_DOC_ID, state.token, &delta)
                    .map_err(failed)?
                {
                    state.delta_bytes += delta.len();
                    state.delta_rows += 1;
                    doc.mark_saved();
                    return Ok(delta.len());
                }
            }
            let bytes = doc.to_bytes()?;
            let token = self
                .store
                .save_snapshot_base(REGISTRY_DOC_ID, &bytes)
                .map_err(failed)?;
            *base = Some(RegistryBase {
                token,
                base_bytes: bytes.len(),
                delta_bytes: 0,
                delta_rows: 0,
            });
            doc.mark_saved();
            #[cfg(test)]
            self.whole_saves.fetch_add(1, Ordering::Relaxed);
            Ok(bytes.len())
        })();
        if saved.is_err() && had_local {
            self.local_unsaved.store(true, Ordering::Release);
        }
        #[cfg(test)]
        if saved.is_ok() {
            self.snapshot_saves.fetch_add(1, Ordering::Relaxed);
        }
        saved
    }
}

pub(crate) fn linked_worktree_root(path: &std::path::Path) -> Option<String> {
    let gitfile = path.join(".git");
    if !std::fs::metadata(&gitfile).ok()?.is_file() {
        return None;
    }
    let content = std::fs::read_to_string(&gitfile).ok()?;
    let target = content
        .lines()
        .find_map(|line| line.strip_prefix("gitdir:"))?
        .trim();
    let mut target = std::path::PathBuf::from(target);
    if target.is_relative() {
        target = std::fs::canonicalize(path.join(target)).ok()?;
    }
    let worktrees = target.parent()?;
    let dot_git = worktrees.parent()?;
    if worktrees.file_name()? != "worktrees" || dot_git.file_name()? != ".git" {
        return None;
    }
    Some(dot_git.parent()?.to_string_lossy().into_owned())
}

fn merge_sessions(device_id: &str, rows: &[Session], local: &[Session]) -> Vec<Session> {
    let mut merged: std::collections::HashMap<String, Session> = rows
        .iter()
        .filter(|s| s.device_id != device_id)
        .map(|s| (s.chat_id.clone(), s.clone()))
        .collect();
    for session in local {
        merged.insert(session.chat_id.clone(), session.clone());
    }
    let mut list: Vec<Session> = merged.into_values().collect();
    list.sort_by(|a, b| a.chat_id.cmp(&b.chat_id));
    list
}

async fn workspace_task(weak: Weak<WorkspaceHostInner>, mut changed_rx: watch::Receiver<u64>) {
    let mut save_deadline: Option<tokio::time::Instant> = None;
    let mut last_change = tokio::time::Instant::now();
    let mut oldest_delta: Option<tokio::time::Instant> = None;
    loop {
        let sleep_until = save_deadline.unwrap_or_else(tokio::time::Instant::now);
        let compact_at = oldest_delta.map(|oldest| {
            (last_change + REGISTRY_COMPACT_WHEN_QUIET).min(oldest + REGISTRY_COMPACT_AT_MOST_EVERY)
        });
        tokio::select! {
            changed = changed_rx.changed() => {
                if changed.is_err() {
                    break;
                }
                last_change = tokio::time::Instant::now();
                let Some(inner) = weak.upgrade() else { break };
                inner.publish();
                let local = inner.local_unsaved.load(Ordering::Acquire)
                    || lock(&inner.reg).pending_len() > 0;
                let delay = if local { SNAPSHOT_DEBOUNCE_MS } else { REMOTE_SNAPSHOT_DEBOUNCE_MS };
                let wanted = tokio::time::Instant::now() + std::time::Duration::from_millis(delay);
                save_deadline = Some(save_deadline.map_or(wanted, |due| due.min(wanted)));
            }
            _ = tokio::time::sleep_until(sleep_until), if save_deadline.is_some() => {
                save_deadline = None;
                let Some(inner) = weak.upgrade() else { break };
                let saving = inner.clone();
                if let Err(error) = tokio::task::spawn_blocking(move || saving.save_snapshot()).await {
                    tracing::warn!(%error, "registry snapshot worker failed");
                }
                oldest_delta = match (oldest_delta, inner.row_deltas_outstanding()) {
                    (_, false) => None,
                    (Some(oldest), true) => Some(oldest),
                    (None, true) => Some(tokio::time::Instant::now()),
                };
            }
            _ = tokio::time::sleep_until(compact_at.unwrap_or_else(tokio::time::Instant::now)), if compact_at.is_some() && save_deadline.is_none() => {
                let Some(inner) = weak.upgrade() else { break };
                let saving = inner.clone();
                if let Err(error) = tokio::task::spawn_blocking(move || saving.save_compacted()).await {
                    tracing::warn!(%error, "registry compaction failed");
                }
                if !inner.row_deltas_outstanding() {
                    oldest_delta = None;
                }
            }
        }
    }
}

fn publish_if_changed<T: PartialEq>(sender: &watch::Sender<T>, value: T) {
    sender.send_if_modified(|current| {
        if *current == value {
            false
        } else {
            *current = value;
            true
        }
    });
}

fn upsert_local_device_locked(
    doc: &mut RegistryDoc,
    config: &WorkspaceHostConfig,
) -> Result<(), zeronium_doc::DocError> {
    let now = Utc::now();
    let existing = doc
        .read_devices()?
        .into_iter()
        .find(|d| d.id == config.device_id);
    doc.upsert_device(&Device {
        id: config.device_id.clone(),
        name: device_name_on_boot(
            existing.as_ref().map(|device| device.name.as_str()),
            &config.device_name,
        ),
        platform: config.platform.clone(),
        last_seen_at: Some(now),
        created_at: existing.and_then(|d| d.created_at).or(Some(now)),
        version: Some(env!("CARGO_PKG_VERSION").to_string()),
        cursor_sdk_version: Some(zeronium_harness::CursorHarness::sdk_version().into()),
        capabilities: device_capabilities(),
    })
}

fn device_name_on_boot(existing_name: Option<&str>, detected_name: &str) -> String {
    existing_name
        .filter(|name| {
            let name = name.trim();
            !name.is_empty() && name != crate::LEGACY_UNKNOWN_DEVICE_NAME
        })
        .unwrap_or(detected_name)
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::{device_name_on_boot, linked_worktree_root};

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_crash_after_a_local_write_loses_nothing_local() {
        use super::*;
        let dir = tempfile::tempdir().unwrap();
        let host = WorkspaceHost::open(
            Arc::new(DocsStore::open(dir.path()).unwrap()),
            WorkspaceHostConfig {
                device_id: "test-device".into(),
                device_name: "Test device".into(),
                platform: "macos".into(),
                org_id: "test-org".into(),
                user_id: "test-user".into(),
            },
        )
        .unwrap();
        let on_disk = || {
            let store = DocsStore::open(dir.path()).unwrap();
            load_registry(&store, "test-device").unwrap().unwrap().read_all().unwrap()
        };
        tokio::time::sleep(std::time::Duration::from_millis(1_500)).await;

        host.inner.bump_changed();
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        host.create_space("kept", "test-device", "/project", None, false).unwrap();
        for _ in 0..7 {
            host.inner.bump_changed();
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
        let state = on_disk();
        assert!(
            state.spaces.iter().any(|space| space.id == "kept"),
            "a local write was missing from disk 1.4 s later"
        );
        host.rename_space("kept", Some("Renamed")).unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(1_500)).await;
        assert_eq!(
            on_disk().spaces.iter().find(|space| space.id == "kept").unwrap().name.as_deref(),
            Some("Renamed")
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn row_deltas_fold_into_a_whole_save_once_the_registry_is_quiet() {
        use super::*;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(DocsStore::open(dir.path()).unwrap());
        let host = WorkspaceHost::open(
            store.clone(),
            WorkspaceHostConfig {
                device_id: "test-device".into(),
                device_name: "Test device".into(),
                platform: "macos".into(),
                org_id: "test-org".into(),
                user_id: "test-user".into(),
            },
        )
        .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(1_500)).await;
        host.create_space("space", "test-device", "/project", None, false).unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(1_300)).await;
        assert!(store.row_delta_stats(REGISTRY_DOC_ID).unwrap().0 > 0, "no row delta was written");
        tokio::time::sleep(REGISTRY_COMPACT_WHEN_QUIET + std::time::Duration::from_millis(1_000)).await;
        assert_eq!(store.row_delta_stats(REGISTRY_DOC_ID).unwrap(), (0, 0), "row deltas never folded in");
        let loaded = load_registry(&store, "test-device").unwrap().unwrap();
        assert_eq!(loaded.read_spaces().unwrap()[0].id, "space");
        let whole = host.inner.whole_saves.load(std::sync::atomic::Ordering::Relaxed);
        for i in 0..10 {
            host.rename_space("space", Some(&format!("n{i}"))).unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(700)).await;
        }
        assert!(
            host.inner.whole_saves.load(std::sync::atomic::Ordering::Relaxed) > whole,
            "a busy registry never folded its deltas"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_session_status_stream_saves_and_publishes_only_what_changed() {
        use super::*;
        use zeronium_proto::SessionStatus;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(DocsStore::open(dir.path()).unwrap());
        let host = WorkspaceHost::open(
            store.clone(),
            WorkspaceHostConfig {
                device_id: "test-device".into(),
                device_name: "Test device".into(),
                platform: "macos".into(),
                org_id: "test-org".into(),
                user_id: "test-user".into(),
            },
        )
        .unwrap();
        let session = |chat: &str, status| Session {
            last_completed_turn: None,
            last_turn_outcome: None,
            terminal_activity: None,
            running_subagents: 0,
            background_tasks: Vec::new(),
            chat_id: chat.into(),
            device_id: "test-device".into(),
            status,
            started_at: None,
            updated_at: Utc::now(),
            waiting: None,
            blocked_on_wait: false,
        };
        for i in 0..300 {
            let id = format!("chat-{i:03}");
            host.create_chat(&id, None, Some("test-device"), None, Some(format!("/work/{i}"))).unwrap();
            host.record_session(&session(&id, SessionStatus::Idle));
        }
        host.flush();
        host.inner.publish();
        let whole = || host.inner.whole_saves.load(std::sync::atomic::Ordering::Relaxed);
        let parsed = || lock(&host.inner.reg).rows_parsed();
        let (whole_before, parsed_before) = (whole(), parsed());
        let mut chats = host.watch_chats();
        chats.mark_unchanged();
        let mut sessions = host.watch_session_rows();
        sessions.mark_unchanged();
        let statuses = [SessionStatus::Working, SessionStatus::Idle];
        for turn in 0..100 {
            host.record_session(&session(&format!("chat-{:03}", turn % 5), statuses[turn % 2]));
            host.inner.publish();
            let written = host.inner.persist(false).unwrap();
            assert!(written < 4_096, "change {turn} saved {written} B");
        }
        assert_eq!(whole(), whole_before, "a whole registry save during a session-status stream");
        assert_eq!(store.row_delta_stats(REGISTRY_DOC_ID).unwrap().0, 100);
        let reparsed = parsed() - parsed_before;
        assert!(reparsed <= 100, "{reparsed} rows parsed for 100 one-row changes");
        assert!(!chats.has_changed().unwrap(), "the chat list republished for session changes");
        assert!(sessions.has_changed().unwrap());

        let loaded = load_registry(&store, "test-device").unwrap().unwrap();
        assert_eq!(loaded.read_sessions().unwrap(), host.read_sessions().unwrap());
        assert_eq!(loaded.read_chats().unwrap(), host.read_chats().unwrap());
        host.flush();
        assert_eq!(store.row_delta_stats(REGISTRY_DOC_ID).unwrap(), (0, 0));
        assert_eq!(whole(), whole_before + 1);
        let loaded = load_registry(&store, "test-device").unwrap().unwrap();
        assert_eq!(loaded.read_sessions().unwrap(), host.read_sessions().unwrap());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn only_local_registry_writes_save_within_the_second() {
        use super::*;
        let dir = tempfile::tempdir().unwrap();
        let host = WorkspaceHost::open(
            Arc::new(DocsStore::open(dir.path()).unwrap()),
            WorkspaceHostConfig {
                device_id: "test-device".into(),
                device_name: "Test device".into(),
                platform: "macos".into(),
                org_id: "test-org".into(),
                user_id: "test-user".into(),
            },
        )
        .unwrap();
        let saves = || host.inner.snapshot_saves.load(std::sync::atomic::Ordering::Relaxed);
        tokio::time::sleep(std::time::Duration::from_millis(1_500)).await;
        host.flush();
        let base = saves();

        host.inner.bump_changed();
        tokio::time::sleep(std::time::Duration::from_millis(1_500)).await;
        assert_eq!(saves(), base, "a server-only change saved within the second");

        host.create_space("space", "test-device", "/project", None, false).unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(1_500)).await;
        assert_eq!(saves(), base + 1, "a local write must save within the second");

        host.inner.bump_changed();
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        host.rename_space("space", Some("Renamed")).unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(1_500)).await;
        assert_eq!(saves(), base + 2);

        host.inner.bump_changed();
        host.flush();
        assert_eq!(saves(), base + 3);
        let saved = host.inner.store.load_snapshot(REGISTRY_DOC_ID).unwrap().unwrap();
        let reloaded = RegistryDoc::from_bytes(&saved, "test-device").unwrap();
        assert_eq!(reloaded.read_all().unwrap().spaces[0].name.as_deref(), Some("Renamed"));
    }

    #[tokio::test]
    async fn presence_publish_keeps_unchanged_lists_quiet_and_late_subscribers_current() {
        use super::*;

        let dir = tempfile::tempdir().unwrap();
        let host = WorkspaceHost::open(
            Arc::new(DocsStore::open(dir.path()).unwrap()),
            WorkspaceHostConfig {
                device_id: "test-device".into(),
                device_name: "Test device".into(),
                platform: "macos".into(),
                org_id: "test-org".into(),
                user_id: "test-user".into(),
            },
        )
        .unwrap();
        let chats = host.watch_chats();
        let sessions = host.watch_session_rows();
        let mut spaces = host.watch_spaces();
        let devices = host.watch_devices();

        host.inner.publish();
        assert!(!chats.has_changed().unwrap());
        assert!(!sessions.has_changed().unwrap());
        assert!(!spaces.has_changed().unwrap());
        assert!(!devices.has_changed().unwrap());
        host.inner.publish_lists(true);
        assert!(
            devices.has_changed().unwrap(),
            "presence expiry still ticks"
        );
        assert!(!chats.has_changed().unwrap());
        assert!(!sessions.has_changed().unwrap());
        assert!(!spaces.has_changed().unwrap());

        host.create_space("space", "test-device", "/project", None, false)
            .unwrap();
        host.inner.publish();
        assert!(
            spaces.has_changed().unwrap(),
            "real changes must wake readers"
        );
        assert_eq!(spaces.borrow_and_update()[0].id, "space");
        assert!(!chats.has_changed().unwrap());
        assert!(!sessions.has_changed().unwrap());
        drop(spaces);

        host.rename_space("space", Some("Renamed")).unwrap();
        host.inner.publish();
        assert_eq!(
            host.watch_spaces().borrow()[0].name.as_deref(),
            Some("Renamed")
        );
    }

    #[tokio::test]
    async fn a_deleted_device_is_never_dialed() {
        use super::*;

        let dir = tempfile::tempdir().unwrap();
        let host = WorkspaceHost::open(
            Arc::new(DocsStore::open(dir.path()).unwrap()),
            WorkspaceHostConfig {
                device_id: "laptop".into(),
                device_name: "Laptop".into(),
                platform: "macos".into(),
                org_id: "test-org".into(),
                user_id: "test-user".into(),
            },
        )
        .unwrap();
        assert_eq!(
            host.peer_liveness("cloud-1"),
            zeronium_rpc::PeerLiveness::Unknown
        );
        let _ = lock(&host.inner.reg).apply_rows(
            1,
            vec![zeronium_doc::RegistryRow {
                kind: zeronium_doc::KIND_DEVICES.into(),
                id: "cloud-1".into(),
                seq: 1,
                deleted: true,
                del_hlc: Some("0000000005000-000000-cloud-edge".into()),
                fields: Default::default(),
                clocks: Default::default(),
            }],
        );
        assert_eq!(host.peer_liveness("cloud-1"), zeronium_rpc::PeerLiveness::Dark);
        assert_eq!(host.peer_liveness("laptop"), zeronium_rpc::PeerLiveness::Live);
    }

    #[tokio::test]
    async fn a_claimed_chat_knows_its_parent_once_its_create_lands() {
        use super::*;

        let dir = tempfile::tempdir().unwrap();
        let host = WorkspaceHost::open(
            Arc::new(DocsStore::open(dir.path()).unwrap()),
            WorkspaceHostConfig {
                device_id: "test-device".into(),
                device_name: "Test device".into(),
                platform: "macos".into(),
                org_id: "test-org".into(),
                user_id: "test-user".into(),
            },
        )
        .unwrap();
        host.create_chat("created", None, Some("test-device"), None, None)
            .unwrap();
        assert!(!host.parent_unknown("created"));

        host.claim_chat("claimed", Some("/tmp")).unwrap();
        assert!(host.parent_unknown("claimed"));
        let mut chat = host.chat("claimed").unwrap().expect("the claimed row");
        chat.parent_chat_id = None;
        host.mutate(|doc| doc.upsert_chat(&chat)).unwrap();
        assert!(!host.parent_unknown("claimed"));
    }

    #[tokio::test]
    async fn sidebar_preferences_watch_preserves_explicit_empty_state() {
        use super::*;

        let dir = tempfile::tempdir().unwrap();
        let host = WorkspaceHost::open(
            Arc::new(DocsStore::open(dir.path()).unwrap()),
            WorkspaceHostConfig {
                device_id: "test-device".into(),
                device_name: "Test device".into(),
                platform: "macos".into(),
                org_id: "test-org".into(),
                user_id: "test-user".into(),
            },
        )
        .unwrap();
        let mut preferences = host.watch_sidebar_preferences();
        assert!(!preferences.borrow().initialized);

        host.change_sidebar_pin(&zeronium_proto::SidebarPinChange::Unpin {
            session_id: "absent".into(),
        })
        .unwrap();
        host.inner.publish();
        assert!(preferences.has_changed().unwrap());
        let state = preferences.borrow_and_update();
        assert!(state.initialized);
        assert!(state.synced);
        assert!(state.pinned_session_ids.is_empty());
        let first_revision = state.revision;
        drop(state);
        let acknowledgement = host.sidebar_preferences_snapshot();
        assert_eq!(acknowledgement.revision, first_revision);
        assert!(
            !preferences.has_changed().unwrap(),
            "unchanged acknowledgements must not churn watches"
        );
        host.create_chat("cached", None, Some("test-device"), None, None)
            .unwrap();
        host.change_sidebar_pin(&zeronium_proto::SidebarPinChange::Pin {
            session_id: "cached".into(),
            after: None,
            before: None,
        })
        .unwrap();
        let acknowledgement = host.sidebar_preferences_snapshot();
        assert!(acknowledgement.revision > first_revision);
        assert_eq!(*preferences.borrow(), acknowledgement);
        host.change_sidebar_pin(&zeronium_proto::SidebarPinChange::Section {
            change: zeronium_proto::SidebarSectionChange::Create {
                id: "focus".into(),
                name: "Focus".into(),
            },
        })
        .unwrap();
        let sections = host.sidebar_preferences_snapshot();
        assert!(sections.revision > acknowledgement.revision);
        assert_eq!(sections.sections[0].name, "Focus");
        assert_eq!(*preferences.borrow(), sections);
        host.change_sidebar_pin(&zeronium_proto::SidebarPinChange::Section {
            change: zeronium_proto::SidebarSectionChange::Collapse {
                id: "focus".into(),
                collapsed: true,
            },
        })
        .unwrap();
        let collapsed = host.sidebar_preferences_snapshot();
        assert!(collapsed.revision > sections.revision);
        assert!(collapsed.sections[0].collapsed);
        assert_eq!(*preferences.borrow(), collapsed);
    }

    fn save_bloated_registry(store: &zeronium_sync::DocsStore, touches: usize) -> usize {
        use super::*;

        let mut doc = RegistryDoc::new("test-device");
        for i in 0..touches {
            doc.upsert_session(&running_session(
                Utc::now() + chrono::Duration::milliseconds(i as i64),
            ))
            .unwrap();
            doc.take_pushable();
        }
        assert_eq!(doc.pending_len(), touches);
        let bytes = doc.to_bytes().unwrap();
        store.save_snapshot(REGISTRY_DOC_ID, &bytes).unwrap();
        bytes.len()
    }

    fn running_session(at: chrono::DateTime<chrono::Utc>) -> zeronium_proto::Session {
        zeronium_proto::Session {
            chat_id: "chat-1".into(),
            device_id: "test-device".into(),
            status: zeronium_proto::SessionStatus::Working,
            last_completed_turn: None,
            started_at: None,
            updated_at: at,
            last_turn_outcome: None,
            terminal_activity: None,
            running_subagents: 0,
            background_tasks: Vec::new(),
            waiting: None,
            blocked_on_wait: false,
        }
    }

    #[tokio::test]
    async fn local_profile_compacts_a_bloated_registry_and_never_queues() {
        use super::*;

        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(DocsStore::open(dir.path()).unwrap());
        let bloated = save_bloated_registry(&store, 5_000);
        let host = WorkspaceHost::open(
            store.clone(),
            WorkspaceHostConfig {
                device_id: "test-device".into(),
                device_name: "Test device".into(),
                platform: "macos".into(),
                org_id: "test-org".into(),
                user_id: "test-user".into(),
            },
        )
        .unwrap();
        assert_eq!(host.read(|doc| doc.pending_len()), 0);
        assert_eq!(host.read_sessions().unwrap().len(), 1);
        let saved = store.load_snapshot(REGISTRY_DOC_ID).unwrap().unwrap();
        assert!(saved.len() * 100 < bloated, "{} vs {bloated}", saved.len());
        assert_eq!(
            RegistryDoc::from_bytes(&saved, "test-device")
                .unwrap()
                .pending_len(),
            0
        );

        for i in 0..100 {
            host.record_session(&running_session(Utc::now() + chrono::Duration::seconds(i)));
        }
        assert_eq!(host.read(|doc| doc.pending_len()), 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn boot_compaction_reclaims_the_freed_store_pages() {
        use super::*;

        let dir = tempfile::tempdir().unwrap();
        let on_disk = || {
            ["docs.sqlite3", "docs.sqlite3-wal"]
                .iter()
                .map(|f| std::fs::metadata(dir.path().join(f)).map_or(0, |m| m.len()))
                .sum::<u64>()
        };
        let store = Arc::new(DocsStore::open(dir.path()).unwrap());
        let mut snapshot: serde_json::Value =
            serde_json::from_slice(&RegistryDoc::new("test-device").to_bytes().unwrap()).unwrap();
        let preview = "x".repeat(8 * 1024);
        snapshot["pending"] = (0..5_000)
            .map(|i| {
                serde_json::json!({
                    "batch": format!("b-{i}"),
                    "ops": [{
                        "kind": "chats",
                        "id": "chat-1",
                        "op": "update",
                        "set": { "lastMessagePreview": preview },
                        "hlc": format!("{:013}-000000-test-device", i + 1),
                    }],
                })
            })
            .collect();
        store
            .save_snapshot(REGISTRY_DOC_ID, &serde_json::to_vec(&snapshot).unwrap())
            .unwrap();
        let bloated = on_disk();
        assert!(bloated > 40 * 1024 * 1024, "{bloated}");

        let _host = WorkspaceHost::open(
            store.clone(),
            WorkspaceHostConfig {
                device_id: "test-device".into(),
                device_name: "Test device".into(),
                platform: "macos".into(),
                org_id: "test-org".into(),
                user_id: "test-user".into(),
            },
        )
        .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while on_disk() * 4 > bloated {
            assert!(
                std::time::Instant::now() < deadline,
                "store not reclaimed after the boot compaction"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }

    #[test]
    fn boot_repairs_the_legacy_unknown_device_sentinel() {
        assert_eq!(
            device_name_on_boot(Some("unknown-device"), "MacBook Pro"),
            "MacBook Pro"
        );
    }

    #[test]
    fn boot_preserves_a_user_selected_device_name() {
        assert_eq!(
            device_name_on_boot(Some("Work laptop"), "MacBook Pro"),
            "Work laptop"
        );
    }

    #[test]
    fn linked_worktree_resolves_to_the_checkout_root() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("proj");
        let wt = dir.path().join("clever-ember");
        std::fs::create_dir_all(root.join(".git").join("worktrees").join("clever-ember")).unwrap();
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::write(
            wt.join(".git"),
            format!(
                "gitdir: {}\n",
                root.join(".git/worktrees/clever-ember").display()
            ),
        )
        .unwrap();
        assert_eq!(
            linked_worktree_root(&wt).as_deref(),
            Some(root.to_str().unwrap())
        );
    }

    #[test]
    fn primary_checkouts_and_plain_folders_resolve_to_none() {
        let dir = tempfile::tempdir().unwrap();
        let primary = dir.path().join("primary");
        std::fs::create_dir_all(primary.join(".git")).unwrap();
        assert_eq!(linked_worktree_root(&primary), None);
        let plain = dir.path().join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        assert_eq!(linked_worktree_root(&plain), None);
        let odd = dir.path().join("odd");
        std::fs::create_dir_all(&odd).unwrap();
        std::fs::write(odd.join(".git"), "gitdir: /somewhere/else\n").unwrap();
        assert_eq!(linked_worktree_root(&odd), None);
    }

    #[tokio::test]
    async fn apply_peer_ops_from_tags_source_peer_for_echo_suppression() {
        use std::sync::Arc;
        use super::{DocsStore, WorkspaceHost, WorkspaceHostConfig};

        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        let store_a = Arc::new(DocsStore::open(dir_a.path()).unwrap());
        let store_b = Arc::new(DocsStore::open(dir_b.path()).unwrap());
        let host_a = WorkspaceHost::open(
            store_a,
            WorkspaceHostConfig {
                device_id: "dev-a".into(),
                device_name: "A".into(),
                platform: "macos".into(),
                org_id: "org".into(),
                user_id: "user".into(),
            },
        )
        .unwrap();
        let host_b = WorkspaceHost::open(
            store_b,
            WorkspaceHostConfig {
                device_id: "dev-b".into(),
                device_name: "B".into(),
                platform: "linux".into(),
                org_id: "org".into(),
                user_id: "user".into(),
            },
        )
        .unwrap();

        // Complete one-time initial boot publish (sidebar-pin initialization) before testing
        // steady-state peer sync echo suppression.
        host_b.inner.publish();
        let mut peer_rx = host_b.watch_peer_changed();
        let _ = peer_rx.borrow_and_update();

        host_a
            .create_chat("chat-sync-1", None, Some("dev-a"), None, None)
            .unwrap();
        let ops = host_a.export_rows_newer_than(&std::collections::HashMap::new());
        let outcome = host_b.apply_peer_ops_from(Some("dev-a"), &ops);
        assert!(outcome.changed);
        assert!(!outcome.local_write);
        assert!(outcome.after_seq > outcome.before_seq);
        assert_eq!(
            peer_rx.borrow().source_peer.as_deref(),
            Some("dev-a"),
            "sender peer should be tagged so its sync stream avoids an echo scan"
        );

        // A subsequent local mutation clears source_peer so all peers receive it.
        host_b
            .create_chat("chat-local-2", None, Some("dev-b"), None, None)
            .unwrap();
        assert_eq!(peer_rx.borrow().source_peer, None);
    }

    #[tokio::test]
    async fn sidebar_profiles_publish_locally_and_from_a_peer() {
        use super::{DocsStore, WorkspaceHost, WorkspaceHostConfig};
        use std::sync::Arc;
        use zeronium_proto::{SidebarPinChange, SidebarProfile, SidebarProfileChange};

        let open = |dir: &tempfile::TempDir, device: &str| {
            WorkspaceHost::open(
                Arc::new(DocsStore::open(dir.path()).unwrap()),
                WorkspaceHostConfig {
                    device_id: device.into(),
                    device_name: device.into(),
                    platform: "linux".into(),
                    org_id: "org".into(),
                    user_id: "user".into(),
                },
            )
            .unwrap()
        };
        let (dir_a, dir_b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (host_a, host_b) = (open(&dir_a, "dev-a"), open(&dir_b, "dev-b"));
        let change = |host: &WorkspaceHost, change: SidebarProfileChange| {
            host.change_sidebar_pin(&SidebarPinChange::Profile { change })
                .unwrap()
        };
        change(
            &host_a,
            SidebarProfileChange::Create {
                id: "p".into(),
                name: "Work".into(),
                icon: None,
            },
        );
        change(
            &host_a,
            SidebarProfileChange::Add {
                id: "p".into(),
                space_id: "s1".into(),
            },
        );
        let work = |spaces: &[&str]| SidebarProfile {
            id: "p".into(),
            name: "Work".into(),
            space_ids: spaces.iter().map(|s| s.to_string()).collect(),
            collapsed: false,
            icon: None,
        };
        let state = host_a.sidebar_preferences_snapshot();
        assert_eq!(state.profiles, [work(&["s1"])]);
        assert_eq!(host_a.watch_sidebar_preferences().borrow().profiles, [work(&["s1"])]);
        let wire = serde_json::to_value(&state).unwrap();
        assert_eq!(
            wire["profiles"],
            serde_json::json!([{"id": "p", "name": "Work", "spaceIds": ["s1"]}])
        );

        host_b.inner.publish();
        let mut watch_b = host_b.watch_sidebar_preferences();
        let _ = watch_b.borrow_and_update();
        let ops = host_a.export_rows_newer_than(&host_b.peer_clock_digest());
        assert!(host_b.apply_peer_ops_from(Some("dev-a"), &ops).changed);
        assert!(watch_b.has_changed().unwrap(), "a peer's profile republishes");
        assert_eq!(watch_b.borrow_and_update().profiles, [work(&["s1"])]);

        change(
            &host_b,
            SidebarProfileChange::Add {
                id: "p".into(),
                space_id: "s2".into(),
            },
        );
        host_b.inner.publish();
        assert_eq!(watch_b.borrow_and_update().profiles, [work(&["s1", "s2"])]);
    }
}

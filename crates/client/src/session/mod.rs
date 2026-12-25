mod snapshot;
pub(crate) mod transcript;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};

use tokio::sync::watch;
use zeronium_doc::{
    CommandBasedOn, MessagePart, MessageRole, MessageStatus, QueueDeliveryGate, QueuedMessage,
    SessionCommandEntry, SessionCommandPayload, SessionCommandStatus, SessionDoc,
    SessionMessageEntry,
};
use zeronium_proto::{
    ChatIndicator, ContextUsage, RunRequest, SandboxLevel, UserInputAnswer, WorktreeSpec,
};

pub use snapshot::{
    AppendHint, ComposerState, Entry, HostCapabilities, HostInfo, InputRequest, LiveStatus,
    LocalEcho, PendingKind, PendingSend, QueueGate, QueueItem, RoomState, SessionSnapshot,
    SnapshotDelta, TranscriptLoad,
};
use transcript::{Dirty, Tracker};

use crate::attachments;
use crate::client::ClientInner;
use crate::connectivity::{ConnectivityState, SendState, send_state};
use crate::error::{ClientError, Result};
use crate::{lock, now_ms, read, write};

use std::time::Duration;

const LOAD_PATIENCE_MS: i64 = 20_000;

/// How long a chat keeps syncing after nobody needs it any more (its view
/// closed, its sends landed): bouncing between chats reuses the stream.
#[cfg(not(test))]
const ROOM_GRACE: Duration = Duration::from_secs(12);
#[cfg(test)]
const ROOM_GRACE: Duration = Duration::from_millis(300);
/// A local write is checked with a fresh handshake this long after it was
/// pushed, when the host hasn't confirmed it by writing back.
#[cfg(not(test))]
const RESYNC_DELAY: Duration = Duration::from_secs(2);
#[cfg(test)]
const RESYNC_DELAY: Duration = Duration::from_millis(50);
/// How often an unconfirmed write is re-checked while nobody needs the chat.
#[cfg(not(test))]
const RESYNC_RETRY: Duration = Duration::from_secs(30);
#[cfg(test)]
const RESYNC_RETRY: Duration = Duration::from_millis(400);

/// The pace of push-driven refreshes. Each refresh decodes the changed
/// entries and rebuilds the snapshot every consumer diffs, so a viewed chat
/// streaming a reply refreshes at ~12 Hz (5 Hz when saving energy) — the
/// rate the iOS transcript paints at — rather than per token; the first
/// change after a quiet spell is immediate.
fn refresh_frame(viewed: bool) -> Duration {
    if viewed {
        crate::energy::pick(Duration::from_millis(80), Duration::from_millis(200))
    } else {
        crate::energy::pick(Duration::from_millis(250), Duration::from_millis(500))
    }
}

impl Drop for SessionCore {
    fn drop(&mut self) {
        self.tasks.cancel();
        if let Some(room) = lock(&self.room).take() {
            room.mesh.unregister_doc(&self.chat_id);
            room.cancel.cancel();
        }
    }
}

/// A chat's live link to its host: the doc stream (registered with the mesh)
/// and the persister saving what arrives. It exists only while someone needs
/// the chat (`SessionCore::wants_room`).
struct Room {
    mesh: Arc<crate::live::peer::ClientPeerMesh>,
    persister: Arc<crate::live::persister::Persister>,
    cancel: tokio_util::sync::CancellationToken,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum BusyPolicy {
    #[default]
    Queue,
    Steer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QueueAction {
    SendNow,
    Steer,
    Remove,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutgoingAttachment {
    pub name: String,
    pub mime_type: String,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SendRequest {
    pub text: String,
    pub attachments: Vec<OutgoingAttachment>,
    pub worktree: Option<WorktreeSpec>,
    pub busy: BusyPolicy,
}

impl SendRequest {
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Default::default()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendOutcome {
    Started { message_id: String },
    Steered { message_id: String },
    Queued { queue_id: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueEditLease {
    pub row_id: String,
    pub lease_id: String,
    pub text: String,
    pub base_text_hash: String,
    pub expires_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueueEditStart {
    Acquired(QueueEditLease),
    Locked,
    Missing,
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueEditAction {
    Commit,
    Cancel,
    Discard,
    Release,
}

impl QueueEditAction {
    fn wire(self) -> &'static str {
        match self {
            QueueEditAction::Commit => "commit",
            QueueEditAction::Cancel => "cancel",
            QueueEditAction::Discard => "discard",
            QueueEditAction::Release => "releaseUnchanged",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueEditFinish {
    Finished,
    Conflict,
    Missing,
    Lost,
    Unavailable,
}

struct CoreState {
    tracker: Tracker,
    queue: Vec<QueuedMessage>,
    commands: Vec<SessionCommandEntry>,
    context_usage: Option<ContextUsage>,
    echoes: HashMap<String, Arc<Entry>>,
    pending: Vec<PendingSend>,
    grace_started: HashMap<String, i64>,
    queue_actions_pending: HashSet<String>,
    queue_error: Option<String>,
    last_submitted: Option<String>,
    transfer_progress: Option<f64>,
    hydrated: bool,
    transcript_revision: u64,
    composer_revision: u64,
}

pub(crate) struct SessionCore {
    pub(crate) chat_id: String,
    client: Weak<ClientInner>,
    room: Mutex<Option<Room>>,
    keeper_wake: Arc<tokio::sync::Notify>,
    sync: Arc<crate::live::doc_sync::DocSync>,
    /// Serializes "a local write happened" against "the host confirmed it".
    delivery: Mutex<()>,
    /// Local writes the host hasn't confirmed yet: the room stays open.
    unsynced: AtomicBool,
    write_seq: std::sync::atomic::AtomicU64,
    last_write_ms: std::sync::atomic::AtomicI64,
    /// A push-driven refresh was skipped because nobody was watching; the
    /// next read or view attach catches up.
    deferred: AtomicBool,
    attached_at_ms: std::sync::atomic::AtomicI64,
    refresh_wake: Arc<tokio::sync::Notify>,
    tasks: tokio_util::sync::CancellationToken,
    doc: RwLock<Arc<SessionDoc>>,
    write_gate: Mutex<()>,
    dirty: Arc<Mutex<Dirty>>,
    subscription: Mutex<loro::Subscription>,
    state: Mutex<CoreState>,
    transcript_tx: watch::Sender<Arc<SessionSnapshot>>,
    composer: RwLock<Arc<ComposerState>>,
    recompute_gate: Mutex<()>,
    view_attached: AtomicBool,
    touched_ms: std::sync::atomic::AtomicI64,
}

impl SessionCore {
    pub(crate) fn new(chat_id: &str, client: &Arc<ClientInner>, doc: SessionDoc) -> Arc<Self> {
        let doc = Arc::new(doc);
        let dirty = Arc::new(Mutex::new(Dirty::all()));
        let sink = dirty.clone();
        let subscription = doc.doc().subscribe_root(Arc::new(move |event| {
            lock(&sink).observe(&event);
        }));
        let (transcript_tx, _) = watch::channel(Arc::new(SessionSnapshot {
            chat_id: chat_id.to_owned(),
            ..Default::default()
        }));
        let composer = Arc::new(empty_composer(chat_id));
        let refresh_wake = Arc::new(tokio::sync::Notify::new());
        let keeper_wake = Arc::new(tokio::sync::Notify::new());
        let tasks = client.cancel.child_token();
        let core = Arc::new(Self {
            chat_id: chat_id.to_owned(),
            client: Arc::downgrade(client),
            room: Mutex::new(None),
            keeper_wake: keeper_wake.clone(),
            sync: crate::live::doc_sync::DocSync::new(keeper_wake.clone()),
            delivery: Mutex::new(()),
            unsynced: AtomicBool::new(false),
            write_seq: std::sync::atomic::AtomicU64::new(0),
            last_write_ms: std::sync::atomic::AtomicI64::new(0),
            deferred: AtomicBool::new(false),
            attached_at_ms: std::sync::atomic::AtomicI64::new(0),
            refresh_wake: refresh_wake.clone(),
            tasks: tasks.clone(),
            doc: RwLock::new(doc),
            write_gate: Mutex::new(()),
            dirty,
            subscription: Mutex::new(subscription),
            state: Mutex::new(CoreState {
                tracker: Tracker::new(),
                queue: Vec::new(),
                commands: Vec::new(),
                context_usage: None,
                echoes: HashMap::new(),
                pending: Vec::new(),
                grace_started: HashMap::new(),
                queue_actions_pending: HashSet::new(),
                queue_error: None,
                last_submitted: None,
                transfer_progress: None,
                hydrated: false,
                transcript_revision: 0,
                composer_revision: 0,
            }),
            transcript_tx,
            composer: RwLock::new(composer),
            recompute_gate: Mutex::new(()),
            view_attached: AtomicBool::new(false),
            touched_ms: std::sync::atomic::AtomicI64::new(now_ms()),
        });
        let weak = Arc::downgrade(&core);
        let refresh_tasks = tasks.clone();
        crate::runtime::shared().spawn(async move {
            loop {
                tokio::select! {
                    _ = refresh_tasks.cancelled() => return,
                    _ = refresh_wake.notified() => {}
                }
                let Some(core) = weak.upgrade() else { return };
                if !core.refresh() {
                    continue;
                }
                let frame = refresh_frame(core.view_attached());
                drop(core);
                tokio::select! {
                    _ = refresh_tasks.cancelled() => return,
                    _ = tokio::time::sleep(frame) => {}
                }
            }
        });
        let weak = Arc::downgrade(&core);
        crate::runtime::shared().spawn(keep_room(weak, keeper_wake, tasks));
        core
    }

    pub(crate) fn schedule_refresh(&self) {
        self.refresh_wake.notify_one();
    }

    /// Re-check whether this chat still needs its live link (a view came or
    /// went, a send landed, the host asked a question, the registry moved).
    pub(crate) fn wake_keeper(&self) {
        self.keeper_wake.notify_one();
    }

    /// Someone is looking at or waiting on this chat, so it syncs live and
    /// refreshes as changes arrive.
    fn interested(&self, client: &ClientInner) -> bool {
        if self.view_attached() {
            return true;
        }
        {
            let st = lock(&self.state);
            if !st.pending.is_empty() || !st.queue_actions_pending.is_empty() {
                return true;
            }
        }
        // A question from the host (often a delegated agent asking for
        // approval) is answered from outside the chat's view.
        client
            .workspace
            .snapshot()
            .session(&self.chat_id)
            .is_some_and(|row| row.host_indicator == ChatIndicator::AwaitingInput)
    }

    /// Whether the chat needs its doc stream: someone is interested, or a
    /// local write hasn't been confirmed by the host yet.
    pub(crate) fn wants_room(&self, client: &ClientInner) -> bool {
        self.note_delivery();
        self.unsynced.load(Ordering::Acquire) || self.interested(client)
    }

    pub(crate) fn has_room(&self) -> bool {
        lock(&self.room).is_some()
    }

    /// Local writes that the host hasn't confirmed.
    pub(crate) fn unsynced(&self) -> bool {
        self.note_delivery();
        self.unsynced.load(Ordering::Acquire)
    }

    fn note_local_write(&self) {
        let _gate = lock(&self.delivery);
        self.write_seq.fetch_add(1, Ordering::AcqRel);
        self.last_write_ms.store(now_ms(), Ordering::Release);
        self.unsynced.store(true, Ordering::Release);
        self.sync.set_waiting(true);
    }

    fn note_delivery(&self) {
        if !self.unsynced.load(Ordering::Acquire) {
            return;
        }
        let _gate = lock(&self.delivery);
        if self.unsynced.load(Ordering::Acquire) && self.sync.includes(&self.doc().doc().oplog_vv()) {
            self.unsynced.store(false, Ordering::Release);
            self.sync.set_waiting(false);
        }
    }

    /// Stop syncing: flush what's saved, cancel the doc stream. Refused when
    /// the chat is wanted again by the time the lock is held.
    pub(crate) fn close_room_if_unwanted(&self, client: &ClientInner) -> bool {
        let mut room = lock(&self.room);
        if room.is_none() || self.wants_room(client) {
            return false;
        }
        let Some(room) = room.take() else { return false };
        tracing::debug!(chat = %self.chat_id, "chat doc sync released");
        room.mesh.unregister_doc(&self.chat_id);
        room.cancel.cancel();
        true
    }

    pub(crate) fn close_room(&self) {
        if let Some(room) = lock(&self.room).take() {
            room.mesh.unregister_doc(&self.chat_id);
            room.cancel.cancel();
        }
    }

    fn resync_room(&self) {
        let mesh = lock(&self.room).as_ref().map(|room| room.mesh.clone());
        if let Some(mesh) = mesh {
            mesh.resync_doc(&self.chat_id);
        }
    }

    /// Open the chat's live link if it's wanted and not open yet, or wake its
    /// supervisor if the room is already open (e.g. re-entering within `ROOM_GRACE`).
    pub(crate) fn ensure_room(self: &Arc<Self>, client: &Arc<ClientInner>) {
        if client.live().is_none() || !self.wants_room(client) {
            return;
        }
        let mesh = lock(&self.room).as_ref().map(|r| r.mesh.clone());
        if let Some(mesh) = mesh {
            mesh.ensure_registered_doc(&self.chat_id);
            return;
        }
        self.open_room(client);
    }

    /// Force an immediate peer wake, link probe, patience reset, and fresh doc sync handshake.
    pub(crate) fn retry_sync(self: &Arc<Self>, client: &Arc<ClientInner>) {
        if self.view_attached() {
            self.attached_at_ms.store(now_ms(), Ordering::Release);
        }
        if !self.has_room() {
            self.ensure_room(client);
        } else {
            self.resync_room();
        }
        self.recompute_composer(client);
        client.wake_ticker();
    }

    fn open_room(self: &Arc<Self>, client: &Arc<ClientInner>) {
        let Some(live) = client.live() else { return };
        let mut room = lock(&self.room);
        if room.is_some() {
            return;
        }
        let Some(chat) = client.workspace.chat(&self.chat_id) else {
            return;
        };
        let mesh = live.peer_mesh();
        let core = Arc::downgrade(self);
        let on_applied: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            if let Some(core) = core.upgrade() {
                lock(&core.state).hydrated = true;
                core.schedule_refresh();
            }
        });
        let synced_core = Arc::downgrade(self);
        let synced_client = Arc::downgrade(client);
        let on_synced: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            if let Some(core) = synced_core.upgrade() {
                lock(&core.state).hydrated = true;
                core.schedule_refresh();
                if let Some(client) = synced_client.upgrade() {
                    core.recompute_composer(&client);
                }
            }
        });
        let weak_client = Arc::downgrade(client);
        let status_core = Arc::downgrade(self);
        let on_status: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            if let Some(client) = weak_client.upgrade() {
                client.recompute_connectivity();
                if let Some(core) = status_core.upgrade() {
                    core.recompute_composer(&client);
                }
            }
        });
        let rebased_core = Arc::downgrade(self);
        let on_rebased: Arc<dyn Fn(Arc<SessionDoc>) + Send + Sync> = Arc::new(move |next| {
            if let Some(core) = rebased_core.upgrade() {
                core.replace_doc(next);
            }
        });
        let doc = self.doc();
        let persister =
            crate::live::persister::Persister::new(&doc, live.store.clone(), &self.chat_id);
        let cancel = self.tasks.child_token();
        persister.start(cancel.clone());
        *room = Some(Room {
            mesh: mesh.clone(),
            persister: persister.clone(),
            cancel,
        });
        tracing::debug!(chat = %self.chat_id, "chat doc sync opened");
        mesh.register_doc(
            chat.device_id,
            self.chat_id.clone(),
            doc,
            persister,
            on_applied,
            on_synced,
            on_rebased,
            on_status,
            self.sync.clone(),
        );
    }

    pub(crate) fn replace_doc(&self, next: Arc<SessionDoc>) {
        let _gate = lock(&self.write_gate);
        let sink = self.dirty.clone();
        let sub = next.doc().subscribe_root(Arc::new(move |event| {
            lock(&sink).observe(&event);
        }));
        *write(&self.doc) = next;
        *lock(&self.subscription) = sub;
        *lock(&self.dirty) = Dirty::all();
        lock(&self.state).tracker = Tracker::new();
        self.schedule_refresh();
    }

    pub(crate) fn flush(&self) {
        let persister = lock(&self.room).as_ref().map(|room| room.persister.clone());
        if let Some(persister) = persister {
            persister.flush();
        }
    }

    /// Save what arrived now rather than at the end of the batching window.
    fn request_flush(&self) {
        let persister = lock(&self.room).as_ref().map(|room| room.persister.clone());
        if let Some(persister) = persister {
            persister.request_flush();
        }
    }

    pub(crate) fn doc(&self) -> Arc<SessionDoc> {
        read(&self.doc).clone()
    }

    fn client(&self) -> Result<Arc<ClientInner>> {
        self.client.upgrade().ok_or(ClientError::Closed)
    }

    pub(crate) fn set_hydrated(&self) {
        lock(&self.state).hydrated = true;
    }

    pub(crate) fn write<R>(
        self: &Arc<Self>,
        f: impl FnOnce(&SessionDoc) -> std::result::Result<R, zeronium_doc::DocError>,
    ) -> Result<R> {
        let client = self.client()?;
        let result = {
            let _gate = lock(&self.write_gate);
            if let Some(live) = client.live() {
                // A chat created on this device must be in the saved
                // registry before a command in its doc is (or a crash leaves
                // a doc no row points at). Existing chats skip the save.
                live.ensure_chat_saved(&client, &self.chat_id)?;
            }
            let doc = self.doc();
            let result = f(&doc)?;
            if client.live().is_some() {
                self.note_local_write();
                // The write must reach the host: open the room if it's
                // closed (the doc stream pushes it), save it at once.
                if !self.has_room() {
                    self.open_room(&client);
                }
                if let Some(room) = lock(&self.room).as_ref() {
                    room.persister.dirty(true);
                }
                self.wake_keeper();
            }
            result
        };
        if client.is_demo() {
            // Demo "host" writes stand in for remote changes.
            self.refresh();
        } else {
            self.refresh_now();
            client.wake_ticker();
        }
        Ok(result)
    }

    pub(crate) fn snapshot(&self) -> Arc<SessionSnapshot> {
        self.transcript_tx.borrow().clone()
    }

    pub(crate) fn subscribe(&self) -> watch::Receiver<Arc<SessionSnapshot>> {
        self.transcript_tx.subscribe()
    }

    pub(crate) fn composer(&self) -> Arc<ComposerState> {
        read(&self.composer).clone()
    }

    pub(crate) fn send_state(&self) -> Option<SendState> {
        oldest_state(&lock(&self.state).pending)
    }

    pub(crate) fn has_pending_sends(&self) -> bool {
        !lock(&self.state).pending.is_empty()
    }

    /// Push-driven refresh (a delta arrived, the workspace moved): skipped
    /// while nobody watches this chat, caught up on the next read or attach.
    /// Returns whether it ran.
    pub(crate) fn refresh(&self) -> bool {
        let Ok(client) = self.client() else {
            return false;
        };
        if !self.interested(&client) {
            self.deferred.store(true, Ordering::Release);
            return false;
        }
        self.refresh_with(&client);
        true
    }

    /// Bring a skipped refresh up to date before someone reads.
    pub(crate) fn catch_up(&self) {
        if self.deferred.load(Ordering::Acquire) {
            self.refresh_now();
        }
    }

    /// Refresh regardless of who's watching.
    pub(crate) fn refresh_now(&self) {
        if let Ok(client) = self.client() {
            self.refresh_with(&client);
        }
    }

    fn refresh_with(&self, client: &Arc<ClientInner>) {
        self.deferred.store(false, Ordering::Release);
        let client = client.clone();
        let dirty = std::mem::take(&mut *lock(&self.dirty));
        let now = now_ms();
        let degraded = client.chat_delivery_degraded(&self.chat_id);
        let workspace = client.workspace.snapshot();
        let (indicator_working, working_since_ms) = workspace
            .session(&self.chat_id)
            .map_or((false, None), |row| {
                (
                    row.host_indicator == ChatIndicator::Working,
                    row.working_since_ms,
                )
            });
        drop(workspace);
        let mut transcript_event = None;
        let mut turn_ended = false;
        let send_before;
        let send_after;
        {
            let mut st = lock(&self.state);
            send_before = oldest_state(&st.pending);
            let doc = self.doc();
            let change = st.tracker.refresh(doc.doc(), &dirty);
            if dirty.queue {
                st.queue = doc.read_queue().unwrap_or_default();
            }
            if dirty.commands {
                st.commands = doc.read_commands().unwrap_or_default();
            }
            if dirty.meta {
                st.context_usage = doc.context_usage();
            }
            let echoes_changed = derive_pending(&mut st, &client.config.device_id, degraded, now);
            send_after = oldest_state(&st.pending);
            let previous = self.snapshot();
            let streaming = st
                .tracker
                .entries()
                .last()
                .is_some_and(|e| e.is_streaming());
            let live = LiveFlags {
                working: (indicator_working || streaming) && !degraded,
                working_since_ms,
            };
            let live_changed = previous.working != live.working
                || previous.working_since_ms != live.working_since_ms
                || previous.hydrated != st.hydrated;
            if change.is_some()
                || echoes_changed
                || dirty.meta
                || live_changed
                || st.transcript_revision == 0
            {
                st.transcript_revision += 1;
                let snapshot = build_snapshot(&self.chat_id, &st, change, live, &previous);
                turn_ended = previous.streaming && !snapshot.streaming;
                transcript_event = Some(snapshot.revision);
                self.transcript_tx.send_replace(Arc::new(snapshot));
            }
        }
        if turn_ended {
            self.request_flush();
        }
        if let Some(revision) = transcript_event {
            client.events.session(&self.chat_id, revision);
        }
        self.recompute_composer(&client);
        if send_before != send_after {
            client.recompute_workspace();
            if send_after.is_none() {
                self.wake_keeper();
            }
        }
    }

    pub(crate) fn recompute_composer(&self, client: &Arc<ClientInner>) {
        let _gate = lock(&self.recompute_gate);
        let workspace = client.workspace.snapshot();
        let row = workspace.session(&self.chat_id).cloned();
        let snapshot = self.snapshot();
        let degraded = client.chat_delivery_degraded(&self.chat_id);
        let room = client.room_state(&self.chat_id);
        let mut st = lock(&self.state);
        let host_id = row
            .as_ref()
            .map(|r| r.device_id.clone())
            .unwrap_or_default();
        let device = workspace.device(&host_id);
        let capabilities =
            client.host_capabilities(&host_id, row.as_ref().and_then(|r| r.harness.as_deref()));
        let indicator = row.as_ref().map_or(ChatIndicator::Idle, |r| r.indicator);
        let host_indicator = row
            .as_ref()
            .map_or(ChatIndicator::Idle, |r| r.host_indicator);
        let busy = matches!(
            host_indicator,
            ChatIndicator::Working | ChatIndicator::AwaitingInput
        );
        let turn_running = host_indicator == ChatIndicator::Working || snapshot.streaming;
        let transcript_load =
            self.transcript_load(client, &snapshot, row.as_deref(), device, st.hydrated);
        let mut next = ComposerState {
            chat_id: self.chat_id.clone(),
            revision: 0,
            title: row
                .as_ref()
                .map_or_else(|| "New session".into(), |r| r.title.clone()),
            host: HostInfo {
                device_id: host_id.clone(),
                name: device.map(|d| d.name.clone()),
                online: device.is_some_and(|d| d.online),
                capabilities,
            },
            live: LiveStatus {
                indicator,
                turn_running,
                working_since_ms: row.as_ref().and_then(|r| r.working_since_ms),
                streaming: snapshot.streaming,
                can_interrupt: (busy || host_indicator == ChatIndicator::Waiting || snapshot.streaming) && !degraded,
            },
            queue: st
                .queue
                .iter()
                .map(|item| queue_item(item, &client.config.device_id, &st.queue_actions_pending))
                .collect(),
            pending_sends: st.pending.clone(),
            send_state: oldest_state(&st.pending),
            delivery_degraded: degraded,
            room,
            transfer_progress: st.transfer_progress,
            open_input: open_input(st.tracker.entries()),
            queue_error: st.queue_error.clone(),
            last_submitted_message_id: st.last_submitted.clone(),
            context_usage: st.context_usage,
            transcript_load,
        };
        let current = self.composer();
        next.revision = current.revision;
        if *current == next {
            return;
        }
        st.composer_revision += 1;
        next.revision = st.composer_revision;
        drop(st);
        let revision = next.revision;
        *write(&self.composer) = Arc::new(next);
        client.events.composer(&self.chat_id, revision);
    }

    fn transcript_load(
        &self,
        client: &Arc<ClientInner>,
        snapshot: &SessionSnapshot,
        row: Option<&crate::workspace::SessionRow>,
        device: Option<&crate::workspace::DeviceView>,
        hydrated: bool,
    ) -> TranscriptLoad {
        if client.is_demo() || !snapshot.entries.is_empty() {
            return TranscriptLoad::Ready;
        }
        let attached_at = self.attached_at_ms.load(Ordering::Acquire);
        snapshot::transcript_load(snapshot::LoadInputs {
            has_content: false,
            has_messages: client
                .workspace
                .chat(&self.chat_id)
                .is_some_and(|chat| {
                    chat.last_message_at.is_some() || chat.last_message_preview.is_some()
                }),
            awaiting_initial_sync: !hydrated,
            network: client.network_online()
                && client.connectivity().state != ConnectivityState::Offline,
            generation: row.map_or(1, |r| r.room_gen),
            host_online: device.is_some_and(|d| d.online),
            waited_too_long: self.view_attached()
                && attached_at > 0
                && now_ms() - attached_at >= LOAD_PATIENCE_MS,
        })
    }

    fn update_state(&self, f: impl FnOnce(&mut CoreState)) {
        f(&mut lock(&self.state));
        if let Ok(client) = self.client() {
            self.recompute_composer(&client);
        }
    }

    #[allow(dead_code)]
    pub(crate) fn set_transfer_progress(&self, progress: Option<f64>) {
        self.update_state(|st| st.transfer_progress = progress);
    }

    fn last_entry_id(&self) -> Option<String> {
        self.snapshot()
            .entries
            .get(..self.snapshot().transcript_len)
            .and_then(|e| e.last())
            .map(|e| e.id.clone())
    }

    fn queue_command(
        self: &Arc<Self>,
        device_id: &str,
        payload: SessionCommandPayload,
    ) -> Result<String> {
        self.queue_command_as(crate::new_id(), device_id, payload)
    }

    fn queue_command_as(
        self: &Arc<Self>,
        id: String,
        device_id: &str,
        payload: SessionCommandPayload,
    ) -> Result<String> {
        let now = now_ms();
        let entry = SessionCommandEntry {
            id,
            payload,
            issued_by: device_id.to_owned(),
            issued_at: now,
            based_on: self.last_entry_id().map(|turn_id| CommandBasedOn {
                turn_id: Some(turn_id),
                frontier: None,
            }),
            expires_at: Some(now + zeronium_doc::COMMAND_DEFAULT_TTL_MS),
            status: SessionCommandStatus::Pending,
            resolution: None,
        };
        let id = entry.id.clone();
        self.write(|doc| doc.queue_command(&entry))?;
        Ok(id)
    }

    pub(crate) fn view_attached(&self) -> bool {
        self.view_attached.load(Ordering::Acquire)
    }

    pub(crate) fn composer_needs_time_tick(&self, client: &Arc<ClientInner>, now: i64) -> bool {
        if client.is_demo() || !self.view_attached() {
            return false;
        }
        let attached_at = self.attached_at_ms.load(Ordering::Acquire);
        if attached_at <= 0 || now - attached_at < LOAD_PATIENCE_MS {
            return false;
        }
        self.composer().transcript_load == TranscriptLoad::Syncing
    }

    pub(crate) fn touch(&self) {
        self.touched_ms.store(now_ms(), Ordering::Release);
    }

    pub(crate) fn touched_ms(&self) -> i64 {
        self.touched_ms.load(Ordering::Acquire)
    }
}

/// Opens a chat's room when it's wanted and closes it once it hasn't been
/// for `ROOM_GRACE` — never while a local write is unconfirmed (it asks the
/// host with a fresh handshake instead, and waits for the answer).
async fn keep_room(
    weak: Weak<SessionCore>,
    wake: Arc<tokio::sync::Notify>,
    cancel: tokio_util::sync::CancellationToken,
) {
    let mut idle_since: Option<tokio::time::Instant> = None;
    let mut resynced_seq = 0u64;
    let mut last_resync: Option<tokio::time::Instant> = None;
    let mut next: Option<tokio::time::Instant> = None;
    loop {
        let deadline = next;
        tokio::select! {
            _ = cancel.cancelled() => return,
            _ = wake.notified() => {}
            _ = async {
                match deadline {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending().await,
                }
            } => {}
        }
        let Some(core) = weak.upgrade() else { return };
        let Ok(client) = core.client() else { return };
        next = None;
        if core.interested(&client) {
            idle_since = None;
            core.ensure_room(&client);
            continue;
        }
        let unsynced = core.unsynced();
        if unsynced {
            core.ensure_room(&client);
        }
        if !core.has_room() {
            idle_since = None;
            continue;
        }
        let now = tokio::time::Instant::now();
        let release_at = *idle_since.get_or_insert(now) + ROOM_GRACE;
        if unsynced {
            let wrote_ago = Duration::from_millis(
                (now_ms() - core.last_write_ms.load(Ordering::Acquire)).max(0) as u64,
            );
            let resync_at = (now + RESYNC_DELAY.saturating_sub(wrote_ago)).max(release_at);
            let seq = core.write_seq.load(Ordering::Acquire);
            let retry_at = last_resync.map(|at| at + RESYNC_RETRY);
            let due = now >= resync_at
                && (seq != resynced_seq || retry_at.is_none_or(|at| now >= at));
            if due {
                resynced_seq = seq;
                last_resync = Some(now);
                core.resync_room();
                next = Some(now + RESYNC_RETRY);
            } else {
                let mut at = resync_at;
                if seq == resynced_seq
                    && let Some(retry) = retry_at
                {
                    at = at.max(retry);
                }
                next = Some(at);
            }
            continue;
        }
        if now >= release_at {
            if core.close_room_if_unwanted(&client) {
                idle_since = None;
            }
            continue;
        }
        next = Some(release_at);
    }
}

fn empty_composer(chat_id: &str) -> ComposerState {
    ComposerState {
        chat_id: chat_id.to_owned(),
        revision: 0,
        title: "New session".into(),
        host: HostInfo {
            device_id: String::new(),
            name: None,
            online: false,
            capabilities: HostCapabilities::default(),
        },
        live: LiveStatus {
            indicator: ChatIndicator::Idle,
            turn_running: false,
            working_since_ms: None,
            streaming: false,
            can_interrupt: false,
        },
        queue: Vec::new(),
        pending_sends: Vec::new(),
        send_state: None,
        delivery_degraded: false,
        room: RoomState::default(),
        transfer_progress: None,
        open_input: None,
        queue_error: None,
        last_submitted_message_id: None,
        context_usage: None,
        transcript_load: TranscriptLoad::Ready,
    }
}

fn oldest_state(pending: &[PendingSend]) -> Option<SendState> {
    pending.iter().min_by_key(|p| p.sent_at_ms).map(|oldest| {
        if pending.iter().any(|p| p.state == SendState::Failed) {
            SendState::Failed
        } else {
            oldest.state
        }
    })
}

fn queue_item(item: &QueuedMessage, device_id: &str, pending: &HashSet<String>) -> QueueItem {
    QueueItem {
        id: item.id.clone(),
        text: item.text.clone(),
        visible_text: attachments::queue_visible_text(&item.text, &item.attachments),
        attachments: item.attachments.clone(),
        hold_for_turn_end: item.hold_for_turn_end,
        issued_by: item.issued_by.clone(),
        from_this_device: item.issued_by == device_id,
        issued_at_ms: item.issued_at,
        edited_at_ms: item.edited_at,
        gate: item.delivery_gate.as_ref().map(|gate| match gate {
            QueueDeliveryGate::Editing {
                owner_device_id,
                expires_at_ms,
                ..
            } => QueueGate::Editing {
                owner_device_id: owner_device_id.clone(),
                expires_at_ms: *expires_at_ms,
                mine: owner_device_id == device_id,
            },
            QueueDeliveryGate::ReviewRequired {
                owner_device_id, ..
            } => QueueGate::ReviewRequired {
                owner_device_id: owner_device_id.clone(),
            },
        }),
        action_pending: pending.contains(&item.id),
    }
}

fn open_input(entries: &[Arc<Entry>]) -> Option<InputRequest> {
    for entry in entries.iter().rev() {
        for part in entry.message.parts.iter().rev() {
            if let MessagePart::Input {
                request_id,
                questions,
                resolved: false,
                ..
            } = part
                && !questions.is_empty()
            {
                return Some(InputRequest {
                    entry_id: entry.id.clone(),
                    request_id: request_id.clone(),
                    questions: questions.clone(),
                });
            }
        }
    }
    None
}

fn derive_pending(st: &mut CoreState, device_id: &str, degraded: bool, now: i64) -> bool {
    struct Attempt {
        text: String,
        kind: PendingKind,
        first_issued: i64,
        live: bool,
        dead: bool,
    }
    let mut order: Vec<String> = Vec::new();
    let mut attempts: HashMap<String, Attempt> = HashMap::new();
    for command in &st.commands {
        if command.issued_by != device_id {
            continue;
        }
        let (message_id, text, kind) = match &command.payload {
            SessionCommandPayload::Run {
                request,
                message_id,
            } => (message_id, &request.prompt, PendingKind::Run),
            SessionCommandPayload::Steer {
                prompt,
                message_id: Some(message_id),
            } => (message_id, prompt, PendingKind::Steer),
            _ => continue,
        };
        if st.tracker.contains_id(message_id) {
            continue;
        }
        let expired = now >= command.effective_expiry();
        let (live, dead) = match command.status {
            SessionCommandStatus::Pending => (!expired, expired),
            SessionCommandStatus::Applied => (true, false),
            SessionCommandStatus::Rejected
            | SessionCommandStatus::Expired
            | SessionCommandStatus::Superseded => (false, true),
            SessionCommandStatus::Cancelled => continue,
        };
        let attempt = attempts.entry(message_id.clone()).or_insert_with(|| {
            order.push(message_id.clone());
            Attempt {
                text: text.clone(),
                kind,
                first_issued: command.issued_at,
                live: false,
                dead: false,
            }
        });
        attempt.live |= live;
        attempt.dead |= dead;
    }
    let mut next = Vec::with_capacity(order.len());
    for message_id in order {
        let attempt = &attempts[&message_id];
        if degraded && attempt.live {
            st.grace_started.insert(message_id.clone(), now);
        }
        let started = st
            .grace_started
            .get(&message_id)
            .copied()
            .unwrap_or(attempt.first_issued);
        let parsed = attachments::parse_user_message(&attempt.text);
        let dead = attempt.dead && !attempt.live;
        let state = send_state(started, degraded, dead, now);
        next.push(PendingSend {
            state,
            message_id,
            text: attempt.text.clone(),
            visible_text: parsed.text,
            images: parsed.images.into_iter().map(|i| i.path).collect(),
            kind: attempt.kind,
            sent_at_ms: attempt.first_issued,
        });
    }
    let live_ids: HashSet<&str> = next.iter().map(|p| p.message_id.as_str()).collect();
    st.grace_started
        .retain(|id, _| live_ids.contains(id.as_str()));
    let changed = next != st.pending;
    if changed {
        let mut echoes = HashMap::with_capacity(next.len());
        for pending in &next {
            let reuse = st.echoes.get(&pending.message_id).filter(|e| {
                e.echo.as_ref().map(|x| x.state) == Some(pending.state)
                    && matches!(e.message.parts.first(), Some(MessagePart::Text { text, .. }) if *text == pending.text)
            });
            let entry = match reuse {
                Some(entry) => entry.clone(),
                None => {
                    let rev = st.tracker.next_rev();
                    Arc::new(Entry {
                        id: pending.message_id.clone(),
                        rev,
                        message: Arc::new(SessionMessageEntry {
                            id: pending.message_id.clone(),
                            role: MessageRole::User,
                            parts: vec![MessagePart::Text {
                                id: "t0".into(),
                                text: pending.text.clone(),
                            }],
                            created_at: pending.sent_at_ms,
                            device_id: device_id.to_owned(),
                            status: Some(MessageStatus::Complete),
                            continuation_of: None,
                            duration_ms: None,
                            citations: Vec::new(),
                        }),
                        echo: Some(LocalEcho {
                            state: pending.state,
                            sent_at_ms: pending.sent_at_ms,
                        }),
                        append: None,
                    })
                }
            };
            echoes.insert(pending.message_id.clone(), entry);
        }
        st.echoes = echoes;
        st.pending = next;
    }
    changed
}

#[derive(Clone, Copy)]
struct LiveFlags {
    working: bool,
    working_since_ms: Option<i64>,
}

fn build_snapshot(
    chat_id: &str,
    st: &CoreState,
    change: Option<transcript::TranscriptChange>,
    live: LiveFlags,
    previous: &SessionSnapshot,
) -> SessionSnapshot {
    let transcript = st.tracker.entries();
    let mut entries: Vec<Arc<Entry>> = Vec::with_capacity(transcript.len() + st.pending.len());
    entries.extend(transcript.iter().cloned());
    let transcript_len = entries.len();
    for pending in &st.pending {
        if let Some(echo) = st.echoes.get(&pending.message_id) {
            entries.push(echo.clone());
        }
    }
    let index: HashMap<String, usize> = entries
        .iter()
        .enumerate()
        .map(|(i, e)| (e.id.clone(), i))
        .collect();
    let streaming = transcript.last().is_some_and(|e| e.is_streaming());
    let mut snapshot = SessionSnapshot {
        chat_id: chat_id.to_owned(),
        revision: st.transcript_revision,
        entries,
        transcript_len,
        streaming,
        working: live.working,
        working_since_ms: live.working_since_ms,
        pending: st.pending.clone(),
        context_usage: st.context_usage,
        hydrated: st.hydrated,
        delta: SnapshotDelta::default(),
        index: Arc::new(index),
    };
    snapshot.delta = match change {
        Some(change) if change.reset => SnapshotDelta {
            reset: true,
            changed: snapshot.entries.iter().map(|e| e.id.clone()).collect(),
            removed: Vec::new(),
        },
        _ => snapshot.changes_since(previous),
    };
    snapshot
}

#[derive(Debug)]
pub struct SnapshotWatch {
    cancel: tokio_util::sync::CancellationToken,
}

impl Drop for SnapshotWatch {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

#[derive(Clone)]
pub struct SessionHandle {
    pub(crate) core: Arc<SessionCore>,
}

impl std::fmt::Debug for SessionHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionHandle")
            .field("chat_id", &self.core.chat_id)
            .finish()
    }
}

impl SessionHandle {
    pub fn chat_id(&self) -> &str {
        &self.core.chat_id
    }

    pub fn subagents(&self) -> Vec<crate::SubagentInfo> {
        let entries = self.snapshot().transcript_messages();
        match self.core.client() {
            Ok(client) => crate::subagents::all_subagents(&entries, &self.core.chat_id, &client.workspace.snapshot()),
            Err(_) => crate::subagents::subagents(&entries),
        }
    }

    pub fn snapshot(&self) -> Arc<SessionSnapshot> {
        self.core.catch_up();
        self.core.snapshot()
    }

    pub fn subscribe(&self) -> watch::Receiver<Arc<SessionSnapshot>> {
        self.core.catch_up();
        self.core.subscribe()
    }

    pub fn watch(&self, f: impl Fn(Arc<SessionSnapshot>) + Send + Sync + 'static) -> SnapshotWatch {
        let mut rx = self.subscribe();
        let cancel = tokio_util::sync::CancellationToken::new();
        let token = cancel.clone();
        crate::runtime::shared().spawn(async move {
            let first = rx.borrow_and_update().clone();
            f(first);
            loop {
                tokio::select! {
                    _ = token.cancelled() => return,
                    changed = rx.changed() => if changed.is_err() { return },
                }
                let next = rx.borrow_and_update().clone();
                f(next);
            }
        });
        SnapshotWatch { cancel }
    }

    pub fn composer(&self) -> Arc<ComposerState> {
        self.core.catch_up();
        self.core.composer()
    }

    /// A view shows this chat (or stopped showing it). Only chats someone is
    /// looking at (or waiting on) sync live and refresh per change; others
    /// rest on their last saved copy and catch up when opened again.
    pub fn set_view_attached(&self, attached: bool) {
        let was = self.core.view_attached.swap(attached, Ordering::AcqRel);
        self.core.touch();
        if attached && !was {
            self.core.attached_at_ms.store(now_ms(), Ordering::Release);
            if let Ok(client) = self.core.client() {
                self.core.ensure_room(&client);
                client.wake_ticker();
            }
            self.core.catch_up();
        }
        if attached != was
            && let Ok(client) = self.core.client()
        {
            self.core.recompute_composer(&client);
        }
        if attached != was {
            self.core.wake_keeper();
        }
        if attached && !was {
            self.mark_seen();
        }
    }

    pub fn mark_seen(&self) {
        if let Ok(client) = self.core.client() {
            client.mark_seen(&self.core.chat_id);
        }
    }

    pub fn send(&self, request: SendRequest) -> Result<SendOutcome> {
        let client = self.core.client()?;
        let chat = client
            .workspace
            .chat(&self.core.chat_id)
            .ok_or_else(|| ClientError::NotFound(self.core.chat_id.clone()))?;
        if request.text.trim().is_empty() && request.attachments.is_empty() {
            return Err(ClientError::InvalidArgument("empty message".into()));
        }
        let composer = self.composer();
        let starting = composer
            .pending_sends
            .iter()
            .any(|p| p.kind == PendingKind::Run && p.state == SendState::Sending);
        let busy = composer.live.turn_running || starting;
        let caps = &composer.host.capabilities;
        if !request.attachments.is_empty()
            && !composer.host.capabilities.queued_attachments
            && !client.is_demo()
        {
            return Err(ClientError::Unsupported(
                "the host is too old for image attachments — update Zeronium on it".into(),
            ));
        }
        let refs = client.stage_attachments(
            &self.core.chat_id,
            &chat.device_id,
            &request.attachments,
        )?;
        let prompt_text = request.text.trim_end().to_owned();
        let device_id = client.config.device_id.clone();

        let steer = busy
            && request.busy == BusyPolicy::Steer
            && caps.mid_turn_steering == Some(true)
            && refs.is_empty();
        let outcome = if !steer
            && busy
            && caps.message_queue
            && (refs.is_empty() || caps.queue_attachments)
        {
            let text = if refs.is_empty() || caps.clean_attachment_text {
                if prompt_text.is_empty() {
                    attachments::ATTACHMENT_ONLY_TEXT.to_owned()
                } else {
                    prompt_text.clone()
                }
            } else {
                attachments::with_attachments(&prompt_text, &refs)
            };
            let id = self.enqueue_inner(
                &device_id,
                &text,
                refs.clone(),
                request.busy == BusyPolicy::Queue,
            )?;
            SendOutcome::Queued { queue_id: id }
        } else {
            let content = attachments::with_attachments(&prompt_text, &refs);
            let message_id = crate::new_id();
            if busy {
                self.core.queue_command(
                    &device_id,
                    SessionCommandPayload::Steer {
                        prompt: content,
                        message_id: Some(message_id.clone()),
                    },
                )?;
                SendOutcome::Steered { message_id }
            } else {
                let config = chat.config.as_ref();
                let request = RunRequest {
                    prompt: content,
                    harness: config.map(|c| c.harness),
                    model: config.and_then(|c| c.model.clone()),
                    reasoning: config.and_then(|c| c.reasoning),
                    model_options: config.map(|c| c.model_options.clone()).unwrap_or_default(),
                    cwd: chat.cwd.clone().unwrap_or_else(|| "~".into()),
                    sandbox: config.map_or(SandboxLevel::WorkspaceWrite, |c| c.sandbox),
                    auto_approve: false,
                    access: config.map(|c| c.access).unwrap_or_default(),
                    plan: config.is_some_and(|c| c.plan),
                    code_mode: false,
                    zeronium_mcp_only: false,
                    resume: None,
                    attachments: refs.clone(),
                    worktree: request.worktree.clone(),
                    mcp: None,
                    env: Default::default(),
                    extra_mcp: Vec::new(),
                    system_instructions: None,
                    disable_native_subagents: false,
                };
                self.core.queue_command(
                    &device_id,
                    SessionCommandPayload::Run {
                        request,
                        message_id: message_id.clone(),
                    },
                )?;
                SendOutcome::Started { message_id }
            }
        };
        if let SendOutcome::Started { message_id } | SendOutcome::Steered { message_id } = &outcome
        {
            let id = message_id.clone();
            self.core.update_state(|st| st.last_submitted = Some(id));
        }
        client.after_command(&self.core, !refs.is_empty());
        Ok(outcome)
    }

    pub fn interrupt(&self) -> Result<()> {
        let client = self.core.client()?;
        self.core.queue_command(
            &client.config.device_id,
            SessionCommandPayload::Interrupt {},
        )?;
        client.after_command(&self.core, false);
        Ok(())
    }

    pub fn respond_input(&self, request_id: &str, answers: Vec<UserInputAnswer>) -> Result<()> {
        let client = self.core.client()?;
        self.core.queue_command(
            &client.config.device_id,
            SessionCommandPayload::RespondInput {
                request_id: request_id.to_owned(),
                answers,
            },
        )?;
        client.after_command(&self.core, false);
        Ok(())
    }

    fn enqueue_inner(
        &self,
        device_id: &str,
        text: &str,
        attachments: Vec<String>,
        hold_for_turn_end: bool,
    ) -> Result<String> {
        let mut item = QueuedMessage::new(crate::new_id(), text, device_id);
        item.attachments = attachments;
        item.hold_for_turn_end = hold_for_turn_end;
        item.issued_at = now_ms();
        let id = item.id.clone();
        self.core.write(|doc| doc.push_queued(&item))?;
        Ok(id)
    }

    pub fn enqueue(
        &self,
        text: &str,
        attachments: Vec<String>,
        hold_for_turn_end: bool,
    ) -> Result<String> {
        let client = self.core.client()?;
        if text.trim().is_empty() {
            return Err(ClientError::InvalidArgument("empty message".into()));
        }
        let id = self.enqueue_inner(
            &client.config.device_id,
            text,
            attachments,
            hold_for_turn_end,
        )?;
        client.after_command(&self.core, false);
        Ok(id)
    }

    pub fn move_queued(&self, id: &str, to: usize) -> Result<bool> {
        {
            let st = lock(&self.core.state);
            let row = st.queue.iter().find(|q| q.id == id);
            if row.is_none_or(|r| r.delivery_gate.is_some())
                || st.queue_actions_pending.contains(id)
            {
                return Ok(false);
            }
        }
        let moved = self.core.write(|doc| doc.move_queued(id, to))?;
        if moved && let Ok(client) = self.core.client() {
            client.after_command(&self.core, false);
        }
        Ok(moved)
    }

    pub fn move_queued_by(&self, id: &str, delta: i32) -> Result<bool> {
        let (from, count) = {
            let st = lock(&self.core.state);
            (st.queue.iter().position(|q| q.id == id), st.queue.len())
        };
        let Some(from) = from else { return Ok(false) };
        let to = from as i64 + delta as i64;
        if to < 0 || to >= count as i64 {
            return Ok(false);
        }
        self.move_queued(id, to as usize)
    }

    async fn queue_rpc(
        &self,
        method: &'static str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value> {
        let client = self.core.client()?;
        let host = self.composer().host.device_id.clone();
        if host.is_empty() {
            return Err(ClientError::HostUnavailable("no host".into()));
        }
        client.host_rpc(&host, method, params).await
    }

    pub async fn begin_queued_edit(&self, id: &str, instance_id: &str) -> QueueEditStart {
        let composer = self.composer();
        if !composer.host.capabilities.queue_edit_lease
            || !composer
                .queue
                .iter()
                .any(|q| q.id == id && !q.action_pending)
        {
            return QueueEditStart::Unavailable;
        }
        let Ok(client) = self.core.client() else {
            return QueueEditStart::Unavailable;
        };
        let reply = self
            .queue_rpc(
                zeronium_rpc::methods::BEGIN_QUEUED_MESSAGE_EDIT,
                serde_json::json!({
                    "chatId": self.core.chat_id,
                    "id": id,
                    "editorDeviceId": client.config.device_id,
                    "editorInstanceId": instance_id,
                }),
            )
            .await;
        match reply {
            Ok(value) => match value.get("outcome").and_then(|o| o.as_str()) {
                Some("acquired") => {
                    let field = |k: &str| value.get(k).and_then(|v| v.as_str()).map(str::to_owned);
                    match (
                        field("leaseId"),
                        field("baseTextHash"),
                        value.get("expiresAtMs").and_then(|v| v.as_i64()),
                    ) {
                        (Some(lease_id), Some(base_text_hash), Some(expires_at_ms)) => {
                            QueueEditStart::Acquired(QueueEditLease {
                                row_id: id.to_owned(),
                                lease_id,
                                text: field("text").unwrap_or_default(),
                                base_text_hash,
                                expires_at_ms,
                            })
                        }
                        _ => QueueEditStart::Unavailable,
                    }
                }
                Some("locked") => QueueEditStart::Locked,
                _ => QueueEditStart::Missing,
            },
            Err(_) => QueueEditStart::Unavailable,
        }
    }

    pub async fn renew_queued_edit(&self, lease: &QueueEditLease) -> bool {
        self.queue_rpc(
            zeronium_rpc::methods::RENEW_QUEUED_MESSAGE_EDIT,
            serde_json::json!({
                "chatId": self.core.chat_id,
                "id": lease.row_id,
                "leaseId": lease.lease_id,
            }),
        )
        .await
        .is_ok_and(|v| v.get("outcome").and_then(|o| o.as_str()) == Some("renewed"))
    }

    pub async fn finish_queued_edit(
        &self,
        lease: &QueueEditLease,
        action: QueueEditAction,
        text: Option<String>,
    ) -> QueueEditFinish {
        let mut params = serde_json::json!({
            "chatId": self.core.chat_id,
            "id": lease.row_id,
            "leaseId": lease.lease_id,
            "action": action.wire(),
            "expectedTextHash": lease.base_text_hash,
        });
        if let Some(text) = text {
            params["text"] = serde_json::Value::String(text);
        }
        match self
            .queue_rpc(zeronium_rpc::methods::FINISH_QUEUED_MESSAGE_EDIT, params)
            .await
        {
            Ok(value) => match value.get("outcome").and_then(|o| o.as_str()) {
                Some("committed" | "cancelled" | "discarded" | "released") => {
                    QueueEditFinish::Finished
                }
                Some("conflict") => QueueEditFinish::Conflict,
                Some("missing") => QueueEditFinish::Missing,
                _ => QueueEditFinish::Lost,
            },
            Err(_) => QueueEditFinish::Unavailable,
        }
    }

    async fn queue_action(&self, id: &str, action: QueueAction) -> Result<bool> {
        let send_now = action != QueueAction::Remove;
        {
            let mut st = lock(&self.core.state);
            let Some(row) = st.queue.iter().find(|q| q.id == id) else {
                return Ok(false);
            };
            if st.queue_actions_pending.contains(id) || (send_now && row.delivery_gate.is_some()) {
                return Ok(false);
            }
            st.queue_actions_pending.insert(id.to_owned());
            st.queue_error = None;
        }
        if let Ok(client) = self.core.client() {
            self.core.recompute_composer(&client);
        }
        let method = match action {
            QueueAction::SendNow => zeronium_rpc::methods::SEND_QUEUED_MESSAGE_NOW,
            QueueAction::Steer => zeronium_rpc::methods::STEER_QUEUED_MESSAGE_NOW,
            QueueAction::Remove => zeronium_rpc::methods::REMOVE_QUEUED_MESSAGE,
        };
        let result = self
            .queue_rpc(
                method,
                serde_json::json!({ "chatId": self.core.chat_id, "id": id }),
            )
            .await;
        let label = if send_now { "send now" } else { "remove" };
        let key = if send_now { "sent" } else { "removed" };
        let outcome = match result {
            Ok(value) if value.get(key).and_then(|v| v.as_bool()) == Some(true) => {
                if !send_now {
                    let _ = self.core.write(|doc| doc.remove_queued(id));
                }
                Ok(true)
            }
            Ok(_) => Err(
                "The host did not confirm the action. The message may have already left the queue."
                    .to_owned(),
            ),
            Err(err) => Err(format!(
                "Couldn't complete {label}. Check the connection to the chat host and the queue before retrying. ({err})"
            )),
        };
        let id = id.to_owned();
        match outcome {
            Ok(done) => {
                self.core.update_state(|st| {
                    st.queue_actions_pending.remove(&id);
                });
                Ok(done)
            }
            Err(message) => {
                self.core.update_state(|st| {
                    st.queue_actions_pending.remove(&id);
                    st.queue_error = Some(message.clone());
                });
                Err(ClientError::HostUnavailable(message))
            }
        }
    }

    pub async fn send_queued_now(&self, id: &str) -> Result<bool> {
        self.queue_action(id, QueueAction::SendNow).await
    }

    pub async fn steer_queued_now(&self, id: &str) -> Result<bool> {
        self.queue_action(id, QueueAction::Steer).await
    }

    pub async fn deliver_queued_now(&self, id: &str) -> Result<bool> {
        let has_attachments = lock(&self.core.state)
            .queue
            .iter()
            .any(|q| q.id == id && !q.attachments.is_empty());
        if has_attachments {
            self.send_queued_now(id).await
        } else {
            self.steer_queued_now(id).await
        }
    }

    pub async fn remove_queued(&self, id: &str) -> Result<bool> {
        self.queue_action(id, QueueAction::Remove).await
    }

    pub fn clear_queue_error(&self) {
        self.core.update_state(|st| st.queue_error = None);
    }

    pub fn retry_delivery(&self) -> Result<()> {
        let client = self.core.client()?;
        let now = now_ms();
        let device_id = client.config.device_id.clone();
        let (commands, pending_ids) = {
            let mut st = lock(&self.core.state);
            let ids: Vec<String> = st.pending.iter().map(|p| p.message_id.clone()).collect();
            for id in &ids {
                st.grace_started.insert(id.clone(), now);
            }
            (st.commands.clone(), ids)
        };
        let landed = |id: &str| !pending_ids.iter().any(|p| p == id);
        let mut latest_dead: HashMap<String, SessionCommandEntry> = HashMap::new();
        let mut live: HashSet<String> = HashSet::new();
        for command in &commands {
            if command.issued_by != device_id {
                continue;
            }
            let message_id = match &command.payload {
                SessionCommandPayload::Run { message_id, .. } => message_id.clone(),
                SessionCommandPayload::Steer {
                    message_id: Some(message_id),
                    ..
                } => message_id.clone(),
                _ => continue,
            };
            if landed(&message_id) {
                continue;
            }
            let expired = now >= command.effective_expiry();
            match command.status {
                SessionCommandStatus::Pending if !expired => {
                    live.insert(message_id);
                }
                SessionCommandStatus::Applied => {
                    live.insert(message_id);
                }
                SessionCommandStatus::Rejected
                | SessionCommandStatus::Expired
                | SessionCommandStatus::Pending => {
                    let newer = latest_dead
                        .get(&message_id)
                        .is_none_or(|existing| existing.issued_at < command.issued_at);
                    if newer {
                        latest_dead.insert(message_id, command.clone());
                    }
                }
                _ => {}
            }
        }
        for (message_id, attempt) in latest_dead {
            if live.contains(&message_id) {
                continue;
            }
            tracing::info!(chat = %self.core.chat_id, old = %attempt.id, "retry re-issues a dead send attempt");
            self.core
                .queue_command(&device_id, attempt.payload.clone())?;
        }
        self.core.refresh();
        client.after_command(&self.core, true);
        self.core.retry_sync(&client);
        client.kick_room(&self.core.chat_id);
        Ok(())
    }
}

#[cfg(test)]
mod room_tests {
    //! A chat's live doc sync (its "room") follows who needs it.

    use std::time::Instant;

    use super::*;
    use crate::{Client, ClientConfig, Credentials};

    const HOST: &str = "host-desk";

    fn live_client() -> (Client, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let config = ClientConfig::peer(dir.path());
        let client = Client::new(
            config,
            Credentials::Peer,
            Arc::new(crate::events::NullListener),
        )
        .unwrap();
        (client, dir)
    }

    fn add_chat(client: &Client, id: &str) {
        let chat = zeronium_proto::Chat {
            id: id.to_owned(),
            device_id: HOST.to_owned(),
            title: Some(id.to_owned()),
            archived: false,
            cwd: Some("/tmp".into()),
            branch: None,
            checkout_id: None,
            source_context: None,
            config: None,
            last_message_preview: None,
            last_message_at: None,
            created_at: chrono::Utc::now(),
            harness_session_id: None,
            harness_session_cwd: None,
            harness_session_harness: None,
            space_id: None,
            last_seen_at: None,
            room_gen: Some(2),
            parent_chat_id: None,
            child_kind: None,
            sleep: None,
        };
        client
            .inner
            .registry_write(|doc| doc.upsert_chat(&chat))
            .unwrap();
    }

    fn registered(client: &Client, chat: &str) -> bool {
        client.inner.live().unwrap().peer_mesh().is_doc_registered(chat)
    }

    fn wait_for(what: &str, timeout: Duration, mut f: impl FnMut() -> bool) {
        let start = Instant::now();
        while !f() {
            assert!(start.elapsed() < timeout, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn hold(what: &str, period: Duration, mut f: impl FnMut() -> bool) {
        let start = Instant::now();
        while start.elapsed() < period {
            assert!(f(), "{what} stopped holding");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn confirm_all(handle: &SessionHandle) {
        let vv = handle.core.doc().doc().oplog_vv();
        handle.core.sync.confirm(&vv);
    }

    fn message(id: &str, role: MessageRole, device: &str, text: &str) -> SessionMessageEntry {
        SessionMessageEntry {
            id: id.to_owned(),
            role,
            parts: vec![MessagePart::Text {
                id: "t0".into(),
                text: text.into(),
            }],
            created_at: now_ms(),
            device_id: device.to_owned(),
            status: Some(MessageStatus::Complete),
            continuation_of: None,
            duration_ms: None,
            citations: Vec::new(),
        }
    }

    #[test]
    fn an_opened_chat_rests_on_its_saved_copy_until_viewed() {
        let (client, _dir) = live_client();
        add_chat(&client, "c1");
        let handle = client.open_session("c1").unwrap();
        assert!(!handle.core.has_room());
        assert!(!registered(&client, "c1"));
        handle.set_view_attached(true);
        assert!(handle.core.has_room());
        assert!(registered(&client, "c1"));
    }

    #[test]
    fn a_detached_chat_stops_syncing_after_the_grace() {
        let (client, _dir) = live_client();
        add_chat(&client, "c1");
        let handle = client.open_session("c1").unwrap();
        handle.set_view_attached(true);
        handle.set_view_attached(false);
        assert!(registered(&client, "c1"), "kept through the grace");
        wait_for("release", Duration::from_secs(3), || !registered(&client, "c1"));
        assert!(!handle.core.has_room());
    }

    #[test]
    fn coming_back_within_the_grace_keeps_the_stream() {
        let (client, _dir) = live_client();
        add_chat(&client, "c1");
        let handle = client.open_session("c1").unwrap();
        handle.set_view_attached(true);
        handle.set_view_attached(false);
        std::thread::sleep(ROOM_GRACE / 3);
        handle.set_view_attached(true);
        hold("room", ROOM_GRACE * 2, || registered(&client, "c1"));
    }

    #[test]
    fn a_local_write_keeps_the_room_until_the_host_confirms_it() {
        let (client, _dir) = live_client();
        add_chat(&client, "c1");
        let handle = client.open_session("c1").unwrap();
        handle.interrupt().unwrap();
        assert!(registered(&client, "c1"), "a write opens the room");
        assert!(handle.core.unsynced());
        hold("unconfirmed write keeps the room", ROOM_GRACE * 3, || {
            registered(&client, "c1")
        });
        confirm_all(&handle);
        assert!(!handle.core.unsynced());
        wait_for("release", Duration::from_secs(3), || !registered(&client, "c1"));
    }

    #[test]
    fn a_pending_send_keeps_the_room_until_its_message_lands() {
        let (client, _dir) = live_client();
        add_chat(&client, "c1");
        let handle = client.open_session("c1").unwrap();
        let SendOutcome::Started { message_id } =
            handle.send(SendRequest::text("hello")).unwrap()
        else {
            panic!("an idle chat starts a run");
        };
        assert!(handle.core.has_pending_sends());
        confirm_all(&handle);
        hold("pending send keeps the room", ROOM_GRACE * 3, || {
            registered(&client, "c1")
        });
        // The host applies the run: the user message lands in the transcript.
        let device = client.device_id().to_owned();
        handle
            .core
            .doc()
            .push_message(&message(&message_id, MessageRole::User, &device, "hello"))
            .unwrap();
        confirm_all(&handle);
        handle.core.schedule_refresh();
        wait_for("send lands", Duration::from_secs(3), || {
            !handle.core.has_pending_sends()
        });
        wait_for("release", Duration::from_secs(3), || !registered(&client, "c1"));
    }

    #[test]
    fn an_unwatched_chat_defers_refreshes_until_read() {
        let (client, _dir) = live_client();
        add_chat(&client, "c1");
        let handle = client.open_session("c1").unwrap();
        let before = handle.core.snapshot().revision;
        handle
            .core
            .doc()
            .push_message(&message("a1", MessageRole::Assistant, HOST, "from the host"))
            .unwrap();
        handle.core.schedule_refresh();
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(
            handle.core.snapshot().revision,
            before,
            "nobody watches: no refresh work"
        );
        let snap = handle.snapshot();
        assert!(snap.entries.iter().any(|e| e.id == "a1"), "a read catches up");
    }

    #[test]
    fn evicting_a_chat_stops_its_sync() {
        let (client, _dir) = live_client();
        add_chat(&client, "first");
        let first = client.open_session("first").unwrap();
        first.set_view_attached(true);
        first.set_view_attached(false);
        assert!(registered(&client, "first"));
        drop(first);
        for i in 0..(crate::WARM_SESSION_CAP + 1) {
            let id = format!("other-{i}");
            add_chat(&client, &id);
            std::thread::sleep(Duration::from_millis(2));
            client.open_session(&id).unwrap();
        }
        assert!(client.session("first").is_none(), "the oldest idle chat is evicted");
        assert!(!registered(&client, "first"), "its doc stream is gone with it");
        assert_eq!(
            client.inner.live().unwrap().peer_mesh().registered_doc_count(),
            0
        );
    }

    #[test]
    fn reopening_replaces_a_stream_left_from_an_earlier_registration() {
        let (client, _dir) = live_client();
        add_chat(&client, "c1");
        let mesh = client.inner.live().unwrap().peer_mesh().clone();
        let stale = mesh.fake_doc_stream(HOST, "c1");
        let handle = client.open_session("c1").unwrap();
        handle.set_view_attached(true);
        assert!(
            stale.is_cancelled(),
            "a stream bound to an older doc must not stand in for the new one"
        );
    }

    #[test]
    fn reentering_within_grace_wakes_supervisor_and_warm_direct_resets_patience() {
        let (client, _dir) = live_client();
        add_chat(&client, "c1");
        let handle = client.open_session("c1").unwrap();
        handle.set_view_attached(true);
        assert!(registered(&client, "c1"));
        assert!(!lock(&handle.core.state).hydrated, "remote chat must not claim hydrated before sync settles");

        // Detach and re-attach within ROOM_GRACE: room stays open and wakes its supervisor.
        handle.set_view_attached(false);
        std::thread::sleep(ROOM_GRACE / 4);
        handle.set_view_attached(true);
        assert!(handle.core.has_room());
        assert!(registered(&client, "c1"));

        // Simulate patience expiry, then warm_direct (iOS Retry) must reset patience timer.
        handle.core.attached_at_ms.store(now_ms() - LOAD_PATIENCE_MS - 5_000, Ordering::Release);
        client.warm_direct("c1");
        let refreshed = handle.core.attached_at_ms.load(Ordering::Acquire);
        assert!(
            now_ms() - refreshed < 2_000,
            "warm_direct must reset load patience so Retry immediately re-enters Syncing"
        );
    }
}

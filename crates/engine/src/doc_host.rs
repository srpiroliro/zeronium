use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard, Weak};

use serde::Serialize;
use sha2::{Digest as _, Sha256};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use zeronium_doc::{
    CommandBasedOn, CommandDisposition, DocError, EvaluationContext,
    MessagePart, MessageRole, MessageStatus, QueueDeliveryGate, QueuedMessage, SessionCommandEntry,
    SessionCommandPayload, SessionCommandStatus, SessionDoc, SessionMessageEntry, SubagentStatus,
    evaluate_command,
};
use zeronium_proto::{ConversationSourceContext, HarnessId, UserInputAnswer, UserInputQuestion};
use zeronium_sync::DocsStore;

use crate::project_actions::{
    ProjectActionSetupHandoff, ProjectActionsStore, launch_project_setup_action,
};
use crate::sessions::{SessionsEngine, SteerOutcome};
use crate::workspace_host::WorkspaceHost;
use crate::{EngineError, Terminals, new_id, now_ms};

const SNAPSHOT_DEBOUNCE_MS: u64 = 1_000;

pub const QUEUE_EDIT_LEASE_MS: i64 = 60_000;

const WAKE_BOOT_MARGIN_MS: i64 = 60 * 60 * 1000;

const WARM_DOC_CAP: usize = 12;

const LONG_TRANSCRIPT_BYTES: usize = 1 << 20;

const RESIDENT_BYTES_PER_SNAPSHOT_BYTE: usize = 6;

const DOC_RESIDENT_FLOOR_BYTES: usize = 512 * 1024;


const TRANSFER_CHUNK_B64: usize = 60_000;
const TRANSFER_CHUNK_RAW: usize = TRANSFER_CHUNK_B64 / 4 * 3;
const TRANSFER_CHUNK_PIPELINE: usize = 8;
const TRANSFER_CHUNK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
const TRANSFER_COMMIT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);
const TRANSFER_BACKOFF_BASE: std::time::Duration = std::time::Duration::from_secs(2);
const TRANSFER_BACKOFF_CAP: std::time::Duration = std::time::Duration::from_secs(30);
const ATTACHMENT_WAIT_MAX: std::time::Duration = std::time::Duration::from_secs(15 * 60);
const ATTACHMENT_WAIT_MAX_MS: i64 = ATTACHMENT_WAIT_MAX.as_millis() as i64;
const ATTACHMENT_WAIT_RECHECK: std::time::Duration = std::time::Duration::from_secs(30);

enum TransferError {
    Transient(String),
    Permanent(String),
}

const ROWS_GRACE: std::time::Duration = std::time::Duration::from_secs(10);
const ROWS_POLL: std::time::Duration = std::time::Duration::from_secs(1);
const RELAY_BACKOFF_BASE: std::time::Duration = std::time::Duration::from_secs(5);
const RELAY_BACKOFF_CAP: std::time::Duration = std::time::Duration::from_secs(30);
const RELAY_CALL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);
const RELAY_GIVE_UP: std::time::Duration = std::time::Duration::from_secs(15 * 60);
const RELAY_MIN_VERSION: (u64, u64, u64) = (0, 2, 12);

#[derive(Debug, Clone)]
pub struct DocHostConfig {
    pub device_id: String,
    pub default_harness: HarnessId,
}

pub trait PeerDocSync: Send + Sync {
    /// Ensure the remote chat has a supervised doc sync stream toward `host_device`.
    /// When `force` is true, wake/probe the peer and restart any stalled stream immediately.
    fn ensure_chat_sync(&self, host_device: &str, chat_id: &str, force: bool);
    /// Current sync state of this remote chat on its doc stream.
    fn chat_sync_state(&self, host_device: &str, chat_id: &str) -> zeronium_proto::ChatSyncState;
    /// Whether a live doc stream is currently connected for this remote chat.
    fn chat_connected(&self, host_device: &str, chat_id: &str) -> bool;
}

pub type PeerBlobFetcher = Arc<
    dyn Fn(String, String) -> futures::future::BoxFuture<'static, Result<Vec<u8>, String>>
        + Send
        + Sync,
>;

const MAX_LOCAL_SIDECARS: usize = 128;

struct DocHostInner {
    store: Arc<DocsStore>,
    config: DocHostConfig,
    sessions: Mutex<Option<SessionsEngine>>,
    workspace: OnceLock<WorkspaceHost>,
    repos: OnceLock<crate::repos::Repos>,
    project_action_runtime: OnceLock<(ProjectActionsStore, Terminals)>,
    shutdown: CancellationToken,
    tasks: TaskTracker,
    handles: Mutex<HashMap<String, Arc<ChatDocHandle>>>,
    document_loads: AtomicU64,
    opening: Mutex<()>,
    drain_waiting: Mutex<HashSet<String>>,
    local_sidecars: Mutex<HashMap<String, Vec<u8>>>,
    uploads: OnceLock<crate::uploads::Uploads>,
    connectivity: OnceLock<watch::Sender<zeronium_proto::Connectivity>>,
    transfers: watch::Sender<Vec<zeronium_proto::TransferProgress>>,
    executing: Mutex<HashSet<String>>,
    links: OnceLock<Arc<zeronium_rpc::LinkCache>>,
    peer_doc_sync: Mutex<Option<Arc<dyn PeerDocSync>>>,
    peer_blob_fetcher: Mutex<Option<PeerBlobFetcher>>,
    peer_reconnect_wake: Arc<tokio::sync::Notify>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn read_lock<T>(rw: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    rw.read().unwrap_or_else(PoisonError::into_inner)
}

fn write_lock<T>(rw: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    rw.write().unwrap_or_else(PoisonError::into_inner)
}

fn sent_message_id(entry: &SessionCommandEntry) -> Option<&str> {
    match &entry.payload {
        SessionCommandPayload::Run { message_id, .. } => Some(message_id),
        SessionCommandPayload::Steer { message_id, .. } => message_id.as_deref(),
        _ => None,
    }
}

const NOT_TAKEN_IN_TIME: &str = "The chat's device didn't take it in time.";

fn undelivered_reason(entry: &SessionCommandEntry) -> String {
    entry
        .resolution
        .as_deref()
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| match entry.status {
            SessionCommandStatus::Expired => NOT_TAKEN_IN_TIME.to_owned(),
            _ => "It was refused.".to_owned(),
        })
}

fn command_transfers(entry: &SessionCommandEntry) -> Vec<crate::uploads::AttachmentTransfer> {
    let refs: Vec<String> = match &entry.payload {
        SessionCommandPayload::Run { request, .. } => request
            .attachments
            .iter()
            .filter(|p| crate::uploads::is_pending_ref(p))
            .cloned()
            .collect(),
        SessionCommandPayload::Steer { prompt, .. } => crate::uploads::pending_refs_in(prompt),
        _ => Vec::new(),
    };
    refs.iter()
        .filter_map(|r| crate::uploads::parse_pending_ref(r))
        .map(
            |(upload_id, file_name)| crate::uploads::AttachmentTransfer {
                upload_id: upload_id.to_string(),
                file_name: file_name.to_string(),
            },
        )
        .collect()
}

struct TransferProgressGuard<'a> {
    host: &'a DocHost,
    upload_id: &'a str,
}

impl Drop for TransferProgressGuard<'_> {
    fn drop(&mut self) {
        self.host.transfer_progress_clear(self.upload_id);
    }
}


#[derive(Clone)]
pub struct DocHost {
    inner: Arc<DocHostInner>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QueueSend {
    NextTurn,
    Steer,
    Interrupt,
}

const ATTACHMENT_ONLY_PROMPT: &str = "See the attached image(s).";
const ATTACHMENT_PROMPT_HEADER: &str = "Attached images (local files — open them to view):";

fn queued_message_prompt(text: &str, attachments: &[String]) -> String {
    if attachments.is_empty() {
        return text.to_string();
    }
    let refs = attachments
        .iter()
        .map(|path| format!("- {path}"))
        .collect::<Vec<_>>()
        .join("\n");
    let trailer = format!("\n\n{ATTACHMENT_PROMPT_HEADER}\n{refs}");
    let body = text.strip_suffix(&trailer).unwrap_or(text);
    let body = if body.trim().is_empty() {
        ATTACHMENT_ONLY_PROMPT
    } else {
        body
    };
    format!("{body}{trailer}")
}

fn queued_row_text(text: &str, has_files: bool) -> &str {
    if has_files && text.trim().is_empty() {
        ATTACHMENT_ONLY_PROMPT
    } else {
        text
    }
}

fn queue_text_hash(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

#[derive(Debug, Clone, Serialize)]
#[serde(
    tag = "outcome",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum BeginQueueEditOutcome {
    Acquired {
        lease_id: String,
        text: String,
        attachments: Vec<String>,
        base_text_hash: String,
        expires_at_ms: i64,
    },
    Locked {
        owner_device_id: String,
        expires_at_ms: i64,
    },
    Missing,
}

#[derive(Debug, Clone, Serialize)]
#[serde(
    tag = "outcome",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum RenewQueueEditOutcome {
    Renewed { expires_at_ms: i64 },
    Lost,
    Missing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FinishQueueEditAction {
    Commit,
    Cancel,
    Discard,
    ReleaseUnchanged,
}

#[derive(Debug, Clone, Serialize)]
#[serde(
    tag = "outcome",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum FinishQueueEditOutcome {
    Committed,
    Cancelled,
    Discarded,
    Released,
    Conflict { current_text: String },
    Lost,
    Missing,
}

#[derive(Clone, Default)]
pub struct TranscriptSnapshot {
    pub entries: Arc<Vec<Arc<SessionMessageEntry>>>,
    pub replay_baseline: Arc<zeronium_doc::TranscriptBaseline>,
    pub context_usage: Option<zeronium_proto::ContextUsage>,
}

const DIRTY_MESSAGES: u8 = 1 << 0;
const DIRTY_QUEUE: u8 = 1 << 1;
const DIRTY_COMMANDS: u8 = 1 << 2;

pub struct ChatDocHandle {
    chat_id: String,
    device_id: String,
    doc: RwLock<Arc<SessionDoc>>,
    messages_tx: watch::Sender<TranscriptSnapshot>,
    transcript_import: Mutex<()>,
    transcript_history: Arc<Mutex<crate::transcript_history::TranscriptHistory>>,
    queue_tx: watch::Sender<Vec<QueuedMessage>>,
    changed_tx: watch::Sender<u64>,
    commands_tx: watch::Sender<u64>,
    changes: watch::Receiver<u64>,
    dirty_roots: Arc<AtomicU8>,
    drain_lock: tokio::sync::Mutex<()>,
    command_drain_lock: tokio::sync::Mutex<()>,
    steered_rows: Mutex<Vec<String>>,
    held_sends: Mutex<HashMap<String, zeronium_proto::RunRequest>>,
    stopped_by: Mutex<Option<String>>,
    queue_paused: AtomicBool,
    mirror_dirty: AtomicBool,
    last_access: AtomicI64,
    snapshot_bytes: AtomicUsize,
    writers: Arc<AtomicUsize>,
    pub(crate) persistence: Option<Arc<crate::chat_persistence::ChatPersistence>>,
    sub: Mutex<loro::Subscription>,
    #[cfg(test)]
    queue_publishes: AtomicUsize,
    #[cfg(test)]
    command_drains: AtomicUsize,
    #[cfg(test)]
    queue_drains: AtomicUsize,
}

pub struct DocWriter {
    doc: Arc<SessionDoc>,
    writers: Arc<AtomicUsize>,
}
impl std::ops::Deref for DocWriter {
    type Target = SessionDoc;
    fn deref(&self) -> &Self::Target {
        &self.doc
    }
}
impl Drop for DocWriter {
    fn drop(&mut self) {
        self.writers.fetch_sub(1, Ordering::AcqRel);
    }
}

pub(crate) fn latest_switch(
    entries: &[impl std::borrow::Borrow<SessionMessageEntry>],
) -> Option<Option<HarnessId>> {
    for entry in entries.iter().rev().map(std::borrow::Borrow::borrow) {
        for part in &entry.parts {
            match part {
                MessagePart::Switch { to_harness, .. } => {
                    return Some(to_harness.as_deref().and_then(HarnessId::from_slug));
                }
                MessagePart::Fork { .. } => return None,
                _ => {}
            }
        }
    }
    None
}

impl ChatDocHandle {
    pub fn doc_ref(&self) -> Arc<SessionDoc> {
        self.doc()
    }

    pub fn subscribe_changes(&self) -> watch::Receiver<u64> {
        self.changes.clone()
    }

    pub fn touch_access(&self) {
        self.last_access.store(now_ms(), Ordering::Relaxed);
    }

    pub fn has_viewers(&self) -> bool {
        self.messages_tx.receiver_count() > 0 || self.queue_tx.receiver_count() > 0
    }

    pub fn has_external_doc_refs(&self) -> bool {
        Arc::strong_count(&*read_lock(&self.doc)) > 1
    }

    pub fn has_pending_remote_work(&self) -> bool {
        if self.writers.load(Ordering::Acquire) > 0 {
            return true;
        }
        let doc = self.doc();
        if doc.read_commands().is_ok_and(|cmds| {
            cmds.iter().any(|c| {
                c.status == SessionCommandStatus::Pending && c.issued_by == self.device_id
            })
        }) {
            return true;
        }
        doc.read_queue().is_ok_and(|q| {
            q.iter().any(|item| item.issued_by == self.device_id)
        })
    }

    pub(crate) fn continues_with_sent_message(&self) -> bool {
        let doc = self.doc();
        let in_flight = doc.read_commands().is_ok_and(|commands| {
            let pending: Vec<&str> = commands
                .iter()
                .filter(|c| c.status == SessionCommandStatus::Pending)
                .filter_map(|c| match &c.payload {
                    SessionCommandPayload::Run { message_id, .. } => Some(message_id.as_str()),
                    SessionCommandPayload::Steer { message_id, .. } => {
                        Some(message_id.as_deref().unwrap_or(c.id.as_str()))
                    }
                    _ => None,
                })
                .collect();
            !pending.is_empty()
                && doc.read_entries_shared().is_ok_and(|entries| {
                    pending
                        .iter()
                        .any(|id| !entries.iter().any(|e| e.id == *id))
                })
        });
        if in_flight {
            return true;
        }
        if self.queue_paused.load(Ordering::Acquire) {
            return false;
        }
        let Ok(Some(head)) = doc.read_queue().map(|q| q.into_iter().next()) else {
            return false;
        };
        head.delivery_gate.is_none()
            && (lock(&self.held_sends).contains_key(&head.id)
                || lock(&self.steered_rows).contains(&head.id))
    }

    pub fn chat_id(&self) -> &str {
        &self.chat_id
    }

    pub(crate) fn commit_voice(
        &self,
        transcript: &zeronium_proto::voice::VoiceTranscript,
    ) -> Result<Option<String>, EngineError> {
        let _owner = lock(&self.transcript_import);
        let doc = self.doc();
        zeronium_doc::voice::commit_voice_transcript(
            &doc,
            transcript,
            &self.device_id,
            chrono::Utc::now().timestamp_millis(),
        )
        .map_err(EngineError::from)
    }

    pub fn doc(&self) -> Arc<SessionDoc> {
        read_lock(&self.doc).clone()
    }

    pub fn writer(&self) -> DocWriter {
        self.writers.fetch_add(1, Ordering::AcqRel);
        DocWriter {
            doc: self.doc(),
            writers: self.writers.clone(),
        }
    }

    pub fn doc_arc(&self) -> Arc<SessionDoc> {
        self.doc()
    }

    pub fn watch_messages(&self) -> watch::Receiver<TranscriptSnapshot> {
        self.touch();
        let _import = lock(&self.transcript_import);
        let rx = {
            if self.messages_tx.receiver_count() == 0 {
                *lock(&self.transcript_history) = Default::default();
            }
            self.messages_tx.subscribe()
        };
        self.doc().set_keep_read_cache(true);
        if self.mirror_dirty.load(Ordering::Acquire) {
            self.publish_messages_locked();
        }
        rx
    }

    pub fn watch_queue(&self) -> watch::Receiver<Vec<QueuedMessage>> {
        self.touch();
        let rx = self.queue_tx.subscribe();
        self.publish_queue();
        rx
    }

    fn steer_slot(&self, id: &str) -> Result<usize, DocError> {
        let mut steered = lock(&self.steered_rows);
        let queue = self.doc().read_queue()?;
        steered.retain(|row| queue.iter().any(|q| &q.id == row));
        let slot = queue
            .iter()
            .take_while(|row| steered.contains(&row.id))
            .count();
        steered.push(id.to_string());
        Ok(slot)
    }

    fn take_dirty_roots(&self) -> u8 {
        self.dirty_roots.swap(0, Ordering::AcqRel)
    }

    fn publish_queue(&self) {
        #[cfg(test)]
        self.queue_publishes.fetch_add(1, Ordering::Relaxed);
        match self.doc().read_queue() {
            Ok(items) => {
                self.queue_tx.send_if_modified(|slot| {
                    if *slot == items {
                        false
                    } else {
                        *slot = items;
                        true
                    }
                });
            }
            Err(err) => {
                tracing::warn!(chat = %self.chat_id, error = %err, "queue read failed");
            }
        }
    }

    fn touch(&self) {
        self.last_access.store(now_ms(), Ordering::Relaxed);
    }

    pub fn write_user_message(
        &self,
        message_id: &str,
        text: &str,
        created_at: i64,
    ) -> Result<(), DocError> {
        let doc = self.doc();
        if doc.read_entries_shared()?.iter().any(|e| e.id == message_id) {
            return Ok(());
        }
        doc.push_message(&SessionMessageEntry {
            id: message_id.to_string(),
            role: MessageRole::User,
            parts: vec![MessagePart::Text {
                id: "t0".into(),
                text: text.to_string(),
            }],
            created_at,
            device_id: self.device_id.clone(),
            status: Some(MessageStatus::Complete),
            continuation_of: None,
            duration_ms: None,
            citations: Vec::new(),
        })
    }

    pub fn write_provider_switch(
        &self,
        from: (HarnessId, &str),
        to: (HarnessId, &str),
        created_at: i64,
        before_message_id: Option<&str>,
    ) -> Result<bool, DocError> {
        let ((from_id, from), (to_id, to)) = (from, to);
        let doc = self.doc();
        let entries = doc.read_entries_shared()?;
        if entries.is_empty() {
            return Ok(false);
        }
        if latest_switch(&entries) == Some(Some(to_id)) {
            return Ok(false);
        }
        let id = format!("switch:{created_at}");
        let before = match before_message_id {
            Some(msg_id) => entries
                .iter()
                .rposition(|entry| entry.id == msg_id)
                .map_or(0, |ix| entries.len() - ix),
            None => entries
                .iter()
                .rev()
                .take_while(|entry| entry.role == MessageRole::User)
                .count(),
        };
        doc.insert_message_before_last(before, &SessionMessageEntry {
            id: id.clone(),
            role: MessageRole::System,
            parts: vec![MessagePart::Switch {
                id,
                from: from.to_string(),
                to: to.to_string(),
                from_harness: Some(from_id.as_str().to_owned()),
                to_harness: Some(to_id.as_str().to_owned()),
            }],
            created_at,
            device_id: self.device_id.clone(),
            status: Some(MessageStatus::Complete),
            continuation_of: None,
            duration_ms: None,
            citations: Vec::new(),
        })?;
        doc.mark_provider_switched()?;
        Ok(true)
    }

    pub fn set_message_citations(
        &self,
        message_id: &str,
        citations: &[zeronium_proto::ClaimCitation],
    ) -> Result<bool, DocError> {
        let changed = self.doc().set_message_citations(message_id, citations)?;
        if changed {
            self.publish_messages();
        }
        Ok(changed)
    }

    pub fn mark_abandoned_streams(&self, note: &str) -> Result<Vec<(String, i64)>, DocError> {
        let mut stamped = Vec::new();
        let mut chips_changed = false;
        let doc = self.doc();
        for entry in doc.read_entries_shared()? {
            if entry.role != MessageRole::Assistant || entry.device_id != self.device_id {
                continue;
            }
            for part in &entry.parts {
                if let MessagePart::Tool {
                    id,
                    subagent_status: Some(SubagentStatus::Running),
                    ..
                } = part
                {
                    chips_changed |=
                        doc.update_subagent_chip(id, None, Some("failed"), None)?;
                }
            }
            if entry.status == Some(MessageStatus::Streaming)
                && doc.set_message_status(&entry.id, MessageStatus::Aborted)?
            {
                let part_id = format!("{}-recovery", entry.id);
                if let Err(err) = doc.append_error_part(&entry.id, &part_id, note) {
                    tracing::warn!(chat = %self.chat_id, error = %err, "recovery note append failed");
                }
                stamped.push((entry.id.clone(), entry.created_at));
            }
        }
        if chips_changed || !stamped.is_empty() {
            self.publish_messages();
        }
        Ok(stamped)
    }

    pub fn note_turn_failure(&self, key: &str, note: &str) -> Result<(), DocError> {
        let id = format!("{key}-interrupted");
        let doc = self.doc();
        if doc.read_entries_shared()?.iter().any(|entry| entry.id == id) {
            return Ok(());
        }
        doc.push_message(&SessionMessageEntry {
            id: id.clone(),
            role: MessageRole::Assistant,
            parts: Vec::new(),
            created_at: now_ms(),
            device_id: self.device_id.clone(),
            status: Some(MessageStatus::Aborted),
            continuation_of: None,
            duration_ms: None,
            citations: Vec::new(),
        })?;
        doc.append_error_part(&id, &format!("{id}-note"), note)?;
        self.publish_messages();
        Ok(())
    }

    /// Answers a message that reached the transcript but whose turn never started, so it doesn't
    /// sit there unanswered with no sign of what went wrong.
    pub fn note_refused_send(&self, message_id: &str, reason: &str) -> Result<bool, DocError> {
        let doc = self.doc();
        let entries = doc.read_entries_shared()?;
        let Some(at) = entries.iter().position(|entry| entry.id == message_id) else {
            return Ok(false);
        };
        if entries[at + 1..]
            .iter()
            .any(|entry| entry.role == MessageRole::Assistant)
        {
            return Ok(false);
        }
        let id = format!("{message_id}-refused");
        doc.push_message(&SessionMessageEntry {
            id: id.clone(),
            role: MessageRole::Assistant,
            parts: Vec::new(),
            created_at: now_ms(),
            device_id: self.device_id.clone(),
            status: Some(MessageStatus::Complete),
            continuation_of: None,
            duration_ms: None,
            citations: Vec::new(),
        })?;
        doc.append_error_part(
            &id,
            &format!("{id}-note"),
            &format!("This message couldn't start a turn: {reason}"),
        )?;
        self.publish_messages();
        Ok(true)
    }

    pub(crate) fn publish_messages(&self) {
        let _import = lock(&self.transcript_import);
        self.publish_messages_locked();
    }

    fn publish_messages_locked(&self) {
        self.mirror_dirty.store(false, Ordering::Release);
        let doc = self.doc();
        match doc.read_entries_shared() {
            Ok(entries) => {
                let replay_baseline =
                    lock(&self.transcript_history).snapshot(doc.doc(), &entries);
                let joined = zeronium_doc::join_continuation_shared(entries);
                let context_usage = doc.context_usage();
                self.messages_tx.send_replace(TranscriptSnapshot {
                    entries: Arc::new(joined),
                    replay_baseline: replay_baseline.clone(),
                    context_usage,
                });
            }
            Err(err) => {
                tracing::warn!(chat = %self.chat_id, error = %err, "transcript read failed");
            }
        }
    }

    pub(crate) fn import_transcript<T>(&self, import: impl FnOnce() -> T) -> T {
        let _guard = lock(&self.transcript_import);
        import()
    }

    pub(crate) fn publish_messages_if_watched(&self) {
        let _import = lock(&self.transcript_import);
        if self.messages_tx.receiver_count() == 0 {
            self.mirror_dirty.store(true, Ordering::Release);
            self.messages_tx.send_replace(TranscriptSnapshot::default());
            self.doc().set_keep_read_cache(false);
            *lock(&self.transcript_history) = Default::default();
        } else {
            self.publish_messages_locked();
        }
    }

    pub(crate) fn transcript_is_long(&self) -> bool {
        let bytes = self
            .snapshot_bytes
            .load(Ordering::Relaxed)
            .max(self.persistence.as_ref().map_or(0, |p| p.snapshot_bytes()));
        bytes >= LONG_TRANSCRIPT_BYTES
    }

    fn resident_estimate(&self) -> usize {
        let bytes = self
            .snapshot_bytes
            .load(Ordering::Relaxed)
            .max(self.persistence.as_ref().map_or(0, |p| p.snapshot_bytes()));
        (bytes * RESIDENT_BYTES_PER_SNAPSHOT_BYTE).max(DOC_RESIDENT_FLOOR_BYTES)
            + self.doc().cached_bytes()
    }
}

impl DocHost {
    pub fn new(store: Arc<DocsStore>, config: DocHostConfig) -> Self {
        Self {
            inner: Arc::new(DocHostInner {
                store,
                config,
                sessions: Mutex::new(None),
                workspace: OnceLock::new(),
                repos: OnceLock::new(),
                project_action_runtime: OnceLock::new(),
                shutdown: CancellationToken::new(),
                tasks: TaskTracker::new(),
                handles: Mutex::new(HashMap::new()),
                document_loads: AtomicU64::new(0),
                opening: Mutex::new(()),
                drain_waiting: Mutex::new(HashSet::new()),
                local_sidecars: Mutex::new(HashMap::new()),
                uploads: OnceLock::new(),
                connectivity: OnceLock::new(),
                transfers: watch::channel(Vec::new()).0,
                executing: Mutex::new(HashSet::new()),
                links: OnceLock::new(),
                peer_doc_sync: Mutex::new(None),
                peer_blob_fetcher: Mutex::new(None),
                peer_reconnect_wake: Arc::new(tokio::sync::Notify::new()),
            }),
        }
    }

    pub(crate) fn spawn_worker(&self, fut: impl std::future::Future<Output = ()> + Send + 'static) {
        let cancel = self.inner.shutdown.clone();
        self.inner.tasks.spawn(async move {
            tokio::select! {
                _ = cancel.cancelled() => {}
                _ = fut => {}
            }
        });
    }

    fn spawn_worker_on(
        &self,
        runtime: &tokio::runtime::Handle,
        fut: impl std::future::Future<Output = ()> + Send + 'static,
    ) {
        let cancel = self.inner.shutdown.clone();
        self.inner.tasks.spawn_on(
            async move {
                tokio::select! {
                    _ = cancel.cancelled() => {}
                    _ = fut => {}
                }
            },
            runtime,
        );
    }

    fn sessions(&self) -> Option<SessionsEngine> {
        lock(&self.inner.sessions).clone()
    }

    pub fn set_sessions(&self, sessions: SessionsEngine) {
        let statuses = sessions.watch_sessions();
        {
            let mut slot = lock(&self.inner.sessions);
            if slot.is_none() {
                *slot = Some(sessions);
            }
        }
        let handles: Vec<_> = lock(&self.inner.handles).values().cloned().collect();
        for handle in handles {
            let host = self.clone();
            self.spawn_worker(async move {
                host.drain_commands(&handle).await;
                host.drain_queue(&handle).await;
            });
        }
        self.spawn_queue_flush_watcher(statuses);
    }

    fn spawn_queue_flush_watcher(&self, mut statuses: watch::Receiver<Vec<zeronium_proto::Session>>) {
        let host = self.clone();
        self.spawn_worker(async move {
            while statuses.changed().await.is_ok() {
                let handles: Vec<_> = lock(&host.inner.handles).values().cloned().collect();
                for handle in handles {
                    host.drain_queue(&handle).await;
                }
            }
        });
    }

    pub async fn shutdown_workers(&self) {
        self.inner.shutdown.cancel();
        self.inner.tasks.close();
        self.inner.tasks.wait().await;
        let host = self.clone();
        if let Err(error) = tokio::task::spawn_blocking(move || host.flush_all()).await {
            tracing::error!(%error, "shutdown snapshot flush failed");
        }
        let handles = std::mem::take(&mut *lock(&self.inner.handles));
        drop(handles);
        lock(&self.inner.sessions).take();
    }

    pub fn pause_all_queues(&self) {
        let handles: Vec<_> = lock(&self.inner.handles).values().cloned().collect();
        for handle in handles {
            handle.queue_paused.store(true, Ordering::Release);
        }
    }

    #[doc(hidden)]
    pub fn retirement_probe(&self) -> Box<dyn Fn() -> bool + Send + Sync> {
        let weak = Arc::downgrade(&self.inner);
        Box::new(move || weak.upgrade().is_none())
    }

    pub fn set_repos(&self, repos: crate::repos::Repos) {
        let _ = self.inner.repos.set(repos);
    }

    pub fn set_project_action_runtime(
        &self,
        project_actions: ProjectActionsStore,
        terminals: Terminals,
    ) {
        let _ = self
            .inner
            .project_action_runtime
            .set((project_actions, terminals));
    }

    pub fn set_uploads(&self, uploads: crate::uploads::Uploads) {
        let _ = self.inner.uploads.set(uploads);
    }

    pub fn set_links(&self, links: Arc<zeronium_rpc::LinkCache>) {
        let _ = self.inner.links.set(links);
    }

    pub fn set_peer_doc_sync(&self, sync: Arc<dyn PeerDocSync>) {
        *lock(&self.inner.peer_doc_sync) = Some(sync);
        self.refresh_connectivity();
    }

    pub fn notify_doc_sync_changed(&self) {
        self.refresh_connectivity();
    }

    pub fn set_peer_blob_fetcher(&self, fetcher: PeerBlobFetcher) {
        *lock(&self.inner.peer_blob_fetcher) = Some(fetcher);
    }

    pub fn notify_peer_online(&self, device_id: &str) {
        self.inner.peer_reconnect_wake.notify_waiters();
        self.refresh_connectivity();
        // Re-sync currently open/active remote chats hosted by `device_id`.
        let chats = self.chats_for_remote_host(device_id);
        for chat_id in chats {
            self.trigger_peer_sync(&chat_id);
        }
    }

    pub fn open_for_peer_sync(&self, chat_id: &str) -> Result<Arc<ChatDocHandle>, EngineError> {
        self.open_local(chat_id)
    }

    pub fn is_chat_active(&self, chat_id: &str) -> bool {
        let Some(handle) = lock(&self.inner.handles).get(chat_id).cloned() else {
            return false;
        };
        handle.has_viewers() || handle.has_pending_remote_work()
    }

    pub fn has_local_snapshot(&self, chat_id: &str) -> bool {
        self.inner.store.has_snapshot(chat_id).unwrap_or(false)
    }

    /// Returns up to `limit` most recently updated non-archived remote chats hosted by
    /// `target_device_id` (including chats not yet cached in SQLite) for gentle background
    /// prewarming on desktop peers.
    pub fn recent_remote_chats_to_prewarm(
        &self,
        target_device_id: &str,
        limit: usize,
    ) -> Vec<(String, Option<i64>)> {
        if limit == 0 {
            return Vec::new();
        }
        let Some(ws) = self.workspace() else {
            return Vec::new();
        };
        let Ok(mut chats) = ws.read_chats() else {
            return Vec::new();
        };
        chats.retain(|c| !c.archived && c.device_id == target_device_id);
        chats.sort_unstable_by(|a, b| {
            let ka = a.last_message_at.unwrap_or(a.created_at);
            let kb = b.last_message_at.unwrap_or(b.created_at);
            kb.cmp(&ka).then_with(|| a.id.cmp(&b.id))
        });
        chats
            .into_iter()
            .take(limit)
            .map(|c| (c.id, c.last_message_at.map(|t| t.timestamp_millis())))
            .collect()
    }

    /// Returns remote chats hosted by `target_device_id` to sync on reconnect:
    /// actively viewed or pending-work handles first, then warm resident handles,
    /// then the most recent non-archived chats with a local snapshot in SQLite
    /// (checked via `has_snapshot` without merging deltas), bounded to `WARM_DOC_CAP`
    /// so reconnecting never exhausts QUIC's 256-stream cap.
    pub fn chats_for_remote_host(&self, target_device_id: &str) -> Vec<String> {
        let handles: Vec<Arc<ChatDocHandle>> = {
            let map = lock(&self.inner.handles);
            map.values().cloned().collect()
        };
        let mut active: Vec<String> = Vec::new();
        let mut warm: Vec<(i64, String)> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for handle in handles {
            if self.remote_host_for(&handle.chat_id).as_deref() != Some(target_device_id) {
                continue;
            }
            seen.insert(handle.chat_id.clone());
            if handle.has_viewers() || handle.has_pending_remote_work() {
                active.push(handle.chat_id.clone());
            } else {
                warm.push((
                    handle.last_access.load(Ordering::Relaxed),
                    handle.chat_id.clone(),
                ));
            }
        }
        active.sort();
        warm.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        let warm_budget = WARM_DOC_CAP.saturating_sub(active.len());
        active.extend(warm.into_iter().take(warm_budget).map(|(_, id)| id));

        let stored_budget = WARM_DOC_CAP.saturating_sub(active.len());
        if stored_budget > 0
            && let Some(ws) = self.workspace()
            && let Ok(mut chats) = ws.read_chats()
        {
            chats.retain(|c| {
                !c.archived
                    && c.device_id == target_device_id
                    && !seen.contains(&c.id)
                    && self.inner.store.has_snapshot(&c.id).unwrap_or(false)
            });
            chats.sort_unstable_by(|a, b| {
                let ka = a.last_message_at.unwrap_or(a.created_at);
                let kb = b.last_message_at.unwrap_or(b.created_at);
                kb.cmp(&ka).then_with(|| a.id.cmp(&b.id))
            });
            active.extend(chats.into_iter().take(stored_budget).map(|c| c.id));
        }
        active
    }

    pub fn store_local_sidecar(&self, blob_ref: &str, bytes: Vec<u8>) {
        lock(&self.inner.local_sidecars).insert(blob_ref.to_owned(), bytes);
    }

    pub fn read_local_sidecar(&self, blob_ref: &str) -> Option<Vec<u8>> {
        lock(&self.inner.local_sidecars).get(blob_ref).cloned()
    }

    fn trigger_peer_sync(&self, chat_id: &str) {
        self.trigger_peer_sync_with(chat_id, false);
    }

    fn trigger_peer_sync_with(&self, chat_id: &str, force: bool) {
        let Some(host_device) = self.remote_host_for(chat_id) else {
            return;
        };
        let sync = lock(&self.inner.peer_doc_sync).clone();
        if let Some(sync) = sync {
            sync.ensure_chat_sync(&host_device, chat_id, force);
        }
    }

    pub fn boot_recovery_finished(&self) {
        self.kick_drains();
    }

    pub fn kick_drains(&self) {
        let handles: Vec<Arc<ChatDocHandle>> =
            lock(&self.inner.handles).values().cloned().collect();
        for handle in handles {
            let host = self.clone();
            self.spawn_worker(async move {
                host.drain_commands(&handle).await;
                host.drain_queue(&handle).await;
            });
        }
    }

    pub fn set_workspace(&self, workspace: WorkspaceHost) {
        if self.inner.workspace.set(workspace).is_ok() {
            self.refresh_connectivity();
        }
    }

    pub fn workspace(&self) -> Option<&WorkspaceHost> {
        self.inner.workspace.get()
    }

    pub fn device_id(&self) -> &str {
        &self.inner.config.device_id
    }

    pub fn open(&self, chat_id: &str) -> Result<Arc<ChatDocHandle>, EngineError> {
        let handle = self.open_local(chat_id)?;
        self.trigger_peer_sync(chat_id);
        Ok(handle)
    }

    pub fn focus_chat(&self, chat_id: &str) -> Result<(), EngineError> {
        let _ = self.open_local(chat_id)?;
        self.trigger_peer_sync(chat_id);
        Ok(())
    }

    /// Lightweight prefetch for a hovered or upcoming chat: skips local chats (already on
    /// disk) and kicks off non-forced peer doc sync for remote chats.
    pub fn prefetch_chat(&self, chat_id: &str) -> Result<(), EngineError> {
        if chat_id.is_empty() || self.remote_host_for(chat_id).is_none() {
            return Ok(());
        }
        let _ = self.open_local(chat_id)?;
        self.trigger_peer_sync(chat_id);
        Ok(())
    }

    pub fn resync_chat(&self, chat_id: &str) -> Result<(), EngineError> {
        let _ = self.open_local(chat_id)?;
        self.trigger_peer_sync_with(chat_id, true);
        Ok(())
    }

    fn attach_doc_subscription(
        doc: &Arc<SessionDoc>,
        dirty_roots: &Arc<AtomicU8>,
        transcript_history: &Arc<Mutex<crate::transcript_history::TranscriptHistory>>,
        messages_tx: &watch::Sender<TranscriptSnapshot>,
        persistence: &Option<Arc<crate::chat_persistence::ChatPersistence>>,
        commands_tx: &watch::Sender<u64>,
        changed_tx: &watch::Sender<u64>,
    ) -> loro::Subscription {
        let dirty_roots_cb = dirty_roots.clone();
        let history = transcript_history.clone();
        let watched = messages_tx.clone();
        let changed_persistence = persistence.clone();
        let commands_tx = commands_tx.clone();
        let changed_tx = changed_tx.clone();
        let weak_doc = Arc::downgrade(doc);
        doc.doc().subscribe_root(Arc::new(move |diff| {
            let mut mask = 0u8;
            for change in &diff.events {
                match change.path.first() {
                    Some((_, loro::Index::Key(root))) => match root.as_str() {
                        "messages" => mask |= DIRTY_MESSAGES,
                        "queue" => mask |= DIRTY_QUEUE,
                        "commands" => mask |= DIRTY_COMMANDS,
                        _ => {}
                    },
                    _ => mask |= DIRTY_MESSAGES | DIRTY_QUEUE | DIRTY_COMMANDS,
                }
            }
            if mask != 0 {
                dirty_roots_cb.fetch_or(mask, Ordering::AcqRel);
            }
            if mask & DIRTY_MESSAGES != 0 {
                if watched.receiver_count() > 0 {
                    if let Some(doc) = weak_doc.upgrade() {
                        lock(&history).observe(doc.doc(), &diff);
                    }
                } else {
                    *lock(&history) = Default::default();
                }
            } else if watched.receiver_count() == 0 {
                *lock(&history) = Default::default();
            }
            if let Some(persistence) = &changed_persistence {
                persistence.dirty(false);
            }
            if mask & DIRTY_COMMANDS != 0 {
                commands_tx.send_modify(|v| *v = v.wrapping_add(1));
            }
            changed_tx.send_modify(|v| *v = v.wrapping_add(1));
        }))
    }

    pub fn open_local(&self, chat_id: &str) -> Result<Arc<ChatDocHandle>, EngineError> {
        if chat_id.is_empty() {
            return Err(EngineError::Other("a chat needs an id".into()));
        }
        {
            let handles = lock(&self.inner.handles);
            if let Some(handle) = handles.get(chat_id) {
                handle.touch();
                return Ok(handle.clone());
            }
        }
        let opening = lock(&self.inner.opening);
        if let Some(handle) = lock(&self.inner.handles).get(chat_id) {
            handle.touch();
            return Ok(handle.clone());
        }
        self.inner.document_loads.fetch_add(1, Ordering::Relaxed);
        let stored = self
            .inner
            .store
            .load_loro_doc_with_cursor(chat_id)
            .map_err(|err| match err {
                zeronium_sync::StoreError::Loro(e) => {
                    EngineError::Other(format!("snapshot import failed: {e}"))
                }
                other => EngineError::Store(other),
            })?;
        let mut snapshot_len = 0usize;
        let mut chat2_cursor = 0u64;
        let is_remote = self.remote_host_for(chat_id).is_some();
        let doc = match stored {
            Some((raw, cursor, _epoch, bytes_len)) => {
                snapshot_len = bytes_len;
                chat2_cursor = cursor;
                SessionDoc::from_doc(raw)
            }
            None if is_remote => {
                // Unsynced remote chats start with a pure empty LoroDoc (zero local ops,
                // empty oplog_vv) so importing a compacted shallow snapshot from the host
                // applies directly without triggering a spurious rebase or writing an empty
                // placeholder row to SQLite.
                SessionDoc::from_doc(loro::LoroDoc::new())
            }
            None => {
                let doc = SessionDoc::init(chat_id)?;
                if let Ok(snapshot) = doc.export_snapshot() {
                    let _ = self.inner.store.save_snapshot_with_cursor(
                        chat_id,
                        &snapshot,
                        0,
                        crate::chat_persistence::CHAT2_DOC_EPOCH,
                    );
                }
                doc
            }
        };
        let doc = Arc::new(doc);
        let persistence = Some(crate::chat_persistence::ChatPersistence::new(
            &doc,
            self.inner.store.clone(),
            chat_id.to_string(),
            chat2_cursor,
        ));

        let (changed_tx, changed_rx) = watch::channel(0u64);
        let (commands_tx, commands_rx) = watch::channel(0u64);
        let dirty_roots = Arc::new(AtomicU8::new(0));
        let (messages_tx, _) = watch::channel(TranscriptSnapshot::default());
        let transcript_history = Arc::new(Mutex::new(
            crate::transcript_history::TranscriptHistory::default(),
        ));
        let sub = Self::attach_doc_subscription(
            &doc,
            &dirty_roots,
            &transcript_history,
            &messages_tx,
            &persistence,
            &commands_tx,
            &changed_tx,
        );
        let initial_queue = doc.read_queue().unwrap_or_default();
        let recovered_queue_pending = !initial_queue.is_empty();
        let (queue_tx, _) = watch::channel(initial_queue);

        doc.set_keep_read_cache(false);
        let handle = Arc::new(ChatDocHandle {
            chat_id: chat_id.to_string(),
            device_id: self.inner.config.device_id.clone(),
            doc: RwLock::new(doc),
            messages_tx,
            transcript_import: Mutex::default(),
            transcript_history,
            queue_tx,
            changed_tx,
            commands_tx,
            changes: changed_rx.clone(),
            dirty_roots,
            drain_lock: tokio::sync::Mutex::new(()),
            command_drain_lock: tokio::sync::Mutex::new(()),
            steered_rows: Mutex::new(Vec::new()),
            held_sends: Mutex::new(HashMap::new()),
            stopped_by: Mutex::new(None),
            queue_paused: AtomicBool::new(recovered_queue_pending),
            mirror_dirty: AtomicBool::new(true),
            last_access: AtomicI64::new(now_ms()),
            snapshot_bytes: AtomicUsize::new(snapshot_len),
            writers: Arc::new(AtomicUsize::new(0)),
            persistence,
            sub: Mutex::new(sub),
            #[cfg(test)]
            queue_publishes: AtomicUsize::new(0),
            #[cfg(test)]
            command_drains: AtomicUsize::new(0),
            #[cfg(test)]
            queue_drains: AtomicUsize::new(0),
        });
        self.arm_existing_queue_edit_expiries(&handle);

        lock(&self.inner.handles).insert(chat_id.to_string(), handle.clone());
        drop(opening);
        self.refresh_connectivity();
        self.spawn_worker(chat_task(
            self.clone(),
            Arc::downgrade(&handle),
            changed_rx,
            commands_rx,
        ));
        self.evict_over_budget();
        Ok(handle)
    }

    pub(crate) fn replace_rebased_doc(
        &self,
        chat_id: &str,
        rebased: SessionDoc,
    ) -> Result<Arc<ChatDocHandle>, EngineError> {
        let bytes = rebased.export_snapshot()?;
        let existing = lock(&self.inner.handles).get(chat_id).cloned();
        let cursor = existing
            .as_ref()
            .and_then(|h| h.persistence.as_ref().map(|p| p.cursor()))
            .unwrap_or(0);
        self.inner.store.save_base_snapshot(
            chat_id,
            &bytes,
            cursor,
            crate::chat_persistence::CHAT2_DOC_EPOCH,
        )?;
        let Some(handle) = existing else {
            return self.open_local(chat_id);
        };

        // Swap the SessionDoc inside the existing ChatDocHandle so active WatchDocMessages,
        // WatchQueue, WatchWaitingMessages, and chat_task subscriptions keep flowing seamlessly.
        let next_doc = Arc::new(rebased);
        let watched = handle.messages_tx.receiver_count() > 0;
        next_doc.set_keep_read_cache(watched);
        let next_sub = Self::attach_doc_subscription(
            &next_doc,
            &handle.dirty_roots,
            &handle.transcript_history,
            &handle.messages_tx,
            &handle.persistence,
            &handle.commands_tx,
            &handle.changed_tx,
        );
        {
            let _import = lock(&handle.transcript_import);
            *write_lock(&handle.doc) = next_doc.clone();
            *lock(&handle.sub) = next_sub;
            *lock(&handle.transcript_history) = Default::default();
            handle.snapshot_bytes.store(bytes.len(), Ordering::Relaxed);
            if let Some(persistence) = &handle.persistence {
                persistence.replace_doc(&next_doc);
            }
            if handle.messages_tx.receiver_count() > 0 {
                handle.publish_messages_locked();
            } else {
                handle.mirror_dirty.store(true, Ordering::Release);
            }
        }
        handle.publish_queue();
        handle
            .dirty_roots
            .fetch_or(DIRTY_MESSAGES | DIRTY_QUEUE | DIRTY_COMMANDS, Ordering::AcqRel);
        handle.commands_tx.send_modify(|v| *v = v.wrapping_add(1));
        handle.changed_tx.send_modify(|v| *v = v.wrapping_add(1));
        Ok(handle)
    }

    pub fn spawn_transcript_salvage(&self, journals_dir: std::path::PathBuf) {
        let host = self.clone();
        self.spawn_worker(async move {
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            let Some(ws) = host.workspace() else { return };
            let chats: Vec<zeronium_proto::Chat> = ws.watch_chats().borrow().clone();
            for chat in chats {
                if chat.device_id != host.inner.config.device_id {
                    continue;
                }
                if chat.room_gen.unwrap_or(1) < 2 {
                    continue;
                }
                let journal = journals_dir.join(format!("{}.jsonl", chat.id));
                let journaled = tokio::task::spawn_blocking(move || {
                    std::fs::metadata(&journal)
                        .map(|m| m.len() > 0)
                        .unwrap_or(false)
                })
                .await
                .unwrap_or(false);
                if !journaled {
                    continue;
                }
                if let Err(err) = host.salvage_chat_transcript(&chat.id).await {
                    tracing::warn!(chat = %chat.id, error = %err, "transcript salvage failed");
                }
            }
        });
    }

    async fn salvage_chat_transcript(&self, chat_id: &str) -> Result<(), String> {
        let rollback_id = format!("{chat_id}.pre-chat2");
        let store = self.inner.store.clone();
        let chat_id_owned = chat_id.to_owned();
        let rollback_id_owned = rollback_id.clone();
        let candidate = tokio::task::spawn_blocking(move || -> Result<Option<(Vec<u8>, Vec<SessionMessageEntry>)>, String> {
            let has_rollback = store
                .has_snapshot(&rollback_id_owned)
                .map_err(|e| e.to_string())?;
            let has_main = store
                .has_snapshot(&chat_id_owned)
                .map_err(|e| e.to_string())?;
            let epoch = if has_main {
                store
                    .snapshot_epoch(&chat_id_owned)
                    .map_err(|e| e.to_string())?
            } else {
                0
            };
            if !has_rollback && (!has_main || epoch >= crate::chat_persistence::CHAT2_DOC_EPOCH) {
                return Ok(None);
            }
            let stored = if has_main {
                store
                    .load_snapshot_with_cursor(&chat_id_owned)
                    .map_err(|e| e.to_string())?
            } else {
                None
            };
            if let Some((bytes, _, _epoch)) = &stored {
                let raw = loro::LoroDoc::new();
                raw.import(bytes).map_err(|e| e.to_string())?;
                if raw.get_list("messages").len() > 0 {
                    return Ok(None);
                }
            }
            let source = if has_rollback {
                store
                    .load_snapshot(&rollback_id_owned)
                    .map_err(|e| e.to_string())?
            } else {
                None
            }
            .or_else(|| {
                stored
                    .filter(|(_, _, epoch)| *epoch < crate::chat_persistence::CHAT2_DOC_EPOCH)
                    .map(|(bytes, _, _)| bytes)
            });
            let Some(bytes) = source else {
                return Ok(None);
            };
            let raw = loro::LoroDoc::new();
            raw.import(&bytes).map_err(|e| e.to_string())?;
            if raw.get_list("messages").len() == 0 {
                return Ok(None);
            }
            let fat = SessionDoc::from_doc(raw);
            let rebuilt =
                zeronium_doc::rebuild::rebuild_thin_doc(&fat).map_err(|e| e.to_string())?;
            let entries = rebuilt.doc.read_entries().map_err(|e| e.to_string())?;
            if entries.is_empty() {
                return Ok(None);
            }
            Ok(Some((bytes, entries)))
        })
        .await
        .map_err(|e| e.to_string())??;
        let Some((bytes, entries)) = candidate else {
            return Ok(());
        };
        let handle = self.open(chat_id).map_err(|e| e.to_string())?;
        if handle.doc().doc().get_list("messages").len() > 0 {
            return Ok(());
        }
        if !self.inner.store.has_snapshot(&rollback_id).unwrap_or(false) {
            let _ = self.inner.store.save_snapshot(&rollback_id, &bytes);
        }
        let _drain = handle.drain_lock.lock().await;
        let _import = lock(&handle.transcript_import);
        if handle.has_external_doc_refs()
            || !handle
                .doc()
                .read_entries()
                .map_err(|e| e.to_string())?
                .is_empty()
        {
            return Err("doc gained entries mid-salvage; aborted".into());
        }
        for entry in &entries {
            handle
                .doc()
                .push_message(entry)
                .map_err(|e| e.to_string())?;
        }
        tracing::info!(chat = %chat_id, entries = entries.len(),
            "transcript salvaged");
        Ok(())
    }

    fn evict_over_budget(&self) -> bool {
        let _opening = lock(&self.inner.opening);
        let mut by_age: Vec<(i64, String)> = {
            let handles = lock(&self.inner.handles);
            handles
                .values()
                .map(|h| (h.last_access.load(Ordering::Relaxed), h.chat_id.clone()))
                .collect()
        };
        by_age.sort_unstable();
        for (_, chat_id) in by_age {
            let (count, estimate) = {
                let handles = lock(&self.inner.handles);
                (
                    handles.len(),
                    handles
                        .values()
                        .map(|h| h.resident_estimate())
                        .sum::<usize>(),
                )
            };
            if count <= WARM_DOC_CAP && estimate <= zeronium_doc::DOC_LRU_BYTE_BUDGET {
                return false;
            }
            let evicted = {
                let mut handles = lock(&self.inner.handles);
                match handles.get(&chat_id) {
                    Some(handle) if !self.pinned(handle) && Arc::strong_count(handle) == 1 => {
                        handles.remove(&chat_id)
                    }
                    _ => None,
                }
            };
            if let Some(handle) = evicted {
                self.save_snapshot_compacted(&handle);
                tracing::debug!(chat = %handle.chat_id, "doc evicted (LRU)");
            }
        }
        let handles = lock(&self.inner.handles);
        handles.len() > WARM_DOC_CAP
            || handles.values().map(|h| h.resident_estimate()).sum::<usize>()
                > zeronium_doc::DOC_LRU_BYTE_BUDGET
    }

    fn pinned(&self, handle: &Arc<ChatDocHandle>) -> bool {
        if handle.messages_tx.receiver_count() > 0 || handle.queue_tx.receiver_count() > 0 {
            return true;
        }
        if handle.has_external_doc_refs() {
            return true;
        }
        if self.is_host(&handle.chat_id) {
            let is_processed = |id: &str| self.inner.store.is_processed(id).unwrap_or(false);
            match handle.doc().read_commands() {
                Ok(commands) => commands
                    .iter()
                    .any(|c| c.status == SessionCommandStatus::Pending && !is_processed(&c.id)),
                Err(_) => true,
            }
        } else {
            false
        }
    }

    pub fn watch_transfers(&self) -> watch::Receiver<Vec<zeronium_proto::TransferProgress>> {
        self.inner.transfers.subscribe()
    }

    fn transfer_progress_set(&self, upload_id: &str, file_name: &str, done: u64, total: u64) {
        self.inner.transfers.send_modify(|list| {
            match list.iter_mut().find(|t| t.upload_id == upload_id) {
                Some(t) => {
                    t.done = done;
                    t.total = total;
                }
                None => list.push(zeronium_proto::TransferProgress {
                    upload_id: upload_id.to_string(),
                    file_name: file_name.to_string(),
                    done,
                    total,
                }),
            }
        });
    }

    fn transfer_progress_clear(&self, upload_id: &str) {
        self.inner.transfers.send_modify(|list| {
            list.retain(|t| t.upload_id != upload_id);
        });
    }

    pub fn watch_connectivity(&self) -> watch::Receiver<zeronium_proto::Connectivity> {
        let tx = self
            .inner
            .connectivity
            .get_or_init(|| watch::channel(self.compute_connectivity()).0);
        tx.subscribe()
    }

    fn refresh_connectivity(&self) {
        if let Some(tx) = self.inner.connectivity.get() {
            let next = self.compute_connectivity();
            tx.send_if_modified(|cur| {
                if *cur == next {
                    false
                } else {
                    *cur = next;
                    true
                }
            });
        }
    }

    fn compute_connectivity(&self) -> zeronium_proto::Connectivity {
        use zeronium_proto::{ChatConnectivity, ChatSyncState, Connectivity, ConnectivityState};
        let workspace = self.workspace();
        let peer_sync = lock(&self.inner.peer_doc_sync).clone();
        let mut handles: Vec<Arc<ChatDocHandle>> =
            lock(&self.inner.handles).values().cloned().collect();
        handles.sort_by(|a, b| a.chat_id.cmp(&b.chat_id));
        let chats = handles
            .into_iter()
            .map(|handle| {
                let host = self.remote_host_for(&handle.chat_id);
                let (sync_state, connected) = match host.as_deref() {
                    None => (ChatSyncState::Local, true),
                    Some(target) => match &peer_sync {
                        Some(sync) => (
                            sync.chat_sync_state(target, &handle.chat_id),
                            sync.chat_connected(target, &handle.chat_id),
                        ),
                        None => {
                            let live = workspace.as_ref().is_some_and(|w| {
                                w.peer_liveness(target) == zeronium_rpc::PeerLiveness::Live
                            });
                            let state = if live {
                                ChatSyncState::Synced
                            } else {
                                ChatSyncState::Offline
                            };
                            (state, live)
                        }
                    },
                };
                ChatConnectivity {
                    sync_state,
                    chat_id: handle.chat_id.clone(),
                    connected,
                    delivery_live: connected,
                    pending_pushes: 0,
                }
            })
            .collect();
        let state = if zeronium_sync::wake::path_is_offline() {
            ConnectivityState::Offline
        } else {
            ConnectivityState::Connected
        };
        Connectivity {
            state,
            retry_at_ms: 0,
            last_failure: None,
            chats,
        }
    }

    pub fn open_chat_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = lock(&self.inner.handles).keys().cloned().collect();
        ids.sort();
        ids
    }

    pub fn chat_sync_state(&self, chat_id: &str) -> zeronium_proto::ChatSyncState {
        use zeronium_proto::ChatSyncState as S;
        match self.remote_host_for(chat_id) {
            None => S::Local,
            Some(target) => {
                if let Some(sync) = lock(&self.inner.peer_doc_sync).clone() {
                    return sync.chat_sync_state(&target, chat_id);
                }
                if self.workspace().is_some_and(|w| {
                    w.peer_liveness(&target) == zeronium_rpc::PeerLiveness::Live
                }) {
                    S::Synced
                } else {
                    S::Offline
                }
            }
        }
    }

    pub fn sync_resources(&self) -> serde_json::Value {
        let handles = lock(&self.inner.handles);
        let mut views = 0u64;
        let mut writers = 0u64;
        for h in handles.values() {
            if h.messages_tx.receiver_count() > 0 || h.queue_tx.receiver_count() > 0 {
                views += 1;
            }
            if h.writers.load(Ordering::Acquire) > 0 {
                writers += 1;
            }
        }
        #[cfg(target_os = "linux")]
        let open_fds = std::fs::read_dir("/proc/self/fd")
            .ok()
            .map(|fds| fds.count());
        #[cfg(not(target_os = "linux"))]
        let open_fds: Option<usize> = None;
        #[cfg(unix)]
        let fd_limit = unsafe {
            let mut limit: libc::rlimit = std::mem::zeroed();
            (libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) == 0).then_some(limit.rlim_cur as u64)
        };
        #[cfg(not(unix))]
        let fd_limit: Option<u64> = None;
        serde_json::json!({
            "openDocuments": handles.len(),
            "documentLoads": self.inner.document_loads.load(Ordering::Relaxed),
            "retainedBy": { "views": views, "writers": writers },
            "openFileDescriptors": open_fds,
            "fileDescriptorLimit": fd_limit,
        })
    }

    pub fn purge_chat(&self, chat_id: &str) {
        let removed = lock(&self.inner.handles).remove(chat_id);
        drop(removed);
        if let Err(err) = self.inner.store.delete_snapshot(chat_id) {
            tracing::warn!(chat = %chat_id, error = %err, "snapshot delete failed");
        }
    }

    pub fn queue_command(
        &self,
        chat_id: &str,
        payload: SessionCommandPayload,
    ) -> Result<String, EngineError> {
        self.queue_command_with_transfers(chat_id, payload, Vec::new())
    }

    pub(crate) fn pending_input(&self, chat_id: &str) -> Result<Option<String>, EngineError> {
        let handle = self.open(chat_id)?;
        let entries = handle.doc().read_entries_shared()?;
        Ok(entries.iter().rev().flat_map(|e| e.parts.iter().rev()).find_map(|part| match part {
            zeronium_doc::MessagePart::Input { request_id, resolved: false, .. } => Some(request_id.clone()),
            _ => None,
        }))
    }

    pub(crate) fn mark_sent_by(&self, chat_id: &str, id: &str, by: serde_json::Value) -> Result<(), EngineError> {
        self.open(chat_id)?.doc().mark_sent_by(id, by)?;
        Ok(())
    }

    pub fn queue_command_with_transfers(
        &self,
        chat_id: &str,
        payload: SessionCommandPayload,
        transfers: Vec<crate::uploads::AttachmentTransfer>,
    ) -> Result<String, EngineError> {
        tracing::debug!(target: "first_word", chat = %chat_id, "queue command");
        let handle = self.open(chat_id)?;
        let id = new_id();
        let now = now_ms();
        let based_on = handle.doc().read_entries_shared()?.last().map(|m| CommandBasedOn {
            turn_id: Some(m.id.clone()),
            frontier: None,
        });
        let is_message = matches!(
            payload,
            SessionCommandPayload::Run { .. } | SessionCommandPayload::Steer { .. }
        );
        let entry = SessionCommandEntry {
            id: id.clone(),
            payload,
            issued_by: self.inner.config.device_id.clone(),
            issued_at: now,
            based_on,
            expires_at: Some(now + self.command_ttl(chat_id)),
            status: SessionCommandStatus::Pending,
            resolution: None,
        };
        handle.doc().queue_command(&entry)?;
        if is_message {
            self.unarchive_on_send(chat_id);
        }
        self.nudge_remote_host(chat_id);
        self.spawn_command_delivery(chat_id, entry, transfers);
        Ok(id)
    }

    fn command_ttl(&self, _chat_id: &str) -> i64 {
        zeronium_doc::COMMAND_DEFAULT_TTL_MS
    }

    pub fn waiting_messages(
        &self,
        chat_id: &str,
    ) -> Result<Vec<zeronium_proto::WaitingMessage>, EngineError> {
        let handle = self.open(chat_id)?;
        let commands = handle.doc().read_commands()?;
        // A send that every attempt failed to deliver (rejected, or expired before the host took
        // it) never reaches the transcript, so it is reported here with its reason; otherwise the
        // sender would keep showing it as "sending" forever. Any pending or applied attempt for the
        // same message means it is still on its way (a retry re-issues a dead one).
        let mut on_its_way: HashSet<&str> = HashSet::new();
        let mut dead: HashMap<&str, &SessionCommandEntry> = HashMap::new();
        for c in &commands {
            let Some(message_id) = sent_message_id(c) else {
                continue;
            };
            match c.status {
                SessionCommandStatus::Pending | SessionCommandStatus::Applied => {
                    on_its_way.insert(message_id);
                }
                SessionCommandStatus::Rejected | SessionCommandStatus::Expired => {
                    let latest = dead.entry(message_id).or_insert(c);
                    if c.issued_at > latest.issued_at {
                        *latest = c;
                    }
                }
                SessionCommandStatus::Superseded | SessionCommandStatus::Cancelled => {}
            }
        }
        let candidates: Vec<(&SessionCommandEntry, Option<String>)> = commands
            .iter()
            .filter(|c| {
                matches!(
                    c.payload,
                    SessionCommandPayload::Run { .. } | SessionCommandPayload::Steer { .. }
                )
            })
            .filter_map(|c| match c.status {
                SessionCommandStatus::Pending => Some((c, None)),
                SessionCommandStatus::Rejected | SessionCommandStatus::Expired => {
                    let id = sent_message_id(c)?;
                    (!on_its_way.contains(id)
                        && dead.get(id).is_some_and(|latest| latest.id == c.id))
                    .then(|| (c, Some(undelivered_reason(c))))
                }
                _ => None,
            })
            .collect();
        let (landed, newest): (HashSet<String>, i64) = if candidates.is_empty() {
            Default::default()
        } else {
            let entries = handle.doc().read_entries_shared().unwrap_or_default();
            let newest = entries.iter().map(|entry| entry.created_at).max().unwrap_or(0);
            (entries.iter().map(|entry| entry.id.clone()).collect(), newest)
        };
        let waiting = candidates
            .into_iter()
            .filter_map(|(c, failure)| {
                let message_id = sent_message_id(c);
                if message_id.is_some_and(|id| landed.contains(id)) {
                    return None;
                }
                // The chat went on without it (a later message was answered): it no longer
                // belongs at the end of the transcript.
                if failure.is_some() && newest > c.issued_at {
                    return None;
                }
                let prompt = match &c.payload {
                    SessionCommandPayload::Run { request, .. } => request.prompt.clone(),
                    SessionCommandPayload::Steer { prompt, .. } => prompt.clone(),
                    _ => return None,
                };
                Some(zeronium_proto::WaitingMessage {
                    expires_at: Some(c.effective_expiry()),
                    id: c.id.clone(),
                    chat_id: chat_id.to_string(),
                    message_id: message_id.map(str::to_owned),
                    prompt,
                    issued_by: c.issued_by.clone(),
                    sent_at: c.issued_at,
                    held: false,
                    failure,
                })
            })
            .collect();
        Ok(waiting)
    }

    pub fn watch_waiting_messages(&self, chat_id: &str) -> Result<watch::Receiver<u64>, EngineError> {
        let handle = self.open(chat_id)?;
        Ok(handle.changes.clone())
    }

    fn spawn_row_transfers(
        &self,
        chat_id: &str,
        transfers: Vec<crate::uploads::AttachmentTransfer>,
    ) {
        if transfers.is_empty() {
            return;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let host = self.clone();
        let chat = chat_id.to_string();
        self.spawn_worker_on(&runtime, async move {
            if host.remote_host_for(&chat).is_some() {
                host.deliver_attachments(&chat, &transfers).await;
            }
        });
    }

    fn unarchive_on_send(&self, chat_id: &str) {
        let Some(workspace) = self.workspace() else {
            return;
        };
        match workspace.chat(chat_id) {
            Ok(Some(chat)) if chat.archived => {
                if let Err(err) = workspace.set_chat_archived(chat_id, false) {
                    tracing::warn!(chat = %chat_id, error = %err, "unarchive on send failed");
                }
            }
            _ => {}
        }
    }

    pub fn queue_message(
        &self,
        chat_id: &str,
        text: &str,
        attachments: Vec<String>,
    ) -> Result<String, EngineError> {
        self.queue_message_with_behavior(chat_id, text, attachments, false)
    }

    pub fn queue_message_with_behavior(
        &self,
        chat_id: &str,
        text: &str,
        attachments: Vec<String>,
        hold_for_turn_end: bool,
    ) -> Result<String, EngineError> {
        self.queue_message_with_transfers(
            chat_id,
            text,
            attachments,
            hold_for_turn_end,
            Vec::new(),
        )
    }

    pub fn queue_message_with_transfers(
        &self,
        chat_id: &str,
        text: &str,
        attachments: Vec<String>,
        hold_for_turn_end: bool,
        transfers: Vec<crate::uploads::AttachmentTransfer>,
    ) -> Result<String, EngineError> {
        self.queue_message_with_config(
            chat_id,
            text,
            attachments,
            hold_for_turn_end,
            transfers,
            None,
        )
    }

    pub fn queue_message_with_config(
        &self,
        chat_id: &str,
        text: &str,
        attachments: Vec<String>,
        hold_for_turn_end: bool,
        transfers: Vec<crate::uploads::AttachmentTransfer>,
        config: Option<zeronium_proto::ChatConfig>,
    ) -> Result<String, EngineError> {
        let handle = self.open(chat_id)?;
        let id = new_id();
        let item = QueuedMessage {
            id: id.clone(),
            text: queued_row_text(text, !attachments.is_empty()).to_string(),
            attachments,
            hold_for_turn_end,
            issued_by: self.inner.config.device_id.clone(),
            issued_at: now_ms(),
            edited_at: None,
            delivery_gate: None,
            config,
        };
        handle.doc().push_queued(&item)?;
        handle.publish_queue();
        self.spawn_row_transfers(chat_id, transfers);
        self.unarchive_on_send(chat_id);
        self.nudge_remote_host(chat_id);
        Ok(id)
    }

    pub fn update_queued_message(
        &self,
        chat_id: &str,
        id: &str,
        text: &str,
    ) -> Result<bool, EngineError> {
        let handle = self.open(chat_id)?;
        let changed = handle.doc().set_queued_text(id, text, now_ms())?;
        if changed {
            handle.publish_queue();
        }
        Ok(changed)
    }

    pub fn move_queued_message(
        &self,
        chat_id: &str,
        id: &str,
        to_index: usize,
    ) -> Result<bool, EngineError> {
        let handle = self.open(chat_id)?;
        let changed = handle.doc().move_queued(id, to_index)?;
        if changed {
            handle.publish_queue();
        }
        Ok(changed)
    }

    pub async fn remove_queued_message(
        &self,
        chat_id: &str,
        id: &str,
    ) -> Result<bool, EngineError> {
        if !self.is_host(chat_id) {
            return Err(EngineError::Other(format!(
                "device {} does not host chat {chat_id}",
                self.inner.config.device_id
            )));
        }
        let handle = self.open(chat_id)?;
        let _drain = handle.drain_lock.lock().await;
        let removed = handle.doc().remove_queued(id)?;
        if removed {
            handle.publish_queue();
        }
        Ok(removed)
    }

    pub async fn begin_queued_message_edit(
        &self,
        chat_id: &str,
        id: &str,
        owner_device_id: &str,
        owner_instance_id: &str,
    ) -> Result<BeginQueueEditOutcome, EngineError> {
        if !self.is_host(chat_id) {
            return Err(EngineError::Other(format!(
                "device {} does not host chat {chat_id}",
                self.inner.config.device_id
            )));
        }
        let handle = self.open(chat_id)?;
        let _drain = handle.drain_lock.lock().await;
        let now = now_ms();
        let Some(item) = handle
            .doc()
            .read_queue()?
            .into_iter()
            .find(|item| item.id == id)
        else {
            return Ok(BeginQueueEditOutcome::Missing);
        };
        if let Some(QueueDeliveryGate::Editing {
            owner_device_id: held_device,
            owner_instance_id: held_instance,
            expires_at_ms,
            ..
        }) = &item.delivery_gate
            && *expires_at_ms > now
            && !(held_device == owner_device_id && held_instance == owner_instance_id)
        {
            return Ok(BeginQueueEditOutcome::Locked {
                owner_device_id: held_device.clone(),
                expires_at_ms: *expires_at_ms,
            });
        }

        let lease_id = new_id();
        let expires_at_ms = now + QUEUE_EDIT_LEASE_MS;
        let gate = QueueDeliveryGate::Editing {
            lease_id: lease_id.clone(),
            owner_device_id: owner_device_id.to_string(),
            owner_instance_id: owner_instance_id.to_string(),
            acquired_at_ms: now,
            expires_at_ms,
            base_text_hash: queue_text_hash(&item.text),
        };
        let base_text_hash = queue_text_hash(&item.text);
        if !handle.doc().set_queued_delivery_gate(id, Some(&gate))? {
            return Ok(BeginQueueEditOutcome::Missing);
        }
        handle.publish_queue();
        self.save_snapshot(&handle);
        self.arm_queue_edit_expiry(&handle, id, &lease_id, expires_at_ms);
        Ok(BeginQueueEditOutcome::Acquired {
            lease_id,
            text: item.text,
            attachments: item.attachments,
            base_text_hash,
            expires_at_ms,
        })
    }

    pub async fn renew_queued_message_edit(
        &self,
        chat_id: &str,
        id: &str,
        lease_id: &str,
    ) -> Result<RenewQueueEditOutcome, EngineError> {
        if !self.is_host(chat_id) {
            return Err(EngineError::Other(format!(
                "device {} does not host chat {chat_id}",
                self.inner.config.device_id
            )));
        }
        let handle = self.open(chat_id)?;
        let _drain = handle.drain_lock.lock().await;
        let now = now_ms();
        let Some(item) = handle
            .doc()
            .read_queue()?
            .into_iter()
            .find(|item| item.id == id)
        else {
            return Ok(RenewQueueEditOutcome::Missing);
        };
        let QueueDeliveryGate::Editing {
            lease_id: current,
            owner_device_id,
            owner_instance_id,
            acquired_at_ms,
            expires_at_ms,
            base_text_hash,
        } = item
            .delivery_gate
            .unwrap_or(QueueDeliveryGate::ReviewRequired {
                previous_lease_id: String::new(),
                owner_device_id: String::new(),
                since_ms: now,
                base_text_hash: String::new(),
            })
        else {
            return Ok(RenewQueueEditOutcome::Lost);
        };
        if current != lease_id || expires_at_ms <= now {
            if current == lease_id && expires_at_ms <= now {
                let review = QueueDeliveryGate::ReviewRequired {
                    previous_lease_id: current,
                    owner_device_id,
                    since_ms: now,
                    base_text_hash,
                };
                let _ = handle.doc().set_queued_delivery_gate(id, Some(&review));
                handle.publish_queue();
                self.save_snapshot(&handle);
            }
            return Ok(RenewQueueEditOutcome::Lost);
        }
        let expires_at_ms = now + QUEUE_EDIT_LEASE_MS;
        let renewed = QueueDeliveryGate::Editing {
            lease_id: current,
            owner_device_id,
            owner_instance_id,
            acquired_at_ms,
            expires_at_ms,
            base_text_hash,
        };
        if !handle.doc().set_queued_delivery_gate(id, Some(&renewed))? {
            return Ok(RenewQueueEditOutcome::Missing);
        }
        handle.publish_queue();
        self.arm_queue_edit_expiry(&handle, id, lease_id, expires_at_ms);
        Ok(RenewQueueEditOutcome::Renewed { expires_at_ms })
    }

    pub async fn finish_queued_message_edit(
        &self,
        chat_id: &str,
        id: &str,
        lease_id: &str,
        action: FinishQueueEditAction,
        text: Option<&str>,
        expected_text_hash: Option<&str>,
    ) -> Result<FinishQueueEditOutcome, EngineError> {
        self.finish_queued_message_edit_with_attachments(
            chat_id,
            id,
            lease_id,
            action,
            text,
            expected_text_hash,
            None,
        )
        .await
    }

    pub async fn finish_queued_message_edit_with_attachments(
        &self,
        chat_id: &str,
        id: &str,
        lease_id: &str,
        action: FinishQueueEditAction,
        text: Option<&str>,
        expected_text_hash: Option<&str>,
        attachments: Option<&[String]>,
    ) -> Result<FinishQueueEditOutcome, EngineError> {
        if !self.is_host(chat_id) {
            return Err(EngineError::Other(format!(
                "device {} does not host chat {chat_id}",
                self.inner.config.device_id
            )));
        }
        if action == FinishQueueEditAction::Commit
            && (text.is_none() || expected_text_hash.is_none())
        {
            return Err(EngineError::Other(
                "commit requires text and expectedTextHash".into(),
            ));
        }
        let handle = self.open(chat_id)?;
        let outcome = {
            let _drain = handle.drain_lock.lock().await;
            let Some(item) = handle
                .doc()
                .read_queue()?
                .into_iter()
                .find(|item| item.id == id)
            else {
                return Ok(FinishQueueEditOutcome::Missing);
            };
            let (current_lease, base_text_hash) = match &item.delivery_gate {
                Some(QueueDeliveryGate::Editing {
                    lease_id,
                    base_text_hash,
                    ..
                }) => (lease_id, base_text_hash),
                Some(QueueDeliveryGate::ReviewRequired {
                    previous_lease_id,
                    base_text_hash,
                    ..
                }) => (previous_lease_id, base_text_hash),
                None => return Ok(FinishQueueEditOutcome::Lost),
            };
            if current_lease != lease_id {
                return Ok(FinishQueueEditOutcome::Lost);
            }
            if action == FinishQueueEditAction::Commit
                && (expected_text_hash != Some(base_text_hash.as_str())
                    || queue_text_hash(&item.text) != *base_text_hash)
            {
                return Ok(FinishQueueEditOutcome::Conflict {
                    current_text: item.text,
                });
            }

            let replacement = match action {
                FinishQueueEditAction::Commit => Some(queued_row_text(
                    text.unwrap_or_default(),
                    attachments.map_or(!item.attachments.is_empty(), |kept| !kept.is_empty()),
                )),
                FinishQueueEditAction::Cancel | FinishQueueEditAction::ReleaseUnchanged => None,
                FinishQueueEditAction::Discard => Some(""),
            };
            if !handle.doc().finish_queued_edit_with_attachments(
                id,
                replacement,
                if action == FinishQueueEditAction::Commit {
                    attachments
                } else {
                    None
                },
                now_ms(),
            )? {
                return Ok(FinishQueueEditOutcome::Missing);
            }
            handle.publish_queue();
            self.save_snapshot(&handle);
            match action {
                FinishQueueEditAction::Commit => FinishQueueEditOutcome::Committed,
                FinishQueueEditAction::Cancel => FinishQueueEditOutcome::Cancelled,
                FinishQueueEditAction::Discard => FinishQueueEditOutcome::Discarded,
                FinishQueueEditAction::ReleaseUnchanged => FinishQueueEditOutcome::Released,
            }
        };
        self.drain_queue(&handle).await;
        Ok(outcome)
    }

    fn arm_existing_queue_edit_expiries(&self, handle: &Arc<ChatDocHandle>) {
        let Ok(queue) = handle.doc().read_queue() else {
            return;
        };
        for item in queue {
            if let Some(QueueDeliveryGate::Editing {
                lease_id,
                expires_at_ms,
                ..
            }) = item.delivery_gate
            {
                self.arm_queue_edit_expiry(handle, &item.id, &lease_id, expires_at_ms);
            }
        }
    }

    fn arm_queue_edit_expiry(
        &self,
        handle: &Arc<ChatDocHandle>,
        id: &str,
        lease_id: &str,
        expires_at_ms: i64,
    ) {
        let delay_ms = expires_at_ms.saturating_sub(now_ms()).max(0) as u64;
        let host = self.clone();
        let handle = handle.clone();
        let id = id.to_string();
        let lease_id = lease_id.to_string();
        self.spawn_worker(async move {
            tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
            host.expire_queued_message_edit(&handle, &id, &lease_id, expires_at_ms)
                .await;
        });
    }

    async fn expire_queued_message_edit(
        &self,
        handle: &Arc<ChatDocHandle>,
        id: &str,
        lease_id: &str,
        scheduled_expires_at_ms: i64,
    ) {
        let changed = {
            let _drain = handle.drain_lock.lock().await;
            let Ok(queue) = handle.doc().read_queue() else {
                return;
            };
            let Some(item) = queue.into_iter().find(|item| item.id == id) else {
                return;
            };
            let Some(QueueDeliveryGate::Editing {
                lease_id: current_lease_id,
                owner_device_id,
                expires_at_ms,
                base_text_hash,
                ..
            }) = item.delivery_gate
            else {
                return;
            };
            if current_lease_id != lease_id
                || expires_at_ms != scheduled_expires_at_ms
                || expires_at_ms > now_ms()
            {
                return;
            }
            let review = QueueDeliveryGate::ReviewRequired {
                previous_lease_id: current_lease_id,
                owner_device_id,
                since_ms: now_ms(),
                base_text_hash,
            };
            let Ok(changed) = handle.doc().set_queued_delivery_gate(id, Some(&review)) else {
                return;
            };
            if changed {
                handle.publish_queue();
                self.save_snapshot(handle);
            }
            changed
        };
        if changed {
            self.drain_queue(handle).await;
        }
    }

    pub async fn send_queued_now(&self, chat_id: &str, id: &str) -> Result<bool, EngineError> {
        if !self.is_host(chat_id) {
            return Err(EngineError::Other(format!(
                "device {} does not host chat {chat_id}",
                self.inner.config.device_id
            )));
        }
        let handle = self.open(chat_id)?;
        let _drain = handle.drain_lock.lock().await;
        let Some(candidate) = handle
            .doc()
            .read_queue()?
            .into_iter()
            .find(|item| item.id == id)
        else {
            return Ok(false);
        };
        if candidate.delivery_gate.is_some() {
            return Err(EngineError::Other(
                "queued message is blocked for editing or review".into(),
            ));
        }
        let Some(item) = handle.doc().take_queued(id)? else {
            return Ok(false);
        };
        let was_paused = handle.queue_paused.swap(false, Ordering::AcqRel);
        handle.publish_queue();
        if let Err(err) = self
            .dispatch_queued(&handle, &item, QueueSend::Interrupt)
            .await
        {
            if was_paused {
                handle.queue_paused.store(true, Ordering::Release);
            }
            let _ = handle.doc().insert_queued(0, &item);
            handle.publish_queue();
            return Err(err);
        }
        Ok(true)
    }

    pub async fn steer_queued_now(&self, chat_id: &str, id: &str) -> Result<bool, EngineError> {
        if !self.is_host(chat_id) {
            return Err(EngineError::Other(format!(
                "device {} does not host chat {chat_id}",
                self.inner.config.device_id
            )));
        }
        let handle = self.open(chat_id)?;
        let _drain = handle.drain_lock.lock().await;
        let Some(candidate) = handle
            .doc()
            .read_queue()?
            .into_iter()
            .find(|item| item.id == id)
        else {
            return Ok(false);
        };
        if !self.missing_row_attachments(&candidate).is_empty() {
            return Err(EngineError::Other(
                "this message's images are still uploading".into(),
            ));
        }
        if candidate.delivery_gate.is_some() {
            return Err(EngineError::Other(
                "queued message is blocked for editing or review".into(),
            ));
        }
        if self.sessions().is_some_and(|sessions| {
            sessions.defers_to_turn_end(chat_id, None)
                || candidate
                    .config
                    .as_ref()
                    .is_some_and(|cfg| !sessions.live_run_matches_config(chat_id, cfg))
        }) {
            let Some(item) = handle.doc().take_queued(id)? else {
                return Ok(false);
            };
            handle
                .doc()
                .insert_queued(handle.steer_slot(&item.id)?, &item)?;
            handle.queue_paused.store(false, Ordering::Release);
            handle.publish_queue();
            return Ok(true);
        }
        let Some(item) = handle.doc().take_queued(id)? else {
            return Ok(false);
        };
        let was_paused = handle.queue_paused.swap(false, Ordering::AcqRel);
        handle.publish_queue();
        if let Err(err) = self.dispatch_queued(&handle, &item, QueueSend::Steer).await {
            if was_paused {
                handle.queue_paused.store(true, Ordering::Release);
            }
            let _ = handle.doc().insert_queued(0, &item);
            handle.publish_queue();
            return Err(err);
        }
        Ok(true)
    }

    pub async fn drain_queue(&self, handle: &Arc<ChatDocHandle>) {
        #[cfg(test)]
        handle.queue_drains.fetch_add(1, Ordering::Relaxed);
        let Some(sessions) = self.sessions() else {
            return;
        };
        if !self.is_host(&handle.chat_id) {
            return;
        }
        let _drain = handle.drain_lock.lock().await;
        if handle.queue_paused.load(Ordering::Acquire) {
            return;
        }
        loop {
            let Ok(Some(head)) = handle.doc().read_queue().map(|q| q.into_iter().next()) else {
                return;
            };
            match &head.delivery_gate {
                Some(QueueDeliveryGate::Editing {
                    lease_id,
                    owner_device_id,
                    expires_at_ms,
                    base_text_hash,
                    ..
                }) if *expires_at_ms <= now_ms() => {
                    let review = QueueDeliveryGate::ReviewRequired {
                        previous_lease_id: lease_id.clone(),
                        owner_device_id: owner_device_id.clone(),
                        since_ms: now_ms(),
                        base_text_hash: base_text_hash.clone(),
                    };
                    let _ = handle.doc().set_queued_delivery_gate(&head.id, Some(&review));
                    handle.publish_queue();
                    self.save_snapshot(handle);
                    return;
                }
                Some(QueueDeliveryGate::Editing {
                    lease_id,
                    expires_at_ms,
                    ..
                }) => {
                    self.arm_queue_edit_expiry(handle, &head.id, lease_id, *expires_at_ms);
                    return;
                }
                Some(QueueDeliveryGate::ReviewRequired { .. }) => return,
                None => {}
            }
            if sessions.turn_in_flight(&handle.chat_id) {
                return;
            }
            if sessions.holds_background_work(&handle.chat_id) {
                let effective_cfg = head.config.clone().or_else(|| {
                    self.workspace()
                        .and_then(|ws| ws.chat_config(&handle.chat_id))
                });
                if let Some(cfg) = effective_cfg
                    && sessions.config_requires_transport_restart(&handle.chat_id, cfg.harness, cfg.access)
                {
                    return;
                }
            }
            let missing = self.missing_row_attachments(&head);
            if !missing.is_empty() {
                tracing::info!(chat = %handle.chat_id, row = %head.id,
                    "queued row held: attachment bytes in transit");
                self.arm_attachment_wait(handle);
                return;
            }
            let send = QueueSend::NextTurn;
            let Ok(Some(item)) = handle.doc().take_queued(&head.id) else {
                return;
            };
            lock(&handle.steered_rows).retain(|row| row != &item.id);
            handle.publish_queue();
            if let Err(err) = self.dispatch_queued(handle, &item, send).await {
                tracing::warn!(chat = %handle.chat_id, error = %err, "queued send failed");
                handle.queue_paused.store(true, Ordering::Release);
                let _ = handle.doc().insert_queued(0, &item);
                handle.publish_queue();
                return;
            }
        }
    }

    pub(crate) async fn deliver_wake(
        &self,
        chat_id: &str,
        message_id: &str,
        text: &str,
    ) -> Result<bool, EngineError> {
        let Some(sessions) = self.sessions() else {
            return Ok(false);
        };
        if !self.is_host(chat_id) {
            return Err(EngineError::Other(format!("this device no longer hosts chat {chat_id}")));
        }
        let handle = self.open(chat_id)?;
        let _drain = handle.drain_lock.lock().await;
        if sessions.turn_in_flight(chat_id) {
            return Ok(false);
        }
        let item = QueuedMessage::new(message_id, text, self.inner.config.device_id.clone());
        self.dispatch_queued(&handle, &item, QueueSend::NextTurn).await?;
        Ok(true)
    }

    async fn await_earlier_prompts(
        &self,
        sessions: &SessionsEngine,
        handle: &Arc<ChatDocHandle>,
        stop_id: &str,
    ) {
        let started = tokio::time::Instant::now();
        loop {
            let bound = if sessions.turn_in_flight(&handle.chat_id) {
                std::time::Duration::from_secs(2)
            } else {
                std::time::Duration::from_secs(15)
            };
            if started.elapsed() >= bound {
                return;
            }
            let Ok(commands) = handle.doc().read_commands() else {
                return;
            };
            let Some(at) = commands.iter().position(|c| c.id == stop_id) else {
                return;
            };
            let earlier_prompt = commands[..at].iter().any(|c| {
                c.status == SessionCommandStatus::Pending
                    && matches!(
                        c.payload,
                        SessionCommandPayload::Run { .. } | SessionCommandPayload::Steer { .. }
                    )
            });
            if !earlier_prompt {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    async fn await_earlier_controls(&self, handle: &Arc<ChatDocHandle>, prompt_id: &str) {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
        while tokio::time::Instant::now() < deadline {
            let Ok(commands) = handle.doc().read_commands() else {
                return;
            };
            let Some(at) = commands.iter().position(|c| c.id == prompt_id) else {
                return;
            };
            let earlier_control = {
                let executing = lock(&self.inner.executing);
                commands[..at].iter().any(|c| {
                    c.status == SessionCommandStatus::Pending
                        && !matches!(
                            c.payload,
                            SessionCommandPayload::Run { .. } | SessionCommandPayload::Steer { .. }
                        )
                        && executing.contains(&c.id)
                })
            };
            if !earlier_control {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    async fn interrupt_and_pause_queue(
        &self,
        sessions: &SessionsEngine,
        handle: &Arc<ChatDocHandle>,
    ) -> Result<bool, EngineError> {
        let _drain = handle.drain_lock.lock().await;
        let delegated = sessions.stop_delegated(&handle.chat_id);
        for child in &delegated {
            crate::delegation::interrupt(self, child);
        }
        if !sessions.turn_in_flight(&handle.chat_id)
            && !sessions.holds_background_work(&handle.chat_id)
        {
            return Ok(!delegated.is_empty());
        }
        handle.queue_paused.store(true, Ordering::Release);
        self.cancel_held_sends(handle);
        match sessions.interrupt(&handle.chat_id).await {
            Ok(true) => Ok(true),
            Ok(false) => {
                handle.queue_paused.store(false, Ordering::Release);
                Ok(false)
            }
            Err(err) => {
                handle.queue_paused.store(false, Ordering::Release);
                Err(err)
            }
        }
    }

    fn cancel_held_sends(&self, handle: &Arc<ChatDocHandle>) {
        lock(&handle.held_sends).clear();
        lock(&handle.steered_rows).clear();
        handle.publish_queue();
    }

    async fn dispatch_queued(
        &self,
        handle: &Arc<ChatDocHandle>,
        item: &QueuedMessage,
        send: QueueSend,
    ) -> Result<(), EngineError> {
        let Some(sessions) = self.sessions() else {
            return Err(EngineError::Other("sessions engine not wired".into()));
        };
        let chat_id = &handle.chat_id;
        let message_id = item.id.clone();
        if !self.missing_row_attachments(item).is_empty() {
            return Err(EngineError::Other(
                "this message's images are still uploading".into(),
            ));
        }
        let mut attachments = item.attachments.clone();
        let held = lock(&handle.held_sends).remove(&item.id);
        let mut prompt = if held.is_some() {
            item.text.clone()
        } else {
            queued_message_prompt(&item.text, &attachments)
        };
        self.resolve_attachment_refs(&mut prompt, &mut attachments);
        if send == QueueSend::Steer
            && item
                .config
                .as_ref()
                .is_none_or(|cfg| sessions.live_run_matches_config(chat_id, cfg))
        {
            match sessions
                .steer_now(
                    chat_id,
                    &prompt,
                    attachments.clone(),
                    Some(message_id.clone()),
                    now_ms(),
                )
                .await?
            {
                SteerOutcome::Accepted => return Ok(()),
                SteerOutcome::DeferredByUpdate => {
                    return Err(EngineError::Other(
                        "agent update pending; the message remains queued".into(),
                    ));
                }
                SteerOutcome::NotSteerable => {}
            }
        }
        if send == QueueSend::Interrupt && sessions.turn_in_flight(chat_id) {
            sessions.stop_turn(chat_id).await?;
        }
        let previous = sessions.last_request(chat_id);
        let request = held.or_else(|| {
            self.request_from_chat_row(chat_id, &prompt)
                .map(|mut current| {
                    if let Some(previous) = &previous {
                        current.auto_approve = previous.auto_approve;
                        current.worktree = previous.worktree.clone();
                    }
                    current
                })
                .or(previous)
        });
        let Some(mut request) = request else {
            return Err(EngineError::Other(
                "no live run and no prior run config".into(),
            ));
        };
        if let Some(cfg) = &item.config {
            request.harness = Some(cfg.harness);
            request.model = cfg.model.clone();
            request.reasoning = cfg.reasoning;
            request.model_options = cfg.model_options.clone();
        }
        request.prompt = prompt;
        request.resume = None;
        request.attachments = attachments;
        let harness = self.harness_for_request(chat_id, &request);
        self.dispatch_with_source_context(&sessions, chat_id, harness, request, Some(message_id))
            .await?;
        if let Some(cfg) = &item.config
            && let Some(ws) = self.workspace()
        {
            let mut updated = ws.chat_config(chat_id).unwrap_or_else(|| cfg.clone());
            updated.harness = cfg.harness;
            updated.model = cfg.model.clone();
            updated.reasoning = cfg.reasoning;
            updated.model_options = cfg.model_options.clone();
            if let Err(err) = ws.set_chat_config(chat_id, &updated) {
                tracing::warn!(chat = %chat_id, error = %err, "queued row chat config update failed");
            }
        }
        Ok(())
    }

    fn nudge_remote_host(&self, chat_id: &str) {
        self.trigger_peer_sync(chat_id);
    }

    fn remote_host_for(&self, chat_id: &str) -> Option<String> {
        let workspace = self.workspace()?;
        let host_device = match workspace.chat(chat_id) {
            Ok(Some(chat)) => chat.device_id,
            _ => return None,
        };
        (host_device != self.inner.config.device_id).then_some(host_device)
    }

    fn spawn_command_delivery(
        &self,
        chat_id: &str,
        entry: SessionCommandEntry,
        transfers: Vec<crate::uploads::AttachmentTransfer>,
    ) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let host = self.clone();
        let chat = chat_id.to_string();
        self.spawn_worker_on(&runtime, async move {
            let Some(target) = host.remote_host_for(&chat) else {
                return;
            };
            if !transfers.is_empty() && !host.deliver_attachments(&chat, &transfers).await {
                return;
            }
            let mut wake = zeronium_sync::wake::subscribe();
            let mut online = zeronium_sync::wake::subscribe_online();
            let give_up = tokio::time::Instant::now() + RELAY_GIVE_UP;
            let grace_end = tokio::time::Instant::now() + ROWS_GRACE;
            while tokio::time::Instant::now() < grace_end {
                if host.command_settled(&chat, &entry.id) {
                    return;
                }
                tokio::time::sleep(ROWS_POLL).await;
            }
            let mut backoff = RELAY_BACKOFF_BASE;
            loop {
                if host.command_settled(&chat, &entry.id) {
                    return;
                }
                match host.relay_command(&target, &chat, &entry).await {
                    Ok(outcome) => {
                        tracing::info!(chat = %chat, device = %target, command = %entry.id,
                            outcome, "command delivered via peer relay");
                        return;
                    }
                    Err(err) => {
                        tracing::warn!(chat = %chat, device = %target, error = %err,
                            backoff_ms = backoff.as_millis() as u64,
                            "peer-relay delivery retrying");
                    }
                }
                if tokio::time::Instant::now() >= give_up {
                    tracing::warn!(chat = %chat, command = %entry.id,
                        "peer-relay delivery gave up; command remains queued in the doc");
                    return;
                }
                while wake.try_recv().is_ok() {}
                while online.try_recv().is_ok() {}
                let peer_wake = host.inner.peer_reconnect_wake.notified();
                tokio::select! {
                    _ = tokio::time::sleep(backoff) => {}
                    _ = wake.recv() => {}
                    _ = online.recv() => {}
                    _ = peer_wake => {
                        backoff = RELAY_BACKOFF_BASE;
                    }
                }
                backoff = (backoff * 2).min(RELAY_BACKOFF_CAP);
            }
        });
    }

    async fn deliver_attachments(
        &self,
        chat: &str,
        transfers: &[crate::uploads::AttachmentTransfer],
    ) -> bool {
        let mut wake = zeronium_sync::wake::subscribe();
        let mut online = zeronium_sync::wake::subscribe_online();
        let mut backoff = TRANSFER_BACKOFF_BASE;
        let deadline = tokio::time::Instant::now() + ATTACHMENT_WAIT_MAX;
        loop {
            let Some(target) = self.remote_host_for(chat) else {
                return true;
            };
            match self.push_attachments(&target, transfers).await {
                Ok(()) => {
                    tracing::info!(chat = %chat, device = %target,
                        count = transfers.len(), "queued attachments delivered");
                    self.nudge_remote_host(chat);
                    return true;
                }
                Err(TransferError::Permanent(err)) => {
                    tracing::warn!(chat = %chat, device = %target, error = %err,
                        "queued attachment transfer failed permanently");
                    return false;
                }
                Err(TransferError::Transient(err)) => {
                    tracing::warn!(chat = %chat, device = %target, error = %err,
                        backoff_ms = backoff.as_millis() as u64,
                        "queued attachment transfer retrying");
                }
            }
            if tokio::time::Instant::now() >= deadline {
                tracing::warn!(chat = %chat, "queued attachment transfer gave up (wait cap)");
                return false;
            }
            while wake.try_recv().is_ok() {}
            while online.try_recv().is_ok() {}
            let peer_wake = self.inner.peer_reconnect_wake.notified();
            tokio::select! {
                _ = tokio::time::sleep(backoff) => {}
                _ = wake.recv() => {}
                _ = online.recv() => {}
                _ = peer_wake => {
                    backoff = TRANSFER_BACKOFF_BASE;
                }
            }
            backoff = (backoff * 2).min(TRANSFER_BACKOFF_CAP);
        }
    }

    fn command_settled(&self, chat_id: &str, command_id: &str) -> bool {
        let Some(handle) = lock(&self.inner.handles).get(chat_id).cloned() else {
            return false;
        };
        handle
            .doc()
            .read_commands()
            .ok()
            .and_then(|cmds| cmds.into_iter().find(|c| c.id == command_id))
            .is_some_and(|c| c.status != SessionCommandStatus::Pending)
    }

    async fn relay_command(
        &self,
        target: &str,
        chat_id: &str,
        entry: &SessionCommandEntry,
    ) -> Result<&'static str, String> {
        let supported = self
            .workspace()
            .and_then(|ws| ws.read_devices().ok())
            .into_iter()
            .flatten()
            .find(|d| d.id == target)
            .and_then(|d| d.version.as_deref().and_then(zeronium_proto::version_triple))
            .is_some_and(|v| v >= RELAY_MIN_VERSION);
        if !supported {
            return Err("host does not support relay delivery (version gate)".into());
        }
        let links = self
            .inner
            .links
            .get()
            .ok_or_else(|| "peer links not wired".to_string())?;
        let client = links
            .client(target)
            .await
            .map_err(|e| format!("peer link: {e}"))?;
        let params = serde_json::json!({ "chatId": chat_id, "entry": entry });
        let call = client.call(zeronium_rpc::methods::RELAY_COMMAND, params);
        match tokio::time::timeout(RELAY_CALL_TIMEOUT, call).await {
            Err(_) => {
                links.invalidate(target);
                Err("relay call timed out; peer link suspect".into())
            }
            Ok(Err(zeronium_rpc::RpcError::Failed(err))) => Err(format!("host refused: {err}")),
            Ok(Err(err)) => {
                links.invalidate(target);
                Err(format!("relay call failed: {err}"))
            }
            Ok(Ok(reply)) => Ok(match reply.get("outcome").and_then(|v| v.as_str()) {
                Some("executed") => "executed",
                Some("duplicate") => "duplicate",
                Some("expired") => "expired",
                Some("superseded") => "superseded",
                _ => "accepted",
            }),
        }
    }

    pub fn retry_delivery(&self, chat_id: &str) -> Result<(), EngineError> {
        self.retry_delivery_within(chat_id, 0)
    }

    pub fn restart_waiting_clocks(&self, chat_id: &str) -> Result<(), EngineError> {
        let known = self
            .workspace()
            .and_then(|w| w.chat(chat_id).ok().flatten())
            .is_some();
        if !known {
            return Ok(());
        }
        self.retry_delivery_within(chat_id, WAKE_BOOT_MARGIN_MS)
    }

    fn retry_delivery_within(&self, chat_id: &str, ending_within: i64) -> Result<(), EngineError> {
        let handle = self.open(chat_id)?;
        self.nudge_remote_host(chat_id);
        let commands = handle.doc().read_commands()?;
        let ends_by = now_ms() + ending_within;
        let ending = |c: &SessionCommandEntry| {
            c.status == SessionCommandStatus::Pending && c.effective_expiry() <= ends_by
        };
        let pending: Vec<SessionCommandEntry> = commands
            .iter()
            .filter(|c| {
                c.status == SessionCommandStatus::Pending
                    && !ending(c)
                    && !self.inner.store.is_processed(&c.id).unwrap_or(false)
            })
            .cloned()
            .collect();
        for entry in pending {
            let transfers = command_transfers(&entry);
            self.spawn_command_delivery(chat_id, entry, transfers);
        }
        let messages = handle.doc().read_entries_shared().unwrap_or_default();
        let message_landed = |mid: &str| messages.iter().any(|m| m.id == mid);
        let mut latest_dead: HashMap<String, &SessionCommandEntry> = HashMap::new();
        for c in &commands {
            let Some(mid) = (match &c.payload {
                SessionCommandPayload::Run { message_id, .. } => Some(message_id.as_str()),
                SessionCommandPayload::Steer { message_id, .. } => message_id.as_deref(),
                _ => None,
            }) else {
                continue;
            };
            if message_landed(mid) {
                continue;
            }
            let dead = match c.status {
                SessionCommandStatus::Rejected | SessionCommandStatus::Expired => true,
                SessionCommandStatus::Pending if ending(c) => {
                    !lock(&self.inner.executing).contains(&c.id)
                }
                SessionCommandStatus::Pending => {
                    self.inner.store.is_processed(&c.id).unwrap_or(false)
                        && !lock(&self.inner.executing).contains(&c.id)
                }
                _ => false,
            };
            if !dead {
                continue;
            }
            let live_attempt = commands.iter().any(|o| {
                o.id != c.id
                    && o.status == SessionCommandStatus::Pending
                    && !ending(o)
                    && !self.inner.store.is_processed(&o.id).unwrap_or(false)
                    && match (&o.payload, &c.payload) {
                        (
                            SessionCommandPayload::Run { message_id: a, .. },
                            SessionCommandPayload::Run { message_id: b, .. },
                        ) => a == b,
                        (
                            SessionCommandPayload::Steer { message_id: a, .. },
                            SessionCommandPayload::Steer { message_id: b, .. },
                        ) => a == b,
                        _ => false,
                    }
            });
            if live_attempt {
                continue;
            }
            match latest_dead.entry(mid.to_string()) {
                std::collections::hash_map::Entry::Occupied(mut slot) => {
                    if c.issued_at > slot.get().issued_at {
                        slot.insert(c);
                    }
                }
                std::collections::hash_map::Entry::Vacant(slot) => {
                    slot.insert(c);
                }
            }
        }
        for old in latest_dead.values() {
            if old.status == SessionCommandStatus::Pending {
                let why = if ending(old) {
                    "its time ran out while it waited — superseded by retry"
                } else {
                    "interrupted before completion — superseded by retry"
                };
                self.resolve_command(&handle, &old.id, SessionCommandStatus::Rejected, Some(why));
            }
            let now = now_ms();
            let reissue = SessionCommandEntry {
                id: new_id(),
                payload: old.payload.clone(),
                issued_by: self.inner.config.device_id.clone(),
                issued_at: now,
                based_on: messages.last().map(|m| CommandBasedOn {
                    turn_id: Some(m.id.clone()),
                    frontier: None,
                }),
                expires_at: Some(now + self.command_ttl(chat_id)),
                status: SessionCommandStatus::Pending,
                resolution: None,
            };
            tracing::info!(chat = %chat_id, old = %old.id, new = %reissue.id,
                "retry re-issues a dead send attempt");
            let transfers = command_transfers(&reissue);
            handle.doc().queue_command(&reissue)?;
            self.spawn_command_delivery(chat_id, reissue, transfers);
        }
        if tokio::runtime::Handle::try_current().is_ok() {
            let host = self.clone();
            let handle = handle.clone();
            self.spawn_worker(async move { host.drain_commands(&handle).await });
        }
        Ok(())
    }

    pub async fn ingest_relayed_command(
        &self,
        chat_id: &str,
        entry: SessionCommandEntry,
    ) -> Result<&'static str, EngineError> {
        let handle = self.open(chat_id)?;
        let missing = self.missing_attachments(&entry);
        if !missing.is_empty() {
            return Err(EngineError::Other("attachments not landed yet".into()));
        }
        let sessions = self
            .sessions()
            .ok_or_else(|| EngineError::Other("executor unavailable".into()))?;
        let _prompt_guard = if matches!(
            entry.payload,
            SessionCommandPayload::Run { .. } | SessionCommandPayload::Steer { .. }
        ) {
            Some(handle.command_drain_lock.lock().await)
        } else {
            None
        };
        let commands = handle.doc().read_commands()?;
        let messages = handle.doc().read_entries_shared().unwrap_or_default();
        let current_turn_id = messages.last().map(|m| m.id.clone());
        let turn_is_past = |turn_id: &str| messages.iter().any(|m| m.id == turn_id);
        let is_processed = |id: &str| self.inner.store.is_processed(id).unwrap_or(false);
        let disposition = evaluate_command(
            &entry,
            &EvaluationContext {
                is_processed: &is_processed,
                now_ms: now_ms(),
                entries: &commands,
                current_turn_id: current_turn_id.as_deref(),
                turn_is_past: &turn_is_past,
            },
        );
        if matches!(disposition, CommandDisposition::Skip) {
            return Ok("duplicate");
        }
        if !lock(&self.inner.executing).insert(entry.id.clone()) {
            return Ok("duplicate");
        }
        let marked = self.inner.store.mark_processed(&entry.id);
        let result = match marked {
            Err(err) => Err(err.into()),
            Ok(false) => Ok("duplicate"),
            Ok(true) => match disposition {
                CommandDisposition::Skip => Ok("duplicate"),
                CommandDisposition::Expired => Ok("expired"),
                CommandDisposition::Superseded => Ok("superseded"),
                CommandDisposition::Execute => match {
                    if _prompt_guard.is_some() {
                        self.await_earlier_controls(&handle, &entry.id).await;
                    }
                    self.execute(&sessions, &handle, &entry).await
                } {
                    Ok(_) => Ok("executed"),
                    Err(err) => Err(err),
                },
            },
        };
        lock(&self.inner.executing).remove(&entry.id);
        result
    }

    async fn push_attachments(
        &self,
        target: &str,
        transfers: &[crate::uploads::AttachmentTransfer],
    ) -> Result<(), TransferError> {
        use TransferError::{Permanent, Transient};
        let Some(links) = self.inner.links.get() else {
            return Err(Permanent("peer links not wired".into()));
        };
        let Some(uploads) = self.inner.uploads.get() else {
            return Err(Permanent("uploads not wired".into()));
        };
        let client = links
            .client(target)
            .await
            .map_err(|e| Transient(format!("peer link: {e}")))?;
        let plan = crate::upload_push::PushPlan {
            chunk_raw: TRANSFER_CHUNK_RAW,
            pipeline: TRANSFER_CHUNK_PIPELINE,
            chunk_timeout: TRANSFER_CHUNK_TIMEOUT,
            commit_timeout: TRANSFER_COMMIT_TIMEOUT,
        };
        for transfer in transfers {
            let source = uploads.pending_target(&transfer.upload_id, &transfer.file_name);
            let _progress = TransferProgressGuard {
                host: self,
                upload_id: &transfer.upload_id,
            };
            let pushed = crate::upload_push::push_file(
                &client,
                &transfer.upload_id,
                &source,
                &transfer.file_name,
                &plan,
                |done, total| {
                    self.transfer_progress_set(
                        &transfer.upload_id,
                        &transfer.file_name,
                        done,
                        total,
                    )
                },
            )
            .await;
            if let Err(err) = pushed {
                if err.link_suspect {
                    links.invalidate(target);
                }
                return Err(if err.permanent {
                    Permanent(err.message)
                } else {
                    Transient(err.message)
                });
            }
        }
        Ok(())
    }

    pub fn upload_tool_sidecar(&self, chat_id: &str, payload: zeronium_doc::SidecarPayload) {
        self.store_tool_sidecar(chat_id, payload);
    }

    pub fn upload_tool_sidecar_durable(&self, chat_id: &str, payload: zeronium_doc::SidecarPayload) {
        self.store_tool_sidecar(chat_id, payload);
    }

    fn store_tool_sidecar(&self, chat_id: &str, payload: zeronium_doc::SidecarPayload) {
        let mut items: Vec<(String, Vec<u8>)> = Vec::new();
        if let Some(output) = payload.output {
            items.push((
                format!("{chat_id}/{}", payload.part_id),
                output.into_bytes(),
            ));
        }
        if let Some(diff) = &payload.diff
            && let Ok(json) = serde_json::to_vec(diff)
        {
            let diff_part = format!("{}.diff", payload.part_id);
            items.push((format!("{chat_id}/{diff_part}"), json));
        }
        let mut local = lock(&self.inner.local_sidecars);
        for (blob_key, raw_body) in items {
            if local.len() >= MAX_LOCAL_SIDECARS && !local.contains_key(&blob_key) {
                if let Some(evict) = local.keys().next().cloned() {
                    local.remove(&evict);
                }
            }
            local.insert(blob_key, raw_body);
        }
    }

    pub async fn fetch_tool_blob(&self, blob_ref: &str) -> Result<String, EngineError> {
        let valid = blob_ref.split_once('/').is_some_and(|(chat, part)| {
            !chat.is_empty()
                && chat.len() <= 128
                && chat
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
                && !part.is_empty()
                && part.len() <= 200
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._:#~-".contains(&b))
        });
        if !valid {
            return Err(EngineError::Other(format!("bad blob ref: {blob_ref}")));
        }
        if let Some(bytes) = self.read_local_sidecar(blob_ref) {
            return String::from_utf8(bytes)
                .map_err(|e| EngineError::Other(format!("local sidecar utf-8 decode: {e}")));
        }
        let (chat, _part) = blob_ref.split_once('/').expect("validated above");
        let host = self
            .remote_host_for(chat)
            .ok_or_else(|| EngineError::Other(format!("tool blob not found locally: {blob_ref}")))?;
        let fetcher = lock(&self.inner.peer_blob_fetcher)
            .clone()
            .ok_or_else(|| EngineError::Other("peer mesh unavailable".into()))?;
        let bytes = fetcher(host, blob_ref.to_string())
            .await
            .map_err(|e| EngineError::Other(format!("peer blob fetch failed: {e}")))?;
        String::from_utf8(bytes)
            .map_err(|e| EngineError::Other(format!("peer blob utf-8 decode: {e}")))
    }

    pub(crate) fn is_host(&self, chat_id: &str) -> bool {
        self.workspace().is_none_or(|ws| ws.is_host(chat_id))
    }

    pub(crate) fn harness_for(&self, chat_id: &str) -> HarnessId {
        self.workspace()
            .and_then(|ws| ws.chat_config(chat_id))
            .map(|config| config.harness)
            .unwrap_or(self.inner.config.default_harness)
    }

    pub(crate) fn harness_for_request(
        &self,
        chat_id: &str,
        request: &zeronium_proto::RunRequest,
    ) -> HarnessId {
        request.harness.unwrap_or_else(|| self.harness_for(chat_id))
    }

    pub async fn drain_commands(&self, handle: &Arc<ChatDocHandle>) {
        self.drain_command_kind(handle, false).await;
    }

    async fn drain_command_kind(&self, handle: &Arc<ChatDocHandle>, controls_only: bool) {
        #[cfg(test)]
        handle.command_drains.fetch_add(1, Ordering::Relaxed);
        let Some(sessions) = self.sessions() else {
            return;
        };
        if !self.is_host(&handle.chat_id) {
            return;
        }
        let mut prompt_guard = if controls_only {
            None
        } else {
            handle.command_drain_lock.try_lock().ok()
        };
        let mut skipped: HashSet<String> = HashSet::new();
        loop {
            let commands = match handle.doc().read_commands() {
                Ok(commands) => commands,
                Err(err) => {
                    tracing::warn!(chat = %handle.chat_id, error = %err, "command read failed");
                    return;
                }
            };
            let is_processed = |id: &str| self.inner.store.is_processed(id).unwrap_or(false);
            let still_pending = |id: &str| {
                handle.doc().read_commands().is_ok_and(|now| {
                    now.iter()
                        .any(|c| c.id == id && c.status == SessionCommandStatus::Pending)
                })
            };
            for c in &commands {
                if c.status == SessionCommandStatus::Pending
                    && !skipped.contains(&c.id)
                    && is_processed(&c.id)
                    && !lock(&self.inner.executing).contains(&c.id)
                    && still_pending(&c.id)
                {
                    tracing::warn!(chat = %handle.chat_id, command = %c.id,
                        "command consumed but never resolved (crash mid-execute?); rejecting");
                    self.resolve_command(
                        handle,
                        &c.id,
                        SessionCommandStatus::Rejected,
                        Some("interrupted before completion — retry to send again"),
                    );
                    skipped.insert(c.id.clone());
                }
            }
            let Some(entry) = commands
                .iter()
                .find(|c| {
                    c.status == SessionCommandStatus::Pending
                        && !skipped.contains(&c.id)
                        && !is_processed(&c.id)
                        && (prompt_guard.is_some()
                            || !matches!(
                                c.payload,
                                SessionCommandPayload::Run { .. }
                                    | SessionCommandPayload::Steer { .. }
                            ))
                })
                .cloned()
            else {
                if prompt_guard.is_none() && !controls_only {
                    prompt_guard = Some(handle.command_drain_lock.lock().await);
                    continue;
                }
                return;
            };
            let messages = handle.doc().read_entries_shared().unwrap_or_default();
            let current_turn_id = messages.last().map(|m| m.id.clone());
            let turn_is_past = |turn_id: &str| messages.iter().any(|m| m.id == turn_id);
            let disposition = evaluate_command(
                &entry,
                &EvaluationContext {
                    is_processed: &is_processed,
                    now_ms: now_ms(),
                    entries: &commands,
                    current_turn_id: current_turn_id.as_deref(),
                    turn_is_past: &turn_is_past,
                },
            );
            if matches!(disposition, CommandDisposition::Execute) {
                let missing = self.missing_attachments(&entry);
                if !missing.is_empty() {
                    if now_ms().saturating_sub(entry.issued_at) < ATTACHMENT_WAIT_MAX_MS {
                        tracing::info!(chat = %handle.chat_id, command = %entry.id,
                            missing = missing.len(), "command deferred: attachment bytes in transit");
                        self.arm_attachment_wait(handle);
                        return;
                    }
                    if !lock(&self.inner.executing).insert(entry.id.clone()) {
                        skipped.insert(entry.id.clone());
                        continue;
                    }
                    if let Err(err) = self.inner.store.mark_processed(&entry.id) {
                        tracing::error!(chat = %handle.chat_id, error = %err,
                            "processed-ledger write failed; halting drain");
                        lock(&self.inner.executing).remove(&entry.id);
                        return;
                    }
                    tracing::warn!(chat = %handle.chat_id, command = %entry.id,
                        "command rejected: attachments never arrived");
                    self.resolve_command(
                        handle,
                        &entry.id,
                        SessionCommandStatus::Rejected,
                        Some("attachments never arrived"),
                    );
                    lock(&self.inner.executing).remove(&entry.id);
                    continue;
                }
            }
            if !lock(&self.inner.executing).insert(entry.id.clone()) {
                skipped.insert(entry.id.clone());
                continue;
            }
            if let Err(err) = self.inner.store.mark_processed(&entry.id) {
                tracing::error!(chat = %handle.chat_id, error = %err, "processed-ledger write failed; halting drain");
                lock(&self.inner.executing).remove(&entry.id);
                return;
            }
            match disposition {
                CommandDisposition::Skip => {
                    skipped.insert(entry.id.clone());
                }
                CommandDisposition::Expired => {
                    self.resolve_command(handle, &entry.id, SessionCommandStatus::Expired, None);
                }
                CommandDisposition::Superseded => {
                    self.resolve_command(handle, &entry.id, SessionCommandStatus::Superseded, None);
                }
                CommandDisposition::Execute => {
                    if matches!(
                        entry.payload,
                        SessionCommandPayload::Run { .. } | SessionCommandPayload::Steer { .. }
                    ) {
                        tracing::debug!(target: "first_word", chat = %handle.chat_id, "drain picked the run");
                        self.await_earlier_controls(handle, &entry.id).await;
                    }
                    let (status, resolution) = match self.execute(&sessions, handle, &entry).await {
                        Ok(outcome) => outcome,
                        Err(err) => (SessionCommandStatus::Rejected, Some(err.to_string())),
                    };
                    self.resolve_command(handle, &entry.id, status, resolution.as_deref());
                    if status == SessionCommandStatus::Rejected
                        && let Some(message_id) = sent_message_id(&entry)
                    {
                        let reason = undelivered_reason(&SessionCommandEntry {
                            status,
                            resolution: resolution.clone(),
                            ..entry.clone()
                        });
                        tracing::warn!(chat = %handle.chat_id, command = %entry.id, %reason, "send refused");
                        if let Err(err) = handle.note_refused_send(message_id, &reason) {
                            tracing::warn!(chat = %handle.chat_id, error = %err, "refused-send note failed");
                        }
                    }
                }
            }
            lock(&self.inner.executing).remove(&entry.id);
        }
    }

    fn missing_attachments(&self, entry: &SessionCommandEntry) -> Vec<String> {
        let refs: Vec<String> = match &entry.payload {
            SessionCommandPayload::Run { request, .. } => request
                .attachments
                .iter()
                .filter(|p| crate::uploads::is_pending_ref(p))
                .cloned()
                .collect(),
            SessionCommandPayload::Steer { prompt, .. } => crate::uploads::pending_refs_in(prompt),
            _ => Vec::new(),
        };
        if refs.is_empty() {
            return refs;
        }
        let Some(uploads) = self.inner.uploads.get() else {
            return Vec::new();
        };
        refs.into_iter()
            .filter(|r| uploads.resolve_pending(r).is_none())
            .collect()
    }

    fn arm_attachment_wait(&self, handle: &Arc<ChatDocHandle>) {
        let chat = handle.chat_id.clone();
        if !lock(&self.inner.drain_waiting).insert(chat.clone()) {
            return;
        }
        let weak = Arc::downgrade(handle);
        let host = self.clone();
        self.spawn_worker(async move {
            loop {
                tokio::time::sleep(ATTACHMENT_WAIT_RECHECK).await;
                let Some(handle) = weak.upgrade() else { break };
                if !host.awaiting_attachments(&handle) {
                    break;
                }
                host.drain_commands(&handle).await;
                host.drain_queue(&handle).await;
                let Some(handle) = weak.upgrade() else { break };
                if !host.awaiting_attachments(&handle) {
                    break;
                }
            }
            lock(&host.inner.drain_waiting).remove(&chat);
        });
    }

    fn awaiting_attachments(&self, handle: &Arc<ChatDocHandle>) -> bool {
        let commands = handle.doc().read_commands().unwrap_or_default();
        let command_waiting = commands.iter().any(|c| {
            c.status == SessionCommandStatus::Pending
                && !self.inner.store.is_processed(&c.id).unwrap_or(false)
                && !self.missing_attachments(c).is_empty()
        });
        command_waiting
            || handle
                .doc()
                .read_queue()
                .ok()
                .and_then(|q| q.into_iter().next())
                .is_some_and(|head| !self.missing_row_attachments(&head).is_empty())
    }

    fn resolve_request_attachments(&self, request: &mut zeronium_proto::RunRequest) {
        self.resolve_attachment_refs(&mut request.prompt, &mut request.attachments);
    }

    fn resolve_attachment_refs(&self, prompt: &mut String, attachments: &mut [String]) {
        let Some(uploads) = self.inner.uploads.get() else {
            return;
        };
        for path in attachments.iter_mut() {
            if let Some(abs) = uploads.localize(path) {
                *prompt = crate::uploads::rewrite_pending_ref(prompt, path, &abs);
                *path = abs;
            }
        }
        for path in crate::uploads::attachment_lines_in(&prompt.clone()) {
            if let Some(abs) = uploads.localize(&path) {
                *prompt = crate::uploads::rewrite_pending_ref(prompt, &path, &abs);
            }
        }
    }

    fn missing_row_attachments(&self, item: &QueuedMessage) -> Vec<String> {
        let Some(uploads) = self.inner.uploads.get() else {
            return Vec::new();
        };
        let mut refs: Vec<String> = item
            .attachments
            .iter()
            .filter(|p| crate::uploads::is_pending_ref(p))
            .cloned()
            .collect();
        for r in crate::uploads::pending_refs_in(&item.text) {
            if !refs.contains(&r) {
                refs.push(r);
            }
        }
        refs.into_iter()
            .filter(|r| uploads.resolve_pending(r).is_none())
            .collect()
    }

    fn resolve_prompt_attachments(&self, prompt: &str) -> String {
        let Some(uploads) = self.inner.uploads.get() else {
            return prompt.to_string();
        };
        let mut out = prompt.to_string();
        let mut refs = crate::uploads::pending_refs_in(prompt);
        for path in crate::uploads::attachment_lines_in(prompt) {
            if !refs.contains(&path) {
                refs.push(path);
            }
        }
        for r in refs {
            if let Some(abs) = uploads.localize(&r) {
                out = crate::uploads::rewrite_pending_ref(&out, &r, &abs);
            }
        }
        out
    }

    fn resolve_command(
        &self,
        handle: &ChatDocHandle,
        command_id: &str,
        status: SessionCommandStatus,
        resolution: Option<&str>,
    ) {
        if let Err(err) = handle
            .doc()
            .set_command_status(command_id, status, resolution)
        {
            tracing::warn!(
                chat = %handle.chat_id,
                command = %command_id,
                error = %err,
                "command outcome write failed"
            );
        }
    }

    fn cancelled_by_stop(
        &self,
        handle: &Arc<ChatDocHandle>,
        entry: &SessionCommandEntry,
    ) -> Option<String> {
        let message_id = match &entry.payload {
            SessionCommandPayload::Run { message_id, .. } => message_id.clone(),
            SessionCommandPayload::Steer { message_id, .. } => {
                message_id.clone().unwrap_or_else(|| entry.id.clone())
            }
            _ => return None,
        };
        let stop = lock(&handle.stopped_by).clone()?;
        let commands = handle.doc().read_commands().ok()?;
        let at = commands.iter().position(|c| c.id == entry.id)?;
        let stop_at = commands.iter().position(|c| c.id == stop)?;
        (at < stop_at).then_some(message_id)
    }

    async fn execute(
        &self,
        sessions: &SessionsEngine,
        handle: &Arc<ChatDocHandle>,
        entry: &SessionCommandEntry,
    ) -> Result<(SessionCommandStatus, Option<String>), EngineError> {
        let chat_id = &handle.chat_id;
        if let Some(message_id) = self.cancelled_by_stop(handle, entry) {
            let (prompt, attachments) = match &entry.payload {
                SessionCommandPayload::Run { request, .. } => {
                    (request.prompt.clone(), request.attachments.clone())
                }
                SessionCommandPayload::Steer { prompt, .. } => (prompt.clone(), Vec::new()),
                _ => (String::new(), Vec::new()),
            };
            let row = QueuedMessage {
                id: message_id,
                text: prompt,
                attachments,
                hold_for_turn_end: false,
                issued_by: entry.issued_by.clone(),
                issued_at: entry.issued_at.min(now_ms()),
                edited_at: None,
                delivery_gate: None,
                config: None,
            };
            let queued = handle.doc().read_queue().is_ok_and(|q| q.iter().any(|r| r.id == row.id));
            if !queued && let Err(err) = handle.doc().insert_queued(0, &row) {
                tracing::warn!(chat = %chat_id, error = %err, "message cancelled by a Stop not kept in the queue");
            }
            handle.queue_paused.store(true, Ordering::Release);
            handle.publish_queue();
            tracing::info!(chat = %chat_id, "prompt sent before a Stop that has acted: held in the queue");
            return Ok((
                SessionCommandStatus::Applied,
                Some("cancelled by the Stop sent after it".into()),
            ));
        }
        match &entry.payload {
            SessionCommandPayload::Run {
                request,
                message_id,
            } => {
                let mut request = request.clone();
                request.mcp = None;
                request.extra_mcp.clear();
                request.env.clear();
                request.system_instructions = None;
                request.disable_native_subagents = false;
                request.code_mode = false;
                request.zeronium_mcp_only = false;
                self.resolve_request_attachments(&mut request);
                let worktree_spec = request.worktree.take();
                let fresh_worktree = match &worktree_spec {
                    Some(spec) => {
                        let (cwd, fresh) = self.materialize_worktree(chat_id, &spec).await?;
                        request.cwd = cwd;
                        fresh
                    }
                    None => None,
                };
                if let Some(ws) = self.workspace() {
                    ws.claim_chat(chat_id, Some(&request.cwd))?;
                    if zeronium_proto::projectless::is_home_cwd(&request.cwd)
                        && let Ok(Some(chat)) = ws.chat(chat_id)
                        && let Some(cwd) = chat.cwd.filter(|cwd| {
                            chat.space_id.is_none() && zeronium_proto::projectless::is_scratch_cwd(cwd)
                        })
                    {
                        request.cwd = cwd;
                    }
                    if let Some(wt) = &fresh_worktree {
                        if let Err(err) = ws.set_chat_cwd(chat_id, &wt.path) {
                            tracing::warn!(chat = %chat_id, error = %err, "worktree cwd stamp failed");
                        }
                        if let Err(err) = ws.set_chat_branch(chat_id, &wt.branch) {
                            tracing::warn!(chat = %chat_id, error = %err, "worktree branch stamp failed");
                        }
                    }
                }
                if let Some(spec) = worktree_spec.as_ref()
                    && spec.space_id.is_some()
                {
                    self.complete_worktree_setup_handoff(
                        &entry.id,
                        chat_id,
                        spec,
                        fresh_worktree.as_ref(),
                    );
                }
                let harness = self.harness_for_request(chat_id, &request);
                if let Some(ws) = self.workspace()
                    && ws.chat_config(chat_id).is_none()
                {
                    let config = zeronium_proto::ChatConfig {
                        harness,
                        model: request.model.clone(),
                        reasoning: request.reasoning,
                        model_options: request.model_options.clone(),
                        sandbox: request.sandbox,
                        access: request.access,
                        plan: request.plan,
                    };
                    if let Err(err) = ws.set_chat_config(chat_id, &config) {
                        tracing::warn!(chat = %chat_id, error = %err, "run-config backfill failed");
                    }
                }
                let other_provider = sessions.live_harness(chat_id).is_some_and(|live| live != harness);
                let sent_before_turn = sessions
                    .turn_started_ms(chat_id)
                    .is_some_and(|started| entry.issued_at < started)
                    && self.live_turn_sent_earlier(handle, entry, message_id);
                if other_provider
                    || sent_before_turn
                    || sessions.transport_restart_blocked_by_busy(chat_id, harness, &request)
                    || sessions.defers_to_turn_end(chat_id, Some((harness, &request)))
                {
                    self.hold_until_turn_end(
                        handle,
                        message_id,
                        &request.prompt,
                        entry.issued_at,
                        false,
                        Some(&request),
                    )?;
                    return Ok((
                        SessionCommandStatus::Applied,
                        Some("held until the turn ends".into()),
                    ));
                }
                sessions.note_provider_switch(chat_id, harness, handle, Some(message_id));
                if let Err(err) = handle.write_user_message(
                    message_id,
                    &request.prompt,
                    entry.issued_at.min(now_ms()),
                ) {
                    tracing::warn!(chat = %chat_id, error = %err, "canonical user-message write failed");
                }
                self.dispatch_with_source_context(
                    sessions,
                    chat_id,
                    harness,
                    request,
                    Some(message_id.clone()),
                )
                .await?;
                handle.queue_paused.store(false, Ordering::Release);
                Ok((SessionCommandStatus::Applied, None))
            }
            SessionCommandPayload::Steer { prompt, message_id } => {
                self.deliver_prompt(
                    sessions,
                    handle,
                    prompt,
                    message_id.clone(),
                    entry.issued_at,
                )
                .await
            }
            SessionCommandPayload::Interrupt {} => {
                self.await_earlier_prompts(sessions, handle, &entry.id)
                    .await;
                *lock(&handle.stopped_by) = Some(entry.id.clone());
                if let Ok(commands) = handle.doc().read_commands()
                    && let Some(at) = commands.iter().position(|c| c.id == entry.id)
                {
                    let earlier = commands[..at]
                        .iter()
                        .filter(|c| c.status == SessionCommandStatus::Pending)
                        .filter_map(|c| match &c.payload {
                            SessionCommandPayload::Run { message_id, .. } => {
                                Some(message_id.clone())
                            }
                            SessionCommandPayload::Steer { message_id, .. } => {
                                Some(message_id.clone().unwrap_or_else(|| c.id.clone()))
                            }
                            _ => None,
                        })
                        .collect();
                    sessions.cancel_sent_messages(&handle.chat_id, earlier);
                }
                self.interrupt_and_pause_queue(sessions, handle).await?;
                Ok((SessionCommandStatus::Applied, None))
            }
            SessionCommandPayload::RespondInput {
                request_id,
                answers,
            } => {
                if sessions.respond_input(chat_id, request_id, answers.clone())? {
                    return Ok((SessionCommandStatus::Applied, None));
                }
                let questions = handle.doc().read_entries_shared().ok().and_then(|entries| {
                    entries
                        .iter()
                        .rev()
                        .filter(|e| e.status != Some(MessageStatus::Streaming))
                        .find_map(|e| {
                            e.parts.iter().find_map(|p| match p {
                                MessagePart::Input {
                                    request_id: rid,
                                    questions,
                                    resolved: false,
                                    ..
                                } if rid == request_id => Some(questions.clone()),
                                _ => None,
                            })
                        })
                });
                let Some(questions) = questions else {
                    return Ok((
                        SessionCommandStatus::Rejected,
                        Some("no pending input request".into()),
                    ));
                };
                if zeronium_proto::secret_request(&questions).is_some() {
                    // Its agent has stopped, and a secret is never sent as a message.
                    handle.doc().resolve_input(request_id, &[])?;
                    return Ok((
                        SessionCommandStatus::Applied,
                        Some("closed unanswered".into()),
                    ));
                }
                if answers.is_empty() {
                    handle.doc().resolve_input(request_id, answers)?;
                    return Ok((
                        SessionCommandStatus::Applied,
                        Some("closed unanswered".into()),
                    ));
                }
                let request = sessions
                    .last_request(chat_id)
                    .or_else(|| self.request_from_chat_row(chat_id, ""));
                let Some(mut request) = request else {
                    return Ok((
                        SessionCommandStatus::Rejected,
                        Some("no pending input request and no prior run config".into()),
                    ));
                };
                request.prompt = respond_input_prompt(&questions, answers);
                request.resume = None;
                request.attachments = Vec::new();
                if let Err(err) = handle.doc().resolve_input(request_id, answers) {
                    tracing::warn!(chat = %chat_id, request = %request_id, error = %err,
                        "orphaned input resolve failed");
                }
                let harness = self.harness_for_request(chat_id, &request);
                self.dispatch_with_source_context(sessions, chat_id, harness, request, None)
                    .await?;
                Ok((
                    SessionCommandStatus::Applied,
                    Some("answered as new turn".into()),
                ))
            }
        }
    }

    fn live_turn_sent_earlier(
        &self,
        handle: &Arc<ChatDocHandle>,
        entry: &SessionCommandEntry,
        message_id: &str,
    ) -> bool {
        let Some(live) = handle.doc().read_entries_shared().ok().and_then(|entries| {
            entries
                .iter()
                .rev()
                .find(|e| e.role == MessageRole::User)
                .map(|e| e.id.clone())
        }) else {
            return false;
        };
        if live == message_id {
            return false;
        }
        handle.doc().read_commands().is_ok_and(|commands| {
            commands.iter().any(|c| {
                c.id != entry.id
                    && c.issued_at <= entry.issued_at
                    && matches!(&c.payload, SessionCommandPayload::Run { message_id, .. } if *message_id == live)
            })
        })
    }

    fn hold_until_turn_end(
        &self,
        handle: &Arc<ChatDocHandle>,
        message_id: &str,
        prompt: &str,
        issued_at: i64,
        steer: bool,
        request: Option<&zeronium_proto::RunRequest>,
    ) -> Result<(), EngineError> {
        let item = QueuedMessage {
            id: message_id.to_string(),
            text: prompt.to_string(),
            attachments: request.map(|r| r.attachments.clone()).unwrap_or_default(),
            hold_for_turn_end: false,
            issued_by: self.inner.config.device_id.clone(),
            issued_at: issued_at.min(now_ms()),
            edited_at: None,
            delivery_gate: None,
            config: None,
        };
        if handle.doc().read_queue()?.iter().any(|row| row.id == item.id) {
            return Ok(());
        }
        if let Some(request) = request {
            lock(&handle.held_sends).insert(item.id.clone(), request.clone());
        }
        if steer {
            handle
                .doc()
                .insert_queued(handle.steer_slot(&item.id)?, &item)?;
        } else {
            handle.doc().push_queued(&item)?;
        }
        handle.queue_paused.store(false, Ordering::Release);
        handle.publish_queue();
        Ok(())
    }

    async fn deliver_prompt(
        &self,
        sessions: &SessionsEngine,
        handle: &Arc<ChatDocHandle>,
        prompt: &str,
        message_id: Option<String>,
        issued_at: i64,
    ) -> Result<(SessionCommandStatus, Option<String>), EngineError> {
        let chat_id = &handle.chat_id;
        let prompt = self.resolve_prompt_attachments(prompt);
        let unsteerable_turn =
            sessions.turn_in_flight(chat_id) && !sessions.live_run_steerable(chat_id);
        if !prompt.trim().is_empty()
            && (unsteerable_turn || sessions.defers_to_turn_end(chat_id, None))
        {
            let id = message_id.unwrap_or_else(new_id);
            self.hold_until_turn_end(handle, &id, &prompt, issued_at, true, None)?;
            return Ok((
                SessionCommandStatus::Applied,
                Some("held until the turn ends".into()),
            ));
        }
        if !sessions.live_run_update_pending(chat_id)
            && let Some(message_id) = message_id.as_deref()
            && let Err(err) =
                handle.write_user_message(message_id, &prompt, issued_at.min(now_ms()))
        {
            tracing::warn!(chat = %chat_id, error = %err, "canonical user-message write failed");
        }
        match sessions
            .steer_now(chat_id, &prompt, Vec::new(), message_id.clone(), issued_at)
            .await?
        {
            SteerOutcome::Accepted => {
                handle.queue_paused.store(false, Ordering::Release);
                Ok((SessionCommandStatus::Applied, None))
            }
            SteerOutcome::NotSteerable => {
                if let Some(message_id) = message_id.as_deref() {
                    handle.write_user_message(message_id, &prompt, issued_at.min(now_ms()))?;
                }
                let request = sessions
                    .last_request(chat_id)
                    .or_else(|| self.request_from_chat_row(chat_id, &prompt));
                let Some(mut request) = request else {
                    return Ok((
                        SessionCommandStatus::Rejected,
                        Some("no live run and no prior run config".into()),
                    ));
                };
                request.prompt = prompt;
                request.resume = None;
                request.attachments = Vec::new();
                let harness = self.harness_for_request(chat_id, &request);
                self.dispatch_with_source_context(sessions, chat_id, harness, request, message_id)
                    .await?;
                handle.queue_paused.store(false, Ordering::Release);
                Ok((
                    SessionCommandStatus::Applied,
                    Some("queued as new turn".into()),
                ))
            }
            SteerOutcome::DeferredByUpdate => {
                let id = message_id.unwrap_or_else(new_id);
                self.hold_until_turn_end(handle, &id, &prompt, issued_at, true, None)?;
                self.drain_queue(handle).await;
                Ok((
                    SessionCommandStatus::Applied,
                    Some("held until the agent update finishes".into()),
                ))
            }
        }
    }

    async fn capture_source_context(&self, cwd: &str) -> Option<ConversationSourceContext> {
        let repos = self.inner.repos.get()?;
        let path = Path::new(cwd);
        let (identity, branch, head_sha) = tokio::join!(
            repos.checkout_identity(path),
            repos.current_branch(path),
            repos.head_sha(path),
        );
        let identity = identity.ok()?;
        let branch = branch.ok()?;
        let head_sha = head_sha.ok().flatten();
        Some(ConversationSourceContext {
            checkout_id: identity.id,
            repo_root: identity.root.to_string_lossy().into_owned(),
            cwd: cwd.to_string(),
            branch,
            head_sha,
            observed_at: chrono::Utc::now(),
        })
    }

    pub(crate) async fn dispatch_with_source_context(
        &self,
        sessions: &SessionsEngine,
        chat_id: &str,
        harness: HarnessId,
        request: zeronium_proto::RunRequest,
        message_id: Option<String>,
    ) -> Result<String, EngineError> {
        if self.workspace().is_some() {
            let host = self.clone();
            let chat_id = chat_id.to_owned();
            let cwd = request.cwd.clone();
            self.spawn_worker(async move {
                if let Some(workspace) = host.workspace()
                    && let Some(context) = host.capture_source_context(&cwd).await
                    && let Err(err) = workspace.set_chat_source_context(&chat_id, &context)
                {
                    tracing::warn!(chat = %chat_id, error = %err, "conversation source stamp failed");
                }
                tracing::debug!(target: "first_word", chat = %chat_id, "source context: stamped");
            });
        }
        sessions
            .dispatch(chat_id, harness, request, message_id)
            .await
    }

    async fn materialize_worktree(
        &self,
        chat_id: &str,
        spec: &zeronium_proto::WorktreeSpec,
    ) -> Result<(String, Option<zeronium_proto::Worktree>), EngineError> {
        if let Some(ws) = self.workspace()
            && let Ok(Some(chat)) = ws.chat(chat_id)
            && let Some(cwd) = chat.cwd
            && crate::workspace_host::linked_worktree_root(std::path::Path::new(&cwd)).is_some_and(
                |root| same_file::is_same_file(&root, &spec.repo_path).unwrap_or(false),
            )
        {
            tracing::info!(chat = %chat_id, cwd = %cwd, "worktree spec: reusing the chat's existing worktree");
            return Ok((cwd, None));
        }
        let repos = self
            .inner
            .repos
            .get()
            .ok_or_else(|| EngineError::Other("repos engine not wired".into()))?;
        let worktree = repos
            .create_worktree(std::path::Path::new(&spec.repo_path), &spec.base)
            .await?;
        tracing::info!(
            chat = %chat_id,
            path = %worktree.path,
            branch = %worktree.branch,
            "worktree materialized for run"
        );
        Ok((worktree.path.clone(), Some(worktree)))
    }

    fn complete_worktree_setup_handoff(
        &self,
        command_id: &str,
        chat_id: &str,
        spec: &zeronium_proto::WorktreeSpec,
        fresh_worktree: Option<&zeronium_proto::Worktree>,
    ) {
        let Some((project_actions, terminals)) = self.inner.project_action_runtime.get() else {
            return;
        };
        let outcome = match (spec.space_id.as_deref(), fresh_worktree) {
            (Some(space_id), Some(worktree)) => self
                .resolve_and_launch_worktree_setup(
                    project_actions,
                    terminals,
                    space_id,
                    spec,
                    worktree,
                )
                .unwrap_or_else(|err| ProjectActionSetupHandoff {
                    setup_action: None,
                    setup_error: Some(err.to_string()),
                }),
            _ => ProjectActionSetupHandoff {
                setup_action: None,
                setup_error: None,
            },
        };
        if let Some(run) = &outcome.setup_action {
            let _ = terminals.associate_chat(&run.terminal.id, chat_id);
        }
        project_actions.complete_setup_handoff(command_id, chat_id, outcome);
    }

    fn resolve_and_launch_worktree_setup(
        &self,
        project_actions: &ProjectActionsStore,
        terminals: &Terminals,
        space_id: &str,
        spec: &zeronium_proto::WorktreeSpec,
        worktree: &zeronium_proto::Worktree,
    ) -> Result<ProjectActionSetupHandoff, EngineError> {
        let workspace = self
            .workspace()
            .ok_or_else(|| EngineError::Other("workspace host not wired".into()))?;
        let space = workspace
            .space(space_id)?
            .ok_or_else(|| EngineError::Other("Project not found".into()))?;
        if space.device_id != self.inner.config.device_id {
            return Err(EngineError::Other(
                "Project belongs to another device".into(),
            ));
        }
        let project_root = std::fs::canonicalize(&space.path)?;
        let requested_root = std::fs::canonicalize(&spec.repo_path)?;
        if project_root != requested_root {
            return Err(EngineError::Other(
                "Project path does not match worktree repository".into(),
            ));
        }
        let setup_action = project_actions
            .setup_action(space_id, std::path::Path::new(&space.path))?
            .map(|action| {
                launch_project_setup_action(
                    terminals,
                    &action,
                    &project_root,
                    std::path::Path::new(&worktree.path),
                    120,
                    32,
                )
            })
            .transpose()?;
        Ok(ProjectActionSetupHandoff {
            setup_action,
            setup_error: None,
        })
    }

    pub(crate) fn request_from_chat_row(
        &self,
        chat_id: &str,
        prompt: &str,
    ) -> Option<zeronium_proto::RunRequest> {
        let workspace = self.workspace()?;
        let chat = match workspace.chat(chat_id) {
            Ok(chat) => chat?,
            Err(err) => {
                tracing::warn!(chat = %chat_id, error = %err, "workspace chat read failed");
                return None;
            }
        };
        let config = chat.config;
        Some(zeronium_proto::RunRequest {
            mcp: None,
            prompt: prompt.to_string(),
            harness: config.as_ref().map(|c| c.harness),
            model: config.as_ref().and_then(|c| c.model.clone()),
            reasoning: config.as_ref().and_then(|c| c.reasoning),
            model_options: config
                .as_ref()
                .map(|c| c.model_options.clone())
                .unwrap_or_default(),
            cwd: chat.cwd.unwrap_or_default(),
            sandbox: config
                .as_ref()
                .map(|c| c.sandbox)
                .unwrap_or(zeronium_proto::SandboxLevel::WorkspaceWrite),
            auto_approve: false,
            access: config.as_ref().map(|c| c.access).unwrap_or_default(),
            plan: config.as_ref().is_some_and(|c| c.plan),
            code_mode: false,
            zeronium_mcp_only: false,
            attachments: Vec::new(),
            resume: None,
            worktree: None,
            env: Default::default(),
            extra_mcp: Vec::new(),
            system_instructions: None,
            disable_native_subagents: false,
        })
    }

    fn save_snapshot(&self, handle: &ChatDocHandle) {
        self.persist(handle, false);
    }

    fn save_snapshot_compacted(&self, handle: &ChatDocHandle) {
        self.persist(handle, true);
    }

    fn persist(&self, handle: &ChatDocHandle, compact: bool) {
        if let Some(persistence) = &handle.persistence {
            if compact {
                persistence.compact_sync();
            } else {
                persistence.flush_sync();
            }
            return;
        }
        match handle.doc().export_snapshot() {
            Ok(bytes) => {
                handle.snapshot_bytes.store(bytes.len(), Ordering::Relaxed);
                if let Err(err) = self.inner.store.save_snapshot(&handle.chat_id, &bytes) {
                    tracing::warn!(chat = %handle.chat_id, error = %err, "snapshot save failed");
                }
            }
            Err(err) => {
                tracing::warn!(chat = %handle.chat_id, error = %err, "snapshot export failed");
            }
        }
    }

    pub(crate) fn persist_fork(&self, handle: &ChatDocHandle) -> Result<(), EngineError> {
        let bytes = handle.doc().export_snapshot()?;
        self.inner.store.save_snapshot(&handle.chat_id, &bytes)?;
        handle.snapshot_bytes.store(bytes.len(), Ordering::Relaxed);
        Ok(())
    }

    pub fn checkpoint_store(&self) -> bool {
        self.inner.store.flush_for_sleep()
    }

    pub fn store(&self) -> &Arc<DocsStore> {
        &self.inner.store
    }

    pub fn prepare_for_version_change(&self) {
        self.inner.store.stop_snapshot_deltas();
        self.flush_all();
        self.checkpoint_store();
    }

    pub fn flush_all(&self) {
        let handles: Vec<_> = lock(&self.inner.handles).values().cloned().collect();
        for handle in handles {
            self.save_snapshot_compacted(&handle);
        }
    }
}

pub fn respond_input_prompt(
    questions: &[UserInputQuestion],
    answers: &[UserInputAnswer],
) -> String {
    let mut lines = vec!["Answering your earlier question:".to_string()];
    for answer in answers {
        let picked = answer.labels.join(", ");
        let question = questions
            .iter()
            .find(|q| q.id == answer.question_id)
            .map(|q| q.question.trim())
            .filter(|q| !q.is_empty());
        match question {
            Some(question) => lines.push(format!("{question} — {picked}")),
            None => lines.push(picked),
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod transfer_progress_tests {
    use super::{DocHost, DocHostConfig, TransferProgressGuard};
    use std::sync::Arc;

    fn host() -> (tempfile::TempDir, DocHost) {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Arc::new(zeronium_sync::DocsStore::open(dir.path()).expect("store opens"));
        let host = DocHost::new(
            store,
            DocHostConfig {
                device_id: "dev-test".into(),
                default_harness: zeronium_proto::HarnessId::Mock,
            },
        );
        (dir, host)
    }

    #[tokio::test]
    async fn a_commit_in_a_watched_whale_costs_what_it_changed() {
        let (_dir, host) = host();
        let source = zeronium_doc::SessionDoc::init("watched-whale").unwrap();
        for i in 0..3000 {
            source
                .push_message(&zeronium_doc::SessionMessageEntry {
                    id: format!("row-{i}"),
                    role: zeronium_doc::MessageRole::User,
                    parts: vec![zeronium_doc::MessagePart::Text {
                        id: "text".into(),
                        text: "x".repeat(2048),
                    }],
                    created_at: i,
                    device_id: "remote".into(),
                    status: None,
                    continuation_of: None,
                    duration_ms: None,
                    citations: Vec::new(),
                })
                .unwrap();
        }
        host.inner
            .store
            .save_snapshot_with_cursor("watched-whale", &source.export_snapshot().unwrap(), 0, 2)
            .unwrap();
        drop(source);
        let handle = host.open("watched-whale").unwrap();
        let start = std::time::Instant::now();
        let rx = handle.watch_messages();
        let attach = start.elapsed();
        assert_eq!(rx.borrow().entries.len(), 3000);

        let doc = handle.doc();
        let mut writer = zeronium_doc::SegmentWriter::begin(&doc, "reply", "dev-test", 1).unwrap();
        let mut commits = std::time::Duration::ZERO;
        for n in 1..=5 {
            let words = "streamed ".repeat(n);
            writer
                .sync(&[zeronium_doc::MessagePart::Text { id: "t".into(), text: words.clone() }])
                .unwrap();
            let start = std::time::Instant::now();
            handle.publish_messages_if_watched();
            commits += start.elapsed();
            let published = rx.borrow().entries.clone();
            assert_eq!(published.len(), 3001);
            assert_eq!(
                published.last().unwrap().parts,
                vec![zeronium_doc::MessagePart::Text { id: "t".into(), text: words }],
            );
        }
        let commit = commits / 5;
        eprintln!("watched whale: attach {attach:?}, a commit {commit:?}");
        assert!(
            commit * 5 < attach,
            "a commit ({commit:?}) should cost far less than reading the whole chat ({attach:?})"
        );
        let published: Vec<_> = rx.borrow().entries.iter().map(|e| (**e).clone()).collect();
        assert_eq!(handle.doc().read_entries_whole().unwrap(), published);
    }

    #[tokio::test]
    async fn waiting_messages_in_a_whale_cost_what_waits() {
        let (_dir, host) = host();
        let source = zeronium_doc::SessionDoc::init("waiting-whale").unwrap();
        for i in 0..3000 {
            source
                .push_message(&zeronium_doc::SessionMessageEntry {
                    id: format!("row-{i}"),
                    role: zeronium_doc::MessageRole::User,
                    parts: vec![zeronium_doc::MessagePart::Text {
                        id: "text".into(),
                        text: "x".repeat(2048),
                    }],
                    created_at: i,
                    device_id: "remote".into(),
                    status: None,
                    continuation_of: None,
                    duration_ms: None,
                    citations: Vec::new(),
                })
                .unwrap();
        }
        host.inner
            .store
            .save_snapshot_with_cursor("waiting-whale", &source.export_snapshot().unwrap(), 0, 2)
            .unwrap();
        drop(source);
        let handle = host.open("waiting-whale").unwrap();
        let start = std::time::Instant::now();
        let whole = handle.doc().read_entries_whole().unwrap();
        let read = start.elapsed();
        assert_eq!(whole.len(), 3000);
        assert!(host.waiting_messages("waiting-whale").unwrap().is_empty());
        let start = std::time::Instant::now();
        for _ in 0..5 {
            assert!(host.waiting_messages("waiting-whale").unwrap().is_empty());
        }
        let each = start.elapsed() / 5;
        eprintln!("waiting whale: whole read {read:?}, waiting_messages {each:?}");
        assert!(each * 5 < read, "waiting_messages ({each:?}) should cost far less than a whole read ({read:?})");
    }

    #[tokio::test]
    async fn whale_snapshot_opens_and_reopens_without_network() {
        let (_dir, host) = host();
        let source = zeronium_doc::SessionDoc::init("persisted-whale").unwrap();
        for i in 0..2000 {
            source
                .push_message(&zeronium_doc::SessionMessageEntry {
                    id: format!("row-{i}"),
                    role: zeronium_doc::MessageRole::User,
                    parts: vec![zeronium_doc::MessagePart::Text {
                        id: "text".into(),
                        text: "x".repeat(2048),
                    }],
                    created_at: i,
                    device_id: "remote".into(),
                    status: None,
                    continuation_of: None,
                    duration_ms: None,
                    citations: Vec::new(),
                })
                .unwrap();
        }
        host.inner
            .store
            .save_snapshot_with_cursor("persisted-whale", &source.export_snapshot().unwrap(), 0, 2)
            .unwrap();
        drop(source);
        let start = std::time::Instant::now();
        let handle = host.open("persisted-whale").unwrap();
        let rx = handle.watch_messages();
        assert_eq!(rx.borrow().entries.len(), 2000);
        eprintln!("offline whale cold open: {:?}", start.elapsed());
        drop(rx);
        handle.publish_messages_if_watched();
        let start = std::time::Instant::now();
        assert_eq!(handle.watch_messages().borrow().entries.len(), 2000);
        eprintln!("offline whale rebuilt mirror: {:?}", start.elapsed());
    }

    #[tokio::test]
    async fn transcript_attach_and_unwatched_clear_share_a_critical_section() {
        let (_dir, host) = host();
        let handle = host.open("cached").unwrap();
        handle
            .write_user_message("row", "locally persisted transcript", 0)
            .unwrap();
        let rx = handle.watch_messages();
        assert_eq!(rx.borrow().entries.len(), 1);
        drop(rx);

        let guard = super::lock(&handle.transcript_import);
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let worker_handle = handle.clone();
        let worker = std::thread::spawn(move || {
            started_tx.send(()).unwrap();
            worker_handle.publish_messages_if_watched();
            done_tx.send(()).unwrap();
        });
        started_rx.recv().unwrap();
        let result = done_rx.recv_timeout(std::time::Duration::from_millis(100));
        let rx = handle.messages_tx.subscribe();
        drop(guard);
        worker.join().unwrap();
        assert!(
            matches!(result, Err(std::sync::mpsc::RecvTimeoutError::Timeout)),
            "unwatched clear escaped attach's critical section"
        );
        assert_eq!(rx.borrow().entries.len(), 1, "no empty reset after attach");
        drop(rx);
        handle.publish_messages_if_watched();
        assert!(handle.messages_tx.borrow().entries.is_empty());
        assert_eq!(
            handle.watch_messages().borrow().entries.len(),
            1,
            "offline reopen rebuilds from local content"
        );
    }

    #[test]
    fn set_upserts_by_upload_id_and_clear_retires_only_its_entry() {
        let (_dir, host) = host();
        let rx = host.watch_transfers();
        assert!(rx.borrow().is_empty());

        host.transfer_progress_set("u1", "a.png", 0, 1_000);
        host.transfer_progress_set("u2", "b.png", 0, 400);
        host.transfer_progress_set("u1", "a.png", 300, 1_000);
        let snapshot = rx.borrow().clone();
        assert_eq!(snapshot.len(), 2, "upsert must not duplicate u1");
        let u1 = snapshot.iter().find(|t| t.upload_id == "u1").unwrap();
        assert_eq!((u1.done, u1.total), (300, 1_000));

        host.transfer_progress_clear("u1");
        let snapshot = rx.borrow().clone();
        assert_eq!(snapshot.len(), 1, "u2 must survive u1's retirement");
        assert_eq!(snapshot[0].upload_id, "u2");
    }

    #[test]
    fn guard_retires_the_entry_on_every_exit_path() {
        let (_dir, host) = host();
        let rx = host.watch_transfers();
        host.transfer_progress_set("u1", "a.png", 0, 9);
        {
            let _guard = TransferProgressGuard {
                host: &host,
                upload_id: "u1",
            };
            assert_eq!(rx.borrow().len(), 1);
        }
        assert!(
            rx.borrow().is_empty(),
            "a failed attempt must not leave a phantom ring behind"
        );
    }

    #[test]
    fn late_subscriber_sees_current_set_first() {
        let (_dir, host) = host();
        host.transfer_progress_set("u1", "a.png", 750, 1_000);
        let rx = host.watch_transfers();
        assert_eq!(rx.borrow().len(), 1);
        assert_eq!(rx.borrow()[0].done, 750);
    }
}

#[cfg(test)]
mod source_context_tests {
    use super::{DocHost, DocHostConfig};
    use std::process::Command;
    use std::sync::Arc;

    fn git(repo: &std::path::Path, args: &[&str]) {
        let status = Command::new("git")
            .args(args)
            .current_dir(repo)
            .status()
            .expect("git runs");
        assert!(status.success(), "git {args:?} failed");
    }

    #[tokio::test]
    async fn capture_source_context_reads_the_dispatch_checkout() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = dir.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-b", "feature/captured"]);
        git(&repo, &["config", "user.name", "Zeronium Test"]);
        git(&repo, &["config", "user.email", "zeronium@example.com"]);
        std::fs::write(repo.join("README.md"), "capture\n").unwrap();
        git(&repo, &["add", "README.md"]);
        git(&repo, &["commit", "-m", "capture"]);

        let store =
            Arc::new(zeronium_sync::DocsStore::open(dir.path().join("docs")).expect("store opens"));
        let host = DocHost::new(
            store,
            DocHostConfig {
                device_id: "device-a".into(),
                default_harness: zeronium_proto::HarnessId::Mock,
            },
        );
        host.set_repos(crate::repos::Repos::new(
            &dir.path().join("data"),
            "device-a",
        ));

        let context = host
            .capture_source_context(repo.to_str().unwrap())
            .await
            .expect("source context");
        assert_eq!(context.branch, "feature/captured");
        assert_eq!(context.cwd, repo.to_string_lossy());
        assert_eq!(
            context.repo_root,
            repo.canonicalize().unwrap().to_string_lossy()
        );
        assert!(context.head_sha.is_some());
        assert!(!context.checkout_id.is_empty());
    }
}

#[cfg(test)]
mod queued_message_prompt_tests {
    use super::{ATTACHMENT_ONLY_PROMPT, ATTACHMENT_PROMPT_HEADER, queued_message_prompt};

    #[test]
    fn dispatch_adds_the_attachment_transport_to_visible_queue_text() {
        let paths = vec!["/tmp/image.png".to_string()];
        assert_eq!(
            queued_message_prompt("inspect this", &paths),
            format!("inspect this\n\n{ATTACHMENT_PROMPT_HEADER}\n- /tmp/image.png")
        );
    }

    #[test]
    fn legacy_expanded_rows_are_not_expanded_twice() {
        let paths = vec!["/tmp/image.png".to_string()];
        let legacy = format!("inspect this\n\n{ATTACHMENT_PROMPT_HEADER}\n- /tmp/image.png");
        assert_eq!(queued_message_prompt(&legacy, &paths), legacy);
    }

    #[test]
    fn attachment_only_rows_get_a_non_empty_prompt_body() {
        let paths = vec!["/tmp/image.png".to_string()];
        assert_eq!(
            queued_message_prompt("", &paths),
            format!("{ATTACHMENT_ONLY_PROMPT}\n\n{ATTACHMENT_PROMPT_HEADER}\n- /tmp/image.png")
        );
    }
}

async fn chat_task(
    host: DocHost,
    weak: Weak<ChatDocHandle>,
    mut changed_rx: watch::Receiver<u64>,
    mut control_changes: watch::Receiver<u64>,
) {
    let control_host = host.clone();
    let control_weak = weak.clone();
    host.spawn_worker(async move {
        loop {
            let Some(handle) = control_weak.upgrade() else {
                break;
            };
            control_host.drain_command_kind(&handle, true).await;
            drop(handle);
            if control_changes.changed().await.is_err() {
                break;
            }
        }
    });
    {
        let Some(handle) = weak.upgrade() else { return };
        host.drain_commands(&handle).await;
        host.drain_queue(&handle).await;
    }
    let mut save_deadline: Option<tokio::time::Instant> = None;
    loop {
        let sleep_until = save_deadline.unwrap_or_else(tokio::time::Instant::now);
        tokio::select! {
            changed = changed_rx.changed() => {
                if changed.is_err() {
                    break;
                }
                let Some(handle) = weak.upgrade() else { break };
                let dirty = handle.take_dirty_roots();
                let messages_dirty = dirty & DIRTY_MESSAGES != 0;
                let queue_dirty = dirty & DIRTY_QUEUE != 0;
                let commands_dirty = dirty & DIRTY_COMMANDS != 0;
                let published = if messages_dirty || queue_dirty {
                    let publishing = handle.clone();
                    Some(tokio::task::spawn_blocking(move || {
                        if messages_dirty {
                            publishing.publish_messages_if_watched();
                        }
                        if queue_dirty {
                            publishing.publish_queue();
                        }
                    }))
                } else {
                    None
                };
                if commands_dirty {
                    host.drain_commands(&handle).await;
                }
                if queue_dirty {
                    host.drain_queue(&handle).await;
                }
                if let Some(published) = published {
                    let _ = published.await;
                }
                if save_deadline.is_none() {
                    save_deadline = Some(
                        tokio::time::Instant::now()
                            + std::time::Duration::from_millis(SNAPSHOT_DEBOUNCE_MS),
                    );
                }
            }
            _ = tokio::time::sleep_until(sleep_until), if save_deadline.is_some() => {
                save_deadline = None;
                let Some(handle) = weak.upgrade() else { break };
                if handle.persistence.is_none() { host.save_snapshot(&handle); }
                host.evict_over_budget();
            }
        }
    }
}

#[cfg(test)]
mod publication_eviction_tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_clean_stop_leaves_zero_snapshot_deltas() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store.clone(),
            DocHostConfig {
                device_id: "host".into(),
                default_harness: HarnessId::Mock,
            },
        );
        let ids = ["one", "two", "three"];
        let handles: Vec<_> = ids.iter().map(|id| host.open_local(id).unwrap()).collect();
        let edit = |round: usize| {
            for handle in &handles {
                let text = handle.doc().doc().get_text("body");
                text.insert(text.len_unicode(), &format!("round {round} ")).unwrap();
                handle.doc().doc().commit();
                handle.persistence.as_ref().unwrap().flush_sync();
            }
        };
        let deltas = || ids.iter().map(|id| store.snapshot_delta_stats(id).unwrap().0).sum::<u64>();
        for round in 0..3 {
            edit(round);
        }
        assert!(deltas() > 0, "the fixture made no deltas");
        host.flush_all();
        assert_eq!(deltas(), 0, "a clean stop left deltas behind");
        for handle in &handles {
            let (bytes, _, _) = store.load_snapshot_with_cursor(&handle.chat_id).unwrap().unwrap();
            let loaded = loro::LoroDoc::new();
            loaded.import(&bytes).unwrap();
            assert_eq!(loaded.get_deep_value(), handle.doc().doc().get_deep_value());
        }
        edit(3);
        assert!(deltas() > 0, "deltas resume after a clean stop that didn't end the process");
        host.prepare_for_version_change();
        assert_eq!(deltas(), 0, "a restart into another version left deltas behind");
        edit(4);
        edit(5);
        assert_eq!(deltas(), 0);
        drop(handles);
        host.shutdown_workers().await;
    }

    #[tokio::test]
    async fn caller_and_watch_protect_the_open_to_attach_handoff() {
        let dir = tempfile::tempdir().unwrap();
        let host = DocHost::new(
            Arc::new(DocsStore::open(dir.path()).unwrap()),
            DocHostConfig {
                device_id: "host".into(),
                default_harness: HarnessId::Mock,
            },
        );
        let held = host.open_local("held").unwrap();
        for i in 0..30 {
            host.open_local(&format!("other-{i}")).unwrap();
        }
        assert!(lock(&host.inner.handles).contains_key("held"));
        let watch = held.watch_messages();
        drop(held);
        for i in 30..60 {
            host.open_local(&format!("other-{i}")).unwrap();
        }
        assert!(lock(&host.inner.handles).contains_key("held"));
        drop(watch);
        host.open_local("overflow").unwrap();
        assert!(!lock(&host.inner.handles).contains_key("held"));
        host.shutdown_workers().await;
    }

    #[tokio::test]
    async fn a_chat_without_an_id_is_never_opened() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store.clone(),
            DocHostConfig {
                device_id: "writer".into(),
                default_harness: HarnessId::Mock,
            },
        );
        assert!(host.open("").is_err());
        assert!(host.open_local("").is_err());
        let steer = SessionCommandPayload::Steer { prompt: "hi".into(), message_id: None };
        assert!(host.queue_command_with_transfers("", steer, Vec::new()).is_err());
        assert!(lock(&host.inner.handles).is_empty());
        host.shutdown_workers().await;
    }

    #[tokio::test]
    async fn salvage_inspection_does_not_open_healthy_or_unrecoverable_chats() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store.clone(),
            DocHostConfig {
                device_id: "host".into(),
                default_harness: HarnessId::Mock,
            },
        );
        for n in 0..300 {
            let id = format!("healthy-{n}");
            let doc = SessionDoc::init(&id).unwrap();
            let entry: SessionMessageEntry = serde_json::from_value(serde_json::json!({
                "id": "message", "role": "user", "parts": [], "createdAt": 1, "deviceId": "host"
            }))
            .unwrap();
            doc.push_message(&entry).unwrap();
            store
                .save_snapshot_with_cursor(&id, &doc.export_snapshot().unwrap(), 0, 2)
                .unwrap();
            host.salvage_chat_transcript(&id).await.unwrap();
        }
        host.salvage_chat_transcript("no-recovery-source")
            .await
            .unwrap();
        assert!(lock(&host.inner.handles).is_empty());
        host.shutdown_workers().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn only_a_watched_chat_keeps_its_read_cache() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store,
            DocHostConfig { device_id: "here".into(), default_harness: HarnessId::Mock },
        );
        let handles: Vec<_> = (0..12).map(|i| host.open(&format!("chat-{i}")).unwrap()).collect();
        for handle in &handles {
            for m in 0..100 {
                handle.write_user_message(&format!("m{m}"), &"words ".repeat(40), m).unwrap();
            }
        }
        let watch = handles[0].watch_messages();
        for handle in &handles {
            assert_eq!(handle.doc().read_entries().unwrap().len(), 100);
            handle.write_user_message("later", "a change", 500).unwrap();
            handle.publish_messages_if_watched();
            assert_eq!(handle.doc().read_entries().unwrap().len(), 101);
        }
        assert_eq!(handles[0].doc().entries_cached(), 101, "the watched chat keeps its entries");
        let watched = handles[0].doc().cached_bytes();
        assert!(watched > 100 * 240, "its entries' bytes are counted: {watched}");
        for handle in &handles[1..] {
            assert_eq!(handle.doc().entries_cached(), 0, "an unwatched chat keeps no entries");
        }
        let floor = handles[1].resident_estimate();
        assert!(handles[0].resident_estimate() >= floor + watched, "the budget counts the watched chat's cache");
        drop(watch);
        handles[0].write_user_message("after", "a change", 600).unwrap();
        handles[0].publish_messages_if_watched();
        assert_eq!(handles[0].doc().entries_cached(), 0);
        drop(handles);
        host.shutdown_workers().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_evicted_chat_frees_its_doc_and_read_cache() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store,
            DocHostConfig { device_id: "here".into(), default_harness: HarnessId::Mock },
        );
        let handle = host.open("big").unwrap();
        for i in 0..200 {
            handle.write_user_message(&format!("m{i}"), "words", i).unwrap();
        }
        let watch = handle.watch_messages();
        assert_eq!(handle.doc().read_entries().unwrap().len(), 200);
        assert_eq!(handle.doc().entries_cached(), 200);
        drop(watch);
        handle.write_user_message("unwatched", "words", 999).unwrap();
        handle.publish_messages_if_watched();
        assert_eq!(handle.doc().entries_cached(), 0, "an unwatched chat keeps no second copy");
        let doc = Arc::downgrade(&handle.doc_arc());
        drop(handle);
        for i in 0..WARM_DOC_CAP {
            host.open(&format!("other-{i}")).unwrap();
        }
        host.open("overflow").unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                host.evict_over_budget();
                if !lock(&host.inner.handles).contains_key("big") && doc.upgrade().is_none() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the evicted chat's doc (and its read cache) is freed");
        host.shutdown_workers().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn chats_for_remote_host_and_salvage_avoid_unnecessary_snapshot_loads() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(DocsStore::open(dir.path()).unwrap());
        let ws = crate::workspace_host::WorkspaceHost::open(
            store.clone(),
            crate::workspace_host::WorkspaceHostConfig {
                device_id: "local-dev".into(),
                device_name: "Local".into(),
                platform: "macos".into(),
                org_id: "org".into(),
                user_id: "user".into(),
            },
        )
        .unwrap();
        let now = chrono::Utc::now();
        ws.import_chat_row(&zeronium_proto::Chat {
            id: "remote-chat".into(),
            device_id: "remote-dev".into(),
            title: Some("Remote".into()),
            archived: false,
            cwd: None,
            branch: None,
            checkout_id: None,
            source_context: None,
            config: None,
            last_message_preview: None,
            last_message_at: None,
            created_at: now,
            harness_session_id: None,
            harness_session_cwd: None,
            harness_session_harness: None,
            space_id: None,
            parent_chat_id: None,
            last_seen_at: None,
            room_gen: Some(2),
            child_kind: None,
            sleep: None,
        })
        .unwrap();

        // Save a base + delta for remote-chat; has_snapshot must NOT trigger delta merge!
        let doc = SessionDoc::init("remote-chat").unwrap();
        let vv = doc.doc().oplog_vv();
        let base = store
            .save_base_snapshot("remote-chat", &doc.export_snapshot().unwrap(), 1, 2)
            .unwrap();
        doc.push_message(&SessionMessageEntry {
            id: "u1".into(),
            role: MessageRole::User,
            parts: vec![MessagePart::Text {
                id: "t0".into(),
                text: "hi".into(),
            }],
            created_at: 1,
            device_id: "remote-dev".into(),
            status: Some(MessageStatus::Complete),
            continuation_of: None,
            duration_ms: None,
            citations: Vec::new(),
        })
        .unwrap();
        let delta = doc.export(loro::ExportMode::updates(&vv)).unwrap();
        assert!(store.append_snapshot_delta("remote-chat", base, &delta, 2).unwrap());

        let host = DocHost::new(
            store.clone(),
            DocHostConfig {
                device_id: "local-dev".into(),
                default_harness: HarnessId::Mock,
            },
        );
        host.set_workspace(ws);

        let before_merges = store.delta_merges();
        let remote = host.chats_for_remote_host("remote-dev");
        assert_eq!(remote, vec!["remote-chat".to_string()]);
        assert_eq!(
            store.delta_merges(),
            before_merges,
            "chats_for_remote_host must use has_snapshot without merging snapshots"
        );

        // Salvage on an epoch-2 chat without `.pre-chat2` rollback must skip in O(1) without loading.
        store
            .save_snapshot_with_cursor("epoch2-no-rollback", b"not-even-loro", 0, 2)
            .unwrap();
        host.salvage_chat_transcript("epoch2-no-rollback")
            .await
            .expect("epoch >= 2 without rollback must skip before loading snapshot");

        // Salvage WITH a `.pre-chat2` rollback still recovers into an empty epoch-2 chat.
        let fat = SessionDoc::init("needs-salvage").unwrap();
        fat.push_message(&SessionMessageEntry {
            id: "orig-1".into(),
            role: MessageRole::User,
            parts: vec![MessagePart::Text {
                id: "t0".into(),
                text: "preserved".into(),
            }],
            created_at: 1,
            device_id: "local-dev".into(),
            status: Some(MessageStatus::Complete),
            continuation_of: None,
            duration_ms: None,
            citations: Vec::new(),
        })
        .unwrap();
        let empty = SessionDoc::init("needs-salvage").unwrap();
        store
            .save_snapshot_with_cursor("needs-salvage", &empty.export_snapshot().unwrap(), 0, 2)
            .unwrap();
        store
            .save_snapshot("needs-salvage.pre-chat2", &fat.export_snapshot().unwrap())
            .unwrap();
        host.salvage_chat_transcript("needs-salvage").await.unwrap();
        let salvaged_handle = host.open("needs-salvage").unwrap();
        let entries = salvaged_handle.doc().read_entries().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].id, "orig-1");
        drop(salvaged_handle);
        host.shutdown_workers().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn chat_task_dirty_flags_skip_queue_and_commands_during_message_streaming() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store,
            DocHostConfig {
                device_id: "host".into(),
                default_harness: HarnessId::Mock,
            },
        );
        let handle = host.open("stream-dirty").unwrap();
        let _rx = handle.watch_messages();
        // Let initial startup drains settle.
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
        let q_pub_before = handle.queue_publishes.load(Ordering::Relaxed);
        let q_drain_before = handle.queue_drains.load(Ordering::Relaxed);
        let c_drain_before = handle.command_drains.load(Ordering::Relaxed);

        let doc = handle.doc();
        let mut writer = zeronium_doc::SegmentWriter::begin(&doc, "a1", "host", 1).unwrap();
        let mut text = String::new();
        for i in 0..8 {
            text.push_str(&format!("chunk-{i} "));
            writer
                .sync(&[MessagePart::Text {
                    id: "p0".into(),
                    text: text.clone(),
                }])
                .unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
        assert_eq!(
            handle.queue_publishes.load(Ordering::Relaxed),
            q_pub_before,
            "streaming message appends must not publish queue"
        );
        assert_eq!(
            handle.queue_drains.load(Ordering::Relaxed),
            q_drain_before,
            "streaming message appends must not drain queue"
        );
        assert_eq!(
            handle.command_drains.load(Ordering::Relaxed),
            c_drain_before,
            "streaming message appends must not drain commands"
        );

        // Mutating queue triggers publish_queue + drain_queue, not drain_commands.
        handle
            .doc()
            .push_queued(&QueuedMessage {
                id: "q1".into(),
                text: "queued".into(),
                attachments: Vec::new(),
                hold_for_turn_end: false,
                issued_by: "host".into(),
                issued_at: 2,
                edited_at: None,
                delivery_gate: None,
                config: None,
            })
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while handle.queue_publishes.load(Ordering::Relaxed) == q_pub_before
                || handle.queue_drains.load(Ordering::Relaxed) == q_drain_before
            {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("queue edit must trigger queue publish and drain");
        assert_eq!(
            handle.command_drains.load(Ordering::Relaxed),
            c_drain_before,
            "queue edit must not drain commands"
        );

        // Mutating commands triggers command drain.
        handle
            .doc()
            .queue_command(&SessionCommandEntry {
                id: "cmd-1".into(),
                payload: SessionCommandPayload::Interrupt {},
                issued_by: "host".into(),
                issued_at: 3,
                based_on: None,
                expires_at: None,
                status: SessionCommandStatus::Pending,
                resolution: None,
            })
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while handle.command_drains.load(Ordering::Relaxed) == c_drain_before {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("command edit must trigger command drain");

        drop(handle);
        host.shutdown_workers().await;
    }

}


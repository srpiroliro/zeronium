//! Direct P2P mesh coordinator inside `zeronium-engine`.
//!
//! Bridges `zeronium_peer::PeerNode` (mTLS QUIC + TLS/TCP fallback, multi-route failover,
//! pairing) with every engine subsystem:
//! - `StreamKind::Rpc`      -> `zeronium_rpc::serve_peer_rpc_stream` (direct RPC forwarding)
//! - `StreamKind::Registry` -> pairwise HLC `RegistryDoc` CRDT sync (`WorkspaceHost`)
//! - `StreamKind::Doc`      -> bidirectional Loro `SessionDoc` VV delta sync (`DocHost`)
//! - `StreamKind::Terminal` -> direct `zeronium_term_link::link::serve` PTY streams (`Terminals`)
//! - `StreamKind::Preview`  -> direct companion HTTP/WS preview tunnels (`PreviewService`)
//! - `StreamKind::Blob`     -> direct large tool-output sidecar fetches (`DocHost`)

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;
use tokio::sync::{Notify, Semaphore};
use tokio_util::sync::CancellationToken;

use zeronium_peer::stream::{
    DOC_FRAME_DELTA, DOC_FRAME_DELTA_DEFLATE, DOC_FRAME_VV, FrameReader, decode_doc_delta_frame,
    encode_doc_delta_frame, encode_doc_vv_frame, read_frame, write_frame,
};
use zeronium_peer::{PeerEvent, PeerNode, PeerStream, StreamKind};
use zeronium_proto::ChatSyncState;
use zeronium_rpc::RpcService;

use crate::doc_host::{DocHost, PeerDocSync};
use crate::now_ms;
use crate::terminals::Terminals;
use crate::workspace_host::WorkspaceHost;

const PRESENCE_REFRESH_INTERVAL: Duration = Duration::from_secs(15);
/// Minimum spacing of chat-doc pushes to a phone (~11 Hz). Every push is a radio wake-up,
/// a decrypt, a Loro import and a re-layout there, and a streaming agent changes the doc
/// per token; a burst inside the gap goes out as one merged update, never > 90 ms late.
const MOBILE_DOC_PUSH_GAP: Duration = Duration::from_millis(90);
const REGISTRY_FALLBACK_DELAY: Duration = Duration::from_millis(350);

const DOC_OPEN_STREAM_TIMEOUT: Duration = Duration::from_secs(5);
const DOC_HANDSHAKE_VV_TIMEOUT: Duration = Duration::from_secs(5);
const DOC_CATCHUP_IDLE_TIMEOUT: Duration = Duration::from_secs(12);
const DOC_RETRY_MIN: Duration = Duration::from_millis(250);
const DOC_RETRY_MAX: Duration = Duration::from_secs(5);
const DOC_IDLE_STREAM_GRACE: Duration = Duration::from_secs(12);
const DOC_IDLE_CHECK_INTERVAL: Duration = Duration::from_secs(3);
const MAX_DOC_STREAMS_PER_PEER: usize = 48;
const TIE_BREAK_PROTECT_WINDOW: Duration = Duration::from_secs(2);

const PREWARM_RECENT_CHATS: usize = 8;
const MAX_CONCURRENT_PREWARM: usize = 2;
const PREWARM_COALESCE: Duration = Duration::from_millis(200);
const PREWARM_WAIT_MAX: Duration = Duration::from_secs(6);

const BLOB_STATUS_OK: u8 = 0x00;
const BLOB_STATUS_ERR: u8 = 0x01;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StreamDir {
    Outbound,
    Inbound,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DocSyncPhase {
    Connecting,
    Synced,
    Offline,
}

struct ActiveDocStream {
    gen_id: u64,
    dir: StreamDir,
    token: CancellationToken,
    handshake_done: Arc<AtomicBool>,
    replaced_by_inbound: Arc<AtomicBool>,
    started_at: Instant,
    last_activity_ms: Arc<AtomicI64>,
}

struct DocSupervisor {
    host_device: String,
    wake: Arc<Notify>,
    force_resync: Arc<AtomicBool>,
    stop: CancellationToken,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DocStreamOutcome {
    ReplacedByInbound,
    HandshakeStalled,
    IdleClosed,
    Ended { settled: bool },
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "camelCase")]
enum RegistrySyncMsg {
    Digest { clocks: HashMap<String, String> },
    Ops { ops: Vec<zeronium_doc::RowOp> },
}

fn row_op_key(op: &zeronium_doc::RowOp) -> String {
    format!("{}\0{}", op.kind, op.id)
}

fn row_op_max_clock(op: &zeronium_doc::RowOp) -> String {
    let mut best = op.hlc.as_str();
    if let Some(clocks) = &op.clocks {
        for c in clocks.values() {
            if c.as_str() > best {
                best = c.as_str();
            }
        }
    }
    best.to_string()
}

fn merge_peer_clock(known: &mut HashMap<String, String>, key: String, clock: String) {
    match known.get_mut(&key) {
        Some(existing) if clock > *existing => *existing = clock,
        Some(_) => {}
        None => {
            known.insert(key, clock);
        }
    }
}

fn record_ops_in_known(known: &mut HashMap<String, String>, ops: &[zeronium_doc::RowOp]) {
    for op in ops {
        merge_peer_clock(known, row_op_key(op), row_op_max_clock(op));
    }
}

struct PeerMeshInner {
    node: PeerNode,
    workspace: WorkspaceHost,
    doc_host: DocHost,
    previews: zeronium_preview::PreviewService,
    terminals: Terminals,
    rpc_service: Arc<dyn RpcService>,
    stop: CancellationToken,
    stream_gen: AtomicU64,
    registry_streams: Mutex<HashMap<String, (u64, CancellationToken)>>,
    doc_streams: Mutex<HashMap<(String, String), ActiveDocStream>>,
    doc_supervisors: Mutex<HashMap<String, DocSupervisor>>,
    doc_phases: Mutex<HashMap<(String, String), DocSyncPhase>>,
    /// (peer, chat) pairs whose local doc can't take that peer's updates (its shallow history
    /// lacks what they depend on). Their next stream announces an empty version, which makes
    /// the peer send a whole snapshot to rebase onto.
    doc_needs_snapshot: Mutex<HashSet<(String, String)>>,
    prewarm_wake: Arc<Notify>,
    prewarm_sem: Arc<Semaphore>,
    prewarm_watermarks: Mutex<HashMap<String, Option<i64>>>,
}

#[derive(Clone)]
pub struct PeerMesh {
    inner: Arc<PeerMeshInner>,
}

impl PeerDocSync for PeerMesh {
    fn ensure_chat_sync(&self, host_device: &str, chat_id: &str, force: bool) {
        self.ensure_doc_sync_with(host_device, chat_id, force);
    }

    fn chat_sync_state(&self, host_device: &str, chat_id: &str) -> ChatSyncState {
        let phase = lock(&self.inner.doc_phases)
            .get(&(host_device.to_owned(), chat_id.to_owned()))
            .copied();
        match phase {
            Some(DocSyncPhase::Synced) => ChatSyncState::Synced,
            Some(DocSyncPhase::Connecting) => ChatSyncState::Connecting,
            Some(DocSyncPhase::Offline) => ChatSyncState::Offline,
            None => {
                if self.inner.node.is_online(host_device) {
                    ChatSyncState::Waiting
                } else {
                    ChatSyncState::Offline
                }
            }
        }
    }

    fn chat_connected(&self, host_device: &str, chat_id: &str) -> bool {
        if !self.inner.node.is_online(host_device) {
            return false;
        }
        lock(&self.inner.doc_streams)
            .get(&(host_device.to_owned(), chat_id.to_owned()))
            .is_some_and(|slot| {
                !slot.token.is_cancelled() && slot.handshake_done.load(Ordering::Acquire)
            })
    }
}

impl PeerMesh {
    pub fn start(
        node: PeerNode,
        workspace: WorkspaceHost,
        doc_host: DocHost,
        previews: zeronium_preview::PreviewService,
        terminals: Terminals,
        rpc_service: Arc<dyn RpcService>,
    ) -> Self {
        let mesh = Self {
            inner: Arc::new(PeerMeshInner {
                node: node.clone(),
                workspace,
                doc_host: doc_host.clone(),
                previews: previews.clone(),
                terminals,
                rpc_service,
                stop: CancellationToken::new(),
                stream_gen: AtomicU64::new(1),
                registry_streams: Mutex::new(HashMap::new()),
                doc_streams: Mutex::new(HashMap::new()),
                doc_supervisors: Mutex::new(HashMap::new()),
                doc_phases: Mutex::new(HashMap::new()),
                doc_needs_snapshot: Mutex::new(HashSet::new()),
                prewarm_wake: Arc::new(Notify::new()),
                prewarm_sem: Arc::new(Semaphore::new(MAX_CONCURRENT_PREWARM)),
                prewarm_watermarks: Mutex::new(HashMap::new()),
            }),
        };

        // Attach PeerNode to PreviewService so preview catalogs & direct tunnels flow over P2P.
        previews.attach_peer_node(node.clone());

        // Wire DocHost's supervised peer doc sync and direct blob fetcher.
        doc_host.set_peer_doc_sync(Arc::new(mesh.clone()));
        {
            let mesh_blob = mesh.clone();
            doc_host.set_peer_blob_fetcher(Arc::new(move |device_id: String, blob_ref: String| {
                let mesh_blob = mesh_blob.clone();
                Box::pin(async move { mesh_blob.fetch_blob(&device_id, &blob_ref).await })
            }));
        }

        // Wire incoming P2P stream dispatcher on PeerNode.
        {
            let mesh_in = mesh.clone();
            node.set_stream_handler(Arc::new(move |peer_id, kind, tag, stream| {
                let mesh_in = mesh_in.clone();
                Box::pin(async move {
                    mesh_in.dispatch_incoming(peer_id, kind, tag, stream);
                })
            }));
        }

        // Spawn event loop (PeerOnline, PeerOffline, RouteSwitched, WakeDoc).
        {
            let mesh_ev = mesh.clone();
            tokio::spawn(async move {
                mesh_ev.run_event_loop().await;
            });
        }

        // Spawn OS network-change & wake bridge -> PeerNode::notify_network_changed().
        {
            let node_wake = node.clone();
            let stop = mesh.inner.stop.child_token();
            tokio::spawn(async move {
                let mut wake = zeronium_sync::wake::subscribe();
                let mut online = zeronium_sync::wake::subscribe_online();
                loop {
                    tokio::select! {
                        _ = stop.cancelled() => break,
                        res = wake.recv() => {
                            if res.is_err() {
                                continue;
                            }
                            node_wake.notify_network_changed();
                        }
                        res = online.recv() => {
                            if res.is_err() {
                                continue;
                            }
                            node_wake.notify_network_changed();
                        }
                    }
                }
            });
        }

        // Spawn periodic presence refresher for connected peers so WatchDevices stays fresh.
        {
            let workspace = mesh.inner.workspace.clone();
            let stop = mesh.inner.stop.child_token();
            tokio::spawn(async move {
                let mut tick = tokio::time::interval(PRESENCE_REFRESH_INTERVAL);
                tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                loop {
                    tokio::select! {
                        _ = stop.cancelled() => break,
                        _ = tick.tick() => {
                            workspace.refresh_online_peers_presence();
                        }
                    }
                }
            });
        }

        // Desktop peers gently prewarm the most recently updated remote chats on online
        // desktop peers so clicking a recent remote chat opens immediately from local SQLite.
        if !node.is_mobile() {
            let mesh_prewarm = mesh.clone();
            tokio::spawn(async move {
                mesh_prewarm.run_prewarm_loop().await;
            });
        }

        mesh
    }

    pub fn node(&self) -> &PeerNode {
        &self.inner.node
    }

    /// Phones get a chat's changes at most ~11 times a second; desktops get every one.
    fn doc_push_gap(&self, peer_id: &str) -> Option<Duration> {
        self.inner
            .node
            .peer_is_mobile(peer_id)
            .then_some(MOBILE_DOC_PUSH_GAP)
    }

    pub fn shutdown(&self) {
        self.inner.stop.cancel();
        for (_, sup) in lock(&self.inner.doc_supervisors).drain() {
            sup.stop.cancel();
        }
        for (_, (_, tok)) in lock(&self.inner.registry_streams).drain() {
            tok.cancel();
        }
        for (_, slot) in lock(&self.inner.doc_streams).drain() {
            slot.token.cancel();
        }
        self.inner.node.shutdown();
    }

    /// For an `OutboundOnly` peer, never open a `StreamKind::Doc` stream unless the chat
    /// is genuinely owned by that peer (prevents leaking controller or third-party chats).
    fn doc_sync_allowed(&self, peer_id: &str, chat_id: &str) -> bool {
        if self.inner.node.allows_inbound_from(peer_id) {
            return true;
        }
        self.inner
            .workspace
            .chat(chat_id)
            .ok()
            .flatten()
            .is_some_and(|chat| chat.device_id == peer_id)
    }

    pub fn ensure_doc_sync(&self, target_device_id: &str, chat_id: &str) {
        self.ensure_doc_sync_with(target_device_id, chat_id, false);
    }

    pub fn ensure_doc_sync_with(&self, target_device_id: &str, chat_id: &str, force: bool) {
        if target_device_id == self.inner.node.device_id() || chat_id.is_empty() {
            return;
        }
        if !self.doc_sync_allowed(target_device_id, chat_id) {
            tracing::warn!(
                peer = %target_device_id,
                chat = %chat_id,
                "refused doc sync to outbound-only peer for chat not hosted by that peer"
            );
            return;
        }
        if force {
            if self.inner.node.is_online(target_device_id) {
                self.inner.node.check_links();
            } else {
                self.inner.node.retry_peer(target_device_id);
            }
            let key = (target_device_id.to_owned(), chat_id.to_owned());
            if let Some(prev) = lock(&self.inner.doc_streams).remove(&key) {
                prev.token.cancel();
            }
            self.set_doc_phase(
                target_device_id,
                chat_id,
                if self.inner.node.is_online(target_device_id) {
                    DocSyncPhase::Connecting
                } else {
                    DocSyncPhase::Offline
                },
            );
        } else if !self.inner.node.is_online(target_device_id) {
            self.inner.node.retry_peer(target_device_id);
            self.set_doc_phase(target_device_id, chat_id, DocSyncPhase::Offline);
        } else if !self.has_live_doc_stream(target_device_id, chat_id) {
            self.set_doc_phase(target_device_id, chat_id, DocSyncPhase::Connecting);
        }

        let mut sups = lock(&self.inner.doc_supervisors);
        if let Some(existing) = sups.get(chat_id)
            && existing.host_device == target_device_id
            && !existing.stop.is_cancelled()
        {
            if force {
                existing.force_resync.store(true, Ordering::Release);
            }
            existing.wake.notify_one();
            return;
        }
        if let Some(old) = sups.remove(chat_id) {
            old.stop.cancel();
        }
        let wake = Arc::new(Notify::new());
        let force_resync = Arc::new(AtomicBool::new(force));
        let stop = self.inner.stop.child_token();
        sups.insert(
            chat_id.to_owned(),
            DocSupervisor {
                host_device: target_device_id.to_owned(),
                wake: wake.clone(),
                force_resync: force_resync.clone(),
                stop: stop.clone(),
            },
        );
        drop(sups);

        let mesh = self.clone();
        let peer_id = target_device_id.to_owned();
        let chat = chat_id.to_owned();
        tokio::spawn(async move {
            mesh.run_doc_supervisor(peer_id, chat, wake, force_resync, stop)
                .await;
        });
    }

    fn set_doc_phase(&self, peer_id: &str, chat_id: &str, phase: DocSyncPhase) {
        let key = (peer_id.to_owned(), chat_id.to_owned());
        let changed = {
            let mut map = lock(&self.inner.doc_phases);
            let prev = map.insert(key, phase);
            prev != Some(phase)
        };
        if changed {
            self.inner.doc_host.notify_doc_sync_changed();
        }
    }

    /// The version this side opens a doc stream with: its own, or an empty one when it needs
    /// the peer's whole snapshot.
    fn doc_announce_vv(
        &self,
        peer_id: &str,
        chat_id: &str,
        handle: &crate::doc_host::ChatDocHandle,
    ) -> loro::VersionVector {
        let key = (peer_id.to_owned(), chat_id.to_owned());
        if lock(&self.inner.doc_needs_snapshot).contains(&key) {
            loro::VersionVector::default()
        } else {
            handle.doc().doc().oplog_vv()
        }
    }

    fn set_doc_needs_snapshot(&self, peer_id: &str, chat_id: &str, needs: bool) {
        let key = (peer_id.to_owned(), chat_id.to_owned());
        let mut set = lock(&self.inner.doc_needs_snapshot);
        if needs {
            set.insert(key);
        } else {
            set.remove(&key);
        }
    }

    fn clear_doc_phase_if_no_stream(&self, peer_id: &str, chat_id: &str) {
        if self.has_live_doc_stream(peer_id, chat_id) {
            return;
        }
        let key = (peer_id.to_owned(), chat_id.to_owned());
        let removed = lock(&self.inner.doc_phases).remove(&key).is_some();
        if removed {
            self.inner.doc_host.notify_doc_sync_changed();
        }
    }

    fn wake_supervisor(&self, chat_id: &str) {
        if let Some(sup) = lock(&self.inner.doc_supervisors).get(chat_id) {
            sup.wake.notify_one();
        }
    }

    fn wake_supervisors_for_peer(&self, peer_id: &str) {
        let wakes: Vec<Arc<Notify>> = lock(&self.inner.doc_supervisors)
            .values()
            .filter(|s| s.host_device == peer_id)
            .map(|s| s.wake.clone())
            .collect();
        for w in wakes {
            w.notify_one();
        }
    }

    fn has_live_doc_stream(&self, peer_id: &str, chat_id: &str) -> bool {
        lock(&self.inner.doc_streams)
            .get(&(peer_id.to_owned(), chat_id.to_owned()))
            .is_some_and(|slot| !slot.token.is_cancelled())
    }

    /// Keep per-peer concurrent doc streams bounded below QUIC's 256-stream cap by
    /// evicting the oldest idle non-active stream when the budget is reached.
    fn evict_idle_doc_stream_if_over_cap(&self, peer_id: &str, protect_chat: &str) {
        let mut streams = lock(&self.inner.doc_streams);
        let peer_count = streams.keys().filter(|(p, _)| p == peer_id).count();
        if peer_count < MAX_DOC_STREAMS_PER_PEER {
            return;
        }
        let victim = streams
            .iter()
            .filter(|((p, c), _)| {
                p == peer_id
                    && c != protect_chat
                    && !self.inner.doc_host.is_chat_active(c)
            })
            .min_by_key(|(_, slot)| slot.last_activity_ms.load(Ordering::Relaxed))
            .map(|(k, _)| k.clone());
        if let Some(key) = victim
            && let Some(slot) = streams.remove(&key)
        {
            tracing::debug!(peer = %key.0, chat = %key.1, "evicting idle doc stream to preserve stream budget");
            slot.token.cancel();
        }
    }

    async fn run_doc_supervisor(
        self,
        peer_id: String,
        chat_id: String,
        wake: Arc<Notify>,
        force_resync: Arc<AtomicBool>,
        stop: CancellationToken,
    ) {
        let mut backoff = DOC_RETRY_MIN;
        let mut idle_since: Option<Instant> = None;
        let key = (peer_id.clone(), chat_id.clone());

        loop {
            if stop.is_cancelled() || !self.doc_sync_allowed(&peer_id, &chat_id) {
                break;
            }
            let active = self.inner.doc_host.is_chat_active(&chat_id);
            let forced = force_resync.swap(false, Ordering::AcqRel);
            if active || forced {
                idle_since = None;
            }
            if !forced && self.has_live_doc_stream(&peer_id, &chat_id) {
                tokio::select! {
                    _ = stop.cancelled() => break,
                    _ = wake.notified() => {
                        backoff = DOC_RETRY_MIN;
                        continue;
                    }
                    _ = tokio::time::sleep(DOC_IDLE_CHECK_INTERVAL) => continue,
                }
            }
            if !active && !forced {
                let since = *idle_since.get_or_insert_with(Instant::now);
                if since.elapsed() >= DOC_IDLE_STREAM_GRACE {
                    self.clear_doc_phase_if_no_stream(&peer_id, &chat_id);
                    break;
                }
            }
            if !self.inner.node.is_online(&peer_id) {
                self.set_doc_phase(&peer_id, &chat_id, DocSyncPhase::Offline);
                if active || forced {
                    self.inner.node.retry_peer(&peer_id);
                }
                tokio::select! {
                    _ = stop.cancelled() => break,
                    _ = wake.notified() => {
                        backoff = DOC_RETRY_MIN;
                        continue;
                    }
                    _ = tokio::time::sleep(DOC_RETRY_MAX) => continue,
                }
            }

            self.evict_idle_doc_stream_if_over_cap(&peer_id, &chat_id);
            self.set_doc_phase(&peer_id, &chat_id, DocSyncPhase::Connecting);

            // Open local handle and encode our initial VV before opening the stream so the
            // stream header and DOC_FRAME_VV travel together in the very first packet.
            let mesh_pre = self.clone();
            let peer_pre = peer_id.clone();
            let chat_pre = chat_id.clone();
            let preopened = match tokio::task::spawn_blocking(move || {
                let handle = mesh_pre.inner.doc_host.open_for_peer_sync(&chat_pre)?;
                let announced = mesh_pre.doc_announce_vv(&peer_pre, &chat_pre, &handle);
                let frame = encode_doc_vv_frame(&announced.encode());
                Ok::<_, crate::EngineError>(((handle, announced), frame))
            })
            .await
            {
                Ok(Ok(pair)) => pair,
                Ok(Err(err)) => {
                    tracing::warn!(peer = %peer_id, chat = %chat_id, error = %err, "doc sync: pre-open failed");
                    tokio::select! {
                        _ = stop.cancelled() => break,
                        _ = wake.notified() => { backoff = DOC_RETRY_MIN; }
                        _ = tokio::time::sleep(backoff) => { backoff = (backoff * 2).min(DOC_RETRY_MAX); }
                    }
                    continue;
                }
                Err(err) => {
                    tracing::warn!(peer = %peer_id, chat = %chat_id, error = %err, "doc sync: pre-open task panicked");
                    break;
                }
            };
            let (preopened_handle, first_vv_frame) = preopened;

            let open_res = tokio::select! {
                _ = stop.cancelled() => break,
                res = tokio::time::timeout(
                    DOC_OPEN_STREAM_TIMEOUT,
                    self.inner.node.open_stream_with_frame(
                        &peer_id,
                        StreamKind::Doc,
                        &chat_id,
                        &first_vv_frame,
                    ),
                ) => res,
            };
            match open_res {
                Ok(Ok(stream)) => {
                    let my_gen = self.inner.stream_gen.fetch_add(1, Ordering::Relaxed);
                    let stream_tok = stop.child_token();
                    let handshake_done = Arc::new(AtomicBool::new(false));
                    let replaced_by_inbound = Arc::new(AtomicBool::new(false));
                    let last_activity_ms = Arc::new(AtomicI64::new(now_ms()));

                    let mut keep_inbound = false;
                    {
                        let mut map = lock(&self.inner.doc_streams);
                        if let Some(existing) = map.get(&key)
                            && !existing.token.is_cancelled()
                            && existing.dir == StreamDir::Inbound
                            && (existing.handshake_done.load(Ordering::Acquire)
                                || self.inner.node.device_id() > peer_id.as_str())
                        {
                            keep_inbound = true;
                        } else if let Some(prev) = map.insert(
                            key.clone(),
                            ActiveDocStream {
                                gen_id: my_gen,
                                dir: StreamDir::Outbound,
                                token: stream_tok.clone(),
                                handshake_done: handshake_done.clone(),
                                replaced_by_inbound: replaced_by_inbound.clone(),
                                started_at: Instant::now(),
                                last_activity_ms: last_activity_ms.clone(),
                            },
                        ) {
                            prev.token.cancel();
                        }
                    }
                    if keep_inbound {
                        drop(stream);
                        backoff = DOC_RETRY_MIN;
                        continue;
                    }

                    let gap = self.doc_push_gap(&peer_id);
                    let outcome = run_doc_sync_stream(
                        self.clone(),
                        self.inner.doc_host.clone(),
                        peer_id.clone(),
                        chat_id.clone(),
                        stream,
                        stream_tok,
                        handshake_done,
                        replaced_by_inbound,
                        last_activity_ms,
                        gap,
                        Some(preopened_handle),
                    )
                    .await;

                    {
                        let mut map = lock(&self.inner.doc_streams);
                        if map.get(&key).is_some_and(|s| s.gen_id == my_gen) {
                            map.remove(&key);
                        }
                    }

                    match outcome {
                        DocStreamOutcome::ReplacedByInbound => {
                            backoff = DOC_RETRY_MIN;
                            continue;
                        }
                        DocStreamOutcome::IdleClosed => {
                            if !self.inner.doc_host.is_chat_active(&chat_id) {
                                self.clear_doc_phase_if_no_stream(&peer_id, &chat_id);
                                break;
                            }
                            backoff = DOC_RETRY_MIN;
                            continue;
                        }
                        DocStreamOutcome::HandshakeStalled => {
                            tracing::warn!(
                                peer = %peer_id,
                                chat = %chat_id,
                                "doc sync handshake stalled; probing link and retrying"
                            );
                            self.inner.node.check_links();
                            if self.inner.node.is_online(&peer_id) {
                                self.set_doc_phase(&peer_id, &chat_id, DocSyncPhase::Connecting);
                            } else {
                                self.set_doc_phase(&peer_id, &chat_id, DocSyncPhase::Offline);
                            }
                        }
                        DocStreamOutcome::Ended { settled } => {
                            if settled {
                                backoff = DOC_RETRY_MIN;
                                if !self.inner.doc_host.is_chat_active(&chat_id) {
                                    self.clear_doc_phase_if_no_stream(&peer_id, &chat_id);
                                    break;
                                }
                            }
                            if !self.inner.node.is_online(&peer_id) {
                                self.set_doc_phase(&peer_id, &chat_id, DocSyncPhase::Offline);
                            } else {
                                self.set_doc_phase(&peer_id, &chat_id, DocSyncPhase::Connecting);
                            }
                        }
                    }
                }
                Ok(Err(err)) => {
                    tracing::debug!(
                        peer = %peer_id,
                        chat = %chat_id,
                        error = %err,
                        "doc sync stream open failed; retrying"
                    );
                    if self.inner.node.is_online(&peer_id) {
                        self.inner.node.check_links();
                    } else {
                        self.set_doc_phase(&peer_id, &chat_id, DocSyncPhase::Offline);
                    }
                }
                Err(_) => {
                    tracing::warn!(
                        peer = %peer_id,
                        chat = %chat_id,
                        "doc sync stream open timed out; probing link"
                    );
                    self.inner.node.check_links();
                }
            }

            tokio::select! {
                _ = stop.cancelled() => break,
                _ = wake.notified() => {
                    backoff = DOC_RETRY_MIN;
                }
                _ = tokio::time::sleep(backoff) => {
                    backoff = (backoff * 2).min(DOC_RETRY_MAX);
                }
            }
        }

        let mut sups = lock(&self.inner.doc_supervisors);
        if sups.get(&chat_id).is_some_and(|s| Arc::ptr_eq(&s.wake, &wake)) {
            sups.remove(&chat_id);
        }
    }

    pub async fn fetch_blob(&self, device_id: &str, blob_ref: &str) -> Result<Vec<u8>, String> {
        let mut stream = self
            .inner
            .node
            .open_stream(device_id, StreamKind::Blob, blob_ref)
            .await
            .map_err(|e| e.to_string())?;
        let frame = read_frame(&mut stream)
            .await
            .map_err(|e| format!("blob read failed: {e}"))?;
        if frame.is_empty() {
            return Err("empty blob response".into());
        }
        match frame[0] {
            BLOB_STATUS_OK => Ok(frame[1..].to_vec()),
            BLOB_STATUS_ERR => Err(String::from_utf8_lossy(&frame[1..]).into_owned()),
            other => Err(format!("unknown blob status byte: {other}")),
        }
    }

    fn dispatch_incoming(
        &self,
        peer_id: String,
        kind: StreamKind,
        tag: String,
        stream: PeerStream,
    ) {
        if !self.inner.node.allows_inbound_from(&peer_id) {
            tracing::warn!(
                peer = %peer_id,
                ?kind,
                tag = %tag,
                "mesh dispatcher rejected inbound stream from outbound-only peer"
            );
            drop(stream);
            return;
        }
        match kind {
            StreamKind::Rpc => {
                let rpc = self.inner.rpc_service.clone();
                tokio::spawn(async move {
                    zeronium_rpc::serve_peer_rpc_stream(rpc, peer_id, stream).await;
                });
            }
            StreamKind::Registry => {
                self.accept_registry_stream(peer_id, stream);
            }
            StreamKind::Doc => {
                self.accept_doc_stream(peer_id, tag, stream);
            }
            StreamKind::Terminal => {
                let terminals = self.inner.terminals.clone();
                tokio::spawn(async move {
                    zeronium_term_link::link::serve(terminals, tag, stream).await;
                });
            }
            StreamKind::Preview => {
                let previews = self.inner.previews.clone();
                tokio::spawn(async move {
                    previews.handle_incoming_peer_stream(&peer_id, &tag, stream).await;
                });
            }
            StreamKind::Blob => {
                let doc_host = self.inner.doc_host.clone();
                tokio::spawn(async move {
                    serve_blob_stream(doc_host, tag, stream).await;
                });
            }
            StreamKind::Ctrl | StreamKind::Pair => {
                tracing::debug!(peer = %peer_id, ?kind, "ignoring unexpected stream kind in mesh dispatcher");
            }
        }
    }

    fn accept_registry_stream(&self, peer_id: String, stream: PeerStream) {
        let my_gen = self.inner.stream_gen.fetch_add(1, Ordering::Relaxed);
        let token = self.inner.stop.child_token();
        {
            let mut map = lock(&self.inner.registry_streams);
            if let Some((_, prev)) = map.insert(peer_id.clone(), (my_gen, token.clone())) {
                prev.cancel();
            }
        }
        let mesh = self.clone();
        let receive_only = !mesh.inner.node.allows_inbound_from(&peer_id);
        tokio::spawn(async move {
            run_registry_sync_stream(
                mesh.inner.workspace.clone(),
                peer_id.clone(),
                stream,
                token.clone(),
                receive_only,
            )
            .await;
            let mut map = lock(&mesh.inner.registry_streams);
            if map.get(&peer_id).is_some_and(|(g, _)| *g == my_gen) {
                map.remove(&peer_id);
            }
        });
    }

    fn start_outbound_registry_stream(&self, peer_id: String) {
        let my_gen = self.inner.stream_gen.fetch_add(1, Ordering::Relaxed);
        let token = self.inner.stop.child_token();
        {
            let mut map = lock(&self.inner.registry_streams);
            if let Some((_, prev)) = map.insert(peer_id.clone(), (my_gen, token.clone())) {
                prev.cancel();
            }
        }
        let mesh = self.clone();
        let receive_only = !mesh.inner.node.allows_inbound_from(&peer_id);
        tokio::spawn(async move {
            let stream = tokio::select! {
                _ = token.cancelled() => None,
                res = mesh.inner.node.open_stream(&peer_id, StreamKind::Registry, "registry1") => {
                    match res {
                        Ok(s) => Some(s),
                        Err(err) => {
                            tracing::debug!(peer = %peer_id, error = %err, "registry sync stream open failed");
                            None
                        }
                    }
                }
            };
            if let Some(stream) = stream {
                run_registry_sync_stream(
                    mesh.inner.workspace.clone(),
                    peer_id.clone(),
                    stream,
                    token.clone(),
                    receive_only,
                )
                .await;
            }
            let mut map = lock(&mesh.inner.registry_streams);
            if map.get(&peer_id).is_some_and(|(g, _)| *g == my_gen) {
                map.remove(&peer_id);
            }
        });
    }

    fn accept_doc_stream(&self, peer_id: String, chat_id: String, stream: PeerStream) {
        let key = (peer_id.clone(), chat_id.clone());
        let my_gen = self.inner.stream_gen.fetch_add(1, Ordering::Relaxed);
        let token = self.inner.stop.child_token();
        let handshake_done = Arc::new(AtomicBool::new(false));
        let replaced_by_inbound = Arc::new(AtomicBool::new(false));
        let last_activity_ms = Arc::new(AtomicI64::new(now_ms()));
        let local_wins_tie = self.inner.node.device_id() < peer_id.as_str();

        self.evict_idle_doc_stream_if_over_cap(&peer_id, &chat_id);
        {
            let mut map = lock(&self.inner.doc_streams);
            if let Some(existing) = map.get(&key)
                && !existing.token.is_cancelled()
                && existing.dir == StreamDir::Outbound
                && local_wins_tie
                && (!existing.handshake_done.load(Ordering::Acquire)
                    || existing.started_at.elapsed() < TIE_BREAK_PROTECT_WINDOW)
            {
                // Simultaneous dual-open collision where our outbound stream wins the tie-break.
                drop(stream);
                return;
            }
            if let Some(prev) = map.insert(
                key.clone(),
                ActiveDocStream {
                    gen_id: my_gen,
                    dir: StreamDir::Inbound,
                    token: token.clone(),
                    handshake_done: handshake_done.clone(),
                    replaced_by_inbound: replaced_by_inbound.clone(),
                    started_at: Instant::now(),
                    last_activity_ms: last_activity_ms.clone(),
                },
            ) {
                if prev.dir == StreamDir::Outbound {
                    prev.replaced_by_inbound.store(true, Ordering::Release);
                }
                prev.token.cancel();
            }
        }
        let mesh = self.clone();
        let gap = self.doc_push_gap(&peer_id);
        tokio::spawn(async move {
            let _ = run_doc_sync_stream(
                mesh.clone(),
                mesh.inner.doc_host.clone(),
                peer_id.clone(),
                chat_id.clone(),
                stream,
                token,
                handshake_done,
                replaced_by_inbound,
                last_activity_ms,
                gap,
                None,
            )
            .await;
            let mut map = lock(&mesh.inner.doc_streams);
            if map.get(&key).is_some_and(|s| s.gen_id == my_gen) {
                map.remove(&key);
            }
            drop(map);
            mesh.wake_supervisor(&chat_id);
        });
    }

    fn cancel_peer_streams(&self, peer_id: &str) {
        if let Some((_, tok)) = lock(&self.inner.registry_streams).remove(peer_id) {
            tok.cancel();
        }
        let mut docs = lock(&self.inner.doc_streams);
        let keys: Vec<(String, String)> = docs
            .keys()
            .filter(|(p, _)| p == peer_id)
            .cloned()
            .collect();
        for key in keys {
            if let Some(slot) = docs.remove(&key) {
                slot.token.cancel();
            }
        }
        drop(docs);
        let mut changed = false;
        {
            let mut phases = lock(&self.inner.doc_phases);
            for ((p, _), phase) in phases.iter_mut() {
                if p == peer_id && *phase != DocSyncPhase::Offline {
                    *phase = DocSyncPhase::Offline;
                    changed = true;
                }
            }
        }
        if changed {
            self.inner.doc_host.notify_doc_sync_changed();
        }
        self.wake_supervisors_for_peer(peer_id);
    }

    fn on_peer_connected(&self, device_id: &str) {
        self.inner.workspace.refresh_local_device();
        self.inner.workspace.note_peer_online(device_id);
        // Outbound-only peers cannot open inbound streams to us, so we always open
        // StreamKind::Registry outbound immediately in receive-only mode.
        // Otherwise, lexicographically smaller device_id opens immediately; the larger waits briefly.
        if self.inner.node.is_outbound_only(device_id) || self.inner.node.device_id() < device_id {
            self.start_outbound_registry_stream(device_id.to_owned());
        } else {
            let mesh = self.clone();
            let peer_id = device_id.to_owned();
            tokio::spawn(async move {
                tokio::select! {
                    _ = mesh.inner.stop.cancelled() => return,
                    _ = tokio::time::sleep(REGISTRY_FALLBACK_DELAY) => {}
                }
                let has_stream = lock(&mesh.inner.registry_streams)
                    .get(&peer_id)
                    .is_some_and(|(_, t)| !t.is_cancelled());
                if !has_stream && mesh.inner.node.is_online(&peer_id) {
                    mesh.start_outbound_registry_stream(peer_id);
                }
            });
        }
        // Wake existing per-chat supervisors and re-sync active remote chats hosted on this peer.
        self.wake_supervisors_for_peer(device_id);
        self.inner.doc_host.notify_peer_online(device_id);
        self.inner.prewarm_wake.notify_one();
    }

    async fn run_prewarm_loop(self) {
        let mut chats_rx = self.inner.workspace.watch_chats();
        let _ = chats_rx.borrow_and_update();
        let stop = self.inner.stop.clone();

        loop {
            tokio::select! {
                _ = stop.cancelled() => break,
                _ = self.inner.prewarm_wake.notified() => {}
                res = chats_rx.changed() => {
                    if res.is_err() {
                        break;
                    }
                    let _ = chats_rx.borrow_and_update();
                }
            }
            // Coalesce bursts of registry sync rows / peer-online notifications.
            tokio::select! {
                _ = stop.cancelled() => break,
                _ = tokio::time::sleep(PREWARM_COALESCE) => {}
            }
            let _ = chats_rx.borrow_and_update();
            self.trigger_background_prewarm();
        }
    }

    fn trigger_background_prewarm(&self) {
        if self.inner.node.is_mobile() {
            return;
        }
        let online_peers: Vec<String> = self
            .inner
            .node
            .snapshots()
            .into_iter()
            .filter(|p| p.status.is_online() && !self.inner.node.peer_is_mobile(&p.device_id))
            .map(|p| p.device_id)
            .collect();
        for peer_id in online_peers {
            let candidates = self
                .inner
                .doc_host
                .recent_remote_chats_to_prewarm(&peer_id, PREWARM_RECENT_CHATS);
            for (chat_id, last_msg_at) in candidates {
                let already_current = {
                    let wm = lock(&self.inner.prewarm_watermarks);
                    wm.get(&chat_id) == Some(&last_msg_at)
                        && self.inner.doc_host.has_local_snapshot(&chat_id)
                };
                if already_current || self.has_live_doc_stream(&peer_id, &chat_id) {
                    continue;
                }
                lock(&self.inner.prewarm_watermarks).insert(chat_id.clone(), last_msg_at);
                let mesh = self.clone();
                let peer = peer_id.clone();
                let chat = chat_id.clone();
                tokio::spawn(async move {
                    let stop = mesh.inner.stop.clone();
                    let permit = tokio::select! {
                        _ = stop.cancelled() => return,
                        p = mesh.inner.prewarm_sem.clone().acquire_owned() => match p {
                            Ok(p) => p,
                            Err(_) => return,
                        }
                    };
                    let _permit = permit;
                    if !mesh.inner.node.is_online(&peer) {
                        lock(&mesh.inner.prewarm_watermarks).remove(&chat);
                        return;
                    }
                    if !mesh.has_live_doc_stream(&peer, &chat) {
                        mesh.ensure_doc_sync(&peer, &chat);
                    }
                    let deadline = tokio::time::Instant::now() + PREWARM_WAIT_MAX;
                    let mut settled_ok = false;
                    while tokio::time::Instant::now() < deadline {
                        if stop.is_cancelled() || !mesh.inner.node.is_online(&peer) {
                            break;
                        }
                        if mesh.chat_sync_state(&peer, &chat) == ChatSyncState::Synced {
                            settled_ok = true;
                            break;
                        }
                        tokio::select! {
                            _ = stop.cancelled() => break,
                            _ = tokio::time::sleep(Duration::from_millis(50)) => {}
                        }
                    }
                    if !settled_ok {
                        lock(&mesh.inner.prewarm_watermarks).remove(&chat);
                    }
                });
            }
        }
    }

    async fn run_event_loop(self) {
        let mut events = self.inner.node.subscribe_events();
        // Catch any peer that already reached Online before subscription started.
        for peer in self.inner.node.snapshots() {
            if peer.status.is_online() {
                self.on_peer_connected(&peer.device_id);
            }
        }
        loop {
            tokio::select! {
                _ = self.inner.stop.cancelled() => break,
                ev = events.recv() => match ev {
                    Ok(PeerEvent::PeerOnline { device_id, .. }) => {
                        self.on_peer_connected(&device_id);
                    }
                    Ok(PeerEvent::RouteSwitched { device_id, .. }) => {
                        // Cancel streams bound to the old transport connection and re-establish on the new route.
                        self.cancel_peer_streams(&device_id);
                        self.on_peer_connected(&device_id);
                    }
                    Ok(PeerEvent::PeerOffline { device_id, .. }) => {
                        self.cancel_peer_streams(&device_id);
                        self.inner.workspace.note_peer_offline(&device_id);
                    }
                    Ok(PeerEvent::PeerUnpaired { device_id }) => {
                        self.cancel_peer_streams(&device_id);
                        self.inner.workspace.note_peer_offline(&device_id);
                        if let Err(err) = self.inner.workspace.delete_device(&device_id) {
                            tracing::debug!(peer = %device_id, error = %err, "delete_device after remote unpair failed");
                        }
                    }
                    Ok(PeerEvent::WakeDoc { device_id, chat_id }) => {
                        if self.inner.node.allows_inbound_from(&device_id) {
                            self.ensure_doc_sync(&device_id, &chat_id);
                        }
                    }
                    Ok(PeerEvent::LanPairingRequested(prompt)) => {
                        if crate::desktop_notify::enabled() {
                            let formatted = if prompt.code.len() == 6 {
                                format!("{} {}", &prompt.code[..3], &prompt.code[3..])
                            } else {
                                prompt.code.clone()
                            };
                            zeronium_notify::post(
                                &format!("Pairing request from {}", prompt.name),
                                &format!("Enter code {formatted} on {} to pair.", prompt.name),
                                None,
                            );
                        }
                    }
                    Ok(
                        PeerEvent::PreviewCatalog { .. }
                        | PeerEvent::RoutesLearned { .. }
                        | PeerEvent::LanPairingCompleted { .. },
                    ) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        // Re-sync all currently online peers.
                        for peer in self.inner.node.snapshots() {
                            if peer.status.is_online() {
                                self.on_peer_connected(&peer.device_id);
                            }
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    }
}

async fn run_registry_sync_stream(
    workspace: WorkspaceHost,
    peer_id: String,
    stream: PeerStream,
    stop: CancellationToken,
    receive_only: bool,
) {
    let (mut rx, mut tx) = tokio::io::split(stream);
    let mut local_changed = workspace.watch_peer_changed();
    // Mark current value seen before building initial digest.
    let _ = local_changed.borrow_and_update();

    let initial_digest = RegistrySyncMsg::Digest {
        clocks: if receive_only {
            workspace.peer_clock_digest_for_device(&peer_id)
        } else {
            workspace.peer_clock_digest()
        },
    };
    let Ok(encoded) = serde_json::to_vec(&initial_digest) else {
        return;
    };
    if let Err(err) = write_frame(&mut tx, &encoded).await {
        tracing::debug!(peer = %peer_id, error = %err, "registry sync: initial digest write failed");
        return;
    }

    let mut peer_known: HashMap<String, String> = HashMap::new();
    let mut sync_cursor: u64 = 0;
    let mut got_digest = false;
    let mut frames = FrameReader::new();

    loop {
        tokio::select! {
            _ = stop.cancelled() => break,
            frame = frames.read_frame(&mut rx) => {
                match frame {
                    Ok(bytes) => {
                        let msg: RegistrySyncMsg = match serde_json::from_slice(&bytes) {
                            Ok(m) => m,
                            Err(err) => {
                                tracing::warn!(peer = %peer_id, error = %err, "registry sync: invalid frame");
                                break;
                            }
                        };
                        match msg {
                            RegistrySyncMsg::Digest { clocks } => {
                                for (k, v) in clocks {
                                    merge_peer_clock(&mut peer_known, k, v);
                                }
                                got_digest = true;
                                if receive_only {
                                    continue;
                                }
                                let (seq, ops) = workspace.export_rows_all_with_seq(&peer_known);
                                sync_cursor = seq;
                                if !ops.is_empty() {
                                    record_ops_in_known(&mut peer_known, &ops);
                                    let out = RegistrySyncMsg::Ops { ops };
                                    if let Ok(buf) = serde_json::to_vec(&out) {
                                        if write_frame(&mut tx, &buf).await.is_err() {
                                            break;
                                        }
                                    }
                                }
                            }
                            RegistrySyncMsg::Ops { ops } => {
                                if receive_only {
                                    let _ = workspace.apply_peer_ops_scoped_from(&peer_id, &ops);
                                    continue;
                                }
                                record_ops_in_known(&mut peer_known, &ops);
                                let outcome = workspace.apply_peer_ops_from(Some(&peer_id), &ops);
                                if got_digest
                                    && outcome.changed
                                    && !outcome.local_write
                                    && sync_cursor == outcome.before_seq
                                    && local_changed.borrow().source_peer.as_deref() == Some(peer_id.as_str())
                                {
                                    sync_cursor = outcome.after_seq;
                                    let _ = local_changed.borrow_and_update();
                                }
                                // A row edited here and by the peer at once (say renamed here
                                // while the peer re-wrote it on connect) can hold a field the
                                // peer lacks behind a watermark that says it has it: send it.
                                let ahead = workspace.export_rows_ahead_of(&ops);
                                if !ahead.is_empty() {
                                    record_ops_in_known(&mut peer_known, &ahead);
                                    let out = RegistrySyncMsg::Ops { ops: ahead };
                                    if let Ok(buf) = serde_json::to_vec(&out)
                                        && write_frame(&mut tx, &buf).await.is_err()
                                    {
                                        break;
                                    }
                                }
                            }
                        }
                    }
                    Err(err) => {
                        tracing::debug!(peer = %peer_id, error = %err, "registry sync read ended");
                        break;
                    }
                }
            }
            changed = local_changed.changed(), if got_digest && !receive_only => {
                if changed.is_err() {
                    break;
                }
                let _ = local_changed.borrow_and_update();
                let (next_seq, ops) = workspace.export_rows_since(sync_cursor, &peer_known);
                sync_cursor = next_seq;
                if !ops.is_empty() {
                    record_ops_in_known(&mut peer_known, &ops);
                    let out = RegistrySyncMsg::Ops { ops };
                    if let Ok(buf) = serde_json::to_vec(&out) {
                        if write_frame(&mut tx, &buf).await.is_err() {
                            break;
                        }
                    }
                }
            }
        }
    }
    let _ = tx.shutdown().await;
}

#[allow(clippy::too_many_arguments)]
async fn run_doc_sync_stream(
    mesh: PeerMesh,
    doc_host: DocHost,
    peer_id: String,
    chat_id: String,
    stream: PeerStream,
    stop: CancellationToken,
    handshake_done: Arc<AtomicBool>,
    replaced_by_inbound: Arc<AtomicBool>,
    last_activity_ms: Arc<AtomicI64>,
    min_push_gap: Option<Duration>,
    preopened: Option<(Arc<crate::doc_host::ChatDocHandle>, loro::VersionVector)>,
) -> DocStreamOutcome {
    let (mut rx, mut tx) = tokio::io::split(stream);
    let (handle, announced) = match preopened {
        Some(pair) => pair,
        None => {
            let mesh_open = mesh.clone();
            let peer_open = peer_id.clone();
            let chat_open = chat_id.clone();
            let (h, vv_frame) = match tokio::task::spawn_blocking(move || {
                let h = mesh_open.inner.doc_host.open_for_peer_sync(&chat_open)?;
                let announced = mesh_open.doc_announce_vv(&peer_open, &chat_open, &h);
                let frame = encode_doc_vv_frame(&announced.encode());
                Ok::<_, crate::EngineError>(((h, announced), frame))
            })
            .await
            {
                Ok(Ok(pair)) => pair,
                Ok(Err(err)) => {
                    tracing::warn!(peer = %peer_id, chat = %chat_id, error = %err, "doc sync: open failed");
                    return DocStreamOutcome::Ended { settled: false };
                }
                Err(err) => {
                    tracing::warn!(peer = %peer_id, chat = %chat_id, error = %err, "doc sync: open task panicked");
                    return DocStreamOutcome::Ended { settled: false };
                }
            };
            if let Err(err) = write_frame(&mut tx, &vv_frame).await {
                tracing::debug!(peer = %peer_id, chat = %chat_id, error = %err, "doc sync: initial VV send failed");
                return DocStreamOutcome::Ended { settled: false };
            }
            h
        }
    };
    let mut changes = handle.subscribe_changes();
    let _ = *changes.borrow_and_update();

    let mut peer_vv: Option<loro::VersionVector> = None;
    let mut settled = false;
    let is_remote_viewer = !doc_host.is_host(&chat_id);
    // A viewer that learns the host is ahead of what it announced waits for the host's
    // catch-up before sending its own ops. That catch-up may be a snapshot this side has to
    // rebase onto, and a rebase drops this side's old ops: any already sent would be stranded
    // on the host, where they depend on history this side no longer has. Only viewers wait,
    // so the two ends never wait on each other.
    let mut catch_up_pending = false;
    // Toward phones, local changes (an agent streaming tokens) go out at most once per
    // `min_push_gap`: the first change after a quiet spell is sent at once, the rest of a
    // burst rides along in one merged update when the gap ends. Replies to the phone's own
    // frames are never held back.
    let mut last_push: Option<tokio::time::Instant> = None;
    let mut deferred_push: Option<tokio::time::Instant> = None;

    async fn push_if_ahead<W: tokio::io::AsyncWrite + Unpin>(
        handle: &crate::doc_host::ChatDocHandle,
        peer_vv: &mut Option<loro::VersionVector>,
        tx: &mut W,
        allow_deflate: bool,
    ) -> std::io::Result<bool> {
        let Some(pvv) = peer_vv.as_mut() else {
            return Ok(false);
        };
        let doc = handle.doc();
        let pvv_snapshot = pvv.clone();
        let exported = tokio::task::spawn_blocking(move || {
            let current = doc.doc().oplog_vv();
            if pvv_snapshot.includes_vv(&current) {
                return Ok::<_, loro::LoroEncodeError>(None);
            }
            let delta = doc.export_for_peer(&pvv_snapshot)?;
            let current_bytes = current.encode();
            let frame = encode_doc_delta_frame(&current_bytes, &delta, allow_deflate);
            Ok(Some((current, frame)))
        })
        .await;
        let (current, frame) = match exported {
            Ok(Ok(Some(pair))) => pair,
            Ok(Ok(None)) => return Ok(false),
            Ok(Err(err)) => {
                tracing::warn!(error = ?err, "doc sync: loro export failed");
                return Err(std::io::Error::other(format!("loro export failed: {err:?}")));
            }
            Err(err) => {
                tracing::warn!(error = %err, "doc sync: loro export task failed");
                return Err(std::io::Error::other(format!("loro export task failed: {err}")));
            }
        };
        write_frame(tx, &frame).await?;
        pvv.merge(&current);
        Ok(true)
    }

    let allow_deflate = || {
        mesh.inner
            .node
            .peer_supports(&peer_id, zeronium_proto::capabilities::PEER_DOC_DEFLATE_V1)
    };

    let mut frames = FrameReader::new();
    let outcome;
    let mut idle_tick = tokio::time::interval(DOC_IDLE_CHECK_INTERVAL);
    idle_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // Consume the immediate first tick so idle checks wait a full interval.
    idle_tick.tick().await;

    loop {
        let read_fut = async {
            if peer_vv.is_none() {
                frames
                    .read_frame_idle_timeout(&mut rx, DOC_HANDSHAKE_VV_TIMEOUT)
                    .await
            } else if !settled {
                frames
                    .read_frame_idle_timeout(&mut rx, DOC_CATCHUP_IDLE_TIMEOUT)
                    .await
            } else {
                frames.read_frame(&mut rx).await
            }
        };

        tokio::select! {
            _ = stop.cancelled() => {
                if replaced_by_inbound.load(Ordering::Acquire) {
                    outcome = DocStreamOutcome::ReplacedByInbound;
                } else {
                    outcome = DocStreamOutcome::Ended { settled };
                }
                break;
            }
            frame = read_fut => {
                match frame {
                    Ok(bytes) if !bytes.is_empty() => {
                        last_activity_ms.store(now_ms(), Ordering::Relaxed);
                        match bytes[0] {
                            DOC_FRAME_VV => {
                                match loro::VersionVector::decode(&bytes[1..]) {
                                    Ok(vv) => {
                                        handshake_done.store(true, Ordering::Release);
                                        match peer_vv.as_mut() {
                                            Some(existing) => existing.merge(&vv),
                                            None => {
                                                catch_up_pending =
                                                    is_remote_viewer && !announced.includes_vv(&vv);
                                                peer_vv = Some(vv);
                                            }
                                        }
                                        let doc_check = handle.doc();
                                        let local_vv = tokio::task::spawn_blocking(move || doc_check.doc().oplog_vv())
                                            .await
                                            .unwrap_or_default();
                                        if !settled
                                            && peer_vv.as_ref().is_some_and(|pvv| local_vv.includes_vv(pvv))
                                        {
                                            settled = true;
                                            mesh.set_doc_phase(&peer_id, &chat_id, DocSyncPhase::Synced);
                                        } else if !settled {
                                            mesh.set_doc_phase(&peer_id, &chat_id, DocSyncPhase::Connecting);
                                        }
                                        if catch_up_pending {
                                            continue;
                                        }
                                        match push_if_ahead(&handle, &mut peer_vv, &mut tx, allow_deflate()).await {
                                            Ok(true) => {
                                                last_push = Some(tokio::time::Instant::now());
                                                deferred_push = None;
                                            }
                                            Ok(false) => {}
                                            Err(_) => {
                                                outcome = DocStreamOutcome::Ended { settled };
                                                break;
                                            }
                                        }
                                    }
                                    Err(err) => {
                                        tracing::warn!(peer = %peer_id, chat = %chat_id, error = ?err, "doc sync: invalid VV");
                                        outcome = DocStreamOutcome::Ended { settled };
                                        break;
                                    }
                                }
                            }
                            DOC_FRAME_DELTA | DOC_FRAME_DELTA_DEFLATE => {
                                handshake_done.store(true, Ordering::Release);
                                let handle_apply = handle.clone();
                                let doc_host_swap = doc_host.clone();
                                let chat_swap = chat_id.clone();
                                let peer_log = peer_id.clone();
                                // Errors carry whether the local doc's shallow history is what
                                // refused the delta, which only a fresh snapshot can fix.
                                let apply_res = tokio::task::spawn_blocking(move || {
                                    let (vv_bytes, delta_bytes) = decode_doc_delta_frame(&bytes)
                                        .map_err(|e| (format!("invalid delta frame: {e}"), false))?;
                                    let sender_vv = loro::VersionVector::decode(vv_bytes)
                                        .map_err(|e| (format!("invalid delta VV: {e:?}"), false))?;
                                    let mut rebased_doc = false;
                                    if !delta_bytes.is_empty() {
                                        let doc = handle_apply.doc();
                                        match doc.import_peer_bytes(&delta_bytes).map_err(|e| {
                                            (
                                                format!("loro import failed: {e:?}"),
                                                zeronium_doc::is_stale_shallow_base(&e),
                                            )
                                        })? {
                                            zeronium_doc::ImportPeerOutcome::Applied(_) => {
                                                handle_apply.touch_access();
                                                // Publish synchronously before DocSyncPhase flips to Synced
                                                // so WatchDocMessages never lags behind WatchConnectivity.
                                                handle_apply.publish_messages_if_watched();
                                            }
                                            zeronium_doc::ImportPeerOutcome::Rebased(rebased) => {
                                                doc_host_swap
                                                    .replace_rebased_doc(&chat_swap, rebased)
                                                    .map_err(|e| (format!("rebased doc swap failed: {e}"), false))?;
                                                handle_apply.touch_access();
                                                rebased_doc = true;
                                            }
                                        }
                                    }
                                    let local_vv = handle_apply.doc().doc().oplog_vv();
                                    let local_vv_bytes = local_vv.encode();
                                    Ok::<_, (String, bool)>((sender_vv, local_vv, local_vv_bytes, rebased_doc))
                                })
                                .await;
                                let (sender_vv, local_vv, local_vv_bytes, rebased_doc) = match apply_res {
                                    Ok(Ok(tuple)) => tuple,
                                    Ok(Err((err, stale_base))) => {
                                        if stale_base && is_remote_viewer {
                                            tracing::warn!(peer = %peer_log, chat = %chat_id, error = %err,
                                                "doc sync: local history can't take the host's updates; asking for a fresh snapshot");
                                            mesh.set_doc_needs_snapshot(&peer_log, &chat_id, true);
                                        } else {
                                            tracing::warn!(peer = %peer_log, chat = %chat_id, error = %err, "doc sync: delta apply failed");
                                        }
                                        outcome = DocStreamOutcome::Ended { settled };
                                        break;
                                    }
                                    Err(err) => {
                                        tracing::warn!(peer = %peer_log, chat = %chat_id, error = %err, "doc sync: delta apply task failed");
                                        outcome = DocStreamOutcome::Ended { settled };
                                        break;
                                    }
                                };
                                if rebased_doc {
                                    let _ = *changes.borrow_and_update();
                                }
                                catch_up_pending = false;
                                if announced.is_empty() {
                                    mesh.set_doc_needs_snapshot(&peer_id, &chat_id, false);
                                }
                                // Only advance peer_vv AFTER import succeeds so failed deltas
                                // are never falsely marked applied.
                                match peer_vv.as_mut() {
                                    Some(existing) => existing.merge(&sender_vv),
                                    None => peer_vv = Some(sender_vv),
                                }
                                if !settled
                                    && peer_vv.as_ref().is_some_and(|pvv| local_vv.includes_vv(pvv))
                                {
                                    settled = true;
                                    mesh.set_doc_phase(&peer_id, &chat_id, DocSyncPhase::Synced);
                                }
                                match push_if_ahead(&handle, &mut peer_vv, &mut tx, allow_deflate()).await {
                                    Ok(true) => {
                                        last_push = Some(tokio::time::Instant::now());
                                        deferred_push = None;
                                    }
                                    Ok(false) => {
                                        // Acknowledge the imported delta with our updated VV so
                                        // the sender knows it landed (and never triggers a loop,
                                        // since DOC_FRAME_VV does not elicit another VV).
                                        let ack = encode_doc_vv_frame(&local_vv_bytes);
                                        if write_frame(&mut tx, &ack).await.is_err() {
                                            outcome = DocStreamOutcome::Ended { settled };
                                            break;
                                        }
                                    }
                                    Err(_) => {
                                        outcome = DocStreamOutcome::Ended { settled };
                                        break;
                                    }
                                }
                            }
                            other => {
                                tracing::warn!(peer = %peer_id, chat = %chat_id, tag = other, "doc sync: unknown frame tag");
                                outcome = DocStreamOutcome::Ended { settled };
                                break;
                            }
                        }
                    }
                    Ok(_) => {}
                    Err(err) if err.kind() == std::io::ErrorKind::TimedOut => {
                        outcome = DocStreamOutcome::HandshakeStalled;
                        break;
                    }
                    Err(err) => {
                        tracing::debug!(peer = %peer_id, chat = %chat_id, error = %err, "doc sync read ended");
                        outcome = DocStreamOutcome::Ended { settled };
                        break;
                    }
                }
            }
            changed = changes.changed(), if peer_vv.is_some() => {
                if changed.is_err() {
                    outcome = DocStreamOutcome::Ended { settled };
                    break;
                }
                let _ = *changes.borrow_and_update();
                last_activity_ms.store(now_ms(), Ordering::Relaxed);
                if catch_up_pending {
                    // Goes out right after the host's catch-up lands.
                    continue;
                }
                let now = tokio::time::Instant::now();
                if let (Some(gap), Some(at)) = (min_push_gap, last_push)
                    && now < at + gap
                {
                    deferred_push.get_or_insert(at + gap);
                    continue;
                }
                match push_if_ahead(&handle, &mut peer_vv, &mut tx, allow_deflate()).await {
                    Ok(true) => {
                        last_push = Some(now);
                        deferred_push = None;
                    }
                    Ok(false) => {}
                    Err(_) => {
                        outcome = DocStreamOutcome::Ended { settled };
                        break;
                    }
                }
            }
            _ = sleep_until_or_never(deferred_push), if deferred_push.is_some() && !catch_up_pending => {
                deferred_push = None;
                match push_if_ahead(&handle, &mut peer_vv, &mut tx, allow_deflate()).await {
                    Ok(true) => {
                        last_activity_ms.store(now_ms(), Ordering::Relaxed);
                        last_push = Some(tokio::time::Instant::now());
                    }
                    Ok(false) => {}
                    Err(_) => {
                        outcome = DocStreamOutcome::Ended { settled };
                        break;
                    }
                }
            }
            _ = idle_tick.tick(), if settled && is_remote_viewer => {
                let idle_ms = now_ms().saturating_sub(last_activity_ms.load(Ordering::Relaxed));
                if !doc_host.is_chat_active(&chat_id)
                    && idle_ms >= DOC_IDLE_STREAM_GRACE.as_millis() as i64
                {
                    outcome = DocStreamOutcome::IdleClosed;
                    break;
                }
            }
        }
    }
    let _ = tx.shutdown().await;
    outcome
}

async fn sleep_until_or_never(at: Option<tokio::time::Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

async fn serve_blob_stream(doc_host: DocHost, blob_ref: String, mut stream: PeerStream) {
    let frame = match doc_host.read_local_sidecar(&blob_ref) {
        Some(bytes) => {
            let mut out = Vec::with_capacity(1 + bytes.len());
            out.push(BLOB_STATUS_OK);
            out.extend_from_slice(&bytes);
            out
        }
        None => {
            let msg = format!("blob not found: {blob_ref}");
            let mut out = Vec::with_capacity(1 + msg.len());
            out.push(BLOB_STATUS_ERR);
            out.extend_from_slice(msg.as_bytes());
            out
        }
    };
    let _ = write_frame(&mut stream, &frame).await;
    let _ = stream.shutdown().await;
}

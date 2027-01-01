//! Direct P2P transport layer for `zeronium-client` (mobile / remote client core).
//!
//! Speaks the exact same wire protocols as `zeronium-engine`'s `PeerMesh`:
//! - `StreamKind::Rpc`      -> `zeronium_rpc::LinkCache::from_peer_node`
//! - `StreamKind::Registry` -> pairwise HLC `RegistryDoc` sync (`RegistrySyncMsg`)
//! - `StreamKind::Doc`      -> bidirectional Loro `SessionDoc` VV delta sync
//! - `StreamKind::Terminal` -> `zeronium_term_link::remote::Direct` over direct QUIC/TLS

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;
use tokio::sync::{Notify, watch};
use tokio_util::sync::CancellationToken;
use zeronium_doc::SessionDoc;
use zeronium_peer::stream::{
    DOC_FRAME_DELTA, DOC_FRAME_DELTA_DEFLATE, DOC_FRAME_VV, FrameReader, decode_doc_delta_frame,
    encode_doc_delta_frame, encode_doc_vv_frame, read_frame, write_frame,
};
use zeronium_peer::{PeerEvent, PeerNode, PeerNodeConfig, PeerStream, StreamKind};
use zeronium_preview::mux::BoxIo;
use zeronium_term_link::remote::Direct;

use crate::client::ClientInner;
use crate::live::doc_sync::DocSync;
use crate::live::persister::Persister;
use crate::{lock, now_ms};

const PRESENCE_REFRESH_INTERVAL: Duration = Duration::from_secs(15);
const REGISTRY_FALLBACK_DELAY: Duration = Duration::from_millis(350);

const DOC_OPEN_STREAM_TIMEOUT: Duration = Duration::from_secs(5);
const DOC_HANDSHAKE_VV_TIMEOUT: Duration = Duration::from_secs(5);
const DOC_CATCHUP_IDLE_TIMEOUT: Duration = Duration::from_secs(12);
const DOC_RETRY_MIN: Duration = Duration::from_millis(250);
const DOC_RETRY_MAX: Duration = Duration::from_secs(5);
const TIE_BREAK_PROTECT_WINDOW: Duration = Duration::from_secs(2);

const BLOB_STATUS_OK: u8 = 0x00;
const BLOB_STATUS_ERR: u8 = 0x01;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StreamDir {
    Outbound,
    Inbound,
}

struct ActiveDocStream {
    gen_id: u64,
    dir: StreamDir,
    token: CancellationToken,
    handshake_done: Arc<AtomicBool>,
    replaced_by_inbound: Arc<AtomicBool>,
    started_at: Instant,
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
    Ended { settled: bool },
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

/// Adapts `PeerNode` to `zeronium_term_link::remote::Direct` so mobile terminals open
/// `StreamKind::Terminal` directly over mTLS QUIC / TLS-TCP without any signaling server.
pub(crate) struct DirectPeerTerminal {
    node: PeerNode,
    changed: Arc<Notify>,
}

impl DirectPeerTerminal {
    pub(crate) fn new(node: PeerNode, changed: Arc<Notify>) -> Self {
        Self { node, changed }
    }
}

#[async_trait::async_trait]
impl Direct for DirectPeerTerminal {
    async fn ready(&self, device: &str) -> bool {
        self.node.is_online(device)
    }

    async fn open(&self, device: &str, service: &str) -> anyhow::Result<BoxIo> {
        let (kind, tag) = if let Some(term_id) = service.strip_prefix("terminal/") {
            (StreamKind::Terminal, term_id)
        } else {
            (StreamKind::Preview, service)
        };
        let stream = self.node.open_stream(device, kind, tag).await?;
        Ok(Box::new(stream))
    }

    async fn changed(&self) {
        self.changed.notified().await;
    }
}

struct RegisteredDoc {
    host_device: String,
    doc: Arc<SessionDoc>,
    persister: Arc<Persister>,
    on_applied: Arc<dyn Fn() + Send + Sync>,
    on_synced: Arc<dyn Fn() + Send + Sync>,
    on_rebased: Arc<dyn Fn(Arc<SessionDoc>) + Send + Sync>,
    on_status: Arc<dyn Fn() + Send + Sync>,
    sync: Arc<DocSync>,
}

pub(crate) struct ClientPeerMesh {
    node: PeerNode,
    weak_inner: Weak<ClientInner>,
    stop: CancellationToken,
    stream_gen: AtomicU64,
    registry_changed: watch::Sender<u64>,
    terminal_changed: Arc<Notify>,
    online_peers: Mutex<HashMap<String, i64>>,
    remote_previews: Mutex<HashMap<String, Vec<zeronium_proto::PreviewService>>>,
    registry_streams: Mutex<HashMap<String, (u64, CancellationToken)>>,
    doc_streams: Mutex<HashMap<(String, String), ActiveDocStream>>,
    doc_supervisors: Mutex<HashMap<String, DocSupervisor>>,
    doc_retry_at: Mutex<HashMap<String, i64>>,
    registered_docs: Mutex<HashMap<String, RegisteredDoc>>,
    /// (peer, chat) pairs whose local doc can't take that peer's updates (its shallow history
    /// lacks what they depend on). Their next stream announces an empty version, which makes
    /// the host send a whole snapshot to rebase onto.
    doc_needs_snapshot: Mutex<HashSet<(String, String)>>,
}

impl ClientPeerMesh {
    pub(crate) fn start(inner: &Arc<ClientInner>) -> anyhow::Result<Arc<Self>> {
        let mut cfg = PeerNodeConfig::new(
            inner.config.data_dir.clone(),
            inner.config.device_id.clone(),
            inner.config.device_name.clone(),
            inner.config.platform.clone(),
        );
        // The phone is a remote control: it dials out only (no listeners, no mDNS, no
        // advertised routes), pairs by QR code / pairing URI, sends one heartbeat every 20 s
        // that desktops answer instead of pinging, and probes routes only when woken.
        cfg.apply_mobile_profile();

        // Start PeerNode on the client's dedicated background runtime so Client::new
        // works safely both from synchronous FFI threads and from inside a Tokio runtime.
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        crate::runtime::shared().spawn(async move {
            let _ = tx.send(PeerNode::start(cfg).await);
        });
        let node = rx
            .recv()
            .map_err(|_| anyhow::anyhow!("peer node startup task dropped"))??;
        let (registry_changed, _) = watch::channel(0u64);
        let mesh = Arc::new(Self {
            node: node.clone(),
            weak_inner: Arc::downgrade(inner),
            stop: inner.cancel.child_token(),
            stream_gen: AtomicU64::new(1),
            registry_changed,
            terminal_changed: Arc::new(Notify::new()),
            online_peers: Mutex::new(HashMap::new()),
            remote_previews: Mutex::new(HashMap::new()),
            registry_streams: Mutex::new(HashMap::new()),
            doc_streams: Mutex::new(HashMap::new()),
            doc_supervisors: Mutex::new(HashMap::new()),
            doc_retry_at: Mutex::new(HashMap::new()),
            registered_docs: Mutex::new(HashMap::new()),
            doc_needs_snapshot: Mutex::new(HashSet::new()),
        });

        // Dispatch incoming streams (Registry / Doc) from remote peers.
        {
            let mesh_in = mesh.clone();
            node.set_stream_handler(Arc::new(move |peer_id, kind, tag, stream| {
                let mesh_in = mesh_in.clone();
                Box::pin(async move {
                    mesh_in.dispatch_incoming(peer_id, kind, tag, stream);
                })
            }));
        }

        // Event loop: peer online/offline, route switching, wake doc.
        {
            let mesh_ev = mesh.clone();
            crate::runtime::shared().spawn(async move {
                mesh_ev.run_event_loop().await;
            });
        }

        // Keep connected peers' presence fresh (it expires after 45 s) while someone can see
        // it: in the background or while paused this re-derived the workspace for no one,
        // and `resume` refreshes it at once.
        {
            let mesh_hb = mesh.clone();
            let stop = mesh.stop.child_token();
            crate::runtime::shared().spawn(async move {
                let mut tick = tokio::time::interval(PRESENCE_REFRESH_INTERVAL);
                tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                loop {
                    tokio::select! {
                        _ = stop.cancelled() => break,
                        _ = tick.tick() => {
                            if mesh_hb.presence_visible() {
                                mesh_hb.refresh_presence();
                            }
                        }
                    }
                }
            });
        }

        Ok(mesh)
    }

    pub(crate) fn node(&self) -> &PeerNode {
        &self.node
    }

    pub(crate) fn direct_terminal(&self) -> Arc<dyn Direct> {
        Arc::new(DirectPeerTerminal::new(
            self.node.clone(),
            self.terminal_changed.clone(),
        ))
    }

    pub(crate) fn presence(&self) -> HashMap<String, i64> {
        lock(&self.online_peers).clone()
    }

    pub(crate) fn notify_registry_written(&self) {
        self.registry_changed.send_modify(|v| *v = v.wrapping_add(1));
    }

    pub(crate) fn kick(&self) {
        self.node.notify_network_changed();
    }

    /// Background: close every link and stop dialing until [`resume`](Self::resume).
    pub(crate) fn pause(&self) {
        self.node.pause();
    }

    /// Foreground: redial everything after a pause; otherwise make live links prove they're
    /// alive (a link iOS froze in the background is dropped within 3 s and redialed) and
    /// retry offline peers. Presence is refreshed right away either way, and every currently
    /// registered chat doc supervisor is woken so dead streams recover immediately.
    pub(crate) fn resume(self: &Arc<Self>) {
        self.node.resume();
        self.refresh_presence();
        let active: Vec<(String, String)> = lock(&self.registered_docs)
            .iter()
            .map(|(chat_id, reg)| (reg.host_device.clone(), chat_id.clone()))
            .collect();
        for (host, chat_id) in active {
            self.ensure_doc_sync(&host, &chat_id);
        }
    }

    pub(crate) fn set_path_online(&self, online: bool) {
        self.node.set_path_online(online);
    }

    fn presence_visible(&self) -> bool {
        !self.node.is_paused()
            && self
                .weak_inner
                .upgrade()
                .is_some_and(|inner| inner.is_foreground())
    }

    pub(crate) fn warm_peer(&self, device_id: &str) {
        if !self.node.is_online(device_id) {
            self.node.retry_peer(device_id);
        } else {
            self.node.check_links();
        }
    }

    /// Real per-chat doc-stream connectivity states for `ConnectivityTracker` and `RoomState`.
    pub(crate) fn chat_room_states(&self) -> Vec<(String, bool, Option<i64>)> {
        let registered: Vec<(String, String)> = lock(&self.registered_docs)
            .iter()
            .map(|(chat_id, reg)| (chat_id.clone(), reg.host_device.clone()))
            .collect();
        let streams = lock(&self.doc_streams);
        let retries = lock(&self.doc_retry_at);
        registered
            .into_iter()
            .map(|(chat_id, host)| {
                let connected = self.node.is_online(&host)
                    && streams
                        .get(&(host, chat_id.clone()))
                        .is_some_and(|s| {
                            !s.token.is_cancelled() && s.handshake_done.load(Ordering::Acquire)
                        });
                let retry_at = if connected {
                    None
                } else {
                    retries.get(&chat_id).copied()
                };
                (chat_id, connected, retry_at)
            })
            .collect()
    }

    pub(crate) fn remote_previews(&self) -> HashMap<String, Vec<zeronium_proto::PreviewService>> {
        lock(&self.remote_previews).clone()
    }

    pub(crate) async fn fetch_blob(&self, device_id: &str, blob_ref: &str) -> Result<Vec<u8>, String> {
        let mut stream = self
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

    pub(crate) async fn open_preview_stream(
        &self,
        device_id: &str,
        service: &str,
    ) -> anyhow::Result<PeerStream> {
        self.node
            .open_stream(device_id, StreamKind::Preview, service)
            .await
            .map_err(|e| anyhow::anyhow!(e.to_string()))
    }

    pub(crate) fn shutdown(&self) {
        self.stop.cancel();
        for (_, sup) in lock(&self.doc_supervisors).drain() {
            sup.stop.cancel();
        }
        for (_, (_, tok)) in lock(&self.registry_streams).drain() {
            tok.cancel();
        }
        for (_, slot) in lock(&self.doc_streams).drain() {
            slot.token.cancel();
        }
        self.node.shutdown();
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn register_doc(
        self: &Arc<Self>,
        host_device: String,
        chat_id: String,
        doc: Arc<SessionDoc>,
        persister: Arc<Persister>,
        on_applied: Arc<dyn Fn() + Send + Sync>,
        on_synced: Arc<dyn Fn() + Send + Sync>,
        on_rebased: Arc<dyn Fn(Arc<SessionDoc>) + Send + Sync>,
        on_status: Arc<dyn Fn() + Send + Sync>,
        sync: Arc<DocSync>,
    ) {
        {
            let mut map = lock(&self.registered_docs);
            map.insert(
                chat_id.clone(),
                RegisteredDoc {
                    host_device: host_device.clone(),
                    doc,
                    persister,
                    on_applied,
                    on_synced,
                    on_rebased,
                    on_status,
                    sync,
                },
            );
        }
        // A stream still running belongs to an earlier registration (its doc,
        // persister and callbacks): replace it, or the new doc never syncs.
        self.cancel_doc_streams(&chat_id);
        self.ensure_doc_sync_with(&host_device, &chat_id, false);
    }

    pub(crate) fn unregister_doc(&self, chat_id: &str) {
        lock(&self.registered_docs).remove(chat_id);
        if let Some(sup) = lock(&self.doc_supervisors).remove(chat_id) {
            sup.stop.cancel();
        }
        lock(&self.doc_retry_at).remove(chat_id);
        self.cancel_doc_streams(chat_id);
    }

    /// Ensure an already-registered chat doc has an active supervisor and healthy stream,
    /// waking an offline/backed-off host peer immediately.
    pub(crate) fn ensure_registered_doc(self: &Arc<Self>, chat_id: &str) {
        let host = lock(&self.registered_docs)
            .get(chat_id)
            .map(|d| d.host_device.clone());
        if let Some(host) = host {
            self.ensure_doc_sync_with(&host, chat_id, false);
        }
    }

    /// Restart a registered doc's stream: probes/wakes the host peer and forces a fresh
    /// handshake so stalled links or unconfirmed writes recover immediately.
    pub(crate) fn resync_doc(self: &Arc<Self>, chat_id: &str) {
        let host = lock(&self.registered_docs)
            .get(chat_id)
            .map(|d| d.host_device.clone());
        let Some(host) = host else { return };
        self.ensure_doc_sync_with(&host, chat_id, true);
    }

    fn cancel_doc_streams(&self, chat_id: &str) {
        let mut streams = lock(&self.doc_streams);
        let keys: Vec<(String, String)> = streams
            .keys()
            .filter(|(_, c)| c == chat_id)
            .cloned()
            .collect();
        for key in keys {
            if let Some(slot) = streams.remove(&key) {
                slot.token.cancel();
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn registered_doc_count(&self) -> usize {
        lock(&self.registered_docs).len()
    }

    /// Stand in for a doc stream that is still running.
    #[cfg(test)]
    pub(crate) fn fake_doc_stream(&self, host_device: &str, chat_id: &str) -> CancellationToken {
        let token = self.stop.child_token();
        let id = self.stream_gen.fetch_add(1, Ordering::Relaxed);
        lock(&self.doc_streams).insert(
            (host_device.to_owned(), chat_id.to_owned()),
            ActiveDocStream {
                gen_id: id,
                dir: StreamDir::Outbound,
                token: token.clone(),
                handshake_done: Arc::new(AtomicBool::new(true)),
                replaced_by_inbound: Arc::new(AtomicBool::new(false)),
                started_at: Instant::now(),
            },
        );
        token
    }

    #[cfg(test)]
    pub(crate) fn is_doc_registered(&self, chat_id: &str) -> bool {
        lock(&self.registered_docs).contains_key(chat_id)
    }

    /// For an `OutboundOnly` peer, never open a `StreamKind::Doc` stream unless the chat
    /// is genuinely owned by that peer.
    fn doc_sync_allowed(&self, peer_id: &str, chat_id: &str) -> bool {
        if self.node.allows_inbound_from(peer_id) {
            return true;
        }
        self.weak_inner
            .upgrade()
            .and_then(|inner| inner.workspace.chat(chat_id))
            .is_some_and(|chat| chat.device_id == peer_id)
    }

    pub(crate) fn ensure_doc_sync(self: &Arc<Self>, host_device: &str, chat_id: &str) {
        self.ensure_doc_sync_with(host_device, chat_id, false);
    }

    fn ensure_doc_sync_with(self: &Arc<Self>, host_device: &str, chat_id: &str, force: bool) {
        if !lock(&self.registered_docs).contains_key(chat_id) {
            return;
        }
        if !self.doc_sync_allowed(host_device, chat_id) {
            tracing::warn!(
                peer = %host_device,
                chat = %chat_id,
                "client refused doc sync to outbound-only peer for chat not hosted by that peer"
            );
            return;
        }
        if force {
            if self.node.is_online(host_device) {
                self.node.check_links();
            } else {
                self.node.retry_peer(host_device);
            }
            self.cancel_doc_streams(chat_id);
        } else if !self.node.is_online(host_device) {
            self.node.retry_peer(host_device);
        }

        let mut sups = lock(&self.doc_supervisors);
        if let Some(existing) = sups.get(chat_id)
            && existing.host_device == host_device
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
        let stop = self.stop.child_token();
        sups.insert(
            chat_id.to_owned(),
            DocSupervisor {
                host_device: host_device.to_owned(),
                wake: wake.clone(),
                force_resync: force_resync.clone(),
                stop: stop.clone(),
            },
        );
        drop(sups);

        let mesh = self.clone();
        let peer_id = host_device.to_owned();
        let chat = chat_id.to_owned();
        crate::runtime::shared().spawn(async move {
            mesh.run_doc_supervisor(peer_id, chat, wake, force_resync, stop)
                .await;
        });
    }

    fn wake_doc_supervisor(&self, chat_id: &str) {
        if let Some(sup) = lock(&self.doc_supervisors).get(chat_id) {
            sup.wake.notify_one();
        }
    }

    fn wake_doc_supervisors_for_peer(&self, peer_id: &str) {
        let wakes: Vec<Arc<Notify>> = lock(&self.doc_supervisors)
            .values()
            .filter(|s| s.host_device == peer_id)
            .map(|s| s.wake.clone())
            .collect();
        for w in wakes {
            w.notify_one();
        }
    }

    fn has_live_doc_stream(&self, host_device: &str, chat_id: &str) -> bool {
        lock(&self.doc_streams)
            .get(&(host_device.to_owned(), chat_id.to_owned()))
            .is_some_and(|slot| !slot.token.is_cancelled())
    }

    /// The version this side opens a doc stream with: its own, or an empty one when it needs
    /// the host's whole snapshot.
    fn doc_announce_vv(&self, peer_id: &str, chat_id: &str, doc: &SessionDoc) -> loro::VersionVector {
        let key = (peer_id.to_owned(), chat_id.to_owned());
        if lock(&self.doc_needs_snapshot).contains(&key) {
            loro::VersionVector::default()
        } else {
            doc.doc().oplog_vv()
        }
    }

    fn set_doc_needs_snapshot(&self, peer_id: &str, chat_id: &str, needs: bool) {
        let key = (peer_id.to_owned(), chat_id.to_owned());
        let mut set = lock(&self.doc_needs_snapshot);
        if needs {
            set.insert(key);
        } else {
            set.remove(&key);
        }
    }

    fn notify_doc_status(&self, chat_id: &str) {
        let cb = lock(&self.registered_docs)
            .get(chat_id)
            .map(|d| d.on_status.clone());
        if let Some(cb) = cb {
            cb();
        }
    }

    async fn run_doc_supervisor(
        self: Arc<Self>,
        peer_id: String,
        chat_id: String,
        wake: Arc<Notify>,
        force_resync: Arc<AtomicBool>,
        stop: CancellationToken,
    ) {
        let mut backoff = DOC_RETRY_MIN;
        let key = (peer_id.clone(), chat_id.clone());

        loop {
            if stop.is_cancelled()
                || !lock(&self.registered_docs).contains_key(&chat_id)
                || !self.doc_sync_allowed(&peer_id, &chat_id)
            {
                break;
            }
            let forced = force_resync.swap(false, Ordering::AcqRel);
            if !forced && self.has_live_doc_stream(&peer_id, &chat_id) {
                lock(&self.doc_retry_at).remove(&chat_id);
                tokio::select! {
                    _ = stop.cancelled() => break,
                    _ = wake.notified() => {
                        backoff = DOC_RETRY_MIN;
                        continue;
                    }
                }
            }
            if !self.node.is_online(&peer_id) {
                if !self.node.is_paused() && self.node.path_online() {
                    self.node.retry_peer(&peer_id);
                }
                lock(&self.doc_retry_at).insert(chat_id.clone(), now_ms() + DOC_RETRY_MAX.as_millis() as i64);
                self.notify_doc_status(&chat_id);
                tokio::select! {
                    _ = stop.cancelled() => break,
                    _ = wake.notified() => {
                        backoff = DOC_RETRY_MIN;
                        continue;
                    }
                    _ = tokio::time::sleep(DOC_RETRY_MAX) => continue,
                }
            }

            lock(&self.doc_retry_at).remove(&chat_id);
            let pre_announce = {
                let doc = lock(&self.registered_docs).get(&chat_id).map(|e| e.doc.clone());
                match doc {
                    Some(doc) => {
                        let mesh = self.clone();
                        let (peer, chat) = (peer_id.clone(), chat_id.clone());
                        tokio::task::spawn_blocking(move || {
                            let announced = mesh.doc_announce_vv(&peer, &chat, &doc);
                            let frame = encode_doc_vv_frame(&announced.encode());
                            (announced, frame)
                        })
                        .await
                        .ok()
                    }
                    None => None,
                }
            };
            let (announced, pre_vv_frame) = match pre_announce {
                Some((announced, frame)) => (Some(announced), Some(frame)),
                None => (None, None),
            };
            let open_res = tokio::select! {
                _ = stop.cancelled() => break,
                res = tokio::time::timeout(
                    DOC_OPEN_STREAM_TIMEOUT,
                    async {
                        if let Some(first) = pre_vv_frame.as_deref() {
                            self.node
                                .open_stream_with_frame(&peer_id, StreamKind::Doc, &chat_id, first)
                                .await
                        } else {
                            self.node.open_stream(&peer_id, StreamKind::Doc, &chat_id).await
                        }
                    },
                ) => res,
            };
            match open_res {
                Ok(Ok(stream)) => {
                    let my_gen = self.stream_gen.fetch_add(1, Ordering::Relaxed);
                    let stream_tok = stop.child_token();
                    let handshake_done = Arc::new(AtomicBool::new(false));
                    let replaced_by_inbound = Arc::new(AtomicBool::new(false));
                    let mut keep_inbound = false;
                    {
                        let mut map = lock(&self.doc_streams);
                        if let Some(existing) = map.get(&key)
                            && !existing.token.is_cancelled()
                            && existing.dir == StreamDir::Inbound
                            && (existing.handshake_done.load(Ordering::Acquire)
                                || self.node.device_id() > peer_id.as_str())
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

                    let outcome = self
                        .run_doc_stream(
                            peer_id.clone(),
                            chat_id.clone(),
                            stream,
                            stream_tok,
                            handshake_done,
                            replaced_by_inbound,
                            announced,
                        )
                        .await;
                    {
                        let mut map = lock(&self.doc_streams);
                        if map.get(&key).is_some_and(|s| s.gen_id == my_gen) {
                            map.remove(&key);
                        }
                    }
                    self.notify_doc_status(&chat_id);

                    match outcome {
                        DocStreamOutcome::ReplacedByInbound => {
                            backoff = DOC_RETRY_MIN;
                            continue;
                        }
                        DocStreamOutcome::HandshakeStalled => {
                            tracing::warn!(
                                peer = %peer_id,
                                chat = %chat_id,
                                "client doc sync handshake stalled; probing link and retrying"
                            );
                            self.node.check_links();
                        }
                        DocStreamOutcome::Ended { settled } => {
                            if settled {
                                backoff = DOC_RETRY_MIN;
                            }
                        }
                    }
                }
                Ok(Err(err)) => {
                    tracing::debug!(
                        peer = %peer_id,
                        chat = %chat_id,
                        error = %err,
                        "client doc stream open failed; retrying"
                    );
                    if self.node.is_online(&peer_id) {
                        self.node.check_links();
                    }
                }
                Err(_) => {
                    tracing::warn!(
                        peer = %peer_id,
                        chat = %chat_id,
                        "client doc stream open timed out; probing link"
                    );
                    self.node.check_links();
                }
            }

            if stop.is_cancelled() || !lock(&self.registered_docs).contains_key(&chat_id) {
                break;
            }
            lock(&self.doc_retry_at).insert(chat_id.clone(), now_ms() + backoff.as_millis() as i64);
            self.notify_doc_status(&chat_id);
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

        lock(&self.doc_retry_at).remove(&chat_id);
        let mut sups = lock(&self.doc_supervisors);
        if sups.get(&chat_id).is_some_and(|s| Arc::ptr_eq(&s.wake, &wake)) {
            sups.remove(&chat_id);
        }
    }

    fn dispatch_incoming(
        self: &Arc<Self>,
        peer_id: String,
        kind: StreamKind,
        tag: String,
        stream: PeerStream,
    ) {
        if !self.node.allows_inbound_from(&peer_id) {
            tracing::warn!(
                peer = %peer_id,
                ?kind,
                tag = %tag,
                "client mesh rejected inbound stream from outbound-only peer"
            );
            drop(stream);
            return;
        }
        match kind {
            StreamKind::Registry => {
                self.accept_registry_stream(peer_id, stream);
            }
            StreamKind::Doc => {
                let key = (peer_id.clone(), tag.clone());
                let my_gen = self.stream_gen.fetch_add(1, Ordering::Relaxed);
                let token = self.stop.child_token();
                let handshake_done = Arc::new(AtomicBool::new(false));
                let replaced_by_inbound = Arc::new(AtomicBool::new(false));
                let local_wins_tie = self.node.device_id() < peer_id.as_str();
                {
                    let mut map = lock(&self.doc_streams);
                    if let Some(existing) = map.get(&key)
                        && !existing.token.is_cancelled()
                        && existing.dir == StreamDir::Outbound
                        && local_wins_tie
                        && (!existing.handshake_done.load(Ordering::Acquire)
                            || existing.started_at.elapsed() < TIE_BREAK_PROTECT_WINDOW)
                    {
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
                        },
                    ) {
                        if prev.dir == StreamDir::Outbound {
                            prev.replaced_by_inbound.store(true, Ordering::Release);
                        }
                        prev.token.cancel();
                    }
                }
                let mesh = self.clone();
                crate::runtime::shared().spawn(async move {
                    let chat_id = tag.clone();
                    let _ = mesh
                        .run_doc_stream(
                            peer_id,
                            tag,
                            stream,
                            token,
                            handshake_done,
                            replaced_by_inbound,
                            None,
                        )
                        .await;
                    let mut map = lock(&mesh.doc_streams);
                    if map.get(&key).is_some_and(|s| s.gen_id == my_gen) {
                        map.remove(&key);
                    }
                    drop(map);
                    mesh.notify_doc_status(&chat_id);
                    mesh.wake_doc_supervisor(&chat_id);
                });
            }
            _ => {}
        }
    }

    fn accept_registry_stream(self: &Arc<Self>, peer_id: String, stream: PeerStream) {
        let my_gen = self.stream_gen.fetch_add(1, Ordering::Relaxed);
        let token = self.stop.child_token();
        {
            let mut map = lock(&self.registry_streams);
            if let Some((_, prev)) = map.insert(peer_id.clone(), (my_gen, token.clone())) {
                prev.cancel();
            }
        }
        let mesh = self.clone();
        crate::runtime::shared().spawn(async move {
            mesh.run_registry_stream(peer_id.clone(), stream, token).await;
            let mut map = lock(&mesh.registry_streams);
            if map.get(&peer_id).is_some_and(|(g, _)| *g == my_gen) {
                map.remove(&peer_id);
            }
        });
    }

    fn start_outbound_registry_stream(self: &Arc<Self>, peer_id: String) {
        let my_gen = self.stream_gen.fetch_add(1, Ordering::Relaxed);
        let token = self.stop.child_token();
        {
            let mut map = lock(&self.registry_streams);
            if let Some((_, prev)) = map.insert(peer_id.clone(), (my_gen, token.clone())) {
                prev.cancel();
            }
        }
        let mesh = self.clone();
        crate::runtime::shared().spawn(async move {
            let stream = tokio::select! {
                _ = token.cancelled() => None,
                res = mesh.node.open_stream(&peer_id, StreamKind::Registry, "registry1") => res.ok(),
            };
            if let Some(stream) = stream {
                mesh.run_registry_stream(peer_id.clone(), stream, token).await;
            }
            let mut map = lock(&mesh.registry_streams);
            if map.get(&peer_id).is_some_and(|(g, _)| *g == my_gen) {
                map.remove(&peer_id);
            }
        });
    }

    fn cancel_peer_streams(&self, peer_id: &str) {
        if let Some((_, tok)) = lock(&self.registry_streams).remove(peer_id) {
            tok.cancel();
        }
        let mut docs = lock(&self.doc_streams);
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
        self.wake_doc_supervisors_for_peer(peer_id);
    }

    fn refresh_presence(&self) {
        let now = now_ms();
        let snapshot = {
            let mut map = lock(&self.online_peers);
            for ts in map.values_mut() {
                *ts = now;
            }
            map.clone()
        };
        if let Some(inner) = self.weak_inner.upgrade() {
            inner.workspace.replace_presence(snapshot);
            inner.recompute_workspace();
        }
    }

    fn on_peer_connected(self: &Arc<Self>, device_id: &str) {
        let now = now_ms();
        let snapshot = {
            let mut map = lock(&self.online_peers);
            map.insert(device_id.to_owned(), now);
            map.clone()
        };
        self.terminal_changed.notify_waiters();
        if let Some(inner) = self.weak_inner.upgrade() {
            inner.workspace.replace_presence(snapshot);
            if let Some(live) = inner.live() {
                live.relay.peer_alive(device_id);
            }
            inner.recompute_workspace();
            inner.recompute_connectivity();
        }
        if self.node.is_outbound_only(device_id) || self.node.device_id() < device_id {
            self.start_outbound_registry_stream(device_id.to_owned());
        } else {
            let mesh = self.clone();
            let peer_id = device_id.to_owned();
            crate::runtime::shared().spawn(async move {
                tokio::select! {
                    _ = mesh.stop.cancelled() => return,
                    _ = tokio::time::sleep(REGISTRY_FALLBACK_DELAY) => {}
                }
                let has_stream = lock(&mesh.registry_streams)
                    .get(&peer_id)
                    .is_some_and(|(_, t)| !t.is_cancelled());
                if !has_stream && mesh.node.is_online(&peer_id) {
                    mesh.start_outbound_registry_stream(peer_id);
                }
            });
        }
        let chats: Vec<String> = lock(&self.registered_docs)
            .iter()
            .filter(|(_, d)| d.host_device == device_id)
            .map(|(id, _)| id.clone())
            .collect();
        self.wake_doc_supervisors_for_peer(device_id);
        for chat_id in chats {
            self.ensure_doc_sync(device_id, &chat_id);
        }
    }

    async fn run_event_loop(self: Arc<Self>) {
        let mut events = self.node.subscribe_events();
        for peer in self.node.snapshots() {
            if peer.status.is_online() {
                self.on_peer_connected(&peer.device_id);
            }
        }
        loop {
            tokio::select! {
                _ = self.stop.cancelled() => break,
                ev = events.recv() => match ev {
                    Ok(PeerEvent::PeerOnline { device_id, .. }) => {
                        self.on_peer_connected(&device_id);
                    }
                    Ok(PeerEvent::RouteSwitched { device_id, .. }) => {
                        self.cancel_peer_streams(&device_id);
                        self.on_peer_connected(&device_id);
                    }
                    Ok(PeerEvent::PeerOffline { device_id, .. } | PeerEvent::PeerUnpaired { device_id }) => {
                        self.cancel_peer_streams(&device_id);
                        lock(&self.remote_previews).remove(&device_id);
                        let snapshot = {
                            let mut map = lock(&self.online_peers);
                            map.remove(&device_id);
                            map.clone()
                        };
                        self.terminal_changed.notify_waiters();
                        if let Some(inner) = self.weak_inner.upgrade() {
                            inner.workspace.replace_presence(snapshot);
                            inner.recompute_workspace();
                            inner.recompute_connectivity();
                        }
                    }
                    Ok(PeerEvent::WakeDoc { device_id, chat_id }) => {
                        if self.node.allows_inbound_from(&device_id) {
                            self.ensure_doc_sync(&device_id, &chat_id);
                        }
                    }
                    Ok(PeerEvent::PreviewCatalog { device_id, services }) => {
                        lock(&self.remote_previews).insert(device_id, services);
                    }
                    Ok(
                        PeerEvent::RoutesLearned { .. }
                        | PeerEvent::LanPairingRequested(_)
                        | PeerEvent::LanPairingCompleted { .. },
                    ) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        for peer in self.node.snapshots() {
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

    async fn run_registry_stream(
        &self,
        peer_id: String,
        stream: PeerStream,
        stop: CancellationToken,
    ) {
        let Some(inner) = self.weak_inner.upgrade() else {
            return;
        };
        let (mut rx, mut tx) = tokio::io::split(stream);
        let mut local_changed = self.registry_changed.subscribe();
        let _ = *local_changed.borrow_and_update();

        let receive_only = !self.node.allows_inbound_from(&peer_id);
        let digest = RegistrySyncMsg::Digest {
            clocks: inner.workspace.mutate(|doc| {
                if receive_only {
                    doc.peer_clock_digest_for_device(&peer_id)
                } else {
                    doc.peer_clock_digest()
                }
            }),
        };
        let Ok(encoded) = serde_json::to_vec(&digest) else {
            return;
        };
        if write_frame(&mut tx, &encoded).await.is_err() {
            return;
        }
        drop(inner);

        let mut peer_known: HashMap<String, String> = HashMap::new();
        let mut sync_cursor: u64 = 0;
        let mut got_digest = false;
        let mut frames = FrameReader::new();

        loop {
            tokio::select! {
                _ = stop.cancelled() => break,
                frame = frames.read_frame(&mut rx) => match frame {
                    Ok(bytes) => {
                        let Ok(msg) = serde_json::from_slice::<RegistrySyncMsg>(&bytes) else {
                            break;
                        };
                        let Some(inner) = self.weak_inner.upgrade() else { break };
                        match msg {
                            RegistrySyncMsg::Digest { clocks } => {
                                for (k, v) in clocks {
                                    merge_peer_clock(&mut peer_known, k, v);
                                }
                                got_digest = true;
                                if receive_only {
                                    continue;
                                }
                                let (seq, ops) = inner
                                    .workspace
                                    .mutate(|doc| doc.export_rows_all_with_seq(&peer_known));
                                sync_cursor = seq;
                                if !ops.is_empty() {
                                    record_ops_in_known(&mut peer_known, &ops);
                                    if let Ok(buf) = serde_json::to_vec(&RegistrySyncMsg::Ops { ops }) {
                                        if write_frame(&mut tx, &buf).await.is_err() {
                                            break;
                                        }
                                    }
                                }
                            }
                            RegistrySyncMsg::Ops { ops } => {
                                if !receive_only {
                                    record_ops_in_known(&mut peer_known, &ops);
                                }
                                let (before_seq, changed, after_seq) = inner.workspace.mutate(|doc| {
                                    let before = doc.peer_sync_seq();
                                    let changed = if receive_only {
                                        doc.apply_peer_ops_scoped(&peer_id, &ops)
                                    } else {
                                        doc.apply_peer_ops(&ops)
                                    };
                                    (before, changed, doc.peer_sync_seq())
                                });
                                if changed {
                                    if !receive_only && got_digest && sync_cursor == before_seq {
                                        sync_cursor = after_seq;
                                    }
                                    if let Some(live) = inner.live() {
                                        live.mark_registry_dirty();
                                    }
                                    inner.registry_changed();
                                }
                            }
                        }
                    }
                    Err(err) => {
                        tracing::debug!(peer = %peer_id, error = %err, "client registry sync ended");
                        break;
                    }
                },
                changed = local_changed.changed(), if got_digest && !receive_only => {
                    if changed.is_err() {
                        break;
                    }
                    let _ = *local_changed.borrow_and_update();
                    let Some(inner) = self.weak_inner.upgrade() else { break };
                    let (next_seq, ops) = inner
                        .workspace
                        .mutate(|doc| doc.export_rows_since(sync_cursor, &peer_known));
                    sync_cursor = next_seq;
                    if !ops.is_empty() {
                        record_ops_in_known(&mut peer_known, &ops);
                        if let Ok(buf) = serde_json::to_vec(&RegistrySyncMsg::Ops { ops }) {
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
    async fn run_doc_stream(
        &self,
        peer_id: String,
        chat_id: String,
        stream: PeerStream,
        stop: CancellationToken,
        handshake_done: Arc<AtomicBool>,
        replaced_by_inbound: Arc<AtomicBool>,
        // The version already sent with the stream header, if any.
        announced: Option<loro::VersionVector>,
    ) -> DocStreamOutcome {
        let reg = {
            let map = lock(&self.registered_docs);
            map.get(&chat_id).map(|d| {
                (
                    d.doc.clone(),
                    d.persister.clone(),
                    d.on_applied.clone(),
                    d.on_synced.clone(),
                    d.on_rebased.clone(),
                    d.on_status.clone(),
                    d.sync.clone(),
                )
            })
        };
        let Some((mut doc, persister, on_applied, on_synced, on_rebased, on_status, sync)) = reg
        else {
            return DocStreamOutcome::Ended { settled: false };
        };

        let (changes_tx, mut changes_rx) = watch::channel(0u64);
        let subscribe = |doc: &SessionDoc, tx: &watch::Sender<u64>| {
            let tx = tx.clone();
            doc.doc().subscribe_root(Arc::new(move |_| {
                tx.send_modify(|v| *v = v.wrapping_add(1));
            }))
        };
        let mut _sub = subscribe(&doc, &changes_tx);

        let (mut rx, mut tx) = tokio::io::split(stream);

        async fn send_vv<W: tokio::io::AsyncWrite + Unpin>(
            doc: &Arc<SessionDoc>,
            tx: &mut W,
        ) -> std::io::Result<()> {
            let doc_for_vv = doc.clone();
            let vv_bytes =
                tokio::task::spawn_blocking(move || doc_for_vv.doc().oplog_vv().encode())
                    .await
                    .map_err(|e| std::io::Error::other(e.to_string()))?;
            let mut vv_frame = Vec::with_capacity(1 + vv_bytes.len());
            vv_frame.push(DOC_FRAME_VV);
            vv_frame.extend_from_slice(&vv_bytes);
            write_frame(tx, &vv_frame).await
        }

        let announced = match announced {
            Some(vv) => vv,
            None => {
                let vv = self.doc_announce_vv(&peer_id, &chat_id, &doc);
                let mut vv_frame = vec![DOC_FRAME_VV];
                vv_frame.extend_from_slice(&vv.encode());
                if write_frame(&mut tx, &vv_frame).await.is_err() {
                    return DocStreamOutcome::Ended { settled: false };
                }
                vv
            }
        };
        on_status();

        let mut peer_vv: Option<loro::VersionVector> = None;
        let mut settled = false;
        // When the host is ahead of what this side announced, wait for its catch-up before
        // sending local ops. That catch-up may be a snapshot to rebase onto, and a rebase drops
        // this side's old ops: any already sent would be stranded on the host, where they
        // depend on history this side no longer has. The phone is always the viewer.
        let mut catch_up_pending = false;

        async fn push_if_ahead<W: tokio::io::AsyncWrite + Unpin>(
            doc: &Arc<SessionDoc>,
            peer_vv: &mut Option<loro::VersionVector>,
            tx: &mut W,
            allow_deflate: bool,
        ) -> std::io::Result<bool> {
            let Some(pvv) = peer_vv.as_mut() else {
                return Ok(false);
            };
            let doc_clone = doc.clone();
            let pvv_snapshot = pvv.clone();
            let exported = tokio::task::spawn_blocking(move || {
                let current = doc_clone.doc().oplog_vv();
                if pvv_snapshot.includes_vv(&current) {
                    return Ok::<_, loro::LoroEncodeError>(None);
                }
                let delta = doc_clone.export_for_peer(&pvv_snapshot)?;
                let current_bytes = current.encode();
                let frame = encode_doc_delta_frame(&current_bytes, &delta, allow_deflate);
                Ok(Some((current, frame)))
            })
            .await;
            let (current, frame) = match exported {
                Ok(Ok(Some(pair))) => pair,
                Ok(Ok(None)) => return Ok(false),
                Ok(Err(err)) => {
                    tracing::warn!(error = ?err, "client doc sync: loro export failed");
                    return Err(std::io::Error::other(format!("loro export failed: {err:?}")));
                }
                Err(err) => {
                    tracing::warn!(error = %err, "client doc sync: loro export task failed");
                    return Err(std::io::Error::other(format!(
                        "loro export task failed: {err}"
                    )));
                }
            };
            write_frame(tx, &frame).await?;
            pvv.merge(&current);
            Ok(true)
        }

        let allow_deflate = || {
            self.node
                .peer_supports(&peer_id, zeronium_proto::capabilities::PEER_DOC_DEFLATE_V1)
        };

        let mut frames = FrameReader::new();
        let outcome;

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
                    outcome = if replaced_by_inbound.load(Ordering::Acquire) {
                        DocStreamOutcome::ReplacedByInbound
                    } else {
                        DocStreamOutcome::Ended { settled }
                    };
                    break;
                }
                frame = read_fut => match frame {
                    Ok(bytes) if !bytes.is_empty() => match bytes[0] {
                        DOC_FRAME_VV => {
                            let Ok(vv) = loro::VersionVector::decode(&bytes[1..]) else {
                                outcome = DocStreamOutcome::Ended { settled };
                                break;
                            };
                            handshake_done.store(true, Ordering::Release);
                            sync.confirm(&vv);
                            match peer_vv.as_mut() {
                                Some(existing) => existing.merge(&vv),
                                None => {
                                    catch_up_pending = !announced.includes_vv(&vv);
                                    peer_vv = Some(vv);
                                }
                            }
                            on_status();
                            let doc_check = doc.clone();
                            let local_vv = tokio::task::spawn_blocking(move || doc_check.doc().oplog_vv())
                                .await
                                .unwrap_or_default();
                            if !settled
                                && peer_vv.as_ref().is_some_and(|pvv| local_vv.includes_vv(pvv))
                            {
                                settled = true;
                                on_synced();
                            }
                            if !catch_up_pending
                                && push_if_ahead(&doc, &mut peer_vv, &mut tx, allow_deflate()).await.is_err()
                            {
                                outcome = DocStreamOutcome::Ended { settled };
                                break;
                            }
                        }
                        DOC_FRAME_DELTA | DOC_FRAME_DELTA_DEFLATE => {
                            handshake_done.store(true, Ordering::Release);
                            let doc_clone = doc.clone();
                            // Errors carry whether the local doc's shallow history is what
                            // refused the delta, which only a fresh snapshot can fix.
                            let apply_res = tokio::task::spawn_blocking(move || {
                                let (vv_bytes, delta_bytes) = decode_doc_delta_frame(&bytes)
                                    .map_err(|e| (format!("invalid delta frame: {e}"), false))?;
                                let sender_vv = loro::VersionVector::decode(vv_bytes)
                                    .map_err(|e| (format!("invalid delta VV: {e:?}"), false))?;
                                let outcome = if delta_bytes.is_empty() {
                                    None
                                } else {
                                    Some(doc_clone.import_peer_bytes(&delta_bytes).map_err(|e| {
                                        (
                                            format!("import failed: {e}"),
                                            zeronium_doc::is_stale_shallow_base(&e),
                                        )
                                    })?)
                                };
                                Ok::<_, (String, bool)>((sender_vv, outcome))
                            })
                            .await;
                            let (sender_vv, import_outcome) = match apply_res {
                                Ok(Ok(pair)) => pair,
                                Ok(Err((err, stale_base))) => {
                                    if stale_base {
                                        tracing::warn!(peer = %peer_id, chat = %chat_id, error = %err,
                                            "client doc sync: local history can't take the host's updates; asking for a fresh snapshot");
                                        self.set_doc_needs_snapshot(&peer_id, &chat_id, true);
                                    } else {
                                        tracing::warn!(peer = %peer_id, chat = %chat_id, error = %err, "client doc sync import failed");
                                    }
                                    outcome = DocStreamOutcome::Ended { settled };
                                    break;
                                }
                                Err(err) => {
                                    tracing::warn!(peer = %peer_id, chat = %chat_id, error = %err, "client doc sync import task failed");
                                    outcome = DocStreamOutcome::Ended { settled };
                                    break;
                                }
                            };
                            match import_outcome {
                                Some(zeronium_doc::ImportPeerOutcome::Applied(_)) => {
                                    persister.dirty(false);
                                    on_applied();
                                }
                                Some(zeronium_doc::ImportPeerOutcome::Rebased(rebased)) => {
                                    let next = Arc::new(rebased);
                                    _sub = subscribe(&next, &changes_tx);
                                    doc = next.clone();
                                    if let Some(entry) = lock(&self.registered_docs).get_mut(&chat_id) {
                                        entry.doc = next.clone();
                                    }
                                    persister.replace_doc(&next);
                                    on_rebased(next);
                                    persister.dirty(true);
                                    on_applied();
                                }
                                None => {}
                            }
                            catch_up_pending = false;
                            if announced.is_empty() {
                                self.set_doc_needs_snapshot(&peer_id, &chat_id, false);
                            }
                            // Only advance peer_vv and confirm delivery AFTER import succeeds.
                            sync.confirm(&sender_vv);
                            match peer_vv.as_mut() {
                                Some(existing) => existing.merge(&sender_vv),
                                None => peer_vv = Some(sender_vv),
                            }
                            let doc_check = doc.clone();
                            let local_vv = tokio::task::spawn_blocking(move || doc_check.doc().oplog_vv())
                                .await
                                .unwrap_or_default();
                            if !settled
                                && peer_vv.as_ref().is_some_and(|pvv| local_vv.includes_vv(pvv))
                            {
                                settled = true;
                                on_synced();
                            }
                            on_status();
                            match push_if_ahead(&doc, &mut peer_vv, &mut tx, allow_deflate()).await {
                                Ok(true) => {}
                                Ok(false) => {
                                    if send_vv(&doc, &mut tx).await.is_err() {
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
                        _ => {
                            outcome = DocStreamOutcome::Ended { settled };
                            break;
                        }
                    },
                    Ok(_) => {}
                    Err(err) if err.kind() == std::io::ErrorKind::TimedOut => {
                        outcome = DocStreamOutcome::HandshakeStalled;
                        break;
                    }
                    Err(err) => {
                        tracing::debug!(peer = %peer_id, chat = %chat_id, error = %err, "client doc sync ended");
                        outcome = DocStreamOutcome::Ended { settled };
                        break;
                    }
                },
                changed = changes_rx.changed(), if peer_vv.is_some() => {
                    if changed.is_err() {
                        outcome = DocStreamOutcome::Ended { settled };
                        break;
                    }
                    let _ = *changes_rx.borrow_and_update();
                    // While waiting on the host's catch-up, local ops go out right after it.
                    if !catch_up_pending
                        && push_if_ahead(&doc, &mut peer_vv, &mut tx, allow_deflate()).await.is_err()
                    {
                        outcome = DocStreamOutcome::Ended { settled };
                        break;
                    }
                }
            }
        }
        let _ = tx.shutdown().await;
        on_status();
        outcome
    }
}

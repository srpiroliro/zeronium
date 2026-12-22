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

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;

use zeronium_peer::stream::{FrameReader, read_frame, write_frame};
use zeronium_peer::{PeerEvent, PeerNode, PeerStream, StreamKind};
use zeronium_rpc::RpcService;

use crate::doc_host::DocHost;
use crate::terminals::Terminals;
use crate::workspace_host::WorkspaceHost;

const PRESENCE_REFRESH_INTERVAL: Duration = Duration::from_secs(15);
/// Minimum spacing of chat-doc pushes to a phone (~11 Hz). Every push is a radio wake-up,
/// a decrypt, a Loro import and a re-layout there, and a streaming agent changes the doc
/// per token; a burst inside the gap goes out as one merged update, never > 90 ms late.
const MOBILE_DOC_PUSH_GAP: Duration = Duration::from_millis(90);
const REGISTRY_FALLBACK_DELAY: Duration = Duration::from_millis(350);

const DOC_FRAME_VV: u8 = 0x01;
const DOC_FRAME_DELTA: u8 = 0x02;

const BLOB_STATUS_OK: u8 = 0x00;
const BLOB_STATUS_ERR: u8 = 0x01;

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
    doc_streams: Mutex<HashMap<(String, String), (u64, CancellationToken)>>,
}

#[derive(Clone)]
pub struct PeerMesh {
    inner: Arc<PeerMeshInner>,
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
            }),
        };

        // Attach PeerNode to PreviewService so preview catalogs & direct tunnels flow over P2P.
        previews.attach_peer_node(node.clone());

        // Wire DocHost's peer sync trigger and direct blob fetcher.
        {
            let mesh_sync = mesh.clone();
            doc_host.set_peer_sync_hook(Arc::new(move |host_device: &str, chat_id: &str| {
                mesh_sync.ensure_doc_sync(host_device, chat_id);
            }));
        }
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
        for (_, (_, tok)) in lock(&self.inner.registry_streams).drain() {
            tok.cancel();
        }
        for (_, (_, tok)) in lock(&self.inner.doc_streams).drain() {
            tok.cancel();
        }
        self.inner.node.shutdown();
    }

    pub fn ensure_doc_sync(&self, target_device_id: &str, chat_id: &str) {
        if target_device_id == self.inner.node.device_id() {
            return;
        }
        if !self.inner.node.is_online(target_device_id) {
            return;
        }
        let key = (target_device_id.to_owned(), chat_id.to_owned());
        let (my_gen, token) = {
            let mut map = lock(&self.inner.doc_streams);
            if map.get(&key).is_some_and(|(_, t)| !t.is_cancelled()) {
                return;
            }
            let stream_id = self.inner.stream_gen.fetch_add(1, Ordering::Relaxed);
            let tok = self.inner.stop.child_token();
            map.insert(key.clone(), (stream_id, tok.clone()));
            (stream_id, tok)
        };

        let mesh = self.clone();
        let peer_id = target_device_id.to_owned();
        let chat = chat_id.to_owned();
        tokio::spawn(async move {
            let stream = tokio::select! {
                _ = token.cancelled() => None,
                res = mesh.inner.node.open_stream(&peer_id, StreamKind::Doc, &chat) => match res {
                    Ok(s) => Some(s),
                    Err(err) => {
                        tracing::debug!(peer = %peer_id, chat = %chat, error = %err, "doc sync stream open failed");
                        None
                    }
                }
            };
            if let Some(stream) = stream {
                let gap = mesh.doc_push_gap(&peer_id);
                run_doc_sync_stream(
                    mesh.inner.doc_host.clone(),
                    peer_id.clone(),
                    chat.clone(),
                    stream,
                    token.clone(),
                    gap,
                )
                .await;
            }
            let mut map = lock(&mesh.inner.doc_streams);
            if map
                .get(&(peer_id.clone(), chat.clone()))
                .is_some_and(|(g, _)| *g == my_gen)
            {
                map.remove(&(peer_id, chat));
            }
        });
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
        tokio::spawn(async move {
            run_registry_sync_stream(
                mesh.inner.workspace.clone(),
                peer_id.clone(),
                stream,
                token.clone(),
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
        {
            let mut map = lock(&self.inner.doc_streams);
            if let Some((_, prev)) = map.insert(key.clone(), (my_gen, token.clone())) {
                prev.cancel();
            }
        }
        let mesh = self.clone();
        let gap = self.doc_push_gap(&peer_id);
        tokio::spawn(async move {
            run_doc_sync_stream(
                mesh.inner.doc_host.clone(),
                peer_id,
                chat_id,
                stream,
                token,
                gap,
            )
            .await;
            let mut map = lock(&mesh.inner.doc_streams);
            if map.get(&key).is_some_and(|(g, _)| *g == my_gen) {
                map.remove(&key);
            }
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
            if let Some((_, tok)) = docs.remove(&key) {
                tok.cancel();
            }
        }
    }

    fn on_peer_connected(&self, device_id: &str) {
        self.inner.workspace.refresh_local_device();
        self.inner.workspace.note_peer_online(device_id);
        // Lexicographically smaller device_id opens StreamKind::Registry immediately;
        // the larger device waits briefly and falls back to opening if none arrived.
        if self.inner.node.device_id() < device_id {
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
        // Wake pending remote attachments and re-open doc streams for remote chats hosted on this peer.
        self.inner.doc_host.notify_peer_online(device_id);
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
                        self.ensure_doc_sync(&device_id, &chat_id);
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
) {
    let (mut rx, mut tx) = tokio::io::split(stream);
    let mut local_changed = workspace.watch_peer_changed();
    // Mark current value seen before building initial digest.
    let _ = local_changed.borrow_and_update();

    let initial_digest = RegistrySyncMsg::Digest {
        clocks: workspace.peer_clock_digest(),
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
            changed = local_changed.changed(), if got_digest => {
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

async fn run_doc_sync_stream(
    doc_host: DocHost,
    peer_id: String,
    chat_id: String,
    stream: PeerStream,
    stop: CancellationToken,
    min_push_gap: Option<Duration>,
) {
    let doc_host_open = doc_host.clone();
    let chat_open = chat_id.clone();
    let mut handle = match tokio::task::spawn_blocking(move || doc_host_open.open_for_peer_sync(&chat_open)).await {
        Ok(Ok(h)) => h,
        Ok(Err(err)) => {
            tracing::warn!(peer = %peer_id, chat = %chat_id, error = %err, "doc sync: open failed");
            return;
        }
        Err(err) => {
            tracing::warn!(peer = %peer_id, chat = %chat_id, error = %err, "doc sync: open task panicked");
            return;
        }
    };
    let (mut rx, mut tx) = tokio::io::split(stream);
    let mut changes = handle.subscribe_changes();
    let _ = *changes.borrow_and_update();

    // Send initial Loro VersionVector immediately.
    let doc_for_vv = handle.doc_ref().clone();
    let Ok(initial_vv) =
        tokio::task::spawn_blocking(move || doc_for_vv.doc().oplog_vv().encode()).await
    else {
        return;
    };
    let mut vv_frame = Vec::with_capacity(1 + initial_vv.len());
    vv_frame.push(DOC_FRAME_VV);
    vv_frame.extend_from_slice(&initial_vv);
    if let Err(err) = write_frame(&mut tx, &vv_frame).await {
        tracing::debug!(peer = %peer_id, chat = %chat_id, error = %err, "doc sync: initial VV send failed");
        return;
    }

    let mut peer_vv: Option<loro::VersionVector> = None;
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
    ) -> std::io::Result<bool> {
        let Some(pvv) = peer_vv.as_mut() else {
            return Ok(false);
        };
        let doc = handle.doc_ref().clone();
        let pvv_snapshot = pvv.clone();
        let exported = tokio::task::spawn_blocking(move || {
            let current = doc.doc().oplog_vv();
            if pvv_snapshot.includes_vv(&current) {
                return Ok::<_, loro::LoroEncodeError>(None);
            }
            let delta = doc.export_for_peer(&pvv_snapshot)?;
            let current_bytes = current.encode();
            let mut frame = Vec::with_capacity(5 + current_bytes.len() + delta.len());
            frame.push(DOC_FRAME_DELTA);
            frame.extend_from_slice(&(current_bytes.len() as u32).to_be_bytes());
            frame.extend_from_slice(&current_bytes);
            frame.extend_from_slice(&delta);
            Ok(Some((current, frame)))
        })
        .await;
        let (current, frame) = match exported {
            Ok(Ok(Some(pair))) => pair,
            Ok(Ok(None)) => return Ok(false),
            Ok(Err(err)) => {
                tracing::warn!(error = ?err, "doc sync: loro export failed");
                return Ok(false);
            }
            Err(err) => {
                tracing::warn!(error = %err, "doc sync: loro export task failed");
                return Ok(false);
            }
        };
        write_frame(tx, &frame).await?;
        pvv.merge(&current);
        Ok(true)
    }

    let mut frames = FrameReader::new();

    loop {
        tokio::select! {
            _ = stop.cancelled() => break,
            frame = frames.read_frame(&mut rx) => {
                match frame {
                    Ok(bytes) if !bytes.is_empty() => {
                        match bytes[0] {
                            DOC_FRAME_VV => {
                                match loro::VersionVector::decode(&bytes[1..]) {
                                    Ok(vv) => {
                                        match peer_vv.as_mut() {
                                            Some(existing) => existing.merge(&vv),
                                            None => peer_vv = Some(vv),
                                        }
                                        match push_if_ahead(&handle, &mut peer_vv, &mut tx).await {
                                            Ok(true) => {
                                                last_push = Some(tokio::time::Instant::now());
                                                deferred_push = None;
                                            }
                                            Ok(false) => {}
                                            Err(_) => break,
                                        }
                                    }
                                    Err(err) => {
                                        tracing::warn!(peer = %peer_id, chat = %chat_id, error = ?err, "doc sync: invalid VV");
                                        break;
                                    }
                                }
                            }
                            DOC_FRAME_DELTA => {
                                if bytes.len() < 5 {
                                    break;
                                }
                                let vv_len = u32::from_be_bytes([bytes[1], bytes[2], bytes[3], bytes[4]]) as usize;
                                if bytes.len() < 5 + vv_len {
                                    break;
                                }
                                let sender_vv = match loro::VersionVector::decode(&bytes[5..5 + vv_len]) {
                                    Ok(vv) => vv,
                                    Err(err) => {
                                        tracing::warn!(peer = %peer_id, chat = %chat_id, error = ?err, "doc sync: invalid delta VV");
                                        break;
                                    }
                                };
                                match peer_vv.as_mut() {
                                    Some(existing) => existing.merge(&sender_vv),
                                    None => peer_vv = Some(sender_vv),
                                }
                                let delta_start = 5 + vv_len;
                                if delta_start < bytes.len() {
                                    let doc = handle.doc_ref().clone();
                                    let import_res = tokio::task::spawn_blocking(move || {
                                        doc.import_peer_bytes(&bytes[delta_start..])
                                    })
                                    .await;
                                    match import_res {
                                        Ok(Ok(zeronium_doc::ImportPeerOutcome::Applied(_))) => {
                                            handle.touch_access();
                                        }
                                        Ok(Ok(zeronium_doc::ImportPeerOutcome::Rebased(rebased))) => {
                                            let doc_host_swap = doc_host.clone();
                                            let chat_swap = chat_id.clone();
                                            match tokio::task::spawn_blocking(move || {
                                                doc_host_swap.replace_rebased_doc(&chat_swap, rebased)
                                            })
                                            .await
                                            {
                                                Ok(Ok(next)) => {
                                                    handle = next;
                                                    changes = handle.subscribe_changes();
                                                    let _ = *changes.borrow_and_update();
                                                    handle.touch_access();
                                                }
                                                Ok(Err(err)) => {
                                                    tracing::warn!(peer = %peer_id, chat = %chat_id, error = %err, "doc sync: rebased doc swap failed");
                                                    break;
                                                }
                                                Err(err) => {
                                                    tracing::warn!(peer = %peer_id, chat = %chat_id, error = %err, "doc sync: rebased doc swap task failed");
                                                    break;
                                                }
                                            }
                                        }
                                        Ok(Err(err)) => {
                                            tracing::warn!(peer = %peer_id, chat = %chat_id, error = ?err, "doc sync: loro import failed");
                                        }
                                        Err(err) => {
                                            tracing::warn!(peer = %peer_id, chat = %chat_id, error = %err, "doc sync: loro import task failed");
                                        }
                                    }
                                }
                                match push_if_ahead(&handle, &mut peer_vv, &mut tx).await {
                                    Ok(true) => {
                                        last_push = Some(tokio::time::Instant::now());
                                        deferred_push = None;
                                    }
                                    Ok(false) => {}
                                    Err(_) => break,
                                }
                            }
                            other => {
                                tracing::warn!(peer = %peer_id, chat = %chat_id, tag = other, "doc sync: unknown frame tag");
                                break;
                            }
                        }
                    }
                    Ok(_) => {}
                    Err(err) => {
                        tracing::debug!(peer = %peer_id, chat = %chat_id, error = %err, "doc sync read ended");
                        break;
                    }
                }
            }
            changed = changes.changed(), if peer_vv.is_some() => {
                if changed.is_err() {
                    break;
                }
                let _ = *changes.borrow_and_update();
                let now = tokio::time::Instant::now();
                if let (Some(gap), Some(at)) = (min_push_gap, last_push)
                    && now < at + gap
                {
                    deferred_push.get_or_insert(at + gap);
                    continue;
                }
                match push_if_ahead(&handle, &mut peer_vv, &mut tx).await {
                    Ok(true) => {
                        last_push = Some(now);
                        deferred_push = None;
                    }
                    Ok(false) => {}
                    Err(_) => break,
                }
            }
            _ = sleep_until_or_never(deferred_push), if deferred_push.is_some() => {
                deferred_push = None;
                match push_if_ahead(&handle, &mut peer_vv, &mut tx).await {
                    Ok(true) => last_push = Some(tokio::time::Instant::now()),
                    Ok(false) => {}
                    Err(_) => break,
                }
            }
        }
    }
    let _ = tx.shutdown().await;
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

pub(crate) mod doc_sync;
pub(crate) mod escort;
pub(crate) mod peer;
pub(crate) mod persister;
pub(crate) mod relay;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use zeronium_doc::{REGISTRY_DOC_ID, RegistryDoc};
use zeronium_sync::DocsStore;

use crate::client::ClientInner;
use crate::error::{ClientError, Result};
use crate::{lock, now_ms};

/// The registry snapshot is a full export of every row. Remote rows change
/// constantly (session heartbeats, previews), so batch them; backgrounding
/// and shutdown flush, and chats created here are saved before their first
/// command (`ensure_chat_saved`).
fn registry_save_debounce() -> Duration {
    crate::energy::pick(Duration::from_secs(5), Duration::from_secs(10))
}
const OFFLINE_PARK: Duration = Duration::from_secs(30);
const REGISTRY_DELTA_MIN_BUDGET: usize = 512 * 1024;
const REGISTRY_DELTA_ROWS: usize = 64;

struct RegistryBase {
    token: u64,
    base_bytes: usize,
    delta_bytes: usize,
    delta_rows: usize,
}

pub(crate) async fn wait_backoff(cancel: &CancellationToken, wait: Duration) -> bool {
    let mut wake = zeronium_sync::wake::subscribe();
    let mut online = zeronium_sync::wake::subscribe_online();
    while online.try_recv().is_ok() {}
    let jitter = Duration::from_millis((now_ms().unsigned_abs() % 250) + 1);
    let wait = if zeronium_sync::wake::path_is_offline() {
        wait.max(OFFLINE_PARK)
    } else {
        wait + jitter
    };
    tokio::select! {
        _ = cancel.cancelled() => return false,
        _ = tokio::time::sleep(wait) => {}
        _ = wake.recv() => {}
        _ = online.recv() => {}
    }
    tokio::select! {
        _ = cancel.cancelled() => false,
        _ = zeronium_sync::wake::until_awake() => true,
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct RegistryPosture {
    pub connected: bool,
    pub synced: bool,
    pub retry_at_ms: Option<i64>,
    pub last_failure: Option<String>,
}

pub(crate) struct LiveBackend {
    pub(crate) store: Arc<DocsStore>,
    registry_save: Arc<Notify>,
    registry_save_gate: Mutex<()>,
    registry_base: Mutex<Option<RegistryBase>>,
    registry_dirty: Arc<AtomicBool>,
    /// Chats created on this device whose registry row isn't saved yet.
    unsaved_chats: Mutex<HashSet<String>>,
    /// Chats created on this device during this process lifetime (known empty before first send).
    local_chats: Mutex<HashSet<String>>,
    pub(crate) relay: relay::Relay,
    pub(crate) peer_mesh: Arc<peer::ClientPeerMesh>,
    pub(crate) escorts: escort::Escorts,
    cancel: CancellationToken,
}

impl LiveBackend {
    pub(crate) fn open(
        data_dir: &std::path::Path,
        device_id: &str,
    ) -> Result<(DocsStore, RegistryDoc)> {
        std::fs::create_dir_all(data_dir).map_err(|e| ClientError::Storage(e.to_string()))?;
        // The integrity check runs later, off this (main) thread, and only
        // after a run that didn't end cleanly (`LiveBackend::start`).
        let store = DocsStore::open_deferring_check(data_dir)
            .map_err(|e| ClientError::Storage(e.to_string()))?;
        let registry = match store.load_row_deltas(REGISTRY_DOC_ID) {
            Ok(Some((base, chain, tail))) => {
                match RegistryDoc::from_saved(&base, &chain, &tail, device_id) {
                    Ok((doc, _clean)) => doc,
                    Err(err) => {
                        tracing::warn!(error = %err, "registry snapshot unreadable; starting fresh");
                        RegistryDoc::new(device_id.to_owned())
                    }
                }
            }
            _ => RegistryDoc::new(device_id.to_owned()),
        };
        Ok((store, registry))
    }

    pub(crate) fn new(inner: &Arc<ClientInner>, store: DocsStore) -> Result<Self> {
        let store = Arc::new(store);
        inner.workspace.mutate(|doc| doc.set_local_only(true));
        let peer_mesh = peer::ClientPeerMesh::start(inner)
            .map_err(|err| ClientError::Storage(format!("direct peer node start failed: {err}")))?;
        let relay = relay::Relay::from_peer_node(peer_mesh.node().clone());
        Ok(Self {
            relay,
            peer_mesh,
            escorts: escort::Escorts::new(&inner.config.data_dir),
            store,
            registry_save: Arc::new(Notify::new()),
            registry_save_gate: Mutex::new(()),
            registry_base: Mutex::new(None),
            registry_dirty: Arc::new(AtomicBool::new(false)),
            unsaved_chats: Mutex::new(HashSet::new()),
            local_chats: Mutex::new(HashSet::new()),
            cancel: inner.cancel.child_token(),
        })
    }

    pub(crate) fn start(&self, inner: &Arc<ClientInner>) {
        self.spawn_registry_saver(inner);
        self.escorts.respawn(inner);
        if self.store.previous_run_unclean() {
            let store = self.store.clone();
            crate::runtime::shared().spawn_blocking(move || {
                if let Some(reason) = store.background_check() {
                    tracing::error!(%reason, "docs store damaged; it is rebuilt on the next launch");
                }
            });
        }
    }

    /// A chat was created here: its row must be saved before its doc is.
    pub(crate) fn note_local_chat(&self, chat_id: &str) {
        lock(&self.unsaved_chats).insert(chat_id.to_owned());
        lock(&self.local_chats).insert(chat_id.to_owned());
    }

    pub(crate) fn is_local_chat(&self, chat_id: &str) -> bool {
        lock(&self.local_chats).contains(chat_id)
    }

    /// Save the registry now if `chat_id` was created here and isn't saved
    /// yet; otherwise nothing (the debounced saver handles the rest).
    pub(crate) fn ensure_chat_saved(&self, inner: &ClientInner, chat_id: &str) -> Result<()> {
        if !lock(&self.unsaved_chats).contains(chat_id) {
            return Ok(());
        }
        self.registry_dirty.store(false, Ordering::Release);
        self.persist_registry(inner).inspect_err(|_| {
            self.registry_dirty.store(true, Ordering::Release);
        })
    }

    pub(crate) fn peer_mesh(&self) -> &Arc<peer::ClientPeerMesh> {
        &self.peer_mesh
    }

    pub(crate) fn stop(&self) {
        self.peer_mesh.shutdown();
        self.cancel.cancel();
        self.relay.shutdown();
        self.flush_registry_now_with(None);
    }

    pub(crate) fn registry_posture(&self) -> RegistryPosture {
        RegistryPosture {
            connected: !zeronium_sync::wake::path_is_offline(),
            synced: true,
            retry_at_ms: None,
            last_failure: None,
        }
    }

    pub(crate) fn presence(&self) -> Option<HashMap<String, i64>> {
        Some(self.peer_mesh.presence())
    }

    pub(crate) fn registry_written(&self) {
        self.peer_mesh.notify_registry_written();
        self.mark_registry_dirty();
    }

    pub(crate) fn mark_registry_dirty(&self) {
        self.registry_dirty.store(true, Ordering::Release);
        self.registry_save.notify_one();
    }

    pub(crate) fn kick(&self) {
        self.peer_mesh.kick();
    }

    fn flush_registry_now_with(&self, inner: Option<&ClientInner>) {
        let Some(inner) = inner else { return };
        if let Err(err) = self.persist_registry_if_dirty(inner) {
            tracing::warn!(error = %err, "registry snapshot save failed");
        }
    }

    pub(crate) fn persist_registry_if_dirty(&self, inner: &ClientInner) -> Result<()> {
        if !self.registry_dirty.swap(false, Ordering::AcqRel) {
            return Ok(());
        }
        if let Err(err) = self.persist_registry(inner) {
            self.registry_dirty.store(true, Ordering::Release);
            return Err(err);
        }
        Ok(())
    }

    pub(crate) fn persist_registry(&self, inner: &ClientInner) -> Result<()> {
        let _gate = lock(&self.registry_save_gate);
        let covered: Vec<String> = lock(&self.unsaved_chats).iter().cloned().collect();
        let mut base = lock(&self.registry_base);
        inner.workspace.mutate(|doc| -> Result<(), ClientError> {
            if let Some(state) = base.as_mut()
                && state.delta_bytes < state.base_bytes.max(REGISTRY_DELTA_MIN_BUDGET)
                && state.delta_rows < REGISTRY_DELTA_ROWS
                && let Some(delta) = doc.delta_bytes()?
            {
                if self
                    .store
                    .append_row_delta(REGISTRY_DOC_ID, state.token, &delta)
                    .map_err(|err| ClientError::Storage(err.to_string()))?
                {
                    state.delta_bytes += delta.len();
                    state.delta_rows += 1;
                    doc.mark_saved();
                    return Ok(());
                }
            }
            let bytes = doc.to_bytes()?;
            let token = self
                .store
                .save_snapshot_base(REGISTRY_DOC_ID, &bytes)
                .map_err(|err| ClientError::Storage(err.to_string()))?;
            *base = Some(RegistryBase {
                token,
                base_bytes: bytes.len(),
                delta_bytes: 0,
                delta_rows: 0,
            });
            doc.mark_saved();
            Ok(())
        })?;
        drop(base);
        let mut unsaved = lock(&self.unsaved_chats);
        for chat_id in covered {
            unsaved.remove(&chat_id);
        }
        Ok(())
    }

    pub(crate) fn flush_registry(&self, inner: &ClientInner) {
        self.flush_registry_now_with(Some(inner));
    }

    fn spawn_registry_saver(&self, inner: &Arc<ClientInner>) {
        let weak = Arc::downgrade(inner);
        let cancel = self.cancel.clone();
        let wake = self.registry_save.clone();
        let dirty = self.registry_dirty.clone();
        crate::runtime::shared().spawn(async move {
            loop {
                let wait = wake.notified();
                if !dirty.load(Ordering::Acquire) {
                    tokio::select! {
                        _ = cancel.cancelled() => return,
                        _ = wait => {}
                    }
                }
                tokio::select! {
                    _ = cancel.cancelled() => {}
                    _ = tokio::time::sleep(registry_save_debounce()) => {}
                }
                let Some(inner) = weak.upgrade() else { return };
                let weak_inner = Arc::downgrade(&inner);
                drop(inner);
                let _ = tokio::task::spawn_blocking(move || {
                    if let Some(inner) = weak_inner.upgrade()
                        && let Some(live) = inner.live()
                    {
                        live.flush_registry(&inner);
                    }
                })
                .await;
                if cancel.is_cancelled() {
                    return;
                }
            }
        });
    }
}

pub(crate) mod b64 {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

    pub(crate) fn encode(bytes: &[u8]) -> String {
        let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
        for chunk in bytes.chunks(3) {
            let b = [
                chunk[0],
                *chunk.get(1).unwrap_or(&0),
                *chunk.get(2).unwrap_or(&0),
            ];
            let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
            out.push(ALPHABET[(n >> 18) as usize & 63] as char);
            out.push(ALPHABET[(n >> 12) as usize & 63] as char);
            out.push(if chunk.len() > 1 {
                ALPHABET[(n >> 6) as usize & 63] as char
            } else {
                '='
            });
            out.push(if chunk.len() > 2 {
                ALPHABET[n as usize & 63] as char
            } else {
                '='
            });
        }
        out
    }

    pub(crate) fn decode(input: &str) -> Option<Vec<u8>> {
        fn value(c: u8) -> Option<u32> {
            Some(match c {
                b'A'..=b'Z' => (c - b'A') as u32,
                b'a'..=b'z' => (c - b'a' + 26) as u32,
                b'0'..=b'9' => (c - b'0' + 52) as u32,
                b'+' | b'-' => 62,
                b'/' | b'_' => 63,
                _ => return None,
            })
        }
        let mut out = Vec::with_capacity(input.len() / 4 * 3);
        let mut buffer = 0u32;
        let mut bits = 0u32;
        for &c in input.as_bytes() {
            if c == b'=' {
                break;
            }
            if c.is_ascii_whitespace() {
                continue;
            }
            buffer = (buffer << 6) | value(c)?;
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                out.push((buffer >> bits) as u8);
                buffer &= (1 << bits) - 1;
            }
        }
        Some(out)
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn round_trips() {
            for len in 0..20 {
                let bytes: Vec<u8> = (0..len).map(|i| (i * 37 + 11) as u8).collect();
                assert_eq!(super::decode(&super::encode(&bytes)).unwrap(), bytes);
            }
            assert_eq!(super::encode(b"hello"), "aGVsbG8=");
        }
    }
}

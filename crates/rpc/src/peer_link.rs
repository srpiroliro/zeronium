use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::mpsc;
use zeronium_peer::{FrameReader, PeerEvent, PeerNode, PeerStatus, PeerStream, StreamKind, write_frame};

use crate::{Caller, RpcClient, RpcError, RpcReply, RpcService, peer_refused, serve_connection, with_caller};

struct PeerRpcGuard {
    inner: Arc<dyn RpcService>,
    peer_device: String,
}

#[async_trait]
impl RpcService for PeerRpcGuard {
    async fn handle(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        if peer_refused(method, &params) {
            return Err(RpcError::Failed(format!("{method} is local-only")));
        }
        with_caller(
            Caller::Peer {
                device: Some(self.peer_device.clone()),
            },
            self.inner.handle(method, params),
        )
        .await
    }
}

/// Serve incoming `zeronium-rpc` calls/streams over a direct mTLS `PeerStream`.
pub async fn serve_peer_rpc_stream(
    service: Arc<dyn RpcService>,
    peer_device: String,
    stream: PeerStream,
) {
    let guarded: Arc<dyn RpcService> = Arc::new(PeerRpcGuard {
        inner: service,
        peer_device,
    });
    let (out_tx, mut out_rx) = mpsc::channel::<String>(256);
    let (in_tx, in_rx) = mpsc::channel::<String>(256);

    let (mut reader, mut writer) = tokio::io::split(stream);
    let pump = tokio::spawn(async move {
        let mut frames = FrameReader::new();
        loop {
            tokio::select! {
                out = out_rx.recv() => match out {
                    Some(text) => {
                        if write_frame(&mut writer, text.as_bytes()).await.is_err() {
                            break;
                        }
                    }
                    None => break,
                },
                inc = frames.read_frame(&mut reader) => match inc {
                    Ok(bytes) => {
                        let Ok(text) = String::from_utf8(bytes) else { break };
                        if in_tx.send(text).await.is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                },
            }
        }
    });

    serve_connection(guarded, out_tx, in_rx).await;
    pump.abort();
}

struct CachedPeerClient {
    client: Arc<RpcClient>,
    pump: tokio::task::JoinHandle<()>,
}

impl CachedPeerClient {
    fn is_alive(&self) -> bool {
        !self.pump.is_finished()
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Direct P2P RPC pool backed by `zeronium_peer::PeerNode`.
/// Opens dedicated multiplexed `StreamKind::Rpc` streams per peer and fails fast
/// (`< 1ms`) when a peer is `Offline` so UI requests never hang.
pub struct PeerRpcPool {
    node: PeerNode,
    clients: Mutex<HashMap<String, Arc<CachedPeerClient>>>,
    dial_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl PeerRpcPool {
    pub fn new(node: PeerNode) -> Arc<Self> {
        let pool = Arc::new(Self {
            node: node.clone(),
            clients: Mutex::new(HashMap::new()),
            dial_locks: Mutex::new(HashMap::new()),
        });
        if tokio::runtime::Handle::try_current().is_ok() {
            let weak = Arc::downgrade(&pool);
            let mut events = node.subscribe_events();
            tokio::spawn(async move {
                loop {
                    match events.recv().await {
                        Ok(PeerEvent::PeerOffline { device_id, .. })
                        | Ok(PeerEvent::RouteSwitched { device_id, .. }) => {
                            let Some(pool) = weak.upgrade() else { return };
                            pool.invalidate(&device_id);
                        }
                        Ok(_) => {}
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                    }
                }
            });
        }
        pool
    }

    pub fn node(&self) -> &PeerNode {
        &self.node
    }

    pub fn invalidate(&self, device_id: &str) {
        if let Some(old) = lock(&self.clients).remove(device_id) {
            old.pump.abort();
        }
    }

    pub fn reset_cooldown(&self, device_id: &str) {
        self.node.retry_peer(device_id);
    }

    pub fn disconnect_all(&self) {
        for (_, old) in lock(&self.clients).drain() {
            old.pump.abort();
        }
    }

    pub async fn client(&self, device_id: &str) -> Result<Arc<RpcClient>, RpcError> {
        if let Some(cached) = self.cached(device_id) {
            return Ok(cached.client.clone());
        }
        let dial_lock = {
            let mut locks = lock(&self.dial_locks);
            if locks.len() > 64 {
                locks.retain(|_, l| Arc::strong_count(l) > 1);
            }
            locks.entry(device_id.to_string()).or_default().clone()
        };
        let _guard = dial_lock.lock().await;
        if let Some(cached) = self.cached(device_id) {
            return Ok(cached.client.clone());
        }

        // Fail fast if peer is explicitly Offline or Disabled; wait briefly only if actively Connecting.
        let status = self.node.status(device_id);
        let stream = match status {
            PeerStatus::Online { .. } => self.node.open_stream(device_id, StreamKind::Rpc, "").await,
            PeerStatus::Connecting { .. } => {
                self.node
                    .open_stream_waiting(device_id, StreamKind::Rpc, "", Duration::from_secs(3))
                    .await
            }
            PeerStatus::Reconnecting { .. } | PeerStatus::Offline { .. } | PeerStatus::Disabled => {
                // Wake supervisor in background without blocking the caller.
                self.node.retry_peer(device_id);
                return Err(RpcError::Transport(format!(
                    "peer {device_id}: device is offline"
                )));
            }
        }
        .map_err(|e| RpcError::Transport(format!("peer {device_id}: {e}")))?;

        let (out_tx, mut out_rx) = mpsc::channel::<String>(256);
        let (in_tx, in_rx) = mpsc::channel::<String>(256);
        let client = Arc::new(RpcClient::new(out_tx, in_rx));
        let (mut reader, mut writer) = tokio::io::split(stream);

        let pump = tokio::spawn(async move {
            let mut frames = FrameReader::new();
            loop {
                tokio::select! {
                    out = out_rx.recv() => match out {
                        Some(text) => {
                            if write_frame(&mut writer, text.as_bytes()).await.is_err() {
                                break;
                            }
                        }
                        None => break,
                    },
                    inc = frames.read_frame(&mut reader) => match inc {
                        Ok(bytes) => {
                            let Ok(text) = String::from_utf8(bytes) else { break };
                            if in_tx.send(text).await.is_err() {
                                break;
                            }
                        }
                        Err(_) => break,
                    },
                }
            }
        });

        let entry = Arc::new(CachedPeerClient {
            client: client.clone(),
            pump,
        });
        lock(&self.clients).insert(device_id.to_string(), entry);
        Ok(client)
    }

    fn cached(&self, device_id: &str) -> Option<Arc<CachedPeerClient>> {
        let mut clients = lock(&self.clients);
        let entry = clients.get(device_id)?.clone();
        if entry.is_alive() {
            Some(entry)
        } else {
            clients.remove(device_id);
            None
        }
    }
}

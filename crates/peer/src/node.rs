use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use futures::future::BoxFuture;
use rustls::pki_types::ServerName;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt as _;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, broadcast, mpsc, watch};
use tokio::task::JoinSet;
use tokio_rustls::{TlsAcceptor, TlsConnector};
use tokio_util::sync::CancellationToken;
use zeronium_proto::PreviewService;

use crate::discovery::discover_local_routes;
use crate::identity::{
    ALPN_PAIR, ALPN_PEER, PeerIdentity, decode_public_key, encode_public_key,
    extract_ed25519_pubkey, format_fingerprint,
};
use crate::mdns::{DiscoveredLanPeer, MdnsAnnouncement, MdnsService};
use crate::protocol::{CtrlMessage, PairRequest, PairResponse};
use crate::routes::{
    DEFAULT_PEER_PORT, PeerRoute, RouteHealth, RouteKind, should_promote_route,
};
use crate::store::{DEFAULT_PAIRING_TTL, PairingBundle, PeerStore, TrustedPeer};
use crate::stream::{
    FrameReader, PeerConnection, PeerStream, PeerTransport, StreamKind, read_frame, write_frame,
};
use crate::tcp_mux::TcpMux;

const DIAL_TIMEOUT: Duration = Duration::from_secs(4);
const TCP_FALLBACK_DELAY: Duration = Duration::from_millis(200);
const PING_INTERVAL: Duration = Duration::from_secs(5);
const PING_SILENCE_LIMIT: Duration = Duration::from_secs(15);
const RETRY_BASE: Duration = Duration::from_millis(250);
const RETRY_MAX: Duration = Duration::from_secs(30);
const BETTER_ROUTE_INTERVAL: Duration = Duration::from_secs(15);

#[derive(Debug, thiserror::Error)]
pub enum PeerError {
    #[error("peer `{0}` is not trusted/paired")]
    UnknownPeer(String),
    #[error("peer `{0}` is offline")]
    Offline(String),
    #[error("peer transport error: {0}")]
    Transport(String),
}

#[derive(Debug, Clone)]
pub struct PeerNodeConfig {
    pub data_dir: PathBuf,
    pub device_id: String,
    pub device_name: String,
    pub platform: String,
    pub listen_addr: IpAddr,
    pub port: u16,
    pub enable_discovery: bool,
    /// Disable QUIC listener/dialing (for tests verifying TCP/TLS fallback when UDP is blocked).
    pub disable_quic: bool,
    /// Extra static routes to advertise (e.g., loopback in local tests).
    pub extra_advertised_routes: Vec<PeerRoute>,
    /// Override better-route probe interval (useful for fast failover tests).
    pub better_route_interval: Option<Duration>,
}

impl PeerNodeConfig {
    pub fn new(data_dir: PathBuf, device_id: String, device_name: String, platform: String) -> Self {
        Self {
            data_dir,
            device_id,
            device_name,
            platform,
            listen_addr: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            port: DEFAULT_PEER_PORT,
            enable_discovery: true,
            disable_quic: false,
            extra_advertised_routes: Vec::new(),
            better_route_interval: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum PeerStatus {
    Online {
        route_id: String,
        route_kind: RouteKind,
        transport: PeerTransport,
        addr: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rtt_ms: Option<u32>,
        connected_since_ms: i64,
    },
    Connecting {
        attempt: u32,
    },
    Reconnecting {
        attempt: u32,
        next_retry_ms: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        last_error: Option<String>,
    },
    Offline {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        last_seen_ms: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        last_error: Option<String>,
    },
    Disabled,
}

impl PeerStatus {
    pub fn is_online(&self) -> bool {
        matches!(self, Self::Online { .. })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerSnapshot {
    pub device_id: String,
    pub name: String,
    pub platform: String,
    pub fingerprint: String,
    pub routes: Vec<PeerRoute>,
    pub paired_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen_ms: Option<i64>,
    pub enabled: bool,
    pub status: PeerStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalPeerInfo {
    pub device_id: String,
    pub name: String,
    pub platform: String,
    pub public_key_b64: String,
    pub fingerprint: String,
    pub port: u16,
    pub routes: Vec<PeerRoute>,
    #[serde(default)]
    pub nearby_peers: Vec<DiscoveredLanPeer>,
}

#[derive(Debug, Clone)]
pub enum PeerEvent {
    PeerOnline {
        device_id: String,
        route_id: String,
        route_kind: RouteKind,
        transport: PeerTransport,
        rtt_ms: Option<u32>,
    },
    PeerOffline {
        device_id: String,
        reason: String,
    },
    RouteSwitched {
        device_id: String,
        route_id: String,
        route_kind: RouteKind,
        transport: PeerTransport,
        rtt_ms: Option<u32>,
    },
    PreviewCatalog {
        device_id: String,
        services: Vec<PreviewService>,
    },
    WakeDoc {
        device_id: String,
        chat_id: String,
    },
    RoutesLearned {
        device_id: String,
        routes: Vec<PeerRoute>,
    },
}

pub type IncomingStreamHandler =
    Arc<dyn Fn(String, StreamKind, String, PeerStream) -> BoxFuture<'static, ()> + Send + Sync>;

struct ActiveLink {
    generation: u64,
    conn: PeerConnection,
    ctrl_tx: mpsc::Sender<CtrlMessage>,
    route_id: String,
    route_kind: RouteKind,
    transport: PeerTransport,
    #[allow(dead_code)]
    addr: String,
    initiated_locally: bool,
    rtt_ms: Arc<AtomicU64>,
    connected_since_ms: i64,
}

struct PeerHandle {
    wake: Arc<Notify>,
    stop: CancellationToken,
    health: Arc<Mutex<HashMap<String, RouteHealth>>>,
}

struct NodeInner {
    identity: PeerIdentity,
    store: Arc<PeerStore>,
    config: PeerNodeConfig,
    bound_port: u16,
    quic_endpoint: Option<quinn::Endpoint>,
    active: Mutex<HashMap<String, Arc<ActiveLink>>>,
    supervisors: Mutex<HashMap<String, PeerHandle>>,
    statuses_tx: watch::Sender<HashMap<String, PeerStatus>>,
    snapshots_tx: watch::Sender<Vec<PeerSnapshot>>,
    events_tx: broadcast::Sender<PeerEvent>,
    handler: Mutex<Option<IncomingStreamHandler>>,
    local_routes: Mutex<Vec<PeerRoute>>,
    local_previews: Mutex<Vec<PreviewService>>,
    mdns: Mutex<Option<MdnsService>>,
    generation_seq: AtomicU64,
    stop: CancellationToken,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

#[derive(Clone)]
pub struct PeerNode {
    inner: Arc<NodeInner>,
}

impl PeerNode {
    pub async fn start(config: PeerNodeConfig) -> anyhow::Result<Self> {
        let identity = PeerIdentity::load_or_create(&config.data_dir, &config.device_id)?;
        let store = Arc::new(PeerStore::open(&config.data_dir)?);

        let (tcp_listener, bound_port, quic_endpoint) =
            bind_listeners(&config, &identity, store.clone()).await?;

        let mut local_routes = if config.enable_discovery {
            discover_local_routes(bound_port).await
        } else {
            Vec::new()
        };
        for extra in &config.extra_advertised_routes {
            let mut r = extra.clone();
            if r.port == 0 {
                r = PeerRoute::new(r.kind, r.addr, bound_port, r.learned);
            }
            if !local_routes.iter().any(|existing| existing.id == r.id) {
                local_routes.push(r);
            }
        }
        if local_routes.is_empty() {
            local_routes.push(PeerRoute::new(
                RouteKind::Loopback,
                "127.0.0.1",
                bound_port,
                true,
            ));
        }

        let (statuses_tx, _) = watch::channel(HashMap::new());
        let (snapshots_tx, _) = watch::channel(Vec::new());
        let (events_tx, _) = broadcast::channel(256);

        let node = Self {
            inner: Arc::new(NodeInner {
                identity,
                store,
                config,
                bound_port,
                quic_endpoint,
                active: Mutex::new(HashMap::new()),
                supervisors: Mutex::new(HashMap::new()),
                statuses_tx,
                snapshots_tx,
                events_tx,
                handler: Mutex::new(None),
                local_routes: Mutex::new(local_routes),
                local_previews: Mutex::new(Vec::new()),
                mdns: Mutex::new(None),
                generation_seq: AtomicU64::new(1),
                stop: CancellationToken::new(),
            }),
        };

        // Spawn QUIC accept loop
        if let Some(endpoint) = node.inner.quic_endpoint.clone() {
            let accept_node = node.clone();
            tokio::spawn(async move {
                accept_node.run_quic_accept(endpoint).await;
            });
        }

        // Spawn TCP/TLS fallback accept loop
        {
            let accept_node = node.clone();
            let tls_cfg = node.inner.identity.server_tls_config(
                node.inner.store.clone(),
                vec![ALPN_PEER.to_vec(), ALPN_PAIR.to_vec()],
                true,
            )?;
            let acceptor = TlsAcceptor::from(tls_cfg);
            tokio::spawn(async move {
                accept_node.run_tcp_accept(tcp_listener, acceptor).await;
            });
        }

        // Start active RFC 6762 mDNS LAN discovery (`_zeronium._udp.local.`) if enabled.
        if node.inner.config.enable_discovery && bound_port > 0 {
            let ipv4_addrs: Vec<Ipv4Addr> = lock(&node.inner.local_routes)
                .iter()
                .filter(|r| r.kind == RouteKind::LanIp)
                .filter_map(|r| r.addr.parse::<Ipv4Addr>().ok())
                .collect();
            let ann = MdnsAnnouncement {
                device_id: node.inner.identity.device_id.clone(),
                name: node.inner.config.device_name.clone(),
                platform: node.inner.config.platform.clone(),
                fingerprint: node.inner.identity.fingerprint.clone(),
                port: bound_port,
                ipv4_addrs,
            };
            let mdns_node = node.clone();
            if let Some(svc) = MdnsService::start(
                ann,
                Arc::new(move |discovered| mdns_node.ingest_mdns_peer(discovered)),
                node.inner.stop.child_token(),
            ) {
                *lock(&node.inner.mdns) = Some(svc);
            }
        }

        // Start supervisors for all already-paired peers
        for peer in node.inner.store.list() {
            if peer.enabled {
                node.ensure_supervisor(&peer.device_id);
            } else {
                node.set_status(&peer.device_id, PeerStatus::Disabled);
            }
        }
        node.publish_snapshots();

        tracing::info!(
            device_id = %node.inner.identity.device_id,
            fingerprint = %node.inner.identity.fingerprint,
            port = bound_port,
            quic = node.inner.quic_endpoint.is_some(),
            "peer node listening"
        );
        Ok(node)
    }

    pub fn device_id(&self) -> &str {
        &self.inner.identity.device_id
    }

    pub fn port(&self) -> u16 {
        self.inner.bound_port
    }

    pub fn identity(&self) -> &PeerIdentity {
        &self.inner.identity
    }

    pub fn store(&self) -> &Arc<PeerStore> {
        &self.inner.store
    }

    pub fn local_info(&self) -> LocalPeerInfo {
        LocalPeerInfo {
            device_id: self.inner.identity.device_id.clone(),
            name: self.inner.config.device_name.clone(),
            platform: self.inner.config.platform.clone(),
            public_key_b64: self.inner.identity.public_key_b64.clone(),
            fingerprint: self.inner.identity.fingerprint.clone(),
            port: self.inner.bound_port,
            routes: lock(&self.inner.local_routes).clone(),
            nearby_peers: self.nearby_lan_peers(),
        }
    }

    pub fn nearby_lan_peers(&self) -> Vec<DiscoveredLanPeer> {
        lock(&self.inner.mdns)
            .as_ref()
            .map(MdnsService::nearby_peers)
            .unwrap_or_default()
    }

    /// Ingest a LAN mDNS announcement. If it matches a paired peer's device ID and pinned
    /// fingerprint, merge its fresh LAN route and wake the supervisor so DHCP IP changes or
    /// returning to the LAN self-heal and promote immediately.
    pub fn ingest_mdns_peer(&self, discovered: DiscoveredLanPeer) {
        if discovered.device_id == self.inner.identity.device_id || discovered.port == 0 {
            return;
        }
        let Some(peer) = self.inner.store.get(&discovered.device_id) else {
            return;
        };
        let Ok(pk) = decode_public_key(&peer.public_key_b64) else {
            return;
        };
        if format_fingerprint(&pk) != discovered.fingerprint {
            tracing::warn!(
                peer = %discovered.device_id,
                "ignoring mDNS announcement with mismatched fingerprint"
            );
            return;
        }
        let kind = crate::routes::classify_host(&discovered.addr);
        let route = PeerRoute::new(kind, discovered.addr, discovered.port, true);
        if let Ok(true) = self
            .inner
            .store
            .add_learned_route(&discovered.device_id, route.clone())
        {
            self.publish_snapshots();
            let _ = self.inner.events_tx.send(PeerEvent::RoutesLearned {
                device_id: discovered.device_id.clone(),
                routes: vec![route],
            });
            self.retry_peer(&discovered.device_id);
        }
    }

    pub fn set_stream_handler(&self, handler: IncomingStreamHandler) {
        *lock(&self.inner.handler) = Some(handler);
    }

    pub fn subscribe_events(&self) -> broadcast::Receiver<PeerEvent> {
        self.inner.events_tx.subscribe()
    }

    pub fn watch_statuses(&self) -> watch::Receiver<HashMap<String, PeerStatus>> {
        self.inner.statuses_tx.subscribe()
    }

    pub fn watch_snapshots(&self) -> watch::Receiver<Vec<PeerSnapshot>> {
        self.inner.snapshots_tx.subscribe()
    }

    pub fn snapshots(&self) -> Vec<PeerSnapshot> {
        let statuses = self.inner.statuses_tx.borrow().clone();
        self.inner
            .store
            .list()
            .into_iter()
            .map(|peer| {
                let status = statuses.get(&peer.device_id).cloned().unwrap_or_else(|| {
                    if peer.enabled {
                        PeerStatus::Offline {
                            last_seen_ms: peer.last_seen_ms,
                            last_error: None,
                        }
                    } else {
                        PeerStatus::Disabled
                    }
                });
                PeerSnapshot {
                    fingerprint: peer.fingerprint(),
                    device_id: peer.device_id,
                    name: peer.name,
                    platform: peer.platform,
                    routes: peer.routes,
                    paired_at_ms: peer.paired_at_ms,
                    last_seen_ms: peer.last_seen_ms,
                    enabled: peer.enabled,
                    status,
                }
            })
            .collect()
    }

    pub fn status(&self, device_id: &str) -> PeerStatus {
        self.inner
            .statuses_tx
            .borrow()
            .get(device_id)
            .cloned()
            .unwrap_or(PeerStatus::Offline {
                last_seen_ms: self.inner.store.get(device_id).and_then(|p| p.last_seen_ms),
                last_error: None,
            })
    }

    pub fn is_online(&self, device_id: &str) -> bool {
        lock(&self.inner.active)
            .get(device_id)
            .is_some_and(|link| !link.conn.is_closed())
    }

    pub fn connection(&self, device_id: &str) -> Option<PeerConnection> {
        let link = lock(&self.inner.active).get(device_id).cloned()?;
        if link.conn.is_closed() {
            return None;
        }
        Some(link.conn.clone())
    }

    /// Open a dedicated multiplexed bi-stream to a paired peer immediately.
    /// Fails fast with `PeerError::Offline` if the peer is currently unreachable so UI never hangs.
    pub async fn open_stream(
        &self,
        device_id: &str,
        kind: StreamKind,
        tag: &str,
    ) -> Result<PeerStream, PeerError> {
        if self.inner.store.get(device_id).is_none() {
            return Err(PeerError::UnknownPeer(device_id.to_string()));
        }
        let Some(conn) = self.connection(device_id) else {
            self.nudge_supervisor(device_id);
            return Err(PeerError::Offline(device_id.to_string()));
        };
        conn.open_stream(kind, tag)
            .await
            .map_err(|e| PeerError::Transport(e.to_string()))
    }

    /// Open a stream, waiting up to `timeout` if the peer is actively connecting.
    pub async fn open_stream_waiting(
        &self,
        device_id: &str,
        kind: StreamKind,
        tag: &str,
        timeout: Duration,
    ) -> Result<PeerStream, PeerError> {
        if let Ok(stream) = self.open_stream(device_id, kind, tag).await {
            return Ok(stream);
        }
        if self.inner.store.get(device_id).is_none() {
            return Err(PeerError::UnknownPeer(device_id.to_string()));
        }
        self.retry_peer(device_id);
        let mut statuses = self.watch_statuses();
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if let Ok(stream) = self.open_stream(device_id, kind, tag).await {
                return Ok(stream);
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(PeerError::Offline(device_id.to_string()));
            }
            if tokio::time::timeout(remaining, statuses.changed())
                .await
                .is_err()
            {
                return Err(PeerError::Offline(device_id.to_string()));
            }
        }
    }

    pub async fn send_ctrl(&self, device_id: &str, msg: CtrlMessage) -> Result<(), PeerError> {
        let tx = lock(&self.inner.active)
            .get(device_id)
            .filter(|l| !l.conn.is_closed())
            .map(|l| l.ctrl_tx.clone());
        let Some(tx) = tx else {
            return Err(PeerError::Offline(device_id.to_string()));
        };
        tx.send(msg)
            .await
            .map_err(|_| PeerError::Offline(device_id.to_string()))
    }

    pub fn send_wake_doc(&self, device_id: &str, chat_id: &str) {
        let node = self.clone();
        let device_id = device_id.to_string();
        let chat_id = chat_id.to_string();
        tokio::spawn(async move {
            let _ = node.send_ctrl(&device_id, CtrlMessage::WakeDoc { chat_id }).await;
        });
    }

    /// Broadcast updated local preview services to all currently connected peers.
    pub fn publish_local_previews(&self, services: Vec<PreviewService>) {
        *lock(&self.inner.local_previews) = services.clone();
        let senders: Vec<mpsc::Sender<CtrlMessage>> = lock(&self.inner.active)
            .values()
            .filter(|l| !l.conn.is_closed())
            .map(|l| l.ctrl_tx.clone())
            .collect();
        tokio::spawn(async move {
            for tx in senders {
                let _ = tx
                    .send(CtrlMessage::PreviewCatalog {
                        services: services.clone(),
                    })
                    .await;
            }
        });
    }

    /// Re-discover local LAN/Tailscale interfaces and broadcast updated routes to connected peers.
    pub async fn refresh_local_routes(&self) {
        let mut routes = if self.inner.config.enable_discovery {
            discover_local_routes(self.inner.bound_port).await
        } else {
            Vec::new()
        };
        for extra in &self.inner.config.extra_advertised_routes {
            let mut r = extra.clone();
            if r.port == 0 {
                r = PeerRoute::new(r.kind, r.addr, self.inner.bound_port, r.learned);
            }
            if !routes.iter().any(|existing| existing.id == r.id) {
                routes.push(r);
            }
        }
        if routes.is_empty() {
            routes.push(PeerRoute::new(
                RouteKind::Loopback,
                "127.0.0.1",
                self.inner.bound_port,
                true,
            ));
        }
        *lock(&self.inner.local_routes) = routes.clone();
        if let Some(mdns) = lock(&self.inner.mdns).as_ref() {
            mdns.nudge();
        }
        let senders: Vec<mpsc::Sender<CtrlMessage>> = lock(&self.inner.active)
            .values()
            .filter(|l| !l.conn.is_closed())
            .map(|l| l.ctrl_tx.clone())
            .collect();
        for tx in senders {
            let _ = tx
                .send(CtrlMessage::RoutesUpdate {
                    routes: routes.clone(),
                })
                .await;
        }
    }

    /// Called on OS network path changes or wake from sleep: resets all route cooldowns
    /// and immediately wakes every peer supervisor to reconnect or probe faster routes.
    pub fn notify_network_changed(&self) {
        let node = self.clone();
        tokio::spawn(async move {
            node.refresh_local_routes().await;
            let handles: Vec<(Arc<Notify>, Arc<Mutex<HashMap<String, RouteHealth>>>)> =
                lock(&node.inner.supervisors)
                    .values()
                    .map(|h| (h.wake.clone(), h.health.clone()))
                    .collect();
            for (wake, health) in handles {
                for h in lock(&health).values_mut() {
                    h.reset_backoff();
                }
                wake.notify_one();
            }
        });
    }

    pub fn retry_peer(&self, device_id: &str) {
        if let Some(handle) = lock(&self.inner.supervisors).get(device_id) {
            for h in lock(&handle.health).values_mut() {
                h.reset_backoff();
            }
            handle.wake.notify_one();
        }
    }

    pub async fn create_pairing(
        &self,
        ttl: Option<Duration>,
        label: Option<String>,
    ) -> anyhow::Result<PairingBundle> {
        self.refresh_local_routes().await;
        let grant = self
            .inner
            .store
            .create_grant(ttl.unwrap_or(DEFAULT_PAIRING_TTL), label)?;
        let routes = lock(&self.inner.local_routes).clone();
        Ok(PairingBundle::build(
            self.inner.identity.device_id.clone(),
            self.inner.config.device_name.clone(),
            self.inner.identity.public_key,
            self.inner.identity.public_key_b64.clone(),
            grant.secret,
            routes,
            grant.expires_at_ms,
        ))
    }

    pub fn revoke_pairing(&self, grant_id: &str) -> bool {
        self.inner.store.revoke_grant(grant_id)
    }

    /// Redeem a pairing URI/bundle from a remote peer: races all routes in the bundle,
    /// verifies the host's pinned Ed25519 public key inside TLS 1.3, exchanges trust,
    /// persists the peer locally, and immediately starts its multi-route supervisor.
    pub async fn redeem_pairing(&self, bundle: &PairingBundle) -> anyhow::Result<TrustedPeer> {
        if bundle.device_id == self.inner.identity.device_id {
            anyhow::bail!("cannot pair a device with itself");
        }
        let expected_pubkey = decode_public_key(&bundle.public_key_b64)?;
        let local_routes = lock(&self.inner.local_routes).clone();

        let (conn, _won_route) = self
            .dial_routes_with_alpn(&bundle.routes, expected_pubkey, ALPN_PAIR)
            .await?;

        let mut pair_stream = conn.open_stream(StreamKind::Pair, "").await?;
        let req = PairRequest {
            secret: bundle.secret.clone(),
            device_id: self.inner.identity.device_id.clone(),
            name: self.inner.config.device_name.clone(),
            platform: self.inner.config.platform.clone(),
            routes: local_routes,
        };
        let req_bytes = serde_json::to_vec(&req)?;
        write_frame(&mut pair_stream, &req_bytes).await?;

        let resp_bytes = tokio::time::timeout(Duration::from_secs(10), read_frame(&mut pair_stream))
            .await
            .map_err(|_| anyhow::anyhow!("pairing response timed out"))??;
        let resp: PairResponse = serde_json::from_slice(&resp_bytes)?;
        conn.close("pairing-complete");

        if !resp.accepted {
            anyhow::bail!(
                "pairing rejected by remote device: {}",
                resp.error.unwrap_or_else(|| "invalid or expired code".into())
            );
        }
        if !resp.device_id.is_empty() && resp.device_id != bundle.device_id {
            anyhow::bail!(
                "device id mismatch during pairing (expected {}, got {})",
                bundle.device_id,
                resp.device_id
            );
        }

        // Combine bundle routes (saved as user routes) with host's freshly advertised routes.
        let mut routes = bundle.routes.clone();
        for adv in resp.routes {
            if !routes.iter().any(|r| r.id == adv.id) {
                let mut learned = adv;
                learned.learned = true;
                routes.push(learned);
            }
        }
        routes.sort_by_key(|r| (r.kind.priority_rank(), r.learned, r.id.clone()));

        let peer = TrustedPeer {
            device_id: bundle.device_id.clone(),
            name: if resp.name.is_empty() {
                bundle.name.clone()
            } else {
                resp.name
            },
            platform: resp.platform,
            public_key_b64: bundle.public_key_b64.clone(),
            routes,
            paired_at_ms: now_ms(),
            last_seen_ms: Some(now_ms()),
            enabled: true,
        };
        let saved = self.inner.store.upsert_peer(peer)?;
        self.ensure_supervisor(&saved.device_id);
        self.retry_peer(&saved.device_id);
        self.publish_snapshots();
        Ok(saved)
    }

    pub fn add_peer_route(&self, device_id: &str, route: PeerRoute) -> anyhow::Result<Option<TrustedPeer>> {
        let updated = self.inner.store.add_route(device_id, route)?;
        if updated.is_some() {
            self.retry_peer(device_id);
            self.publish_snapshots();
        }
        Ok(updated)
    }

    pub fn remove_peer_route(
        &self,
        device_id: &str,
        route_id: &str,
    ) -> anyhow::Result<Option<TrustedPeer>> {
        let updated = self.inner.store.remove_route(device_id, route_id)?;
        if updated.is_some() {
            self.publish_snapshots();
        }
        Ok(updated)
    }

    pub fn remove_peer(&self, device_id: &str) -> anyhow::Result<bool> {
        if let Some(handle) = lock(&self.inner.supervisors).remove(device_id) {
            handle.stop.cancel();
        }
        if let Some(link) = lock(&self.inner.active).remove(device_id) {
            link.conn.close("peer-removed");
        }
        let removed = self.inner.store.remove_peer(device_id)?;
        self.inner.statuses_tx.send_modify(|map| {
            map.remove(device_id);
        });
        self.publish_snapshots();
        Ok(removed)
    }

    /// Force-close the active connection to a peer (useful for failover / reconnect testing).
    pub fn drop_active_connection(&self, device_id: &str) {
        if let Some(link) = lock(&self.inner.active).remove(device_id) {
            link.conn.close("forced-drop");
            self.set_status(
                device_id,
                PeerStatus::Reconnecting {
                    attempt: 1,
                    next_retry_ms: now_ms(),
                    last_error: Some("connection dropped".into()),
                },
            );
            let _ = self.inner.events_tx.send(PeerEvent::PeerOffline {
                device_id: device_id.to_owned(),
                reason: "forced-drop".into(),
            });
        }
        self.nudge_supervisor(device_id);
    }

    pub fn shutdown(&self) {
        self.inner.stop.cancel();
        if let Some(mdns) = lock(&self.inner.mdns).take() {
            mdns.shutdown();
        }
        for (_, handle) in lock(&self.inner.supervisors).drain() {
            handle.stop.cancel();
        }
        for (_, link) in lock(&self.inner.active).drain() {
            link.conn.close("shutdown");
        }
        if let Some(ep) = &self.inner.quic_endpoint {
            ep.close(0u32.into(), b"shutdown");
        }
    }

    fn nudge_supervisor(&self, device_id: &str) {
        if let Some(handle) = lock(&self.inner.supervisors).get(device_id) {
            handle.wake.notify_one();
        }
    }

    fn ensure_supervisor(&self, device_id: &str) {
        let mut sups = lock(&self.inner.supervisors);
        if sups.contains_key(device_id) {
            return;
        }
        let handle = PeerHandle {
            wake: Arc::new(Notify::new()),
            stop: self.inner.stop.child_token(),
            health: Arc::new(Mutex::new(HashMap::new())),
        };
        let wake = handle.wake.clone();
        let stop = handle.stop.clone();
        let health = handle.health.clone();
        sups.insert(device_id.to_string(), handle);
        drop(sups);

        let node = self.clone();
        let peer_id = device_id.to_string();
        tokio::spawn(async move {
            node.run_peer_supervisor(peer_id, wake, stop, health).await;
        });
    }

    fn set_status(&self, device_id: &str, status: PeerStatus) {
        self.inner.statuses_tx.send_modify(|map| {
            map.insert(device_id.to_string(), status);
        });
        self.publish_snapshots();
    }

    fn publish_snapshots(&self) {
        let snaps = self.snapshots();
        let _ = self.inner.snapshots_tx.send(snaps);
    }

    async fn run_quic_accept(&self, endpoint: quinn::Endpoint) {
        loop {
            let incoming = tokio::select! {
                _ = self.inner.stop.cancelled() => break,
                inc = endpoint.accept() => inc,
            };
            let Some(incoming) = incoming else { break };
            let node = self.clone();
            tokio::spawn(async move {
                let Ok(conn) = incoming.await else { return };
                let alpn = conn
                    .handshake_data()
                    .and_then(|d| d.downcast::<quinn::crypto::rustls::HandshakeData>().ok())
                    .and_then(|h| h.protocol);
                let peer_pubkey = conn
                    .peer_identity()
                    .and_then(|id| id.downcast::<Vec<rustls::pki_types::CertificateDer<'static>>>().ok())
                    .and_then(|certs| certs.first().and_then(|c| extract_ed25519_pubkey(c).ok()));
                let Some(pubkey) = peer_pubkey else {
                    conn.close(1u32.into(), b"missing-client-cert");
                    return;
                };
                let remote = conn.remote_address();
                let peer_conn = PeerConnection::Quic { conn, remote };
                node.handle_inbound_connection(peer_conn, alpn.as_deref(), pubkey)
                    .await;
            });
        }
    }

    async fn run_tcp_accept(&self, listener: TcpListener, acceptor: TlsAcceptor) {
        loop {
            let accepted = tokio::select! {
                _ = self.inner.stop.cancelled() => break,
                res = listener.accept() => res,
            };
            let Ok((tcp, remote)) = accepted else { continue };
            let _ = tcp.set_nodelay(true);
            let node = self.clone();
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let Ok(Ok(tls)) = tokio::time::timeout(DIAL_TIMEOUT, acceptor.accept(tcp)).await else {
                    return;
                };
                let (_, session) = tls.get_ref();
                let alpn = session.alpn_protocol().map(|a| a.to_vec());
                let pubkey = session
                    .peer_certificates()
                    .and_then(|certs| certs.first())
                    .and_then(|c| extract_ed25519_pubkey(c).ok());
                let Some(pubkey) = pubkey else {
                    return;
                };
                let mux = TcpMux::new(tls, false);
                let peer_conn = PeerConnection::Tcp { mux, remote };
                node.handle_inbound_connection(peer_conn, alpn.as_deref(), pubkey)
                    .await;
            });
        }
    }

    async fn handle_inbound_connection(
        &self,
        conn: PeerConnection,
        alpn: Option<&[u8]>,
        peer_pubkey: [u8; 32],
    ) {
        if alpn == Some(ALPN_PAIR) {
            let _ = self.handle_inbound_pairing(conn, peer_pubkey).await;
            return;
        }
        if alpn != Some(ALPN_PEER) {
            conn.close("unsupported-alpn");
            return;
        }
        let Some(peer) = self.inner.store.find_by_pubkey(&peer_pubkey) else {
            tracing::warn!("rejected inbound peer connection from untrusted Ed25519 key");
            conn.close("untrusted-peer");
            return;
        };

        // First stream from dialer must be `Ctrl` carrying `CtrlMessage::Hello`.
        let Ok(Ok((StreamKind::Ctrl, _, ctrl_stream))) =
            tokio::time::timeout(Duration::from_secs(5), conn.accept_stream()).await
        else {
            conn.close("missing-ctrl-stream");
            return;
        };

        let remote_addr = conn.remote_addr();
        let route_kind = crate::routes::classify_host(&remote_addr.ip().to_string());
        let route_id = format!("inbound:{}", remote_addr);
        self.install_active_link(
            peer.device_id,
            conn,
            ctrl_stream,
            route_id,
            route_kind,
            remote_addr.to_string(),
            false,
            None,
        )
        .await;
    }

    async fn handle_inbound_pairing(
        &self,
        conn: PeerConnection,
        client_pubkey: [u8; 32],
    ) -> anyhow::Result<()> {
        let (kind, _, mut stream) =
            tokio::time::timeout(Duration::from_secs(10), conn.accept_stream()).await??;
        if kind != StreamKind::Pair {
            conn.close("expected-pair-stream");
            return Ok(());
        }
        let req_bytes = tokio::time::timeout(Duration::from_secs(10), read_frame(&mut stream)).await??;
        let req: PairRequest = serde_json::from_slice(&req_bytes)?;

        if req.device_id.is_empty() || req.device_id == self.inner.identity.device_id {
            let resp = PairResponse {
                accepted: false,
                error: Some("invalid device id".into()),
                device_id: String::new(),
                name: String::new(),
                platform: String::new(),
                routes: Vec::new(),
            };
            let _ = write_frame(&mut stream, &serde_json::to_vec(&resp)?).await;
            return Ok(());
        }

        if self.inner.store.consume_grant(&req.secret).is_none() {
            let resp = PairResponse {
                accepted: false,
                error: Some("invalid or expired pairing code".into()),
                device_id: String::new(),
                name: String::new(),
                platform: String::new(),
                routes: Vec::new(),
            };
            let _ = write_frame(&mut stream, &serde_json::to_vec(&resp)?).await;
            return Ok(());
        }

        let mut routes = req.routes;
        // Also learn the client's peer IP if not loopback and not already present (using default port if unknown).
        if routes.is_empty() {
            let ip = conn.remote_addr().ip();
            routes.push(PeerRoute::new(
                crate::routes::classify_host(&ip.to_string()),
                ip.to_string(),
                DEFAULT_PEER_PORT,
                true,
            ));
        }

        let peer = TrustedPeer {
            device_id: req.device_id.clone(),
            name: if req.name.is_empty() {
                req.device_id.clone()
            } else {
                req.name
            },
            platform: req.platform,
            public_key_b64: encode_public_key(&client_pubkey),
            routes,
            paired_at_ms: now_ms(),
            last_seen_ms: Some(now_ms()),
            enabled: true,
        };
        let saved = self.inner.store.upsert_peer(peer)?;
        self.ensure_supervisor(&saved.device_id);
        self.publish_snapshots();

        let resp = PairResponse {
            accepted: true,
            error: None,
            device_id: self.inner.identity.device_id.clone(),
            name: self.inner.config.device_name.clone(),
            platform: self.inner.config.platform.clone(),
            routes: lock(&self.inner.local_routes).clone(),
        };
        write_frame(&mut stream, &serde_json::to_vec(&resp)?).await?;
        let _ = stream.shutdown().await;
        // Keep the pairing connection alive briefly until the client reads the response and closes.
        let _ = tokio::time::timeout(Duration::from_secs(2), conn.closed()).await;
        tracing::info!(peer = %saved.device_id, name = %saved.name, "paired new peer device");
        Ok(())
    }

    async fn run_peer_supervisor(
        &self,
        device_id: String,
        wake: Arc<Notify>,
        stop: CancellationToken,
        health: Arc<Mutex<HashMap<String, RouteHealth>>>,
    ) {
        let mut attempt: u32 = 0;
        let better_interval = self
            .inner
            .config
            .better_route_interval
            .unwrap_or(BETTER_ROUTE_INTERVAL);

        loop {
            if stop.is_cancelled() {
                return;
            }
            let Some(peer) = self.inner.store.get(&device_id) else {
                return;
            };
            if !peer.enabled {
                self.set_status(&device_id, PeerStatus::Disabled);
                tokio::select! {
                    _ = stop.cancelled() => return,
                    _ = wake.notified() => continue,
                }
            }

            // If already connected (either outbound or inbound), monitor & probe better routes.
            let active_opt = lock(&self.inner.active)
                .get(&device_id)
                .filter(|l| !l.conn.is_closed())
                .cloned();
            if let Some(active) = active_opt {
                attempt = 0;
                tokio::select! {
                    _ = stop.cancelled() => return,
                    _ = wake.notified() => {
                        if !active.conn.is_closed() {
                            let _ = self.maybe_promote_better_route(&peer, &active, &health).await;
                        }
                    }
                    _ = tokio::time::sleep(better_interval) => {
                        if !active.conn.is_closed() {
                            let _ = self.maybe_promote_better_route(&peer, &active, &health).await;
                        }
                    }
                }
                continue;
            }

            // Need to dial!
            attempt = attempt.saturating_add(1);
            if attempt == 1 {
                self.set_status(&device_id, PeerStatus::Connecting { attempt });
            }

            let Ok(pubkey) = peer.public_key() else {
                self.set_status(
                    &device_id,
                    PeerStatus::Offline {
                        last_seen_ms: peer.last_seen_ms,
                        last_error: Some("invalid peer public key".into()),
                    },
                );
                tokio::select! {
                    _ = stop.cancelled() => return,
                    _ = wake.notified() => continue,
                }
            };

            let now = Instant::now();
            let candidates = select_dial_candidates(&peer.routes, &health, now);
            if candidates.is_empty() {
                self.set_status(
                    &device_id,
                    PeerStatus::Offline {
                        last_seen_ms: peer.last_seen_ms,
                        last_error: Some("no routes configured for peer".into()),
                    },
                );
                tokio::select! {
                    _ = stop.cancelled() => return,
                    _ = wake.notified() => continue,
                }
            }

            let dial_start = Instant::now();
            match self
                .dial_routes_with_alpn(&candidates, pubkey, ALPN_PEER)
                .await
            {
                Ok((conn, won_route)) => {
                    let handshake_rtt_ms = dial_start.elapsed().as_millis().min(u32::MAX as u128) as u32;
                    let rtt_ms = conn.quic_rtt_ms().unwrap_or(handshake_rtt_ms);
                    lock(&health)
                        .entry(won_route.id.clone())
                        .or_default()
                        .record_success(rtt_ms);
                    match conn.open_stream(StreamKind::Ctrl, "").await {
                        Ok(ctrl_stream) => {
                            attempt = 0;
                            let addr = won_route.socket_host_port();
                            self.install_active_link(
                                device_id.clone(),
                                conn,
                                ctrl_stream,
                                won_route.id,
                                won_route.kind,
                                addr,
                                true,
                                Some(rtt_ms),
                            )
                            .await;
                        }
                        Err(err) => {
                            conn.close("ctrl-open-failed");
                            self.record_dial_failure(&device_id, &peer, attempt, &err.to_string(), &wake, &stop)
                                .await;
                        }
                    }
                }
                Err(err) => {
                    // Check if an inbound connection arrived while we were dialing!
                    if self.is_online(&device_id) {
                        attempt = 0;
                        continue;
                    }
                    let err_msg = err.to_string();
                    self.record_dial_failure(&device_id, &peer, attempt, &err_msg, &wake, &stop)
                        .await;
                }
            }
        }
    }

    async fn record_dial_failure(
        &self,
        device_id: &str,
        peer: &TrustedPeer,
        attempt: u32,
        err_msg: &str,
        wake: &Notify,
        stop: &CancellationToken,
    ) {
        let exp = 1u32 << attempt.saturating_sub(1).min(7);
        let delay = (RETRY_BASE * exp).min(RETRY_MAX);
        // After 3 quick retries, transition display state to Offline while keeping background retry loop.
        let status = if attempt <= 3 {
            PeerStatus::Reconnecting {
                attempt,
                next_retry_ms: now_ms() + delay.as_millis() as i64,
                last_error: Some(err_msg.to_string()),
            }
        } else {
            PeerStatus::Offline {
                last_seen_ms: peer.last_seen_ms,
                last_error: Some(err_msg.to_string()),
            }
        };
        self.set_status(device_id, status);
        tokio::select! {
            _ = stop.cancelled() => {}
            _ = wake.notified() => {}
            _ = tokio::time::sleep(delay) => {}
        }
    }

    async fn maybe_promote_better_route(
        &self,
        peer: &TrustedPeer,
        active: &Arc<ActiveLink>,
        health: &Arc<Mutex<HashMap<String, RouteHealth>>>,
    ) -> bool {
        let active_is_quic = active.transport == PeerTransport::Quic;
        let active_rtt = active.rtt_ms.load(Ordering::Relaxed).min(u32::MAX as u64) as u32;
        // Skip probing if already on a fast local QUIC route (< 15ms).
        if active_is_quic && active.route_kind.is_local_network() && active_rtt < 15 {
            return false;
        }
        let Ok(pubkey) = peer.public_key() else {
            return false;
        };
        let now = Instant::now();
        let alternates: Vec<PeerRoute> = {
            let map = lock(health);
            peer.routes
                .iter()
                .filter(|r| {
                    let is_same = r.id == active.route_id && active_is_quic;
                    let cooled = map.get(&r.id).is_some_and(|h| h.is_cooled_down(now));
                    !is_same && !cooled
                })
                .cloned()
                .collect()
        };
        if alternates.is_empty() {
            return false;
        }

        let start = Instant::now();
        match self
            .dial_routes_with_alpn(&alternates, pubkey, ALPN_PEER)
            .await
        {
            Ok((conn, won_route)) => {
                let candidate_is_quic = conn.transport() == PeerTransport::Quic;
                let measured = start.elapsed().as_millis().min(u32::MAX as u128) as u32;
                let candidate_rtt = conn.quic_rtt_ms().unwrap_or(measured);
                lock(health)
                    .entry(won_route.id.clone())
                    .or_default()
                    .record_success(candidate_rtt);

                if should_promote_route(
                    active.route_kind,
                    active_is_quic,
                    active_rtt,
                    won_route.kind,
                    candidate_is_quic,
                    candidate_rtt,
                ) {
                    if let Ok(ctrl_stream) = conn.open_stream(StreamKind::Ctrl, "").await {
                        tracing::info!(
                            peer = %peer.device_id,
                            from_route = %active.route_id,
                            to_route = %won_route.id,
                            from_rtt = active_rtt,
                            to_rtt = candidate_rtt,
                            "promoting peer to faster route (make-before-break)"
                        );
                        let addr = won_route.socket_host_port();
                        self.install_active_link(
                            peer.device_id.clone(),
                            conn,
                            ctrl_stream,
                            won_route.id,
                            won_route.kind,
                            addr,
                            true,
                            Some(candidate_rtt),
                        )
                        .await;
                        return true;
                    }
                }
                conn.close("probe-not-faster");
                false
            }
            Err(_) => {
                let fail_now = Instant::now();
                let mut map = lock(health);
                for r in alternates {
                    map.entry(r.id).or_default().record_failure(fail_now);
                }
                false
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn install_active_link(
        &self,
        device_id: String,
        conn: PeerConnection,
        ctrl_stream: PeerStream,
        route_id: String,
        route_kind: RouteKind,
        addr: String,
        initiated_locally: bool,
        initial_rtt_ms: Option<u32>,
    ) {
        let generation = self.inner.generation_seq.fetch_add(1, Ordering::Relaxed);
        let transport = conn.transport();
        let (ctrl_tx, mut ctrl_rx) = mpsc::channel::<CtrlMessage>(64);
        let rtt_atomic = Arc::new(AtomicU64::new(initial_rtt_ms.unwrap_or(0) as u64));
        let connected_since = now_ms();

        let new_link = Arc::new(ActiveLink {
            generation,
            conn: conn.clone(),
            ctrl_tx: ctrl_tx.clone(),
            route_id: route_id.clone(),
            route_kind,
            transport,
            addr: addr.clone(),
            initiated_locally,
            rtt_ms: rtt_atomic.clone(),
            connected_since_ms: connected_since,
        });

        let mut was_online = false;
        let replaced_old: Option<Arc<ActiveLink>> = {
            let mut active = lock(&self.inner.active);
            if let Some(existing) = active.get(&device_id)
                && !existing.conn.is_closed()
            {
                was_online = true;
                // Deterministic tie-break for simultaneous opposite-direction dials:
                // if neither is a route switch (same direction replaces; opposite uses device_id order).
                let simultaneous_collision = existing.initiated_locally != initiated_locally
                    && (connected_since - existing.connected_since_ms).abs() < 2_000;
                if simultaneous_collision {
                    let keep_local = self.inner.identity.device_id < device_id;
                    let keep_existing = existing.initiated_locally == keep_local;
                    if keep_existing {
                        drop(active);
                        conn.close("simultaneous-dial-tiebreak");
                        return;
                    }
                }
            }
            active.insert(device_id.clone(), new_link.clone())
        };

        // Make-before-break graceful drain of previous route.
        if let Some(old) = replaced_old {
            let _ = old
                .ctrl_tx
                .try_send(CtrlMessage::Migrate {
                    reason: format!("switched to {route_id}"),
                });
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(200)).await;
                old.conn.close("migrated");
            });
        }

        // Send Hello + current PreviewCatalog immediately over Ctrl stream.
        let hello = CtrlMessage::Hello {
            device_id: self.inner.identity.device_id.clone(),
            name: self.inner.config.device_name.clone(),
            platform: self.inner.config.platform.clone(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            capabilities: zeronium_proto::capabilities::current(),
            routes: lock(&self.inner.local_routes).clone(),
        };
        let _ = ctrl_tx.send(hello).await;
        let previews = lock(&self.inner.local_previews).clone();
        if !previews.is_empty() {
            let _ = ctrl_tx
                .send(CtrlMessage::PreviewCatalog { services: previews })
                .await;
        }

        self.inner
            .store
            .note_seen(&device_id, &route_id, initial_rtt_ms);
        self.set_status(
            &device_id,
            PeerStatus::Online {
                route_id: route_id.clone(),
                route_kind,
                transport,
                addr: addr.clone(),
                rtt_ms: initial_rtt_ms,
                connected_since_ms: connected_since,
            },
        );
        let event = if was_online {
            PeerEvent::RouteSwitched {
                device_id: device_id.clone(),
                route_id: route_id.clone(),
                route_kind,
                transport,
                rtt_ms: initial_rtt_ms,
            }
        } else {
            PeerEvent::PeerOnline {
                device_id: device_id.clone(),
                route_id: route_id.clone(),
                route_kind,
                transport,
                rtt_ms: initial_rtt_ms,
            }
        };
        let _ = self.inner.events_tx.send(event);

        // Spawn incoming non-Ctrl stream dispatcher for this connection.
        {
            let node = self.clone();
            let peer_id = device_id.clone();
            let stream_conn = conn.clone();
            tokio::spawn(async move {
                loop {
                    match stream_conn.accept_stream().await {
                        Ok((StreamKind::Ctrl, _, _)) => {}
                        Ok((kind, tag, stream)) => {
                            let handler = lock(&node.inner.handler).clone();
                            if let Some(handler) = handler {
                                let pid = peer_id.clone();
                                tokio::spawn(async move {
                                    handler(pid, kind, tag, stream).await;
                                });
                            }
                        }
                        Err(_) => break,
                    }
                }
            });
        }

        // Spawn Ctrl stream reader/writer + RTT heartbeat loop.
        let node = self.clone();
        let peer_id = device_id.clone();
        tokio::spawn(async move {
            let (mut reader, mut writer) = tokio::io::split(ctrl_stream);
            let mut ping_tick = tokio::time::interval(PING_INTERVAL);
            ping_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let mut last_heard = Instant::now();
            let mut ping_nonce = 0u64;
            let mut last_ping: Option<(u64, Instant)> = None;
            let mut frame_reader = FrameReader::new();

            let reason = loop {
                tokio::select! {
                    _ = node.inner.stop.cancelled() => break "shutdown".to_string(),
                    out = ctrl_rx.recv() => match out {
                        Some(msg) => {
                            let Ok(bytes) = serde_json::to_vec(&msg) else { continue };
                            if write_frame(&mut writer, &bytes).await.is_err() {
                                break "ctrl-write-failed".to_string();
                            }
                        }
                        None => break "ctrl-channel-closed".to_string(),
                    },
                    inc = frame_reader.read_frame(&mut reader) => match inc {
                        Ok(bytes) => {
                            last_heard = Instant::now();
                            let Ok(msg) = serde_json::from_slice::<CtrlMessage>(&bytes) else {
                                continue;
                            };
                            match msg {
                                CtrlMessage::Hello { name, platform, routes, .. } => {
                                    if !routes.is_empty()
                                        && let Ok(Some(updated)) = node.inner.store.merge_learned_routes(
                                            &peer_id,
                                            &routes,
                                            Some(&name),
                                            Some(&platform),
                                        )
                                    {
                                        let _ = node.inner.events_tx.send(PeerEvent::RoutesLearned {
                                            device_id: peer_id.clone(),
                                            routes: updated.routes,
                                        });
                                        node.publish_snapshots();
                                    }
                                }
                                CtrlMessage::RoutesUpdate { routes } => {
                                    if let Ok(Some(updated)) = node.inner.store.merge_learned_routes(
                                        &peer_id,
                                        &routes,
                                        None,
                                        None,
                                    ) {
                                        let _ = node.inner.events_tx.send(PeerEvent::RoutesLearned {
                                            device_id: peer_id.clone(),
                                            routes: updated.routes,
                                        });
                                        node.publish_snapshots();
                                    }
                                }
                                CtrlMessage::Ping { nonce, sent_ms } => {
                                    let _ = ctrl_tx.try_send(CtrlMessage::Pong { nonce, sent_ms });
                                }
                                CtrlMessage::Pong { nonce, .. } => {
                                    if let Some((expected, started)) = last_ping
                                        && expected == nonce
                                    {
                                        let sample = started.elapsed().as_millis().min(u32::MAX as u128) as u32;
                                        let prev = rtt_atomic.load(Ordering::Relaxed) as u32;
                                        let smoothed = if prev == 0 { sample } else { (prev * 3 + sample) / 4 };
                                        rtt_atomic.store(smoothed as u64, Ordering::Relaxed);
                                        node.inner.store.note_seen(&peer_id, &route_id, Some(smoothed));
                                        // Update status only if this link is still active.
                                        let is_current = lock(&node.inner.active)
                                            .get(&peer_id)
                                            .is_some_and(|l| l.generation == generation);
                                        if is_current {
                                            node.set_status(
                                                &peer_id,
                                                PeerStatus::Online {
                                                    route_id: route_id.clone(),
                                                    route_kind,
                                                    transport,
                                                    addr: addr.clone(),
                                                    rtt_ms: Some(smoothed),
                                                    connected_since_ms: connected_since,
                                                },
                                            );
                                        }
                                    }
                                }
                                CtrlMessage::PreviewCatalog { services } => {
                                    let _ = node.inner.events_tx.send(PeerEvent::PreviewCatalog {
                                        device_id: peer_id.clone(),
                                        services,
                                    });
                                }
                                CtrlMessage::WakeDoc { chat_id } => {
                                    let _ = node.inner.events_tx.send(PeerEvent::WakeDoc {
                                        device_id: peer_id.clone(),
                                        chat_id,
                                    });
                                }
                                CtrlMessage::Migrate { reason } => {
                                    tracing::debug!(peer = %peer_id, %reason, "peer signaled graceful route migration");
                                }
                            }
                        }
                        Err(err) => break format!("ctrl-read-failed: {err}"),
                    },
                    _ = ping_tick.tick() => {
                        if last_heard.elapsed() > PING_SILENCE_LIMIT {
                            break "heartbeat-timeout".to_string();
                        }
                        ping_nonce = ping_nonce.wrapping_add(1);
                        last_ping = Some((ping_nonce, Instant::now()));
                        let msg = CtrlMessage::Ping { nonce: ping_nonce, sent_ms: now_ms() };
                        if let Ok(bytes) = serde_json::to_vec(&msg)
                            && write_frame(&mut writer, &bytes).await.is_err()
                        {
                            break "ping-write-failed".to_string();
                        }
                    }
                }
            };

            conn.close(&reason);
            let removed_current = {
                let mut active = lock(&node.inner.active);
                if active
                    .get(&peer_id)
                    .is_some_and(|l| l.generation == generation)
                {
                    active.remove(&peer_id);
                    true
                } else {
                    false
                }
            };
            if removed_current {
                let last_seen_ms = node.inner.store.get(&peer_id).and_then(|p| p.last_seen_ms);
                node.set_status(
                    &peer_id,
                    PeerStatus::Offline {
                        last_seen_ms,
                        last_error: Some(reason.clone()),
                    },
                );
                let _ = node.inner.events_tx.send(PeerEvent::PeerOffline {
                    device_id: peer_id.clone(),
                    reason,
                });
                node.nudge_supervisor(&peer_id);
            }
        });
    }

    /// Parallel Happy-Eyeballs multi-route dialer: races all candidate routes concurrently
    /// with a 35ms LAN preference bias and automatic TCP/TLS fallback if QUIC fails or is blocked.
    async fn dial_routes_with_alpn(
        &self,
        routes: &[PeerRoute],
        expected_pubkey: [u8; 32],
        alpn: &'static [u8],
    ) -> anyhow::Result<(PeerConnection, PeerRoute)> {
        if routes.is_empty() {
            anyhow::bail!("no routes available");
        }
        let mut set: JoinSet<anyhow::Result<(PeerConnection, PeerRoute)>> = JoinSet::new();
        for route in routes.iter().cloned() {
            let node = self.clone();
            set.spawn(async move {
                let bias = route.kind.race_bias();
                if !bias.is_zero() {
                    tokio::time::sleep(bias).await;
                }
                let conn = node
                    .dial_single_route(&route, expected_pubkey, alpn)
                    .await?;
                Ok((conn, route))
            });
        }

        let mut last_err = anyhow::anyhow!("all routes failed");
        while let Some(joined) = set.join_next().await {
            match joined {
                Ok(Ok(winner)) => {
                    set.abort_all();
                    return Ok(winner);
                }
                Ok(Err(err)) => last_err = err,
                Err(err) => last_err = anyhow::anyhow!("dial task panicked: {err}"),
            }
        }
        Err(last_err)
    }

    async fn dial_single_route(
        &self,
        route: &PeerRoute,
        expected_pubkey: [u8; 32],
        alpn: &[u8],
    ) -> anyhow::Result<PeerConnection> {
        let host_port = route.socket_host_port();
        let addrs: Vec<SocketAddr> = tokio::time::timeout(
            Duration::from_secs(2),
            tokio::net::lookup_host(&host_port),
        )
        .await
        .map_err(|_| anyhow::anyhow!("DNS lookup timed out for {host_port}"))??
        .collect();
        let Some(&target_addr) = addrs.first() else {
            anyhow::bail!("no IP resolved for {host_port}");
        };

        let clamp_mtu = route.kind.is_tailscale();
        if self.inner.config.disable_quic || self.inner.quic_endpoint.is_none() {
            return self
                .dial_tcp_tls(target_addr, expected_pubkey, alpn)
                .await;
        }

        // Race QUIC primary against delayed TCP/TLS fallback (200ms head start for QUIC,
        // or immediate fallback if QUIC fails quickly e.g. UDP blocked/ICMP unreachable).
        let quic_fut = self.dial_quic(target_addr, expected_pubkey, alpn, clamp_mtu);
        let tcp_fut = async {
            tokio::time::sleep(TCP_FALLBACK_DELAY).await;
            self.dial_tcp_tls(target_addr, expected_pubkey, alpn).await
        };
        tokio::pin!(quic_fut);
        tokio::pin!(tcp_fut);

        tokio::select! {
            q = &mut quic_fut => match q {
                Ok(conn) => Ok(conn),
                Err(_quic_err) => self.dial_tcp_tls(target_addr, expected_pubkey, alpn).await,
            },
            t = &mut tcp_fut => match t {
                Ok(conn) => Ok(conn),
                Err(_tcp_err) => quic_fut.await,
            }
        }
    }

    async fn dial_quic(
        &self,
        addr: SocketAddr,
        expected_pubkey: [u8; 32],
        alpn: &[u8],
        clamp_mtu_1200: bool,
    ) -> anyhow::Result<PeerConnection> {
        let endpoint = self
            .inner
            .quic_endpoint
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("QUIC endpoint disabled"))?;
        let client_cfg =
            self.inner
                .identity
                .client_quic_config(expected_pubkey, alpn, clamp_mtu_1200)?;
        let connecting = endpoint.connect_with(client_cfg, addr, "peer.zeronium.local")?;
        let conn = tokio::time::timeout(DIAL_TIMEOUT, connecting)
            .await
            .map_err(|_| anyhow::anyhow!("QUIC handshake timed out to {addr}"))??;
        Ok(PeerConnection::Quic { conn, remote: addr })
    }

    async fn dial_tcp_tls(
        &self,
        addr: SocketAddr,
        expected_pubkey: [u8; 32],
        alpn: &[u8],
    ) -> anyhow::Result<PeerConnection> {
        let tcp = tokio::time::timeout(DIAL_TIMEOUT, TcpStream::connect(addr))
            .await
            .map_err(|_| anyhow::anyhow!("TCP connect timed out to {addr}"))??;
        let _ = tcp.set_nodelay(true);
        let tls_cfg = self
            .inner
            .identity
            .client_tls_config(expected_pubkey, vec![alpn.to_vec()])?;
        let connector = TlsConnector::from(tls_cfg);
        let server_name = ServerName::try_from("peer.zeronium.local")?;
        let tls = tokio::time::timeout(DIAL_TIMEOUT, connector.connect(server_name, tcp))
            .await
            .map_err(|_| anyhow::anyhow!("TLS handshake timed out to {addr}"))??;
        let mux = TcpMux::new(tls, true);
        Ok(PeerConnection::Tcp { mux, remote: addr })
    }
}

fn select_dial_candidates(
    routes: &[PeerRoute],
    health: &Mutex<HashMap<String, RouteHealth>>,
    now: Instant,
) -> Vec<PeerRoute> {
    let map = lock(health);
    let ready: Vec<PeerRoute> = routes
        .iter()
        .filter(|r| !map.get(&r.id).is_some_and(|h| h.is_cooled_down(now)))
        .cloned()
        .collect();
    if ready.is_empty() {
        routes.to_vec()
    } else {
        ready
    }
}

async fn bind_listeners(
    config: &PeerNodeConfig,
    identity: &PeerIdentity,
    store: Arc<PeerStore>,
) -> anyhow::Result<(TcpListener, u16, Option<quinn::Endpoint>)> {
    let server_quic = if config.disable_quic {
        None
    } else {
        Some(identity.server_quic_config(store)?)
    };

    if config.port != 0 {
        let addr = SocketAddr::new(config.listen_addr, config.port);
        let tcp = TcpListener::bind(addr).await?;
        let quic = if let Some(cfg) = server_quic {
            Some(quinn::Endpoint::server(cfg, addr)?)
        } else {
            None
        };
        return Ok((tcp, config.port, quic));
    }

    // Ephemeral port: bind TCP on :0, then bind QUIC UDP on the exact same port (retrying on rare collision).
    for _ in 0..16 {
        let tcp = TcpListener::bind(SocketAddr::new(config.listen_addr, 0)).await?;
        let port = tcp.local_addr()?.port();
        if let Some(cfg) = &server_quic {
            let udp_addr = SocketAddr::new(config.listen_addr, port);
            if let Ok(ep) = quinn::Endpoint::server(cfg.clone(), udp_addr) {
                return Ok((tcp, port, Some(ep)));
            }
            continue;
        }
        return Ok((tcp, port, None));
    }
    anyhow::bail!("could not bind matching TCP and UDP ephemeral peer port")
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn pair_and_exchange_multiplexed_streams_over_quic() {
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();

        let mut cfg_a = PeerNodeConfig::new(dir_a.path().into(), "dev-a".into(), "MacBook".into(), "macos".into());
        cfg_a.listen_addr = IpAddr::V4(Ipv4Addr::LOCALHOST);
        cfg_a.port = 0;
        cfg_a.enable_discovery = false;

        let mut cfg_b = PeerNodeConfig::new(dir_b.path().into(), "dev-b".into(), "Workstation".into(), "linux".into());
        cfg_b.listen_addr = IpAddr::V4(Ipv4Addr::LOCALHOST);
        cfg_b.port = 0;
        cfg_b.enable_discovery = false;

        let node_a = PeerNode::start(cfg_a).await.unwrap();
        let node_b = PeerNode::start(cfg_b).await.unwrap();

        // Register echo handler on B for Terminal streams
        node_b.set_stream_handler(Arc::new(|peer, kind, tag, mut stream| {
            Box::pin(async move {
                assert_eq!(peer, "dev-a");
                assert_eq!(kind, StreamKind::Terminal);
                assert_eq!(tag, "term-1");
                let mut buf = [0u8; 64];
                if let Ok(n) = stream.read(&mut buf).await {
                    let _ = stream.write_all(&buf[..n]).await;
                    let _ = stream.flush().await;
                }
            })
        }));

        // B creates pairing bundle -> A redeems over mTLS QUIC
        let bundle = node_b.create_pairing(None, None).await.unwrap();
        let parsed = PairingBundle::parse_uri(&bundle.uri).unwrap();
        let paired = node_a.redeem_pairing(&parsed).await.unwrap();
        assert_eq!(paired.device_id, "dev-b");

        // Open terminal stream A -> B and verify full echo over QUIC
        let mut s = node_a
            .open_stream_waiting("dev-b", StreamKind::Terminal, "term-1", Duration::from_secs(5))
            .await
            .unwrap();
        s.write_all(b"hello-quic-pty").await.unwrap();
        s.flush().await.unwrap();
        let mut resp = [0u8; 14];
        s.read_exact(&mut resp).await.unwrap();
        assert_eq!(&resp, b"hello-quic-pty");

        // Verify active status is QUIC Online
        let st = node_a.status("dev-b");
        assert!(matches!(st, PeerStatus::Online { transport: PeerTransport::Quic, .. }));

        // Verify one-time pairing secret cannot be reused
        assert!(node_a.redeem_pairing(&parsed).await.is_err());

        node_a.shutdown();
        node_b.shutdown();
    }

    #[tokio::test]
    async fn tcp_tls_fallback_and_multi_route_dead_route_failover() {
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();

        let mut cfg_a = PeerNodeConfig::new(dir_a.path().into(), "dev-a".into(), "Laptop".into(), "macos".into());
        cfg_a.listen_addr = IpAddr::V4(Ipv4Addr::LOCALHOST);
        cfg_a.port = 0;
        cfg_a.enable_discovery = false;

        // Disable QUIC on B to simulate UDP-blocked corporate Wi-Fi -> forces TCP/TLS fallback!
        let mut cfg_b = PeerNodeConfig::new(dir_b.path().into(), "dev-b".into(), "Server".into(), "linux".into());
        cfg_b.listen_addr = IpAddr::V4(Ipv4Addr::LOCALHOST);
        cfg_b.port = 0;
        cfg_b.enable_discovery = false;
        cfg_b.disable_quic = true;

        let node_a = PeerNode::start(cfg_a).await.unwrap();
        let node_b = PeerNode::start(cfg_b).await.unwrap();

        node_b.set_stream_handler(Arc::new(|_peer, _kind, _tag, mut stream| {
            Box::pin(async move {
                if let Ok(frame) = read_frame(&mut stream).await {
                    let _ = write_frame(&mut stream, &frame).await;
                }
            })
        }));

        // Construct pairing bundle with a DEAD LAN route first + real route second
        let mut bundle = node_b.create_pairing(None, None).await.unwrap();
        let mut routes = vec![PeerRoute::new(RouteKind::LanIp, "192.0.2.1", 27655, false)];
        routes.extend(bundle.routes.clone());
        bundle.routes = routes;

        let paired = node_a.redeem_pairing(&bundle).await.unwrap();
        assert_eq!(paired.device_id, "dev-b");

        let mut s = node_a
            .open_stream_waiting("dev-b", StreamKind::Rpc, "", Duration::from_secs(5))
            .await
            .unwrap();
        write_frame(&mut s, b"{\"method\":\"ping\"}").await.unwrap();
        let reply = read_frame(&mut s).await.unwrap();
        assert_eq!(reply, b"{\"method\":\"ping\"}");
        assert!(matches!(
            node_a.status("dev-b"),
            PeerStatus::Online { transport: PeerTransport::TcpTls, .. }
        ));

        node_a.shutdown();
        node_b.shutdown();
    }

    #[tokio::test]
    async fn mdns_announcement_heals_dead_route_and_rejects_spoofed_fingerprint() {
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();

        let mut cfg_a = PeerNodeConfig::new(dir_a.path().into(), "dev-a".into(), "Laptop".into(), "macos".into());
        cfg_a.listen_addr = IpAddr::V4(Ipv4Addr::LOCALHOST);
        cfg_a.port = 0;
        cfg_a.enable_discovery = false;

        let mut cfg_b = PeerNodeConfig::new(dir_b.path().into(), "dev-b".into(), "Studio".into(), "macos".into());
        cfg_b.listen_addr = IpAddr::V4(Ipv4Addr::LOCALHOST);
        cfg_b.port = 0;
        cfg_b.enable_discovery = false;

        let node_a = PeerNode::start(cfg_a).await.unwrap();
        let node_b = PeerNode::start(cfg_b).await.unwrap();

        // Pre-seed node_b as a paired peer on node_a with ONLY a dead route (simulating DHCP IP change).
        let peer_b = TrustedPeer {
            device_id: "dev-b".into(),
            name: "Studio".into(),
            platform: "macos".into(),
            public_key_b64: node_b.identity().public_key_b64.clone(),
            routes: vec![PeerRoute::new(RouteKind::LanIp, "192.0.2.55", 27655, false)],
            paired_at_ms: now_ms(),
            last_seen_ms: None,
            enabled: true,
        };
        node_a.store().upsert_peer(peer_b).unwrap();
        node_a.ensure_supervisor("dev-b");

        // Spoofed mDNS announcement (wrong fingerprint) must be ignored.
        node_a.ingest_mdns_peer(DiscoveredLanPeer {
            device_id: "dev-b".into(),
            name: "Studio".into(),
            platform: "macos".into(),
            fingerprint: "0000000000000000".into(),
            addr: "127.0.0.1".into(),
            port: node_b.port(),
            seen_at_ms: now_ms(),
        });
        assert_eq!(node_a.store().get("dev-b").unwrap().routes.len(), 1);

        // Authentic mDNS announcement (matching pinned fingerprint) heals the route and connects!
        let peer_a = TrustedPeer {
            device_id: "dev-a".into(),
            name: "Laptop".into(),
            platform: "macos".into(),
            public_key_b64: node_a.identity().public_key_b64.clone(),
            routes: vec![],
            paired_at_ms: now_ms(),
            last_seen_ms: None,
            enabled: true,
        };
        node_b.store().upsert_peer(peer_a).unwrap();

        node_a.ingest_mdns_peer(DiscoveredLanPeer {
            device_id: "dev-b".into(),
            name: "Studio".into(),
            platform: "macos".into(),
            fingerprint: node_b.identity().fingerprint.clone(),
            addr: "127.0.0.1".into(),
            port: node_b.port(),
            seen_at_ms: now_ms(),
        });
        assert!(
            node_a
                .store()
                .get("dev-b")
                .unwrap()
                .routes
                .iter()
                .any(|r| r.addr == "127.0.0.1" && r.port == node_b.port()),
            "expected mDNS route to be learned"
        );

        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && !node_a.is_online("dev-b") {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(node_a.is_online("dev-b"), "expected node_a to connect after mDNS route healing");

        node_a.shutdown();
        node_b.shutdown();
    }
}

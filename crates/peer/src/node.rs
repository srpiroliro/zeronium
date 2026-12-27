use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use futures::future::BoxFuture;
use rustls::pki_types::ServerName;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt as _;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, broadcast, mpsc, oneshot, watch};
use tokio::task::JoinSet;
use tokio_rustls::{TlsAcceptor, TlsConnector};
use tokio_util::sync::CancellationToken;
use zeronium_proto::PreviewService;

use crate::discovery::discover_local_routes;
use crate::identity::{
    ALPN_PAIR, ALPN_PAIR_LAN, ALPN_PEER, PeerIdentity, decode_public_key, encode_public_key,
    extract_ed25519_pubkey, format_fingerprint,
};
use crate::lan_pair::{
    IncomingLanPairing, LAN_PAIRING_MAX_ATTEMPTS, LAN_PAIRING_MAX_CONCURRENT_INCOMING,
    LAN_PAIRING_RATE_LIMIT_MAX, LAN_PAIRING_RATE_LIMIT_WINDOW, LAN_PAIRING_TTL,
    OutgoingLanPairing, OutgoingPairingStatus, ROLE_REQUESTER, ROLE_RESPONDER, SubmitCodeOutcome,
    compute_confirm_mac_b64, finish_spake_requester, generate_six_digit_code, normalize_code,
    run_spake_responder, start_spake_requester, verify_confirm_mac_b64,
};
use crate::mdns::{DiscoveredLanPeer, MdnsAnnouncement, MdnsService};
use crate::protocol::{CtrlMessage, LanPairMsg, PairRequest, PairResponse};
use crate::routes::{
    DEFAULT_PEER_PORT, PeerRoute, RouteHealth, RouteKind, should_promote_route,
};
use crate::store::{DEFAULT_PAIRING_TTL, PairingBundle, PeerAccess, PeerStore, TrustedPeer};
use crate::stream::{
    FrameReader, PeerConnection, PeerStream, PeerTransport, StreamKind, read_frame, write_frame,
};
use crate::tcp_mux::TcpMux;

const DIAL_TIMEOUT: Duration = Duration::from_secs(4);
const TCP_FALLBACK_DELAY: Duration = Duration::from_millis(200);
/// Desktop heartbeat, and what a peer that doesn't advertise `heartbeat_ms` sends.
const PING_INTERVAL: Duration = Duration::from_secs(5);
const PING_SILENCE_LIMIT: Duration = Duration::from_secs(15);
const RETRY_BASE: Duration = Duration::from_millis(250);
const RETRY_MAX: Duration = Duration::from_secs(30);
const BETTER_ROUTE_INTERVAL: Duration = Duration::from_secs(15);
/// Phone heartbeat: one `Ping` per 20 s keeps the link (and any UDP NAT binding, usually
/// ≥ 30 s) alive while letting the cellular/Wi-Fi radio sleep between beats.
const MOBILE_HEARTBEAT: Duration = Duration::from_secs(20);
const MOBILE_RETRY_MAX: Duration = Duration::from_secs(60);
/// How long a forced liveness check (foreground, retry) waits for any frame back.
const LIVENESS_DEADLINE: Duration = Duration::from_secs(3);
/// Bursts of network-change signals (path updates, foreground, online) collapse into one.
const NETWORK_CHANGE_COALESCE: Duration = Duration::from_millis(100);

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
    /// Enable interactive same-LAN 6-digit code pairing (`ALPN_PAIR_LAN` + mDNS `lp=1`).
    /// Disabled on iOS (which pairs via QR code / pairing URI only).
    pub enable_lan_pairing: bool,
    /// Disable QUIC listener/dialing (for tests verifying TCP/TLS fallback when UDP is blocked).
    pub disable_quic: bool,
    /// Extra static routes to advertise (e.g., loopback in local tests).
    pub extra_advertised_routes: Vec<PeerRoute>,
    /// Override better-route probe interval (useful for fast failover tests).
    pub better_route_interval: Option<Duration>,
    /// Accept inbound peer links (QUIC + TCP listeners). Thin mobile clients only dial out.
    pub accept_inbound: bool,
    /// Advertise local routes (interfaces, mDNS) to peers. Pointless without `accept_inbound`.
    pub advertise_routes: bool,
    /// How often this node sends `Ping` on a link; advertised in `Hello.heartbeat_ms`.
    pub heartbeat_interval: Duration,
    /// Probe alternate routes on a timer while connected. When off, alternates are probed
    /// only when the supervisor is woken (network change, foreground, retry).
    pub periodic_route_probe: bool,
    /// Reconnect backoff cap.
    pub retry_max: Duration,
    /// Thin mobile client (`peer-mobile-v1`): desktops never dial, probe or ping it.
    pub mobile: bool,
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
            enable_lan_pairing: true,
            disable_quic: false,
            extra_advertised_routes: Vec::new(),
            better_route_interval: None,
            accept_inbound: true,
            advertise_routes: true,
            heartbeat_interval: PING_INTERVAL,
            periodic_route_probe: true,
            retry_max: RETRY_MAX,
            mobile: false,
        }
    }

    /// The phone: a remote control that always dials out. No listeners, no mDNS, no
    /// advertised routes, a 20 s heartbeat that desktops answer instead of matching,
    /// route probes only when woken, and a 60 s reconnect cap (foreground, network
    /// changes and retries still reconnect at once).
    pub fn apply_mobile_profile(&mut self) {
        self.port = 0;
        self.enable_discovery = false;
        self.enable_lan_pairing = false;
        self.accept_inbound = false;
        self.advertise_routes = false;
        self.heartbeat_interval = MOBILE_HEARTBEAT;
        self.periodic_route_probe = false;
        self.retry_max = MOBILE_RETRY_MAX;
        self.mobile = true;
    }

    fn client_quic_timers(&self) -> crate::identity::QuicTimers {
        if self.mobile {
            crate::identity::QuicTimers::MOBILE_CLIENT
        } else {
            crate::identity::QuicTimers::DESKTOP_CLIENT
        }
    }
}

/// Platforms that run the thin client (they dial out and never accept inbound links).
pub fn is_mobile_platform(platform: &str) -> bool {
    matches!(platform, "ios" | "ipados" | "android")
}

/// One link's heartbeat: who pings, how often, and how long silence is tolerated.
///
/// Both sides advertise their interval in `Hello`. The slower side pings at its own
/// interval and the faster side only answers (equal intervals: both ping, as desktops
/// always did). A peer that advertises nothing is an older build that pings every 5 s.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Heartbeat {
    local: Duration,
    peer: Option<Duration>,
}

impl Heartbeat {
    fn i_ping(&self) -> bool {
        self.peer.is_none_or(|peer| self.local >= peer)
    }

    fn ping_interval(&self) -> Duration {
        self.peer.map_or(self.local, |peer| self.local.max(peer))
    }

    /// Longest normal gap between frames heard on the Ctrl stream.
    fn expected_gap(&self) -> Duration {
        match self.peer {
            // Legacy peer pings every 5 s; our own pings bring pongs too.
            None => self.local.min(PING_INTERVAL),
            Some(peer) => self.local.max(peer),
        }
    }

    fn silence_limit(&self) -> Duration {
        PING_SILENCE_LIMIT.max(self.expected_gap().saturating_mul(3))
    }

    /// How often to look at the silence clock.
    fn check_interval(&self) -> Duration {
        self.ping_interval().min(self.silence_limit() / 3)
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub suppressed_routes: Vec<String>,
    pub paired_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen_ms: Option<i64>,
    pub enabled: bool,
    #[serde(default)]
    pub access: PeerAccess,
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
    /// Emitted when the remote peer authenticated via mTLS explicitly unpaired us.
    PeerUnpaired {
        device_id: String,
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
    LanPairingRequested(IncomingLanPairing),
    LanPairingCompleted {
        device_id: String,
        name: String,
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
    /// Ask the Ctrl task to ping now and drop the link unless something comes back within
    /// `LIVENESS_DEADLINE` (foreground after a background, explicit retry).
    check_now: Arc<Notify>,
}

type RouteHealthMap = Arc<Mutex<HashMap<String, RouteHealth>>>;

struct PeerHandle {
    wake: Arc<Notify>,
    stop: CancellationToken,
    health: RouteHealthMap,
}

struct IncomingPairingEntry {
    prompt: IncomingLanPairing,
    decline_tx: Option<oneshot::Sender<()>>,
}

enum OutgoingCmd {
    SubmitCode {
        code: String,
        access: Option<PeerAccess>,
        reply: oneshot::Sender<anyhow::Result<SubmitCodeOutcome>>,
    },
    Cancel,
}

struct OutgoingPairingHandle {
    session_id: String,
    device_id: String,
    cmd_tx: mpsc::Sender<OutgoingCmd>,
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
    nearby_tx: watch::Sender<Vec<DiscoveredLanPeer>>,
    incoming_pairings: Mutex<HashMap<String, IncomingPairingEntry>>,
    incoming_pairings_tx: watch::Sender<Vec<IncomingLanPairing>>,
    outgoing_pairing: Mutex<Option<OutgoingPairingHandle>>,
    outgoing_pairing_tx: watch::Sender<Option<OutgoingLanPairing>>,
    lan_pair_rate: Mutex<HashMap<IpAddr, Vec<Instant>>>,
    last_advertised_routes: Mutex<HashMap<String, Vec<PeerRoute>>>,
    events_tx: broadcast::Sender<PeerEvent>,
    handler: Mutex<Option<IncomingStreamHandler>>,
    local_routes: Mutex<Vec<PeerRoute>>,
    local_previews: Mutex<Vec<PreviewService>>,
    mdns: Mutex<Option<MdnsService>>,
    generation_seq: AtomicU64,
    stop: CancellationToken,
    /// Mesh paused (phone in the background): no links, no dialing, until `resume`.
    paused: watch::Sender<bool>,
    /// The OS reports a usable network path; while false, supervisors park instead of dialing.
    path_online: watch::Sender<bool>,
    network_change_pending: AtomicBool,
    /// Peers that said `peer-mobile-v1` in their `Hello` (besides mobile platforms).
    mobile_peers: Mutex<HashSet<String>>,
    /// Capabilities advertised by each peer in its latest `Hello`.
    peer_capabilities: Mutex<HashMap<String, HashSet<String>>>,
    /// The runtime the node started on. Sync entry points (network changes, wake-doc
    /// pings, previews, new supervisors) are called from FFI threads with no Tokio
    /// context — e.g. the iOS main thread on an NWPath update — so they spawn here
    /// instead of with `tokio::spawn`, which would panic outside a runtime.
    runtime: tokio::runtime::Handle,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn duration_ms(d: Duration) -> u32 {
    d.as_millis().min(u32::MAX as u128) as u32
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

        let local_routes = build_local_routes(&config, bound_port).await;

        let (statuses_tx, _) = watch::channel(HashMap::new());
        let (snapshots_tx, _) = watch::channel(Vec::new());
        let (nearby_tx, _) = watch::channel(Vec::new());
        let (incoming_pairings_tx, _) = watch::channel(Vec::new());
        let (outgoing_pairing_tx, _) = watch::channel(None);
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
                nearby_tx,
                incoming_pairings: Mutex::new(HashMap::new()),
                incoming_pairings_tx,
                outgoing_pairing: Mutex::new(None),
                outgoing_pairing_tx,
                lan_pair_rate: Mutex::new(HashMap::new()),
                last_advertised_routes: Mutex::new(HashMap::new()),
                events_tx,
                handler: Mutex::new(None),
                local_routes: Mutex::new(local_routes),
                local_previews: Mutex::new(Vec::new()),
                mdns: Mutex::new(None),
                generation_seq: AtomicU64::new(1),
                stop: CancellationToken::new(),
                paused: watch::channel(false).0,
                path_online: watch::channel(true).0,
                network_change_pending: AtomicBool::new(false),
                mobile_peers: Mutex::new(HashSet::new()),
                peer_capabilities: Mutex::new(HashMap::new()),
                runtime: tokio::runtime::Handle::current(),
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
        if let Some(tcp_listener) = tcp_listener {
            let accept_node = node.clone();
            let tls_cfg = node.inner.identity.server_tls_config(
                node.inner.store.clone(),
                vec![
                    ALPN_PEER.to_vec(),
                    ALPN_PAIR.to_vec(),
                    ALPN_PAIR_LAN.to_vec(),
                ],
                true,
            )?;
            let acceptor = TlsAcceptor::from(tls_cfg);
            tokio::spawn(async move {
                accept_node.run_tcp_accept(tcp_listener, acceptor).await;
            });
        }

        // Start active RFC 6762 mDNS LAN discovery (`_zeronium._udp.local.`) if enabled.
        if node.inner.config.enable_discovery
            && node.inner.config.accept_inbound
            && node.inner.config.advertise_routes
            && bound_port > 0
        {
            let ann = node.build_mdns_announcement();
            let mdns_node = node.clone();
            let changed_node = node.clone();
            if let Some(svc) = MdnsService::start(
                ann,
                Arc::new(move |discovered| mdns_node.ingest_mdns_peer(discovered)),
                Arc::new(move |list| {
                    changed_node.inner.nearby_tx.send_replace(list);
                }),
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

    fn build_mdns_announcement(&self) -> MdnsAnnouncement {
        let ipv4_addrs: Vec<Ipv4Addr> = lock(&self.inner.local_routes)
            .iter()
            .filter(|r| r.kind == RouteKind::LanIp)
            .filter_map(|r| r.addr.parse::<Ipv4Addr>().ok())
            .collect();
        MdnsAnnouncement {
            device_id: self.inner.identity.device_id.clone(),
            name: self.inner.config.device_name.clone(),
            platform: self.inner.config.platform.clone(),
            fingerprint: self.inner.identity.fingerprint.clone(),
            port: self.inner.bound_port,
            ipv4_addrs,
            lan_pair: self.inner.config.enable_lan_pairing,
        }
    }

    pub fn nearby_lan_peers(&self) -> Vec<DiscoveredLanPeer> {
        lock(&self.inner.mdns)
            .as_ref()
            .map(MdnsService::nearby_peers)
            .unwrap_or_default()
    }

    pub fn watch_nearby_peers(&self) -> watch::Receiver<Vec<DiscoveredLanPeer>> {
        self.inner.nearby_tx.subscribe()
    }

    pub fn scan_nearby_peers(&self) {
        if let Some(mdns) = lock(&self.inner.mdns).as_ref() {
            mdns.nudge();
        }
    }

    pub fn incoming_pairings(&self) -> Vec<IncomingLanPairing> {
        self.inner.incoming_pairings_tx.borrow().clone()
    }

    pub fn watch_incoming_pairings(&self) -> watch::Receiver<Vec<IncomingLanPairing>> {
        self.inner.incoming_pairings_tx.subscribe()
    }

    pub fn watch_outgoing_pairing(&self) -> watch::Receiver<Option<OutgoingLanPairing>> {
        self.inner.outgoing_pairing_tx.subscribe()
    }

    pub fn decline_incoming_pairing(&self, session_id: &str) -> bool {
        let mut map = lock(&self.inner.incoming_pairings);
        let Some(mut entry) = map.remove(session_id) else {
            return false;
        };
        self.publish_incoming_pairings_locked(&map);
        drop(map);
        if let Some(tx) = entry.decline_tx.take() {
            let _ = tx.send(());
        }
        true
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
                    name: peer.shown_name().to_string(),
                    device_id: peer.device_id,
                    platform: peer.platform,
                    routes: peer.routes,
                    suppressed_routes: peer.suppressed_routes,
                    paired_at_ms: peer.paired_at_ms,
                    last_seen_ms: peer.last_seen_ms,
                    enabled: peer.enabled,
                    access: peer.access,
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

    /// Open a dedicated bi-stream and immediately flush its header + first frame together.
    pub async fn open_stream_with_frame(
        &self,
        device_id: &str,
        kind: StreamKind,
        tag: &str,
        first_frame: &[u8],
    ) -> Result<PeerStream, PeerError> {
        if self.inner.store.get(device_id).is_none() {
            return Err(PeerError::UnknownPeer(device_id.to_string()));
        }
        let Some(conn) = self.connection(device_id) else {
            self.nudge_supervisor(device_id);
            return Err(PeerError::Offline(device_id.to_string()));
        };
        conn.open_stream_with_frame(kind, tag, first_frame)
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
        if !self.allows_inbound_from(device_id) {
            return;
        }
        let node = self.clone();
        let device_id = device_id.to_string();
        let chat_id = chat_id.to_string();
        self.inner.runtime.spawn(async move {
            let _ = node.send_ctrl(&device_id, CtrlMessage::WakeDoc { chat_id }).await;
        });
    }

    /// Broadcast updated local preview services to all currently connected peers
    /// that are permitted inbound access to this device.
    pub fn publish_local_previews(&self, services: Vec<PreviewService>) {
        *lock(&self.inner.local_previews) = services.clone();
        let senders: Vec<mpsc::Sender<CtrlMessage>> = lock(&self.inner.active)
            .iter()
            .filter(|(peer_id, l)| !l.conn.is_closed() && self.allows_inbound_from(peer_id))
            .map(|(_, l)| l.ctrl_tx.clone())
            .collect();
        self.inner.runtime.spawn(async move {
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
        if !self.inner.config.advertise_routes {
            // Nothing to advertise (dial-out-only node): no interface scan, no broadcast.
            return;
        }
        let routes = build_local_routes(&self.inner.config, self.inner.bound_port).await;
        *lock(&self.inner.local_routes) = routes.clone();
        let ann = self.build_mdns_announcement();
        if let Some(mdns) = lock(&self.inner.mdns).as_ref() {
            mdns.update_announcement(ann);
        }
        let senders: Vec<mpsc::Sender<CtrlMessage>> = lock(&self.inner.active)
            .iter()
            .filter(|(peer_id, l)| !l.conn.is_closed() && self.allows_inbound_from(peer_id))
            .map(|(_, l)| l.ctrl_tx.clone())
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
    ///
    /// Signals arriving together (a path update, the online flip and a foreground kick)
    /// collapse into one pass after `NETWORK_CHANGE_COALESCE`.
    pub fn notify_network_changed(&self) {
        if self.inner.network_change_pending.swap(true, Ordering::AcqRel) {
            return;
        }
        let node = self.clone();
        self.inner.runtime.spawn(async move {
            tokio::time::sleep(NETWORK_CHANGE_COALESCE).await;
            node.inner.network_change_pending.store(false, Ordering::Release);
            node.refresh_local_routes().await;
            node.reset_and_wake_supervisors();
        });
    }

    fn reset_and_wake_supervisors(&self) {
        let handles: Vec<(Arc<Notify>, RouteHealthMap)> = lock(&self.inner.supervisors)
            .values()
            .map(|h| (h.wake.clone(), h.health.clone()))
            .collect();
        for (wake, health) in handles {
            for h in lock(&health).values_mut() {
                h.reset_backoff();
            }
            wake.notify_one();
        }
    }

    /// Stop all peer traffic until [`resume`](Self::resume): close every link gracefully
    /// and park every supervisor. For a phone going to the background, where iOS would
    /// otherwise freeze half-open sockets and later wake to dead links.
    pub fn pause(&self) {
        if self.inner.paused.send_replace(true) {
            return;
        }
        tracing::info!("peer mesh paused");
        let links: Vec<Arc<ActiveLink>> = lock(&self.inner.active).values().cloned().collect();
        for link in links {
            link.conn.close("paused");
        }
        for handle in lock(&self.inner.supervisors).values() {
            handle.wake.notify_one();
        }
    }

    /// Undo [`pause`](Self::pause): every supervisor dials at once (fresh backoffs).
    /// When the mesh wasn't paused, verify that live links still answer (a quick ping that
    /// drops a link silent for `LIVENESS_DEADLINE`) and retry peers that are offline.
    pub fn resume(&self) {
        if self.inner.paused.send_replace(false) {
            tracing::info!("peer mesh resumed");
            self.reset_and_wake_supervisors();
            return;
        }
        self.check_links();
        let offline: Vec<String> = lock(&self.inner.supervisors)
            .keys()
            .filter(|id| !self.is_online(id))
            .cloned()
            .collect();
        for id in offline {
            self.retry_peer(&id);
        }
    }

    pub fn is_paused(&self) -> bool {
        *self.inner.paused.borrow()
    }

    /// The OS network path (NWPathMonitor). While offline, supervisors park instead of
    /// redialing every route on a timer; coming back online is a network change.
    pub fn set_path_online(&self, online: bool) {
        let was = self.inner.path_online.send_replace(online);
        if online && !was {
            self.notify_network_changed();
        }
    }

    pub fn path_online(&self) -> bool {
        *self.inner.path_online.borrow()
    }

    /// Ask every live link to prove it's alive within `LIVENESS_DEADLINE`.
    pub fn check_links(&self) {
        for link in lock(&self.inner.active).values() {
            if !link.conn.is_closed() {
                link.check_now.notify_one();
            }
        }
    }

    /// Whether this local node runs the thin mobile transport profile.
    pub fn is_mobile(&self) -> bool {
        self.inner.config.mobile
    }

    /// Whether a peer advertised `capability` in its latest `Hello`.
    pub fn peer_supports(&self, device_id: &str, capability: &str) -> bool {
        lock(&self.inner.peer_capabilities)
            .get(device_id)
            .is_some_and(|caps| caps.contains(capability))
    }

    /// Whether a peer is a thin mobile client: a mobile platform, or it said so in `Hello`.
    pub fn peer_is_mobile(&self, device_id: &str) -> bool {
        lock(&self.inner.mobile_peers).contains(device_id)
            || self
                .inner
                .store
                .get(device_id)
                .is_some_and(|p| is_mobile_platform(&p.platform))
    }

    fn is_mobile_peer(&self, peer: &TrustedPeer) -> bool {
        is_mobile_platform(&peer.platform) || lock(&self.inner.mobile_peers).contains(&peer.device_id)
    }

    /// Access level configured on this device for `device_id` (`None` if unknown).
    pub fn peer_access(&self, device_id: &str) -> Option<PeerAccess> {
        self.inner.store.get(device_id).map(|p| p.access)
    }

    /// Whether `device_id` is paired, enabled, and permitted inbound access to this device.
    /// Unknown, disabled, or `OutboundOnly` peers always return `false`.
    pub fn allows_inbound_from(&self, device_id: &str) -> bool {
        self.inner
            .store
            .get(device_id)
            .is_some_and(|p| p.enabled && p.allows_inbound())
    }

    /// Whether `device_id` is paired in one-way (`OutboundOnly`) mode.
    pub fn is_outbound_only(&self, device_id: &str) -> bool {
        self.inner
            .store
            .get(device_id)
            .is_some_and(|p| p.access.is_outbound_only())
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
        self.create_pairing_with_access(ttl, label, PeerAccess::Full)
            .await
    }

    pub async fn create_pairing_with_access(
        &self,
        ttl: Option<Duration>,
        label: Option<String>,
        access: PeerAccess,
    ) -> anyhow::Result<PairingBundle> {
        self.refresh_local_routes().await;
        let grant = self.inner.store.create_grant_with_access(
            ttl.unwrap_or(DEFAULT_PAIRING_TTL),
            label,
            access,
        )?;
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
        self.redeem_pairing_with_access(bundle, PeerAccess::Full)
            .await
    }

    pub async fn redeem_pairing_with_access(
        &self,
        bundle: &PairingBundle,
        access: PeerAccess,
    ) -> anyhow::Result<TrustedPeer> {
        if bundle.device_id == self.inner.identity.device_id {
            anyhow::bail!("cannot pair a device with itself");
        }
        let expected_pubkey = decode_public_key(&bundle.public_key_b64)?;
        let local_routes = if access.allows_inbound() {
            lock(&self.inner.local_routes).clone()
        } else {
            Vec::new()
        };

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
            label: None,
            platform: resp.platform,
            public_key_b64: bundle.public_key_b64.clone(),
            routes,
            suppressed_routes: Vec::new(),
            paired_at_ms: now_ms(),
            last_seen_ms: Some(now_ms()),
            enabled: true,
            access,
        };
        let saved = self.inner.store.upsert_peer(peer)?;
        self.dismiss_pairings_for_device(&saved.device_id);
        self.ensure_supervisor(&saved.device_id);
        self.retry_peer(&saved.device_id);
        self.publish_snapshots();
        Ok(saved)
    }

    /// Initiate interactive 6-digit code pairing with a discovered same-LAN device.
    /// The remote device immediately displays a 6-digit code; call `submit_lan_pairing_code`
    /// once the user enters it, or `cancel_lan_pairing` to abort.
    pub async fn start_lan_pairing(&self, device_id: &str) -> anyhow::Result<OutgoingLanPairing> {
        self.start_lan_pairing_with_access(device_id, PeerAccess::Full)
            .await
    }

    pub async fn start_lan_pairing_with_access(
        &self,
        device_id: &str,
        access: PeerAccess,
    ) -> anyhow::Result<OutgoingLanPairing> {
        anyhow::ensure!(
            self.inner.config.enable_lan_pairing,
            "LAN pairing is disabled on this device"
        );
        anyhow::ensure!(
            device_id != self.inner.identity.device_id,
            "cannot pair a device with itself"
        );
        if self.inner.store.get(device_id).is_some() {
            anyhow::bail!("device is already paired");
        }
        let target = self
            .nearby_lan_peers()
            .into_iter()
            .find(|p| p.device_id == device_id)
            .ok_or_else(|| {
                anyhow::anyhow!("device is no longer visible on the local network — try scanning again")
            })?;
        anyhow::ensure!(
            target.lan_pair && target.platform != "ios",
            "this device does not support LAN code pairing — pair it using a QR code or link instead"
        );
        let route = PeerRoute::new(
            crate::routes::classify_host(&target.addr),
            target.addr,
            target.port,
            true,
        );
        self.start_lan_pairing_target_with_access(route, Some(target.fingerprint), access)
            .await
    }

    /// Lower-level entry point for starting interactive LAN code pairing against an explicit
    /// route (used by `start_lan_pairing` and deterministic integration tests).
    pub async fn start_lan_pairing_target(
        &self,
        target_route: PeerRoute,
        expected_fingerprint: Option<String>,
    ) -> anyhow::Result<OutgoingLanPairing> {
        self.start_lan_pairing_target_with_access(
            target_route,
            expected_fingerprint,
            PeerAccess::Full,
        )
        .await
    }

    pub async fn start_lan_pairing_target_with_access(
        &self,
        target_route: PeerRoute,
        expected_fingerprint: Option<String>,
        access: PeerAccess,
    ) -> anyhow::Result<OutgoingLanPairing> {
        // Cancel any previous outgoing LAN pairing session before starting a new one.
        self.cancel_any_outgoing_pairing();

        self.refresh_local_routes().await;
        let local_routes = if access.allows_inbound() {
            lock(&self.inner.local_routes).clone()
        } else {
            Vec::new()
        };

        let (conn, server_pubkey) = self
            .dial_unpinned_route(&target_route, expected_fingerprint, ALPN_PAIR_LAN)
            .await
            .map_err(|err| {
                let text = err.to_string();
                if text.contains("NoApplicationProtocol")
                    || text.to_ascii_lowercase().contains("no application protocol")
                {
                    anyhow::anyhow!(
                        "The other device is running an older version of Zeronium — update or restart it to pair with a 6-digit code, or pair with a link instead"
                    )
                } else {
                    err
                }
            })?;

        let mut stream = conn.open_stream(StreamKind::Pair, "").await?;
        let req = LanPairMsg::Request {
            device_id: self.inner.identity.device_id.clone(),
            name: self.inner.config.device_name.clone(),
            platform: self.inner.config.platform.clone(),
            routes: local_routes,
        };
        write_frame(&mut stream, &serde_json::to_vec(&req)?).await?;

        let mut frame_reader = FrameReader::new();
        let resp_bytes = tokio::time::timeout(
            Duration::from_secs(10),
            frame_reader.read_frame(&mut stream),
        )
        .await
        .map_err(|_| anyhow::anyhow!("remote device did not respond to pairing request"))??;
        let msg: LanPairMsg = serde_json::from_slice(&resp_bytes)?;

        let (session_id, remote_device_id, remote_name, remote_platform, expires_at_ms, max_attempts) =
            match msg {
                LanPairMsg::Challenge {
                    session_id,
                    device_id,
                    name,
                    platform,
                    expires_at_ms,
                    max_attempts,
                } => (session_id, device_id, name, platform, expires_at_ms, max_attempts),
                LanPairMsg::Complete { error, .. } => {
                    conn.close("lan-pair-rejected");
                    anyhow::bail!(
                        "{}",
                        error.unwrap_or_else(|| "pairing request was rejected".into())
                    );
                }
                LanPairMsg::Declined => {
                    conn.close("lan-pair-declined");
                    anyhow::bail!("remote device declined the pairing request");
                }
                _ => {
                    conn.close("lan-pair-unexpected");
                    anyhow::bail!("unexpected response from remote device");
                }
            };

        if remote_device_id.is_empty() || remote_device_id == self.inner.identity.device_id {
            conn.close("invalid-device-id");
            anyhow::bail!("cannot pair a device with itself");
        }

        let initial_state = OutgoingLanPairing {
            session_id: session_id.clone(),
            device_id: remote_device_id.clone(),
            name: remote_name.clone(),
            platform: remote_platform.clone(),
            expires_at_ms,
            attempts_remaining: max_attempts.max(1),
            status: OutgoingPairingStatus::WaitingForCode,
            error: None,
        };

        let (cmd_tx, cmd_rx) = mpsc::channel::<OutgoingCmd>(4);
        *lock(&self.inner.outgoing_pairing) = Some(OutgoingPairingHandle {
            session_id: session_id.clone(),
            device_id: remote_device_id.clone(),
            cmd_tx,
        });
        self.inner
            .outgoing_pairing_tx
            .send_replace(Some(initial_state.clone()));

        let node = self.clone();
        let driver_state = initial_state.clone();
        tokio::spawn(async move {
            node.run_outgoing_lan_pairing(
                conn,
                stream,
                frame_reader,
                server_pubkey,
                target_route,
                driver_state,
                access,
                cmd_rx,
            )
            .await;
        });

        Ok(initial_state)
    }

    pub async fn submit_lan_pairing_code(
        &self,
        session_id: &str,
        code: &str,
    ) -> anyhow::Result<SubmitCodeOutcome> {
        self.submit_lan_pairing_code_with_access(session_id, code, None)
            .await
    }

    pub async fn submit_lan_pairing_code_with_access(
        &self,
        session_id: &str,
        code: &str,
        access: Option<PeerAccess>,
    ) -> anyhow::Result<SubmitCodeOutcome> {
        let normalized = normalize_code(code)?;
        let cmd_tx = {
            let guard = lock(&self.inner.outgoing_pairing);
            guard
                .as_ref()
                .filter(|h| h.session_id == session_id)
                .map(|h| h.cmd_tx.clone())
        };
        let Some(cmd_tx) = cmd_tx else {
            anyhow::bail!("pairing session is no longer active");
        };
        let (reply_tx, reply_rx) = oneshot::channel();
        cmd_tx
            .send(OutgoingCmd::SubmitCode {
                code: normalized,
                access,
                reply: reply_tx,
            })
            .await
            .map_err(|_| anyhow::anyhow!("pairing session closed"))?;
        reply_rx
            .await
            .map_err(|_| anyhow::anyhow!("pairing session ended before confirmation"))?
    }

    pub fn cancel_lan_pairing(&self, session_id: &str) -> bool {
        let handle = {
            let mut guard = lock(&self.inner.outgoing_pairing);
            if guard
                .as_ref()
                .is_some_and(|h| h.session_id == session_id)
            {
                guard.take()
            } else {
                None
            }
        };
        if let Some(h) = handle {
            let _ = h.cmd_tx.try_send(OutgoingCmd::Cancel);
            self.inner.outgoing_pairing_tx.send_replace(None);
            true
        } else {
            false
        }
    }

    fn cancel_any_outgoing_pairing(&self) {
        if let Some(h) = lock(&self.inner.outgoing_pairing).take() {
            let _ = h.cmd_tx.try_send(OutgoingCmd::Cancel);
            self.inner.outgoing_pairing_tx.send_replace(None);
        }
    }

    fn dismiss_pairings_for_device(&self, device_id: &str) {
        // Dismiss any active incoming prompt from the same device.
        let decliners: Vec<oneshot::Sender<()>> = {
            let mut map = lock(&self.inner.incoming_pairings);
            map.values_mut()
                .filter(|e| e.prompt.device_id == device_id)
                .filter_map(|e| e.decline_tx.take())
                .collect()
        };
        for tx in decliners {
            let _ = tx.send(());
        }
        // Cancel any stale outgoing prompt targeting the same device.
        let cancel_tx = {
            let mut guard = lock(&self.inner.outgoing_pairing);
            if guard.as_ref().is_some_and(|h| h.device_id == device_id) {
                guard.take().map(|h| h.cmd_tx)
            } else {
                None
            }
        };
        if let Some(tx) = cancel_tx {
            let _ = tx.try_send(OutgoingCmd::Cancel);
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_outgoing_lan_pairing(
        &self,
        conn: PeerConnection,
        mut stream: PeerStream,
        mut frame_reader: FrameReader,
        server_pubkey: [u8; 32],
        target_route: PeerRoute,
        mut state: OutgoingLanPairing,
        default_access: PeerAccess,
        mut cmd_rx: mpsc::Receiver<OutgoingCmd>,
    ) {
        let session_id = state.session_id.clone();
        let remaining_ms = (state.expires_at_ms - now_ms()).max(5_000) as u64;
        let deadline = tokio::time::Instant::now() + Duration::from_millis(remaining_ms);

        let clear_handle = |node: &PeerNode| {
            let mut guard = lock(&node.inner.outgoing_pairing);
            if guard.as_ref().is_some_and(|h| h.session_id == session_id) {
                *guard = None;
            }
        };

        loop {
            tokio::select! {
                _ = self.inner.stop.cancelled() => {
                    state.status = OutgoingPairingStatus::Cancelled;
                    self.inner.outgoing_pairing_tx.send_replace(None);
                    break;
                }
                _ = tokio::time::sleep_until(deadline) => {
                    state.status = OutgoingPairingStatus::Expired;
                    state.error = Some("Pairing code expired".into());
                    self.inner.outgoing_pairing_tx.send_replace(Some(state.clone()));
                    break;
                }
                inc = frame_reader.read_frame(&mut stream) => {
                    match inc {
                        Ok(bytes) => match serde_json::from_slice::<LanPairMsg>(&bytes) {
                            Ok(LanPairMsg::Declined) => {
                                state.status = OutgoingPairingStatus::Declined;
                                state.error = Some(format!("{} declined the pairing request", state.name));
                                self.inner.outgoing_pairing_tx.send_replace(Some(state.clone()));
                                break;
                            }
                            Ok(LanPairMsg::Complete { accepted: false, error, .. }) => {
                                state.status = OutgoingPairingStatus::Failed;
                                state.error = Some(error.unwrap_or_else(|| "Pairing cancelled by remote device".into()));
                                self.inner.outgoing_pairing_tx.send_replace(Some(state.clone()));
                                break;
                            }
                            _ => {
                                state.status = OutgoingPairingStatus::Failed;
                                state.error = Some("Unexpected pairing message".into());
                                self.inner.outgoing_pairing_tx.send_replace(Some(state.clone()));
                                break;
                            }
                        },
                        Err(_) => {
                            state.status = OutgoingPairingStatus::Failed;
                            state.error = Some("Remote device closed the pairing request".into());
                            self.inner.outgoing_pairing_tx.send_replace(Some(state.clone()));
                            break;
                        }
                    }
                }
                cmd = cmd_rx.recv() => {
                    let Some(cmd) = cmd else {
                        self.inner.outgoing_pairing_tx.send_replace(None);
                        break;
                    };
                    match cmd {
                        OutgoingCmd::Cancel => {
                            self.inner.outgoing_pairing_tx.send_replace(None);
                            break;
                        }
                        OutgoingCmd::SubmitCode { code, access, reply } => {
                            let effective_access = access.unwrap_or(default_access);
                            state.status = OutgoingPairingStatus::Verifying;
                            state.error = None;
                            self.inner.outgoing_pairing_tx.send_replace(Some(state.clone()));

                            let (spake_state, msg_a_b64) = start_spake_requester(
                                &code,
                                &self.inner.identity.device_id,
                                &self.inner.identity.public_key,
                                &state.device_id,
                                &server_pubkey,
                            );
                            let send_msg = LanPairMsg::SpakeA {
                                session_id: session_id.clone(),
                                msg_a_b64,
                            };
                            let frame_bytes = match serde_json::to_vec(&send_msg) {
                                Ok(b) => b,
                                Err(err) => {
                                    let _ = reply.send(Err(err.into()));
                                    break;
                                }
                            };
                            if let Err(err) = write_frame(&mut stream, &frame_bytes).await {
                                state.status = OutgoingPairingStatus::Failed;
                                state.error = Some(format!("Connection lost: {err}"));
                                self.inner.outgoing_pairing_tx.send_replace(Some(state.clone()));
                                let _ = reply.send(Err(anyhow::anyhow!("connection lost while verifying code")));
                                break;
                            }

                            let next_bytes = match tokio::time::timeout(
                                Duration::from_secs(10),
                                frame_reader.read_frame(&mut stream),
                            )
                            .await
                            {
                                Ok(Ok(b)) => b,
                                _ => {
                                    state.status = OutgoingPairingStatus::Failed;
                                    state.error = Some("Timed out waiting for remote device".into());
                                    self.inner.outgoing_pairing_tx.send_replace(Some(state.clone()));
                                    let _ = reply.send(Err(anyhow::anyhow!("timed out verifying pairing code")));
                                    break;
                                }
                            };
                            let next_msg: LanPairMsg = match serde_json::from_slice(&next_bytes) {
                                Ok(m) => m,
                                Err(err) => {
                                    state.status = OutgoingPairingStatus::Failed;
                                    state.error = Some("Invalid response from remote device".into());
                                    self.inner.outgoing_pairing_tx.send_replace(Some(state.clone()));
                                    let _ = reply.send(Err(anyhow::anyhow!("invalid pairing frame: {err}")));
                                    break;
                                }
                            };

                            match next_msg {
                                LanPairMsg::Declined => {
                                    let msg = format!("{} declined the pairing request", state.name);
                                    state.status = OutgoingPairingStatus::Declined;
                                    state.error = Some(msg.clone());
                                    self.inner.outgoing_pairing_tx.send_replace(Some(state.clone()));
                                    let _ = reply.send(Err(anyhow::anyhow!(msg)));
                                    break;
                                }
                                LanPairMsg::Complete { accepted: false, error, .. } => {
                                    let msg = error.unwrap_or_else(|| "Pairing rejected".into());
                                    state.status = OutgoingPairingStatus::Failed;
                                    state.error = Some(msg.clone());
                                    self.inner.outgoing_pairing_tx.send_replace(Some(state.clone()));
                                    let _ = reply.send(Err(anyhow::anyhow!(msg)));
                                    break;
                                }
                                LanPairMsg::SpakeB { msg_b_b64, mac_b_b64 } => {
                                    let shared_key = match finish_spake_requester(spake_state, &msg_b_b64) {
                                        Ok(k) => k,
                                        Err(err) => {
                                            state.status = OutgoingPairingStatus::Failed;
                                            state.error = Some(err.to_string());
                                            self.inner.outgoing_pairing_tx.send_replace(Some(state.clone()));
                                            let _ = reply.send(Err(err));
                                            break;
                                        }
                                    };
                                    let mac_b_ok = verify_confirm_mac_b64(
                                        &shared_key,
                                        ROLE_RESPONDER,
                                        &session_id,
                                        &self.inner.identity.public_key,
                                        &server_pubkey,
                                        &mac_b_b64,
                                    );
                                    let confirm = if mac_b_ok {
                                        let mac_a = compute_confirm_mac_b64(
                                            &shared_key,
                                            ROLE_REQUESTER,
                                            &session_id,
                                            &self.inner.identity.public_key,
                                            &server_pubkey,
                                        );
                                        LanPairMsg::Confirm {
                                            ok: true,
                                            mac_a_b64: Some(mac_a),
                                        }
                                    } else {
                                        LanPairMsg::Confirm {
                                            ok: false,
                                            mac_a_b64: None,
                                        }
                                    };
                                    let Ok(confirm_bytes) = serde_json::to_vec(&confirm) else { break };
                                    if write_frame(&mut stream, &confirm_bytes).await.is_err() {
                                        state.status = OutgoingPairingStatus::Failed;
                                        state.error = Some("Connection lost".into());
                                        self.inner.outgoing_pairing_tx.send_replace(Some(state.clone()));
                                        let _ = reply.send(Err(anyhow::anyhow!("connection lost while confirming code")));
                                        break;
                                    }

                                    let outcome_bytes = match tokio::time::timeout(
                                        Duration::from_secs(10),
                                        frame_reader.read_frame(&mut stream),
                                    )
                                    .await
                                    {
                                        Ok(Ok(b)) => b,
                                        _ => {
                                            state.status = OutgoingPairingStatus::Failed;
                                            state.error = Some("Timed out waiting for pairing confirmation".into());
                                            self.inner.outgoing_pairing_tx.send_replace(Some(state.clone()));
                                            let _ = reply.send(Err(anyhow::anyhow!("timed out waiting for pairing confirmation")));
                                            break;
                                        }
                                    };
                                    match serde_json::from_slice::<LanPairMsg>(&outcome_bytes) {
                                        Ok(LanPairMsg::Retry { attempts_remaining }) => {
                                            state.status = OutgoingPairingStatus::WaitingForCode;
                                            state.attempts_remaining = attempts_remaining;
                                            state.error = Some(format!(
                                                "Incorrect code ({attempts_remaining} {} remaining)",
                                                if attempts_remaining == 1 { "attempt" } else { "attempts" }
                                            ));
                                            self.inner.outgoing_pairing_tx.send_replace(Some(state.clone()));
                                            let _ = reply.send(Ok(SubmitCodeOutcome::WrongCode {
                                                attempts_remaining,
                                            }));
                                        }
                                        Ok(LanPairMsg::Complete {
                                            accepted: true,
                                            device_id,
                                            name,
                                            platform,
                                            routes: resp_routes,
                                            ..
                                        }) if mac_b_ok => {
                                            let peer_id = if device_id.is_empty() {
                                                state.device_id.clone()
                                            } else {
                                                device_id
                                            };
                                            let mut routes = vec![PeerRoute::new(
                                                target_route.kind,
                                                target_route.addr.clone(),
                                                target_route.port,
                                                true,
                                            )];
                                            for adv in resp_routes {
                                                if !routes.iter().any(|r| r.id == adv.id) {
                                                    let mut learned = adv;
                                                    learned.learned = true;
                                                    routes.push(learned);
                                                }
                                            }
                                            routes.sort_by_key(|r| {
                                                (r.kind.priority_rank(), r.learned, r.id.clone())
                                            });
                                            let peer = TrustedPeer {
                                                device_id: peer_id.clone(),
                                                name: if name.is_empty() {
                                                    state.name.clone()
                                                } else {
                                                    name
                                                },
                                                label: None,
                                                platform: if platform.is_empty() {
                                                    state.platform.clone()
                                                } else {
                                                    platform
                                                },
                                                public_key_b64: encode_public_key(&server_pubkey),
                                                routes,
                                                suppressed_routes: Vec::new(),
                                                paired_at_ms: now_ms(),
                                                last_seen_ms: Some(now_ms()),
                                                enabled: true,
                                                access: effective_access,
                                            };
                                            match self.inner.store.upsert_peer(peer) {
                                                Ok(saved) => {
                                                    self.dismiss_pairings_for_device(&saved.device_id);
                                                    self.ensure_supervisor(&saved.device_id);
                                                    self.retry_peer(&saved.device_id);
                                                    self.publish_snapshots();
                                                    state.status = OutgoingPairingStatus::Completed;
                                                    state.error = None;
                                                    self.inner.outgoing_pairing_tx.send_replace(Some(state.clone()));
                                                    let _ = self.inner.events_tx.send(
                                                        PeerEvent::LanPairingCompleted {
                                                            device_id: saved.device_id.clone(),
                                                            name: saved.name.clone(),
                                                        },
                                                    );
                                                    let _ = reply.send(Ok(SubmitCodeOutcome::Paired {
                                                        peer: saved,
                                                    }));
                                                }
                                                Err(err) => {
                                                    state.status = OutgoingPairingStatus::Failed;
                                                    state.error = Some(err.to_string());
                                                    self.inner.outgoing_pairing_tx.send_replace(Some(state.clone()));
                                                    let _ = reply.send(Err(err));
                                                }
                                            }
                                            break;
                                        }
                                        Ok(LanPairMsg::Complete { error, .. }) => {
                                            let msg = error.unwrap_or_else(|| "Pairing failed".into());
                                            state.status = OutgoingPairingStatus::Failed;
                                            state.error = Some(msg.clone());
                                            self.inner.outgoing_pairing_tx.send_replace(Some(state.clone()));
                                            let _ = reply.send(Err(anyhow::anyhow!(msg)));
                                            break;
                                        }
                                        Ok(LanPairMsg::Declined) => {
                                            let msg = format!("{} declined the pairing request", state.name);
                                            state.status = OutgoingPairingStatus::Declined;
                                            state.error = Some(msg.clone());
                                            self.inner.outgoing_pairing_tx.send_replace(Some(state.clone()));
                                            let _ = reply.send(Err(anyhow::anyhow!(msg)));
                                            break;
                                        }
                                        _ => {
                                            state.status = OutgoingPairingStatus::Failed;
                                            state.error = Some("Unexpected pairing response".into());
                                            self.inner.outgoing_pairing_tx.send_replace(Some(state.clone()));
                                            let _ = reply.send(Err(anyhow::anyhow!("unexpected pairing response")));
                                            break;
                                        }
                                    }
                                }
                                _ => {
                                    state.status = OutgoingPairingStatus::Failed;
                                    state.error = Some("Unexpected response during pairing".into());
                                    self.inner.outgoing_pairing_tx.send_replace(Some(state.clone()));
                                    let _ = reply.send(Err(anyhow::anyhow!("unexpected response during pairing")));
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }

        clear_handle(self);
        conn.close("lan-pairing-done");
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
            // If the deleted route is currently backing the active connection, drop and migrate.
            let should_drop = lock(&self.inner.active)
                .get(device_id)
                .is_some_and(|link| link.route_id == route_id || link.addr == route_id);
            if should_drop {
                self.drop_active_connection(device_id);
                self.retry_peer(device_id);
            }
            self.publish_snapshots();
        }
        Ok(updated)
    }

    /// Clear all suppressed auto-discovered routes for a peer and immediately restore any
    /// previously advertised routes so auto-discovery resumes cleanly.
    pub fn reset_peer_routes(&self, device_id: &str) -> anyhow::Result<Option<TrustedPeer>> {
        let Some(mut updated) = self.inner.store.clear_suppressed_routes(device_id)? else {
            return Ok(None);
        };
        let advertised = lock(&self.inner.last_advertised_routes)
            .get(device_id)
            .cloned();
        if let Some(routes) = advertised
            && !routes.is_empty()
            && let Ok(Some(merged)) =
                self.inner
                    .store
                    .merge_learned_routes(device_id, &routes, None, None)
        {
            updated = merged;
        }
        if let Some(mdns) = lock(&self.inner.mdns).as_ref() {
            mdns.nudge();
        }
        self.retry_peer(device_id);
        self.publish_snapshots();
        Ok(Some(updated))
    }

    /// Name a paired device on this one (`None` or blank: back to the name it announces).
    pub fn rename_peer(&self, device_id: &str, label: Option<&str>) -> anyhow::Result<Option<TrustedPeer>> {
        let updated = self.inner.store.set_label(device_id, label)?;
        if updated.is_some() {
            self.publish_snapshots();
        }
        Ok(updated)
    }

    /// Change the local trust direction for a paired device (`full` or `outboundOnly`).
    /// When the mode changes while a link is active, the active connection is immediately
    /// dropped and re-established so any previously open inbound streams are revoked and
    /// route/preview advertisements match the new policy.
    pub fn set_peer_access(
        &self,
        device_id: &str,
        access: PeerAccess,
    ) -> anyhow::Result<Option<TrustedPeer>> {
        let prev = self.inner.store.get(device_id).map(|p| p.access);
        let updated = self.inner.store.set_access(device_id, access)?;
        if updated.is_some() {
            self.publish_snapshots();
            if prev.is_some_and(|p| p != access) {
                self.drop_active_connection(device_id);
                self.retry_peer(device_id);
            }
        }
        Ok(updated)
    }

    /// Unpair a remote device and notify it immediately if online (or on next reconnect if offline)
    /// so both devices stay in sync.
    pub async fn unpair_peer(&self, device_id: &str) -> anyhow::Result<bool> {
        let active_link = lock(&self.inner.active)
            .get(device_id)
            .filter(|l| !l.conn.is_closed())
            .cloned();
        if let Some(link) = active_link {
            let _ = link.ctrl_tx.send(CtrlMessage::Unpair).await;
            let _ = tokio::time::timeout(Duration::from_millis(200), link.conn.closed()).await;
        }
        self.remove_peer_internal(device_id, true)
    }

    pub fn remove_peer(&self, device_id: &str) -> anyhow::Result<bool> {
        if let Some(link) = lock(&self.inner.active)
            .get(device_id)
            .filter(|l| !l.conn.is_closed())
            .cloned()
        {
            let _ = link.ctrl_tx.try_send(CtrlMessage::Unpair);
        }
        self.remove_peer_internal(device_id, true)
    }

    fn remove_peer_internal(
        &self,
        device_id: &str,
        record_unpaired: bool,
    ) -> anyhow::Result<bool> {
        if let Some(handle) = lock(&self.inner.supervisors).remove(device_id) {
            handle.stop.cancel();
        }
        if let Some(link) = lock(&self.inner.active).remove(device_id) {
            link.conn.close("peer-removed");
        }
        let removed = self
            .inner
            .store
            .remove_peer_with_record(device_id, record_unpaired)?;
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
        self.inner.runtime.spawn(async move {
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
        self.inner.snapshots_tx.send_replace(snaps);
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
        if alpn == Some(ALPN_PAIR_LAN) {
            let _ = self.handle_inbound_lan_pairing(conn, peer_pubkey).await;
            return;
        }
        if alpn != Some(ALPN_PEER) {
            conn.close("unsupported-alpn");
            return;
        }
        let Some(peer) = self.inner.store.find_by_pubkey(&peer_pubkey) else {
            if self.inner.store.is_unpaired_pubkey(&peer_pubkey) {
                // This peer was explicitly unpaired while offline: notify it over an authenticated
                // mTLS Ctrl stream (the dialer already verified our pinned Ed25519 public key)
                // so it removes us locally and stops reconnecting.
                if let Ok(Ok((StreamKind::Ctrl, _, mut ctrl_stream))) =
                    tokio::time::timeout(Duration::from_secs(2), conn.accept_stream()).await
                    && let Ok(bytes) = serde_json::to_vec(&CtrlMessage::Unpair)
                {
                    let _ = write_frame(&mut ctrl_stream, &bytes).await;
                    let _ = ctrl_stream.shutdown().await;
                    let _ = tokio::time::timeout(Duration::from_millis(250), conn.closed()).await;
                }
                conn.close("peer-unpaired");
                return;
            }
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
        let remote_ip = remote_addr.ip();
        let (route_id, route_kind) = peer
            .routes
            .iter()
            .find(|r| r.addr.parse::<IpAddr>().ok() == Some(remote_ip))
            .map(|r| (r.id.clone(), r.kind))
            .unwrap_or_else(|| {
                (
                    format!("inbound:{}", remote_addr),
                    crate::routes::classify_host(&remote_ip.to_string()),
                )
            });
        let initial_rtt_ms = conn.quic_rtt_ms();
        self.install_active_link(
            peer.device_id,
            conn,
            ctrl_stream,
            route_id,
            route_kind,
            remote_addr.to_string(),
            false,
            initial_rtt_ms,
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

        let Some(grant) = self.inner.store.consume_grant(&req.secret) else {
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
        };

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
            label: None,
            platform: req.platform,
            public_key_b64: encode_public_key(&client_pubkey),
            routes,
            suppressed_routes: Vec::new(),
            paired_at_ms: now_ms(),
            last_seen_ms: Some(now_ms()),
            enabled: true,
            access: grant.access,
        };
        let saved = self.inner.store.upsert_peer(peer)?;
        self.dismiss_pairings_for_device(&saved.device_id);
        self.ensure_supervisor(&saved.device_id);
        self.publish_snapshots();

        let resp_routes = if grant.access.allows_inbound() {
            lock(&self.inner.local_routes).clone()
        } else {
            Vec::new()
        };
        let resp = PairResponse {
            accepted: true,
            error: None,
            device_id: self.inner.identity.device_id.clone(),
            name: self.inner.config.device_name.clone(),
            platform: self.inner.config.platform.clone(),
            routes: resp_routes,
        };
        write_frame(&mut stream, &serde_json::to_vec(&resp)?).await?;
        let _ = stream.shutdown().await;
        // Keep the pairing connection alive briefly until the client reads the response and closes.
        let _ = tokio::time::timeout(Duration::from_secs(2), conn.closed()).await;
        tracing::info!(peer = %saved.device_id, name = %saved.name, "paired new peer device");
        Ok(())
    }

    fn publish_incoming_pairings_locked(
        &self,
        map: &HashMap<String, IncomingPairingEntry>,
    ) {
        let mut list: Vec<IncomingLanPairing> = map.values().map(|e| e.prompt.clone()).collect();
        list.sort_by_key(|p| p.created_at_ms);
        self.inner.incoming_pairings_tx.send_replace(list);
    }

    fn allow_lan_pair_request(&self, ip: IpAddr) -> bool {
        let now = Instant::now();
        let mut rate = lock(&self.inner.lan_pair_rate);
        let entries = rate.entry(ip).or_default();
        entries.retain(|t| now.duration_since(*t) < LAN_PAIRING_RATE_LIMIT_WINDOW);
        if entries.len() >= LAN_PAIRING_RATE_LIMIT_MAX {
            return false;
        }
        entries.push(now);
        true
    }

    async fn handle_inbound_lan_pairing(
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

        if !self.inner.config.enable_lan_pairing {
            let msg = LanPairMsg::Complete {
                accepted: false,
                error: Some("LAN code pairing is not enabled on this device".into()),
                device_id: String::new(),
                name: String::new(),
                platform: String::new(),
                routes: Vec::new(),
            };
            let _ = write_frame(&mut stream, &serde_json::to_vec(&msg)?).await;
            let _ = stream.shutdown().await;
            let _ = tokio::time::timeout(Duration::from_millis(500), conn.closed()).await;
            conn.close("lan-pair-disabled");
            return Ok(());
        }

        let remote_ip = conn.remote_addr().ip();
        if !self.allow_lan_pair_request(remote_ip) {
            let msg = LanPairMsg::Complete {
                accepted: false,
                error: Some("Too many pairing requests — wait a moment and try again".into()),
                device_id: String::new(),
                name: String::new(),
                platform: String::new(),
                routes: Vec::new(),
            };
            let _ = write_frame(&mut stream, &serde_json::to_vec(&msg)?).await;
            conn.close("lan-pair-rate-limited");
            return Ok(());
        }

        let mut frame_reader = FrameReader::new();
        let req_bytes = tokio::time::timeout(
            Duration::from_secs(10),
            frame_reader.read_frame(&mut stream),
        )
        .await??;
        let LanPairMsg::Request {
            device_id,
            name,
            platform,
            routes: req_routes,
        } = serde_json::from_slice(&req_bytes)?
        else {
            conn.close("expected-lan-pair-request");
            return Ok(());
        };

        if device_id.is_empty() || device_id == self.inner.identity.device_id {
            let msg = LanPairMsg::Complete {
                accepted: false,
                error: Some("Invalid device id".into()),
                device_id: String::new(),
                name: String::new(),
                platform: String::new(),
                routes: Vec::new(),
            };
            let _ = write_frame(&mut stream, &serde_json::to_vec(&msg)?).await;
            return Ok(());
        }

        if self.inner.store.get(&device_id).is_some() {
            let msg = LanPairMsg::Complete {
                accepted: false,
                error: Some("These devices are already paired".into()),
                device_id: String::new(),
                name: String::new(),
                platform: String::new(),
                routes: Vec::new(),
            };
            let _ = write_frame(&mut stream, &serde_json::to_vec(&msg)?).await;
            return Ok(());
        }

        // Replace any existing incoming prompt from the same device, and cap total concurrent prompts.
        let (too_many, replaced_decliners) = {
            let mut map = lock(&self.inner.incoming_pairings);
            let same_device_ids: Vec<String> = map
                .iter()
                .filter(|(_, e)| e.prompt.device_id == device_id)
                .map(|(k, _)| k.clone())
                .collect();
            let mut out = Vec::new();
            for sid in same_device_ids {
                if let Some(mut old) = map.remove(&sid)
                    && let Some(tx) = old.decline_tx.take()
                {
                    out.push(tx);
                }
            }
            (map.len() >= LAN_PAIRING_MAX_CONCURRENT_INCOMING, out)
        };
        for tx in replaced_decliners {
            let _ = tx.send(());
        }
        if too_many {
            let msg = LanPairMsg::Complete {
                accepted: false,
                error: Some("Too many active pairing requests on remote device".into()),
                device_id: String::new(),
                name: String::new(),
                platform: String::new(),
                routes: Vec::new(),
            };
            let _ = write_frame(&mut stream, &serde_json::to_vec(&msg)?).await;
            return Ok(());
        }

        let code = generate_six_digit_code()?;
        let session_id = uuid::Uuid::new_v4().to_string();
        let created_at_ms = now_ms();
        let expires_at_ms = created_at_ms + LAN_PAIRING_TTL.as_millis() as i64;
        let display_name = if name.is_empty() {
            device_id.clone()
        } else {
            name.clone()
        };
        let prompt = IncomingLanPairing {
            session_id: session_id.clone(),
            device_id: device_id.clone(),
            name: display_name.clone(),
            platform: platform.clone(),
            code: code.clone(),
            created_at_ms,
            expires_at_ms,
        };
        let (decline_tx, mut decline_rx) = oneshot::channel::<()>();
        {
            let mut map = lock(&self.inner.incoming_pairings);
            map.insert(
                session_id.clone(),
                IncomingPairingEntry {
                    prompt: prompt.clone(),
                    decline_tx: Some(decline_tx),
                },
            );
            self.publish_incoming_pairings_locked(&map);
        }
        let _ = self
            .inner
            .events_tx
            .send(PeerEvent::LanPairingRequested(prompt));

        tracing::info!(
            peer = %device_id,
            name = %display_name,
            code = %code,
            "incoming LAN pairing request — enter 6-digit code on requesting device"
        );

        // Ensure the incoming prompt is always removed when this task exits (for any reason).
        struct PromptCleanupGuard {
            node: PeerNode,
            session_id: String,
        }
        impl Drop for PromptCleanupGuard {
            fn drop(&mut self) {
                let mut map = lock(&self.node.inner.incoming_pairings);
                if map.remove(&self.session_id).is_some() {
                    self.node.publish_incoming_pairings_locked(&map);
                }
            }
        }
        let _cleanup = PromptCleanupGuard {
            node: self.clone(),
            session_id: session_id.clone(),
        };

        let challenge = LanPairMsg::Challenge {
            session_id: session_id.clone(),
            device_id: self.inner.identity.device_id.clone(),
            name: self.inner.config.device_name.clone(),
            platform: self.inner.config.platform.clone(),
            expires_at_ms,
            max_attempts: LAN_PAIRING_MAX_ATTEMPTS,
        };
        write_frame(&mut stream, &serde_json::to_vec(&challenge)?).await?;

        let deadline = tokio::time::Instant::now() + LAN_PAIRING_TTL;
        let mut attempts: u8 = 0;

        loop {
            tokio::select! {
                _ = self.inner.stop.cancelled() => break,
                _ = tokio::time::sleep_until(deadline) => {
                    let msg = LanPairMsg::Complete {
                        accepted: false,
                        error: Some("Pairing code expired".into()),
                        device_id: String::new(),
                        name: String::new(),
                        platform: String::new(),
                        routes: Vec::new(),
                    };
                    if let Ok(bytes) = serde_json::to_vec(&msg) {
                        let _ = write_frame(&mut stream, &bytes).await;
                        let _ = stream.shutdown().await;
                        let _ = tokio::time::timeout(Duration::from_millis(500), conn.closed()).await;
                    }
                    break;
                }
                _ = &mut decline_rx => {
                    if let Ok(bytes) = serde_json::to_vec(&LanPairMsg::Declined) {
                        let _ = write_frame(&mut stream, &bytes).await;
                        let _ = stream.shutdown().await;
                        let _ = tokio::time::timeout(Duration::from_millis(500), conn.closed()).await;
                    }
                    break;
                }
                inc = frame_reader.read_frame(&mut stream) => {
                    let Ok(bytes) = inc else {
                        break;
                    };
                    let Ok(LanPairMsg::SpakeA { session_id: sid, msg_a_b64 }) =
                        serde_json::from_slice::<LanPairMsg>(&bytes)
                    else {
                        break;
                    };
                    if sid != session_id {
                        break;
                    }

                    let spake_res = run_spake_responder(
                        &code,
                        &device_id,
                        &client_pubkey,
                        &self.inner.identity.device_id,
                        &self.inner.identity.public_key,
                        &msg_a_b64,
                    );
                    let Ok((shared_key, msg_b_b64)) = spake_res else {
                        attempts = attempts.saturating_add(1);
                        if attempts >= LAN_PAIRING_MAX_ATTEMPTS {
                            let msg = LanPairMsg::Complete {
                                accepted: false,
                                error: Some("Too many incorrect attempts".into()),
                                device_id: String::new(),
                                name: String::new(),
                                platform: String::new(),
                                routes: Vec::new(),
                            };
                            let _ = write_frame(&mut stream, &serde_json::to_vec(&msg)?).await;
                            break;
                        }
                        let retry = LanPairMsg::Retry {
                            attempts_remaining: LAN_PAIRING_MAX_ATTEMPTS - attempts,
                        };
                        let _ = write_frame(&mut stream, &serde_json::to_vec(&retry)?).await;
                        continue;
                    };

                    let mac_b_b64 = compute_confirm_mac_b64(
                        &shared_key,
                        ROLE_RESPONDER,
                        &session_id,
                        &client_pubkey,
                        &self.inner.identity.public_key,
                    );
                    let spake_b = LanPairMsg::SpakeB {
                        msg_b_b64,
                        mac_b_b64,
                    };
                    if write_frame(&mut stream, &serde_json::to_vec(&spake_b)?).await.is_err() {
                        break;
                    }

                    let confirm_bytes = match tokio::time::timeout(
                        Duration::from_secs(10),
                        frame_reader.read_frame(&mut stream),
                    )
                    .await
                    {
                        Ok(Ok(b)) => b,
                        _ => break,
                    };
                    let Ok(LanPairMsg::Confirm { ok, mac_a_b64 }) =
                        serde_json::from_slice::<LanPairMsg>(&confirm_bytes)
                    else {
                        break;
                    };

                    let verified = ok
                        && mac_a_b64.as_deref().is_some_and(|mac| {
                            verify_confirm_mac_b64(
                                &shared_key,
                                ROLE_REQUESTER,
                                &session_id,
                                &client_pubkey,
                                &self.inner.identity.public_key,
                                mac,
                            )
                        });

                    if !verified {
                        attempts = attempts.saturating_add(1);
                        if attempts >= LAN_PAIRING_MAX_ATTEMPTS {
                            let msg = LanPairMsg::Complete {
                                accepted: false,
                                error: Some("Too many incorrect attempts".into()),
                                device_id: String::new(),
                                name: String::new(),
                                platform: String::new(),
                                routes: Vec::new(),
                            };
                            let _ = write_frame(&mut stream, &serde_json::to_vec(&msg)?).await;
                            let _ = stream.shutdown().await;
                            let _ = tokio::time::timeout(Duration::from_millis(500), conn.closed()).await;
                            break;
                        }
                        let retry = LanPairMsg::Retry {
                            attempts_remaining: LAN_PAIRING_MAX_ATTEMPTS - attempts,
                        };
                        if write_frame(&mut stream, &serde_json::to_vec(&retry)?).await.is_err() {
                            break;
                        }
                        continue;
                    }

                    // Code verified with SPAKE2 + mutual key confirmation: persist peer trust!
                    let mut routes: Vec<PeerRoute> = req_routes
                        .clone()
                        .into_iter()
                        .map(|mut r| {
                            r.learned = true;
                            r
                        })
                        .collect();
                    if routes.is_empty() {
                        routes.push(PeerRoute::new(
                            crate::routes::classify_host(&remote_ip.to_string()),
                            remote_ip.to_string(),
                            DEFAULT_PEER_PORT,
                            true,
                        ));
                    }
                    let peer = TrustedPeer {
                        device_id: device_id.clone(),
                        name: display_name.clone(),
                        label: None,
                        platform: platform.clone(),
                        public_key_b64: encode_public_key(&client_pubkey),
                        routes,
                        suppressed_routes: Vec::new(),
                        paired_at_ms: now_ms(),
                        last_seen_ms: Some(now_ms()),
                        enabled: true,
                        access: PeerAccess::Full,
                    };
                    let saved = self.inner.store.upsert_peer(peer)?;
                    // Dismiss the prompt immediately before replying so UI feels instant.
                    {
                        let mut map = lock(&self.inner.incoming_pairings);
                        if map.remove(&session_id).is_some() {
                            self.publish_incoming_pairings_locked(&map);
                        }
                    }
                    self.ensure_supervisor(&saved.device_id);
                    self.publish_snapshots();
                    let _ = self.inner.events_tx.send(PeerEvent::LanPairingCompleted {
                        device_id: saved.device_id.clone(),
                        name: saved.name.clone(),
                    });

                    self.refresh_local_routes().await;
                    let complete = LanPairMsg::Complete {
                        accepted: true,
                        error: None,
                        device_id: self.inner.identity.device_id.clone(),
                        name: self.inner.config.device_name.clone(),
                        platform: self.inner.config.platform.clone(),
                        routes: lock(&self.inner.local_routes).clone(),
                    };
                    write_frame(&mut stream, &serde_json::to_vec(&complete)?).await?;
                    let _ = stream.shutdown().await;
                    let _ = tokio::time::timeout(Duration::from_secs(2), conn.closed()).await;
                    tracing::info!(peer = %saved.device_id, name = %saved.name, "paired new peer device via LAN code");
                    break;
                }
            }
        }
        conn.close("lan-pairing-complete");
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
        let mut paused = self.inner.paused.subscribe();
        let mut path = self.inner.path_online.subscribe();
        // A retry asked for while the OS reports no network still gets one dial.
        let mut forced = false;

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

            // Paused (phone in the background): no links, no dials, until resumed.
            if *paused.borrow_and_update() {
                attempt = 0;
                tokio::select! {
                    _ = stop.cancelled() => return,
                    res = paused.changed() => {
                        if res.is_err() {
                            return;
                        }
                        continue;
                    }
                }
            }

            // Phones always dial out (and never listen): a desktop never dials or probes them.
            let passive = !self.inner.config.mobile && self.is_mobile_peer(&peer);

            // If already connected (either outbound or inbound), monitor & probe better routes.
            let active_opt = lock(&self.inner.active)
                .get(&device_id)
                .filter(|l| !l.conn.is_closed())
                .cloned();
            if let Some(active) = active_opt {
                attempt = 0;
                let periodic = (!passive && self.inner.config.periodic_route_probe)
                    .then_some(better_interval);
                tokio::select! {
                    _ = stop.cancelled() => return,
                    res = paused.changed() => {
                        if res.is_err() {
                            return;
                        }
                    }
                    _ = wake.notified() => {
                        if !passive && !active.conn.is_closed() {
                            let _ = self.maybe_promote_better_route(&peer, &active, &health).await;
                        }
                    }
                    _ = sleep_or_forever(periodic) => {
                        if !active.conn.is_closed() {
                            let _ = self.maybe_promote_better_route(&peer, &active, &health).await;
                        }
                    }
                }
                continue;
            }

            if passive {
                attempt = 0;
                if self.inner.statuses_tx.borrow().get(&device_id).is_some_and(|s| {
                    !matches!(s, PeerStatus::Offline { .. })
                }) {
                    self.set_status(
                        &device_id,
                        PeerStatus::Offline {
                            last_seen_ms: peer.last_seen_ms,
                            last_error: None,
                        },
                    );
                }
                tokio::select! {
                    _ = stop.cancelled() => return,
                    _ = wake.notified() => continue,
                }
            }

            // No network path (NWPathMonitor): park instead of redialing every route on a
            // timer. Coming back online is a network change, which wakes us with fresh
            // backoffs; an explicit retry still gets one attempt.
            if !*path.borrow_and_update() && !forced {
                attempt = 0;
                self.set_status(
                    &device_id,
                    PeerStatus::Offline {
                        last_seen_ms: peer.last_seen_ms,
                        last_error: Some("no network".into()),
                    },
                );
                tokio::select! {
                    _ = stop.cancelled() => return,
                    res = path.changed() => {
                        if res.is_err() {
                            return;
                        }
                    }
                    res = paused.changed() => {
                        if res.is_err() {
                            return;
                        }
                    }
                    _ = wake.notified() => forced = true,
                }
                continue;
            }
            forced = false;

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
                    if self.is_paused() {
                        conn.close("paused");
                        continue;
                    }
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
                    if self.inner.config.mobile {
                        // Every candidate failed: cool each one down so the next reconnect
                        // skips routes that are dead while others still answer (when all are
                        // cooling, all are dialed). Network changes reset this.
                        let fail_now = Instant::now();
                        let mut map = lock(&health);
                        for r in &candidates {
                            map.entry(r.id.clone()).or_default().record_failure(fail_now);
                        }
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
        let delay = retry_delay(attempt, self.inner.config.retry_max, self.inner.config.mobile);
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
        let mut paused = self.inner.paused.subscribe();
        let mut path = self.inner.path_online.subscribe();
        tokio::select! {
            _ = stop.cancelled() => {}
            _ = wake.notified() => {}
            _ = tokio::time::sleep(delay) => {}
            // Pausing or losing the network ends the wait so the supervisor parks at once.
            _ = paused.changed() => {}
            _ = path.changed() => {}
        }
    }

    async fn maybe_promote_better_route(
        &self,
        peer: &TrustedPeer,
        active: &Arc<ActiveLink>,
        health: &Arc<Mutex<HashMap<String, RouteHealth>>>,
    ) -> bool {
        if self.is_paused() {
            return false;
        }
        let active_is_quic = active.transport == PeerTransport::Quic;
        // Compare like with like: a candidate's RTT is QUIC's path estimate (or the TCP+TLS
        // handshake time), so use QUIC's estimate for a live QUIC link too rather than the
        // app-level ping average, which also carries both sides' scheduling delay.
        let app_rtt = active.rtt_ms.load(Ordering::Relaxed).min(u32::MAX as u64) as u32;
        let active_rtt = if active_is_quic {
            active.conn.quic_rtt_ms().unwrap_or(app_rtt)
        } else {
            app_rtt
        };
        // Skip probing if already on a fast local QUIC route (< 15ms).
        if active_is_quic && active.route_kind.is_local_network() && active_rtt < 15 {
            return false;
        }
        let Ok(pubkey) = peer.public_key() else {
            return false;
        };
        let now = Instant::now();
        let candidates: Vec<PeerRoute> = {
            let map = lock(health);
            peer.routes
                .iter()
                .filter(|r| {
                    let is_same = r.id == active.route_id && active_is_quic;
                    let resting = map
                        .get(&r.id)
                        .is_some_and(|h| h.is_cooled_down(now) || h.probe_deferred(now));
                    !is_same && !resting
                })
                .cloned()
                .collect()
        };
        // A route that reaches the live QUIC link's address is the same path: nothing to win.
        // (Inbound links are named `inbound:<addr>`, so ids alone never matched them.)
        let active_ip = active.conn.remote_addr().ip().to_canonical();
        let mut alternates = Vec::with_capacity(candidates.len());
        for route in candidates {
            if active_is_quic && route_reaches(&route, active_ip).await {
                lock(health).entry(route.id.clone()).or_default().defer_probe(now);
                continue;
            }
            alternates.push(route);
        }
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
                if self.is_paused() {
                    conn.close("paused");
                    return false;
                }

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
                // It works but isn't better: leave it alone for a while (it stays a failover
                // candidate) instead of re-handshaking it on every probe tick forever.
                lock(health)
                    .entry(won_route.id.clone())
                    .or_default()
                    .defer_probe(Instant::now());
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
        if self.is_paused() {
            conn.close("paused");
            return;
        }
        let generation = self.inner.generation_seq.fetch_add(1, Ordering::Relaxed);
        let transport = conn.transport();
        let (ctrl_tx, mut ctrl_rx) = mpsc::channel::<CtrlMessage>(64);
        let rtt_atomic = Arc::new(AtomicU64::new(initial_rtt_ms.unwrap_or(0) as u64));
        let connected_since = now_ms();
        let check_now = Arc::new(Notify::new());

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
            check_now: check_now.clone(),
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
        // For outbound-only peers, never advertise local routes or local previews.
        let peer_allows_inbound = self.allows_inbound_from(&device_id);
        let mut capabilities = zeronium_proto::capabilities::current();
        if self.inner.config.mobile {
            capabilities.push(zeronium_proto::capabilities::PEER_MOBILE_V1.to_string());
        }
        let advertised_routes = if peer_allows_inbound {
            lock(&self.inner.local_routes).clone()
        } else {
            Vec::new()
        };
        let hello = CtrlMessage::Hello {
            device_id: self.inner.identity.device_id.clone(),
            name: self.inner.config.device_name.clone(),
            platform: self.inner.config.platform.clone(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            capabilities,
            routes: advertised_routes,
            heartbeat_ms: Some(duration_ms(self.inner.config.heartbeat_interval)),
        };
        let _ = ctrl_tx.send(hello).await;
        if !self.inner.config.advertise_routes || !peer_allows_inbound {
            // We take no inbound links (or deny inbound access to this peer): have the peer
            // forget routes it learned for us earlier.
            let _ = ctrl_tx.send(CtrlMessage::RoutesUpdate { routes: Vec::new() }).await;
        }
        if peer_allows_inbound {
            let previews = lock(&self.inner.local_previews).clone();
            if !previews.is_empty() {
                let _ = ctrl_tx
                    .send(CtrlMessage::PreviewCatalog { services: previews })
                    .await;
            }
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
        // Read each stream's header inside its spawned task so a slow or aborted stream
        // never stalls or kills the accept loop for the rest of the connection.
        {
            let node = self.clone();
            let peer_id = device_id.clone();
            let stream_conn = conn.clone();
            tokio::spawn(async move {
                loop {
                    match stream_conn.accept_raw_bi().await {
                        Ok(mut stream) => {
                            let node = node.clone();
                            let pid = peer_id.clone();
                            tokio::spawn(async move {
                                let Ok(Ok((kind, tag))) = tokio::time::timeout(
                                    Duration::from_secs(10),
                                    crate::stream::read_stream_header(&mut stream),
                                )
                                .await
                                else {
                                    return;
                                };
                                if kind == StreamKind::Ctrl {
                                    return;
                                }
                                if !node.allows_inbound_from(&pid) {
                                    tracing::warn!(
                                        peer = %pid,
                                        ?kind,
                                        tag = %tag,
                                        "rejected inbound stream from outbound-only peer"
                                    );
                                    let _ = stream.shutdown().await;
                                    return;
                                }
                                let handler = lock(&node.inner.handler).clone();
                                if let Some(handler) = handler {
                                    handler(pid, kind, tag, stream).await;
                                }
                            });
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
            let mut hb = Heartbeat {
                local: node.inner.config.heartbeat_interval,
                peer: None,
            };
            // First ping goes out at once (early RTT sample), as it always did.
            let mut next_ping = tokio::time::Instant::now();
            let mut next_check = next_ping + hb.check_interval();
            let mut liveness_deadline: Option<tokio::time::Instant> = None;
            let mut last_heard = Instant::now();
            let mut ping_nonce = 0u64;
            let mut last_ping: Option<(u64, Instant)> = None;
            let mut frame_reader = FrameReader::new();

            let reason = loop {
                let wake_at = [
                    Some(next_check),
                    hb.i_ping().then_some(next_ping),
                    liveness_deadline,
                ]
                .into_iter()
                .flatten()
                .min()
                .unwrap_or(next_check);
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
                            liveness_deadline = None;
                            let Ok(msg) = serde_json::from_slice::<CtrlMessage>(&bytes) else {
                                continue;
                            };
                            match msg {
                                CtrlMessage::Hello { name, platform, routes, capabilities, heartbeat_ms, .. } => {
                                    let cap_set: HashSet<String> = capabilities.iter().cloned().collect();
                                    if cap_set.contains(zeronium_proto::capabilities::PEER_MOBILE_V1) {
                                        lock(&node.inner.mobile_peers).insert(peer_id.clone());
                                    }
                                    lock(&node.inner.peer_capabilities)
                                        .insert(peer_id.clone(), cap_set);
                                    let peer_hb = heartbeat_ms
                                        .filter(|ms| *ms > 0)
                                        .map(|ms| Duration::from_millis(u64::from(ms)));
                                    if peer_hb != hb.peer {
                                        hb.peer = peer_hb;
                                        next_check = tokio::time::Instant::now() + hb.check_interval();
                                        tracing::debug!(
                                            peer = %peer_id,
                                            ping = hb.i_ping(),
                                            interval_ms = duration_ms(hb.ping_interval()),
                                            silence_ms = duration_ms(hb.silence_limit()),
                                            "peer heartbeat negotiated"
                                        );
                                    }
                                    if !routes.is_empty() {
                                        lock(&node.inner.last_advertised_routes)
                                            .insert(peer_id.clone(), routes.clone());
                                        if let Ok(Some(updated)) = node.inner.store.merge_learned_routes(
                                            &peer_id,
                                            &routes,
                                            Some(&name),
                                            Some(&platform),
                                        ) {
                                            let _ = node.inner.events_tx.send(PeerEvent::RoutesLearned {
                                                device_id: peer_id.clone(),
                                                routes: updated.routes,
                                            });
                                            node.publish_snapshots();
                                        }
                                    }
                                }
                                CtrlMessage::RoutesUpdate { routes } => {
                                    lock(&node.inner.last_advertised_routes)
                                        .insert(peer_id.clone(), routes.clone());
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
                                    if !node.allows_inbound_from(&peer_id) {
                                        tracing::warn!(
                                            peer = %peer_id,
                                            chat = %chat_id,
                                            "ignored WakeDoc control message from outbound-only peer"
                                        );
                                        continue;
                                    }
                                    let _ = node.inner.events_tx.send(PeerEvent::WakeDoc {
                                        device_id: peer_id.clone(),
                                        chat_id,
                                    });
                                }
                                CtrlMessage::Migrate { reason } => {
                                    tracing::debug!(peer = %peer_id, %reason, "peer signaled graceful route migration");
                                }
                                CtrlMessage::Unpair => {
                                    tracing::info!(peer = %peer_id, "remote peer unpaired this device; removing locally");
                                    let _ = node.remove_peer_internal(&peer_id, false);
                                    let _ = node.inner.events_tx.send(PeerEvent::PeerUnpaired {
                                        device_id: peer_id.clone(),
                                    });
                                    break "peer-unpaired".to_string();
                                }
                            }
                        }
                        Err(err) => break format!("ctrl-read-failed: {err}"),
                    },
                    _ = check_now.notified() => {
                        if liveness_deadline.is_none() {
                            let now = tokio::time::Instant::now();
                            liveness_deadline = Some(now + LIVENESS_DEADLINE);
                            if hb.i_ping() {
                                next_ping = now + hb.ping_interval();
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
                    _ = tokio::time::sleep_until(wake_at) => {
                        let now = tokio::time::Instant::now();
                        if liveness_deadline.is_some_and(|due| now >= due) {
                            break "liveness-timeout".to_string();
                        }
                        if last_heard.elapsed() > hb.silence_limit() {
                            break "heartbeat-timeout".to_string();
                        }
                        if now >= next_check {
                            next_check = now + hb.check_interval();
                        }
                        if hb.i_ping() && now >= next_ping {
                            next_ping = now + hb.ping_interval();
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
            if removed_current && node.inner.store.get(&peer_id).is_some() {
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

    fn prefer_ipv4(&self) -> bool {
        self.inner
            .quic_endpoint
            .as_ref()
            .and_then(|ep| ep.local_addr().ok())
            .map(|a| a.is_ipv4())
            .unwrap_or_else(|| self.inner.config.listen_addr.is_ipv4())
    }

    fn quic_compatible_with(&self, addr: SocketAddr) -> bool {
        if self.inner.config.disable_quic {
            return false;
        }
        let Some(ep) = &self.inner.quic_endpoint else {
            return false;
        };
        ep.local_addr()
            .map(|local| local.is_ipv4() == addr.is_ipv4())
            .unwrap_or(true)
    }

    fn prioritize_resolved_addrs(&self, addrs: Vec<SocketAddr>) -> Vec<SocketAddr> {
        let prefer_v4 = self.prefer_ipv4();
        let mut primary = Vec::new();
        let mut fallback = Vec::new();
        for addr in addrs {
            let bucket = if addr.is_ipv4() == prefer_v4 {
                &mut primary
            } else {
                &mut fallback
            };
            if !bucket.contains(&addr) {
                bucket.push(addr);
            }
        }
        primary.extend(fallback);
        primary.truncate(6);
        primary
    }

    async fn dial_single_route(
        &self,
        route: &PeerRoute,
        expected_pubkey: [u8; 32],
        alpn: &[u8],
    ) -> anyhow::Result<PeerConnection> {
        let host_port = route.socket_host_port();
        let raw_addrs: Vec<SocketAddr> = tokio::time::timeout(
            Duration::from_secs(2),
            tokio::net::lookup_host(&host_port),
        )
        .await
        .map_err(|_| anyhow::anyhow!("DNS lookup timed out for {host_port}"))??
        .collect();
        let addrs = self.prioritize_resolved_addrs(raw_addrs);
        if addrs.is_empty() {
            anyhow::bail!("no IP resolved for {host_port}");
        }

        let clamp_mtu = route.kind.is_tailscale();
        let mut last_err = anyhow::anyhow!("all resolved addresses failed for {host_port}");
        for target_addr in addrs {
            let res = if !self.quic_compatible_with(target_addr) {
                self.dial_tcp_tls(target_addr, expected_pubkey, alpn).await
            } else {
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
            };
            match res {
                Ok(conn) => return Ok(conn),
                Err(err) => last_err = err,
            }
        }
        Err(last_err)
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
                .client_quic_config(
                    expected_pubkey,
                    alpn,
                    clamp_mtu_1200,
                    self.inner.config.client_quic_timers(),
                )?;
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

    async fn dial_unpinned_route(
        &self,
        route: &PeerRoute,
        expected_fingerprint: Option<String>,
        alpn: &[u8],
    ) -> anyhow::Result<(PeerConnection, [u8; 32])> {
        let host_port = route.socket_host_port();
        let raw_addrs: Vec<SocketAddr> = tokio::time::timeout(
            Duration::from_secs(2),
            tokio::net::lookup_host(&host_port),
        )
        .await
        .map_err(|_| anyhow::anyhow!("DNS lookup timed out for {host_port}"))??
        .collect();
        let addrs = self.prioritize_resolved_addrs(raw_addrs);
        if addrs.is_empty() {
            anyhow::bail!("no IP resolved for {host_port}");
        }

        let clamp_mtu = route.kind.is_tailscale();
        let mut last_err = anyhow::anyhow!("all resolved addresses failed for {host_port}");
        for target_addr in addrs {
            let res = if !self.quic_compatible_with(target_addr) {
                self.dial_tcp_tls_unpinned(target_addr, expected_fingerprint.clone(), alpn)
                    .await
            } else {
                let fallback_fp = expected_fingerprint.clone();
                let quic_fut = self.dial_quic_unpinned(
                    target_addr,
                    expected_fingerprint.clone(),
                    alpn,
                    clamp_mtu,
                );
                let tcp_fut = async {
                    tokio::time::sleep(TCP_FALLBACK_DELAY).await;
                    self.dial_tcp_tls_unpinned(target_addr, expected_fingerprint.clone(), alpn)
                        .await
                };
                tokio::pin!(quic_fut);
                tokio::pin!(tcp_fut);

                tokio::select! {
                    q = &mut quic_fut => match q {
                        Ok(res) => Ok(res),
                        Err(_) => self.dial_tcp_tls_unpinned(target_addr, fallback_fp, alpn).await,
                    },
                    t = &mut tcp_fut => match t {
                        Ok(res) => Ok(res),
                        Err(_) => quic_fut.await,
                    }
                }
            };
            match res {
                Ok(res) => return Ok(res),
                Err(err) => last_err = err,
            }
        }
        Err(last_err)
    }

    async fn dial_quic_unpinned(
        &self,
        addr: SocketAddr,
        expected_fingerprint: Option<String>,
        alpn: &[u8],
        clamp_mtu_1200: bool,
    ) -> anyhow::Result<(PeerConnection, [u8; 32])> {
        let endpoint = self
            .inner
            .quic_endpoint
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("QUIC endpoint disabled"))?;
        let client_cfg = self.inner.identity.client_quic_config_unpinned(
            expected_fingerprint,
            alpn,
            clamp_mtu_1200,
            self.inner.config.client_quic_timers(),
        )?;
        let connecting = endpoint.connect_with(client_cfg, addr, "peer.zeronium.local")?;
        let conn = tokio::time::timeout(DIAL_TIMEOUT, connecting)
            .await
            .map_err(|_| anyhow::anyhow!("QUIC handshake timed out to {addr}"))??;
        let pubkey = conn
            .peer_identity()
            .and_then(|id| {
                id.downcast::<Vec<rustls::pki_types::CertificateDer<'static>>>()
                    .ok()
            })
            .and_then(|certs| certs.first().and_then(|c| extract_ed25519_pubkey(c).ok()))
            .ok_or_else(|| anyhow::anyhow!("remote server missing Ed25519 certificate"))?;
        Ok((PeerConnection::Quic { conn, remote: addr }, pubkey))
    }

    async fn dial_tcp_tls_unpinned(
        &self,
        addr: SocketAddr,
        expected_fingerprint: Option<String>,
        alpn: &[u8],
    ) -> anyhow::Result<(PeerConnection, [u8; 32])> {
        let tcp = tokio::time::timeout(DIAL_TIMEOUT, TcpStream::connect(addr))
            .await
            .map_err(|_| anyhow::anyhow!("TCP connect timed out to {addr}"))??;
        let _ = tcp.set_nodelay(true);
        let tls_cfg = self
            .inner
            .identity
            .client_tls_config_unpinned(expected_fingerprint, vec![alpn.to_vec()])?;
        let connector = TlsConnector::from(tls_cfg);
        let server_name = ServerName::try_from("peer.zeronium.local")?;
        let tls = tokio::time::timeout(DIAL_TIMEOUT, connector.connect(server_name, tcp))
            .await
            .map_err(|_| anyhow::anyhow!("TLS handshake timed out to {addr}"))??;
        let pubkey = tls
            .get_ref()
            .1
            .peer_certificates()
            .and_then(|certs| certs.first())
            .and_then(|c| extract_ed25519_pubkey(c).ok())
            .ok_or_else(|| anyhow::anyhow!("remote server missing Ed25519 certificate"))?;
        let mux = TcpMux::new(tls, true);
        Ok((PeerConnection::Tcp { mux, remote: addr }, pubkey))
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

/// Reconnect delay for the `attempt`-th consecutive failure: 250 ms doubling to `max`.
///
/// Dial-out-only nodes (phones) round the retry up to the next 5 s boundary of the wall
/// clock, so supervisors for several desktops that fail together also retry together and
/// the radio wakes once per round instead of once per peer.
fn retry_delay(attempt: u32, max: Duration, align: bool) -> Duration {
    let exp = 1u32 << attempt.saturating_sub(1).min(8);
    let delay = RETRY_BASE.saturating_mul(exp).min(max);
    if !align || delay < RETRY_ALIGN {
        return delay;
    }
    let wall_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let step = RETRY_ALIGN.as_millis();
    let due = wall_ms + delay.as_millis();
    let aligned = due.div_ceil(step) * step;
    delay + Duration::from_millis((aligned - due) as u64)
}

const RETRY_ALIGN: Duration = Duration::from_secs(5);

async fn sleep_or_forever(after: Option<Duration>) {
    match after {
        Some(after) => tokio::time::sleep(after).await,
        None => std::future::pending().await,
    }
}

/// Whether `route` points at `ip` (literal address, or a hostname resolving to it).
async fn route_reaches(route: &PeerRoute, ip: IpAddr) -> bool {
    if let Ok(addr) = route.addr.parse::<IpAddr>() {
        return addr.to_canonical() == ip;
    }
    match tokio::time::timeout(
        Duration::from_secs(2),
        tokio::net::lookup_host(route.socket_host_port()),
    )
    .await
    {
        Ok(Ok(mut addrs)) => addrs.any(|a| a.ip().to_canonical() == ip),
        _ => false,
    }
}

/// The routes this node advertises: discovered interfaces plus configured extras, or a
/// loopback route as a last resort. Dial-out-only nodes advertise nothing.
async fn build_local_routes(config: &PeerNodeConfig, bound_port: u16) -> Vec<PeerRoute> {
    if !config.advertise_routes {
        return Vec::new();
    }
    let mut routes = if config.enable_discovery {
        discover_local_routes(bound_port).await
    } else {
        Vec::new()
    };
    for extra in &config.extra_advertised_routes {
        let mut r = extra.clone();
        if r.port == 0 {
            r = PeerRoute::new(r.kind, r.addr, bound_port, r.learned);
        }
        if !routes.iter().any(|existing| existing.id == r.id) {
            routes.push(r);
        }
    }
    if routes.is_empty() {
        routes.push(PeerRoute::new(RouteKind::Loopback, "127.0.0.1", bound_port, true));
    }
    routes
}

async fn bind_listeners(
    config: &PeerNodeConfig,
    identity: &PeerIdentity,
    store: Arc<PeerStore>,
) -> anyhow::Result<(Option<TcpListener>, u16, Option<quinn::Endpoint>)> {
    if !config.accept_inbound {
        // Dial-out only: a client-only QUIC socket on an ephemeral port, no TCP listener.
        // Nothing can connect in, so stale routes a peer still holds fail at the kernel.
        if config.disable_quic {
            return Ok((None, 0, None));
        }
        let endpoint = quinn::Endpoint::client(SocketAddr::new(config.listen_addr, 0))?;
        let port = endpoint.local_addr()?.port();
        return Ok((None, port, Some(endpoint)));
    }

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
        return Ok((Some(tcp), config.port, quic));
    }

    // Ephemeral port: bind TCP on :0, then bind QUIC UDP on the exact same port (retrying on rare collision).
    for _ in 0..16 {
        let tcp = TcpListener::bind(SocketAddr::new(config.listen_addr, 0)).await?;
        let port = tcp.local_addr()?.port();
        if let Some(cfg) = &server_quic {
            let udp_addr = SocketAddr::new(config.listen_addr, port);
            if let Ok(ep) = quinn::Endpoint::server(cfg.clone(), udp_addr) {
                return Ok((Some(tcp), port, Some(ep)));
            }
            continue;
        }
        return Ok((Some(tcp), port, None));
    }
    anyhow::bail!("could not bind matching TCP and UDP ephemeral peer port")
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// The iOS app calls these from its main thread (NWPath updates, foreground), which
    /// has no Tokio context: they must spawn on the node's runtime, not panic.
    #[test]
    fn sync_entry_points_work_from_a_thread_without_a_runtime() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let mut cfg = PeerNodeConfig::new(dir.path().into(), "ios-1".into(), "iPhone".into(), "ios".into());
        cfg.apply_mobile_profile();
        let node = runtime.block_on(PeerNode::start(cfg)).unwrap();

        let caller = node.clone();
        std::thread::spawn(move || {
            assert!(tokio::runtime::Handle::try_current().is_err());
            caller.notify_network_changed();
            caller.set_path_online(false);
            caller.set_path_online(true);
            caller.send_wake_doc("dev-missing", "chat-1");
            caller.publish_local_previews(Vec::new());
            caller.pause();
            caller.resume();
        })
        .join()
        .expect("sync peer entry points panicked outside a runtime");

        runtime.block_on(async { tokio::time::sleep(NETWORK_CHANGE_COALESCE * 2).await });
        node.shutdown();
    }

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
            label: None,
            platform: "macos".into(),
            public_key_b64: node_b.identity().public_key_b64.clone(),
            routes: vec![PeerRoute::new(RouteKind::LanIp, "192.0.2.55", 27655, false)],
            suppressed_routes: Vec::new(),
            paired_at_ms: now_ms(),
            last_seen_ms: None,
            enabled: true,
            access: PeerAccess::Full,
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
            lan_pair: true,
        });
        assert_eq!(node_a.store().get("dev-b").unwrap().routes.len(), 1);

        // Authentic mDNS announcement (matching pinned fingerprint) heals the route and connects!
        let peer_a = TrustedPeer {
            device_id: "dev-a".into(),
            name: "Laptop".into(),
            label: None,
            platform: "macos".into(),
            public_key_b64: node_a.identity().public_key_b64.clone(),
            routes: vec![],
            suppressed_routes: Vec::new(),
            paired_at_ms: now_ms(),
            last_seen_ms: None,
            enabled: true,
            access: PeerAccess::Full,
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
            lan_pair: true,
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

    #[tokio::test]
    async fn lan_code_pairing_spake2_retry_and_connect() {
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();

        let mut cfg_a = PeerNodeConfig::new(dir_a.path().into(), "dev-a".into(), "imperium".into(), "macos".into());
        cfg_a.listen_addr = IpAddr::V4(Ipv4Addr::LOCALHOST);
        cfg_a.port = 0;
        cfg_a.enable_discovery = false;

        let mut cfg_b = PeerNodeConfig::new(dir_b.path().into(), "dev-b".into(), "empire".into(), "linux".into());
        cfg_b.listen_addr = IpAddr::V4(Ipv4Addr::LOCALHOST);
        cfg_b.port = 0;
        cfg_b.enable_discovery = false;

        let node_a = PeerNode::start(cfg_a).await.unwrap();
        let node_b = PeerNode::start(cfg_b).await.unwrap();

        let mut incoming_b = node_b.watch_incoming_pairings();
        let target = PeerRoute::new(RouteKind::Loopback, "127.0.0.1", node_b.port(), true);

        let outgoing = node_a
            .start_lan_pairing_target(target, Some(node_b.identity().fingerprint.clone()))
            .await
            .expect("start LAN pairing");
        assert_eq!(outgoing.device_id, "dev-b");
        assert_eq!(outgoing.status, OutgoingPairingStatus::WaitingForCode);

        // Device B must expose the 6-digit code prompt.
        let prompt = {
            let cur = incoming_b.borrow().clone();
            if let Some(p) = cur.first().cloned() {
                p
            } else {
                tokio::time::timeout(Duration::from_secs(3), incoming_b.changed())
                    .await
                    .unwrap()
                    .unwrap();
                incoming_b.borrow()[0].clone()
            }
        };
        assert_eq!(prompt.device_id, "dev-a");
        assert_eq!(prompt.name, "imperium");
        assert_eq!(prompt.code.len(), 6);

        // Attempt 1: wrong code must fail cleanly without closing the session.
        let wrong = if prompt.code == "000000" { "111111" } else { "000000" };
        let res1 = node_a
            .submit_lan_pairing_code(&outgoing.session_id, wrong)
            .await
            .expect("wrong code reply");
        assert!(matches!(res1, SubmitCodeOutcome::WrongCode { attempts_remaining: 2 }));

        // Attempt 2: correct code (with formatting space) succeeds and pairs both sides.
        let formatted = format!("{} {}", &prompt.code[..3], &prompt.code[3..]);
        let res2 = node_a
            .submit_lan_pairing_code(&outgoing.session_id, &formatted)
            .await
            .expect("correct code reply");
        assert!(matches!(res2, SubmitCodeOutcome::Paired { ref peer } if peer.device_id == "dev-b"));

        // Prompt on B should be cleared immediately.
        assert!(node_b.incoming_pairings().is_empty());

        // Both peers must now connect over ALPN_PEER mTLS.
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && !node_a.is_online("dev-b") {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(node_a.is_online("dev-b"), "expected node_a to connect after LAN code pairing");
        assert!(node_b.store().get("dev-a").is_some(), "expected node_b to persist node_a");

        // Test learned-route suppression + restoration!
        let learned_id = node_a.store().get("dev-b").unwrap().routes[0].id.clone();
        node_a.remove_peer_route("dev-b", &learned_id).unwrap();
        assert!(
            node_a
                .store()
                .get("dev-b")
                .unwrap()
                .suppressed_routes
                .contains(&learned_id)
        );
        // Re-advertising the deleted route via merge_learned_routes must NOT resurrect it.
        let adv = vec![PeerRoute::new(RouteKind::Loopback, "127.0.0.1", node_b.port(), true)];
        let merged = node_a
            .store()
            .merge_learned_routes("dev-b", &adv, None, None)
            .unwrap()
            .unwrap();
        assert!(
            !merged.routes.iter().any(|r| r.id == learned_id),
            "suppressed route should not reappear on merge"
        );
        // Resetting peer routes restores suppressed routes cleanly.
        node_a.reset_peer_routes("dev-b").unwrap();
        assert!(node_a.store().get("dev-b").unwrap().suppressed_routes.is_empty());

        node_a.shutdown();
        node_b.shutdown();
    }

    #[tokio::test]
    async fn lan_code_pairing_decline_cancel_and_disabled() {
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();

        let mut cfg_a = PeerNodeConfig::new(dir_a.path().into(), "dev-a".into(), "A".into(), "macos".into());
        cfg_a.listen_addr = IpAddr::V4(Ipv4Addr::LOCALHOST);
        cfg_a.port = 0;
        cfg_a.enable_discovery = false;

        let mut cfg_b = PeerNodeConfig::new(dir_b.path().into(), "dev-b".into(), "B".into(), "linux".into());
        cfg_b.listen_addr = IpAddr::V4(Ipv4Addr::LOCALHOST);
        cfg_b.port = 0;
        cfg_b.enable_discovery = false;

        let node_a = PeerNode::start(cfg_a).await.unwrap();
        let node_b = PeerNode::start(cfg_b).await.unwrap();
        let target = PeerRoute::new(RouteKind::Loopback, "127.0.0.1", node_b.port(), true);

        // 1. Decline on B notifies A immediately.
        let mut out_rx = node_a.watch_outgoing_pairing();
        let out = node_a
            .start_lan_pairing_target(target.clone(), None)
            .await
            .unwrap();
        assert!(node_b.decline_incoming_pairing(&out.session_id));
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if out_rx
                .borrow()
                .as_ref()
                .is_some_and(|s| s.status == OutgoingPairingStatus::Declined)
            {
                break;
            }
            let _ = tokio::time::timeout(Duration::from_millis(50), out_rx.changed()).await;
        }
        assert_eq!(
            out_rx.borrow().as_ref().map(|s| s.status),
            Some(OutgoingPairingStatus::Declined)
        );
        assert!(node_b.incoming_pairings().is_empty());

        // 2. Cancel on A dismisses prompt on B immediately.
        let out2 = node_a
            .start_lan_pairing_target(target.clone(), None)
            .await
            .unwrap();
        assert_eq!(node_b.incoming_pairings().len(), 1);
        assert!(node_a.cancel_lan_pairing(&out2.session_id));
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && !node_b.incoming_pairings().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(node_b.incoming_pairings().is_empty(), "expected cancel on A to clear prompt on B");

        // 3. Disabled LAN pairing (e.g. iOS) rejects ALPN_PAIR_LAN cleanly.
        let dir_ios = tempfile::tempdir().unwrap();
        let mut cfg_ios = PeerNodeConfig::new(dir_ios.path().into(), "dev-ios".into(), "iPhone".into(), "ios".into());
        cfg_ios.listen_addr = IpAddr::V4(Ipv4Addr::LOCALHOST);
        cfg_ios.port = 0;
        cfg_ios.enable_discovery = false;
        cfg_ios.enable_lan_pairing = false;
        let node_ios = PeerNode::start(cfg_ios).await.unwrap();
        let ios_target = PeerRoute::new(RouteKind::Loopback, "127.0.0.1", node_ios.port(), true);
        let err = node_a
            .start_lan_pairing_target(ios_target, None)
            .await
            .expect_err("iOS / disabled node must reject LAN code pairing");
        assert!(err.to_string().contains("not enabled"));

        node_a.shutdown();
        node_b.shutdown();
        node_ios.shutdown();
    }

    #[tokio::test]
    async fn unpair_syncs_online_offline_and_allows_clean_repair() {
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();

        let make_cfg = |dir: &std::path::Path, id: &str, name: &str| {
            let mut cfg = PeerNodeConfig::new(dir.to_path_buf(), id.into(), name.into(), "macos".into());
            cfg.listen_addr = IpAddr::V4(Ipv4Addr::LOCALHOST);
            cfg.port = 0;
            cfg.enable_discovery = false;
            cfg
        };

        let node_a = PeerNode::start(make_cfg(dir_a.path(), "dev-a", "imperium")).await.unwrap();
        let node_b = PeerNode::start(make_cfg(dir_b.path(), "dev-b", "empire")).await.unwrap();

        // 1. Pair A <-> B and wait until both are online.
        let bundle = node_b.create_pairing(None, None).await.unwrap();
        node_a.redeem_pairing(&bundle).await.unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && (!node_a.is_online("dev-b") || !node_b.is_online("dev-a")) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(node_a.is_online("dev-b") && node_b.is_online("dev-a"));

        // 2. Online unpair: A calls unpair_peer(B) -> B removes A automatically!
        let mut events_b = node_b.subscribe_events();
        assert!(node_a.unpair_peer("dev-b").await.unwrap());
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && node_b.store().get("dev-a").is_some() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(node_a.store().get("dev-b").is_none());
        assert!(node_b.store().get("dev-a").is_none(), "B should auto-unpair A when A unpairs online");

        let mut saw_unpaired_event = false;
        while let Ok(ev) = events_b.try_recv() {
            if matches!(ev, PeerEvent::PeerUnpaired { ref device_id } if device_id == "dev-a") {
                saw_unpaired_event = true;
            }
        }
        assert!(saw_unpaired_event, "expected PeerEvent::PeerUnpaired on B");

        // 3. Re-pair A <-> B cleanly (clears unpaired_pubkeys).
        let bundle2 = node_b.create_pairing(None, None).await.unwrap();
        node_a.redeem_pairing(&bundle2).await.unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && (!node_a.is_online("dev-b") || !node_b.is_online("dev-a")) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(node_a.is_online("dev-b") && node_b.is_online("dev-a"));

        // 4. Offline unpair: B shuts down, A unpairs B, B restarts and dials A -> B auto-unpairs A!
        let a_port = node_a.port();
        let b_pubkey = node_b.identity().public_key;
        node_b.shutdown();
        tokio::time::sleep(Duration::from_millis(50)).await;

        assert!(node_a.unpair_peer("dev-b").await.unwrap());
        assert!(node_a.store().is_unpaired_pubkey(&b_pubkey));

        let node_b2 = PeerNode::start(make_cfg(dir_b.path(), "dev-b", "empire")).await.unwrap();
        // Ensure B has A's current port in its routes so it dials A immediately.
        let _ = node_b2.add_peer_route(
            "dev-a",
            PeerRoute::new(RouteKind::Loopback, "127.0.0.1", a_port, false),
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && node_b2.store().get("dev-a").is_some() {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(
            node_b2.store().get("dev-a").is_none(),
            "B should auto-unpair A upon reconnecting after offline unpair"
        );

        node_a.shutdown();
        node_b2.shutdown();
    }

    #[tokio::test]
    async fn nonblocking_accept_stream_survives_stalled_stream_header() {
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();

        let make_cfg = |dir: &std::path::Path, id: &str, name: &str| {
            let mut cfg = PeerNodeConfig::new(dir.to_path_buf(), id.into(), name.into(), "macos".into());
            cfg.listen_addr = IpAddr::V4(Ipv4Addr::LOCALHOST);
            cfg.port = 0;
            cfg.enable_discovery = false;
            cfg.disable_quic = true;
            cfg
        };

        let node_a = PeerNode::start(make_cfg(dir_a.path(), "dev-a", "A")).await.unwrap();
        let node_b = PeerNode::start(make_cfg(dir_b.path(), "dev-b", "B")).await.unwrap();

        node_b.set_stream_handler(Arc::new(|_peer, _kind, _tag, mut stream| {
            Box::pin(async move {
                if let Ok(frame) = read_frame(&mut stream).await {
                    let _ = write_frame(&mut stream, &frame).await;
                }
            })
        }));

        let bundle = node_b.create_pairing(None, None).await.unwrap();
        node_a.redeem_pairing(&bundle).await.unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && (!node_a.is_online("dev-b") || !node_b.is_online("dev-a")) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(node_a.is_online("dev-b") && node_b.is_online("dev-a"));

        // Open a raw bi stream on the active connection and NEVER send its stream header.
        let conn = lock(&node_a.inner.active)
            .get("dev-b")
            .unwrap()
            .conn
            .clone();
        let _stalled = conn.open_raw_bi().await.unwrap();

        // A real Rpc stream opened right after must still be accepted and served immediately!
        let mut rpc = tokio::time::timeout(
            Duration::from_secs(2),
            node_a.open_stream("dev-b", StreamKind::Rpc, ""),
        )
        .await
        .expect("accept loop must not stall on an unheaded stream")
        .unwrap();
        write_frame(&mut rpc, b"still-alive").await.unwrap();
        let reply = tokio::time::timeout(Duration::from_secs(2), read_frame(&mut rpc))
            .await
            .expect("rpc reply timed out")
            .unwrap();
        assert_eq!(reply, b"still-alive");

        node_a.shutdown();
        node_b.shutdown();
    }

    // ---- Mobile transport profile ------------------------------------------------------

    fn local_cfg(dir: &std::path::Path, id: &str, name: &str, platform: &str) -> PeerNodeConfig {
        let mut cfg = PeerNodeConfig::new(dir.to_path_buf(), id.into(), name.into(), platform.into());
        cfg.listen_addr = IpAddr::V4(Ipv4Addr::LOCALHOST);
        cfg.port = 0;
        cfg.enable_discovery = false;
        cfg
    }

    fn phone_cfg(dir: &std::path::Path, id: &str) -> PeerNodeConfig {
        let mut cfg = local_cfg(dir, id, "iPhone", "ios");
        cfg.apply_mobile_profile();
        cfg
    }

    async fn wait_until(what: &str, mut cond: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(8);
        while Instant::now() < deadline {
            if cond() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("timed out waiting for: {what}");
    }

    #[test]
    fn heartbeat_negotiation_covers_every_old_and_new_pairing() {
        let s = Duration::from_secs;
        // New desktop <-> new desktop: both ping every 5 s, 15 s silence, as before.
        let hb = Heartbeat { local: s(5), peer: Some(s(5)) };
        assert!(hb.i_ping());
        assert_eq!((hb.ping_interval(), hb.silence_limit(), hb.check_interval()), (s(5), s(15), s(5)));
        // New desktop <-> old peer (no heartbeat advertised): unchanged 5 s / 15 s.
        let hb = Heartbeat { local: s(5), peer: None };
        assert!(hb.i_ping());
        assert_eq!((hb.ping_interval(), hb.silence_limit(), hb.check_interval()), (s(5), s(15), s(5)));
        // New desktop facing a new phone: it only answers; silence allowed for 3 phone beats.
        let hb = Heartbeat { local: s(5), peer: Some(MOBILE_HEARTBEAT) };
        assert!(!hb.i_ping());
        assert_eq!((hb.silence_limit(), hb.check_interval()), (s(60), s(20)));
        // New phone facing a new desktop: one ping every 20 s, 60 s silence.
        let hb = Heartbeat { local: MOBILE_HEARTBEAT, peer: Some(s(5)) };
        assert!(hb.i_ping());
        assert_eq!((hb.ping_interval(), hb.silence_limit(), hb.check_interval()), (s(20), s(60), s(20)));
        // New phone facing an old desktop (which still pings every 5 s): the phone pings at
        // 20 s, answers the desktop's pings, and still notices silence after 15 s.
        let hb = Heartbeat { local: MOBILE_HEARTBEAT, peer: None };
        assert!(hb.i_ping());
        assert_eq!((hb.ping_interval(), hb.silence_limit(), hb.check_interval()), (s(20), s(15), s(5)));
    }

    #[test]
    fn hello_heartbeat_field_round_trips_with_older_builds() {
        // What a build from before `heartbeat_ms` understands.
        #[derive(Deserialize)]
        #[serde(tag = "type", rename_all = "camelCase")]
        enum OldCtrl {
            Hello {
                device_id: String,
                #[serde(default)]
                capabilities: Vec<String>,
            },
        }
        let new_hello = CtrlMessage::Hello {
            device_id: "phone".into(),
            name: "iPhone".into(),
            platform: "ios".into(),
            version: "0".into(),
            capabilities: vec![zeronium_proto::capabilities::PEER_MOBILE_V1.into()],
            routes: Vec::new(),
            heartbeat_ms: Some(20_000),
        };
        let json = serde_json::to_string(&new_hello).unwrap();
        assert!(json.contains("\"heartbeat_ms\":20000"), "{json}");
        let OldCtrl::Hello { device_id, capabilities } = serde_json::from_str(&json).unwrap();
        assert_eq!(device_id, "phone");
        assert_eq!(capabilities.len(), 1);

        // An older peer's Hello has no heartbeat: parsed as None (legacy 5 s pinger).
        let old_json = r#"{"type":"hello","device_id":"mac","name":"Mac","platform":"macos","version":"0"}"#;
        match serde_json::from_str::<CtrlMessage>(old_json).unwrap() {
            CtrlMessage::Hello { heartbeat_ms, capabilities, routes, .. } => {
                assert_eq!(heartbeat_ms, None);
                assert!(capabilities.is_empty() && routes.is_empty());
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn retry_backoff_keeps_desktop_schedule_and_caps_phones_at_a_minute() {
        let desktop: Vec<u64> = (1..=10)
            .map(|a| retry_delay(a, RETRY_MAX, false).as_millis() as u64)
            .collect();
        assert_eq!(desktop, vec![250, 500, 1000, 2000, 4000, 8000, 16000, 30000, 30000, 30000]);
        for attempt in 1..=12 {
            let d = retry_delay(attempt, MOBILE_RETRY_MAX, true);
            let plain = retry_delay(attempt, MOBILE_RETRY_MAX, false);
            assert!(d >= plain && d < plain + RETRY_ALIGN, "attempt {attempt}: {d:?} vs {plain:?}");
            assert!(d <= MOBILE_RETRY_MAX + RETRY_ALIGN);
        }
        assert_eq!(retry_delay(12, MOBILE_RETRY_MAX, false), MOBILE_RETRY_MAX);
    }

    #[test]
    fn not_faster_probe_defers_probing_but_keeps_route_for_failover() {
        let now = Instant::now();
        let mut h = RouteHealth::default();
        h.record_success(40);
        h.defer_probe(now);
        assert!(h.probe_deferred(now + Duration::from_secs(59)));
        assert!(!h.probe_deferred(now + Duration::from_secs(61)));
        h.defer_probe(now);
        assert!(h.probe_deferred(now + Duration::from_secs(119)));
        for _ in 0..10 {
            h.defer_probe(now);
        }
        assert!(!h.probe_deferred(now + crate::routes::PROBE_DEFER_MAX + Duration::from_secs(1)));
        // Deferred, not failed: still dialed on reconnect.
        assert!(!h.is_cooled_down(now));
        let route = PeerRoute::new(RouteKind::TailscaleIp, "100.100.1.1", 27655, false);
        let health = Mutex::new(HashMap::from([(route.id.clone(), h.clone())]));
        assert_eq!(
            select_dial_candidates(std::slice::from_ref(&route), &health, now),
            vec![route]
        );
        // A network change gives it a fresh chance to be probed.
        h.reset_backoff();
        assert!(!h.probe_deferred(now));
    }

    #[tokio::test]
    async fn phone_dials_out_only_and_survives_drop_pause_and_resume() {
        let dir_phone = tempfile::tempdir().unwrap();
        let dir_desk = tempfile::tempdir().unwrap();
        let phone = PeerNode::start(phone_cfg(dir_phone.path(), "phone")).await.unwrap();
        let desk = PeerNode::start(local_cfg(dir_desk.path(), "desk", "Desk", "macos"))
            .await
            .unwrap();

        // No listener and nothing advertised on the phone.
        assert!(phone.local_info().routes.is_empty());
        assert!(
            TcpStream::connect(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), phone.port()))
                .await
                .is_err(),
            "a dial-out-only node must not accept TCP"
        );

        let bundle = desk.create_pairing(None, None).await.unwrap();
        phone.redeem_pairing(&bundle).await.unwrap();
        wait_until("phone <-> desk online", || phone.is_online("desk") && desk.is_online("phone")).await;
        assert!(desk.peer_is_mobile("phone"));
        assert!(!phone.peer_is_mobile("desk"));
        // The desktop holds no routes it could dial the phone on.
        assert!(desk.store().get("phone").unwrap().routes.is_empty());

        // A healthy link passes a liveness check.
        phone.check_links();
        tokio::time::sleep(LIVENESS_DEADLINE + Duration::from_millis(300)).await;
        assert!(phone.is_online("desk"), "live link must survive a liveness check");

        // The desktop drops the link: only the phone redials, and it does so on its own.
        desk.drop_active_connection("phone");
        wait_until("phone redials the desktop", || phone.is_online("desk") && desk.is_online("phone")).await;

        // Pause closes every link and stops dialing.
        phone.pause();
        assert!(phone.is_paused());
        wait_until("links closed on pause", || !phone.is_online("desk") && !desk.is_online("phone")).await;
        tokio::time::sleep(Duration::from_millis(800)).await;
        assert!(!phone.is_online("desk"), "a paused phone must not redial");

        // Resume redials at once.
        phone.resume();
        wait_until("phone back online after resume", || phone.is_online("desk") && desk.is_online("phone")).await;

        phone.shutdown();
        desk.shutdown();
    }

    #[tokio::test]
    async fn desktop_never_dials_a_mobile_peer_even_when_it_listens() {
        // An older iOS build listens and advertises a route; a desktop still must not dial it.
        let dir_phone = tempfile::tempdir().unwrap();
        let dir_desk = tempfile::tempdir().unwrap();
        let phone = PeerNode::start(local_cfg(dir_phone.path(), "old-phone", "iPhone", "ios"))
            .await
            .unwrap();
        let desk = PeerNode::start(local_cfg(dir_desk.path(), "desk", "Desk", "macos"))
            .await
            .unwrap();

        let bundle = desk.create_pairing(None, None).await.unwrap();
        phone.redeem_pairing(&bundle).await.unwrap();
        wait_until("online", || phone.is_online("desk") && desk.is_online("old-phone")).await;
        assert!(!desk.store().get("old-phone").unwrap().routes.is_empty(), "desk knows a dialable route");

        // Take away the phone's only way to dial back, then cut the link.
        for route in phone.store().get("desk").unwrap().routes {
            phone.remove_peer_route("desk", &route.id).unwrap();
        }
        wait_until("link down", || !phone.is_online("desk") && !desk.is_online("old-phone")).await;
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert!(!desk.is_online("old-phone"), "desktop must not dial a phone");
        assert!(matches!(desk.status("old-phone"), PeerStatus::Offline { .. }));

        phone.shutdown();
        desk.shutdown();
    }

    #[tokio::test]
    async fn phone_parks_while_the_network_path_is_down() {
        let dir_phone = tempfile::tempdir().unwrap();
        let dir_desk = tempfile::tempdir().unwrap();
        let phone = PeerNode::start(phone_cfg(dir_phone.path(), "phone")).await.unwrap();
        let desk = PeerNode::start(local_cfg(dir_desk.path(), "desk", "Desk", "macos"))
            .await
            .unwrap();
        let bundle = desk.create_pairing(None, None).await.unwrap();
        phone.redeem_pairing(&bundle).await.unwrap();
        wait_until("online", || phone.is_online("desk")).await;

        phone.set_path_online(false);
        desk.drop_active_connection("phone");
        wait_until("phone notices the drop", || !phone.is_online("desk")).await;
        tokio::time::sleep(Duration::from_millis(800)).await;
        assert!(!phone.is_online("desk"), "no redial without a network path");
        assert!(matches!(
            phone.status("desk"),
            PeerStatus::Offline { last_error: Some(ref e), .. } if e == "no network"
        ));

        phone.set_path_online(true);
        wait_until("redial once the path is back", || phone.is_online("desk")).await;

        phone.shutdown();
        desk.shutdown();
    }

    #[tokio::test]
    async fn outbound_only_peer_allows_outbound_streams_and_blocks_all_inbound_and_leaks() {
        let dir_ctrl = tempfile::tempdir().unwrap();
        let dir_work = tempfile::tempdir().unwrap();

        let ctrl = PeerNode::start(local_cfg(dir_ctrl.path(), "ctrl", "Imperium", "macos"))
            .await
            .unwrap();
        let work = PeerNode::start(local_cfg(dir_work.path(), "work-1", "Work-1", "linux"))
            .await
            .unwrap();

        let ctrl_inbound_hits = Arc::new(AtomicU64::new(0));
        let hits_clone = ctrl_inbound_hits.clone();
        ctrl.set_stream_handler(Arc::new(move |_peer, _kind, _tag, mut stream| {
            let hits = hits_clone.clone();
            Box::pin(async move {
                hits.fetch_add(1, Ordering::SeqCst);
                let _ = write_frame(&mut stream, b"LEAKED").await;
            })
        }));
        work.set_stream_handler(Arc::new(|_peer, _kind, _tag, mut stream| {
            Box::pin(async move {
                if let Ok(frame) = read_frame(&mut stream).await {
                    let _ = write_frame(&mut stream, &frame).await;
                }
            })
        }));

        // Controller has a local preview that must NEVER leak to an OutboundOnly worker.
        let make_preview = |id: &str, name: &str, port: u16| PreviewService {
            id: id.into(),
            project_id: "proj-secret".into(),
            project_name: "secret".into(),
            project_cwd: "/secret/project".into(),
            device_id: "ctrl".into(),
            device_name: "Imperium".into(),
            hostname: "secret.localhost".into(),
            name: name.into(),
            port,
            pid: 4242,
            cwd: "/secret/project".into(),
            started_at: 1,
            zeronium_owned: true,
            chat_id: None,
            process: "node".into(),
        };
        ctrl.publish_local_previews(vec![make_preview("ctrl-preview", "secret-app", 3000)]);

        let mut work_events = work.subscribe_events();
        let mut ctrl_events = ctrl.subscribe_events();

        // Worker creates pairing bundle; Controller redeems it in OutboundOnly mode.
        let bundle = work.create_pairing(None, None).await.unwrap();
        let paired = ctrl
            .redeem_pairing_with_access(&bundle, PeerAccess::OutboundOnly)
            .await
            .unwrap();
        assert_eq!(paired.access, PeerAccess::OutboundOnly);
        assert!(!ctrl.allows_inbound_from("work-1"));
        assert!(ctrl.is_outbound_only("work-1"));

        wait_until("ctrl and work online", || ctrl.is_online("work-1") && work.is_online("ctrl")).await;

        // 1. Controller -> Worker stream succeeds.
        let mut s = ctrl
            .open_stream("work-1", StreamKind::Rpc, "")
            .await
            .expect("controller -> worker stream must succeed");
        write_frame(&mut s, b"ping-worker").await.unwrap();
        assert_eq!(read_frame(&mut s).await.unwrap(), b"ping-worker");

        // 2. Worker -> Controller streams of EVERY kind are rejected without invoking handler.
        for kind in [
            StreamKind::Rpc,
            StreamKind::Registry,
            StreamKind::Doc,
            StreamKind::Terminal,
            StreamKind::Preview,
            StreamKind::Blob,
        ] {
            if let Ok(mut rev) = work.open_stream("ctrl", kind, "probe").await {
                let _ = write_frame(&mut rev, b"attempt").await;
                let res = tokio::time::timeout(Duration::from_secs(2), read_frame(&mut rev)).await;
                assert!(
                    matches!(res, Ok(Err(_))),
                    "worker -> controller {:?} stream must be closed/rejected, got {:?}",
                    kind,
                    res
                );
            }
        }
        assert_eq!(
            ctrl_inbound_hits.load(Ordering::SeqCst),
            0,
            "controller stream handler must never be invoked for OutboundOnly peer"
        );

        // 3. Controller never leaked PreviewCatalog or local routes to worker.
        ctrl.publish_local_previews(vec![make_preview("ctrl-preview-2", "secret-app-2", 3001)]);
        // 4. Worker sending CtrlMessage::WakeDoc is ignored by controller.
        work.send_wake_doc("ctrl", "secret-ctrl-chat");
        tokio::time::sleep(Duration::from_millis(250)).await;
        while let Ok(ev) = work_events.try_recv() {
            assert!(
                !matches!(ev, PeerEvent::PreviewCatalog { .. }),
                "worker must never receive controller PreviewCatalog"
            );
        }
        while let Ok(ev) = ctrl_events.try_recv() {
            assert!(
                !matches!(ev, PeerEvent::WakeDoc { .. }),
                "controller must ignore WakeDoc from OutboundOnly worker"
            );
        }
        assert!(
            work.store().get("ctrl").unwrap().routes.is_empty(),
            "controller must clear/withhold routes from OutboundOnly worker"
        );

        // 5. Upgrading to Full drops & reconnects and permits inbound streams; downgrading revokes again.
        ctrl.set_peer_access("work-1", PeerAccess::Full).unwrap();
        wait_until("reconnected in Full mode", || {
            ctrl.is_online("work-1") && work.is_online("ctrl")
        })
        .await;
        let mut rev_ok = work
            .open_stream_waiting("ctrl", StreamKind::Rpc, "", Duration::from_secs(3))
            .await
            .unwrap();
        assert_eq!(read_frame(&mut rev_ok).await.unwrap(), b"LEAKED");
        assert!(ctrl_inbound_hits.load(Ordering::SeqCst) >= 1);

        ctrl.set_peer_access("work-1", PeerAccess::OutboundOnly).unwrap();
        wait_until("reconnected in OutboundOnly mode", || {
            ctrl.is_online("work-1") && work.is_online("ctrl")
        })
        .await;
        let before = ctrl_inbound_hits.load(Ordering::SeqCst);
        if let Ok(mut rev_blocked) = work.open_stream("ctrl", StreamKind::Rpc, "").await {
            assert!(read_frame(&mut rev_blocked).await.is_err());
        }
        assert_eq!(ctrl_inbound_hits.load(Ordering::SeqCst), before);

        ctrl.shutdown();
        work.shutdown();
    }
}

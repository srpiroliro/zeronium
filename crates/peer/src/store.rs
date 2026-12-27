use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64URL;
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};

use crate::identity::{decode_public_key, format_fingerprint};
use crate::routes::{DEFAULT_PEER_PORT, PeerRoute};

const PEERS_FILE: &str = "peers.json";
pub const DEFAULT_PAIRING_TTL: Duration = Duration::from_secs(10 * 60);

/// Direction of trust granted to a paired peer, enforced locally on this device
/// by the peer's authenticated Ed25519 identity.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PeerAccess {
    /// Bidirectional trust (default): both devices can manage and sync with each other.
    #[default]
    Full,
    /// One-way / asymmetric trust: this device can manage and sync from the remote peer,
    /// while the remote peer is denied all inbound access (RPC, docs, blobs, terminals,
    /// previews, and local registry export) to this device.
    OutboundOnly,
}

impl PeerAccess {
    pub fn allows_inbound(self) -> bool {
        matches!(self, Self::Full)
    }

    pub fn is_outbound_only(self) -> bool {
        matches!(self, Self::OutboundOnly)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrustedPeer {
    pub device_id: String,
    /// The name the device announces itself; every `Hello` refreshes it.
    pub name: String,
    /// The name the person gave the device on this one. Shown instead of `name`, and
    /// never overwritten by the device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default)]
    pub platform: String,
    pub public_key_b64: String,
    #[serde(default)]
    pub routes: Vec<PeerRoute>,
    /// Route IDs explicitly removed by the user so auto-discovery (`Hello`/`RoutesUpdate`/mDNS)
    /// will not silently re-add them until manually re-added or reset.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub suppressed_routes: Vec<String>,
    pub paired_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen_ms: Option<i64>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Trust direction enforced by this device for the peer (`full` by default).
    #[serde(default)]
    pub access: PeerAccess,
}

fn default_true() -> bool {
    true
}

impl TrustedPeer {
    pub fn public_key(&self) -> anyhow::Result<[u8; 32]> {
        decode_public_key(&self.public_key_b64)
    }

    pub fn fingerprint(&self) -> String {
        self.public_key()
            .map(|k| format_fingerprint(&k))
            .unwrap_or_else(|_| "INVALID".into())
    }

    /// The person's name for the device when they gave one, else the device's own.
    pub fn shown_name(&self) -> &str {
        self.label.as_deref().unwrap_or(&self.name)
    }

    pub fn allows_inbound(&self) -> bool {
        self.access.allows_inbound()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedPeers {
    version: u32,
    peers: Vec<TrustedPeer>,
    /// Base64url Ed25519 public keys of peers explicitly unpaired by this device, so if
    /// an unpaired peer was offline and later dials back on `ALPN_PEER`, we can deliver
    /// an authenticated `CtrlMessage::Unpair` and keep both sides in sync.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    unpaired_pubkeys: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct PairingGrant {
    pub id: String,
    pub secret: String,
    pub label: Option<String>,
    pub access: PeerAccess,
    pub created_at_ms: i64,
    pub expires_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingBundle {
    pub device_id: String,
    pub name: String,
    pub public_key_b64: String,
    pub fingerprint: String,
    pub secret: String,
    pub routes: Vec<PeerRoute>,
    pub expires_at_ms: i64,
    pub uri: String,
}

impl PairingBundle {
    pub fn build(
        device_id: String,
        name: String,
        public_key: [u8; 32],
        public_key_b64: String,
        secret: String,
        routes: Vec<PeerRoute>,
        expires_at_ms: i64,
    ) -> Self {
        let fingerprint = format_fingerprint(&public_key);
        let route_str = routes
            .iter()
            .map(|r| r.socket_host_port())
            .collect::<Vec<_>>()
            .join(",");
        let uri = format!(
            "zeronium://pair?v=1&d={}&k={}&s={}&n={}&r={}&e={}",
            pct_encode(&device_id),
            pct_encode(&public_key_b64),
            pct_encode(&secret),
            pct_encode(&name),
            pct_encode(&route_str),
            expires_at_ms,
        );
        Self {
            device_id,
            name,
            public_key_b64,
            fingerprint,
            secret,
            routes,
            expires_at_ms,
            uri,
        }
    }

    pub fn parse_uri(raw: &str) -> anyhow::Result<Self> {
        let trimmed = raw.trim();
        let query = trimmed
            .strip_prefix("zeronium://pair?")
            .ok_or_else(|| anyhow::anyhow!("pairing URI must start with `zeronium://pair?`"))?;

        let mut device_id = None;
        let mut public_key_b64 = None;
        let mut secret = None;
        let mut name = None;
        let mut routes_raw = None;
        let mut expires_at_ms = 0i64;

        for pair in query.split('&') {
            if pair.is_empty() {
                continue;
            }
            let Some((k, v)) = pair.split_once('=') else {
                continue;
            };
            let decoded = pct_decode(v)?;
            match k {
                "d" => device_id = Some(decoded),
                "k" => public_key_b64 = Some(decoded),
                "s" => secret = Some(decoded),
                "n" => name = Some(decoded),
                "r" => routes_raw = Some(decoded),
                "e" => expires_at_ms = decoded.parse().unwrap_or(0),
                _ => {}
            }
        }

        let device_id = device_id
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow::anyhow!("pairing URI missing device id (`d`)"))?;
        let public_key_b64 = public_key_b64
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow::anyhow!("pairing URI missing public key (`k`)"))?;
        let pubkey = decode_public_key(&public_key_b64)?;
        let secret = secret
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow::anyhow!("pairing URI missing secret (`s`)"))?;
        let name = name.unwrap_or_else(|| device_id.clone());
        let mut routes = Vec::new();
        if let Some(raw_list) = routes_raw {
            for item in raw_list.split(',') {
                let item = item.trim();
                if item.is_empty() {
                    continue;
                }
                if let Ok(route) = PeerRoute::from_addr_str(item, DEFAULT_PEER_PORT, false) {
                    routes.push(route);
                }
            }
        }
        anyhow::ensure!(!routes.is_empty(), "pairing URI contains no valid routes (`r`)");

        Ok(Self {
            device_id,
            name,
            public_key_b64,
            fingerprint: format_fingerprint(&pubkey),
            secret,
            routes,
            expires_at_ms,
            uri: trimmed.to_string(),
        })
    }
}

#[derive(Debug)]
struct StoreState {
    peers: HashMap<String, TrustedPeer>,
    by_pubkey: HashMap<[u8; 32], String>,
    unpaired_pubkeys: std::collections::HashSet<[u8; 32]>,
    grants: HashMap<String, PairingGrant>,
}

#[derive(Debug)]
pub struct PeerStore {
    path: PathBuf,
    state: Mutex<StoreState>,
    persist_gen: Arc<AtomicU64>,
    written_gen: Arc<AtomicU64>,
    io_lock: Arc<Mutex<()>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

impl PeerStore {
    pub fn open(data_dir: &Path) -> anyhow::Result<Self> {
        std::fs::create_dir_all(data_dir)?;
        let path = data_dir.join(PEERS_FILE);
        let mut peers = HashMap::new();
        let mut by_pubkey = HashMap::new();
        let mut unpaired_pubkeys = std::collections::HashSet::new();

        if let Ok(raw) = std::fs::read(&path)
            && let Ok(saved) = serde_json::from_slice::<PersistedPeers>(&raw)
        {
            for peer in saved.peers {
                if let Ok(pk) = peer.public_key() {
                    by_pubkey.insert(pk, peer.device_id.clone());
                    peers.insert(peer.device_id.clone(), peer);
                }
            }
            for pk_b64 in saved.unpaired_pubkeys {
                if let Ok(pk) = decode_public_key(&pk_b64)
                    && !by_pubkey.contains_key(&pk)
                {
                    unpaired_pubkeys.insert(pk);
                }
            }
        }

        Ok(Self {
            path,
            state: Mutex::new(StoreState {
                peers,
                by_pubkey,
                unpaired_pubkeys,
                grants: HashMap::new(),
            }),
            persist_gen: Arc::new(AtomicU64::new(0)),
            written_gen: Arc::new(AtomicU64::new(0)),
            io_lock: Arc::new(Mutex::new(())),
        })
    }

    pub fn list(&self) -> Vec<TrustedPeer> {
        let mut peers: Vec<_> = lock(&self.state).peers.values().cloned().collect();
        peers.sort_by(|a, b| {
            a.shown_name()
                .cmp(b.shown_name())
                .then(a.device_id.cmp(&b.device_id))
        });
        peers
    }

    pub fn get(&self, device_id: &str) -> Option<TrustedPeer> {
        lock(&self.state).peers.get(device_id).cloned()
    }

    pub fn find_by_pubkey(&self, pubkey: &[u8; 32]) -> Option<TrustedPeer> {
        let state = lock(&self.state);
        let id = state.by_pubkey.get(pubkey)?;
        state.peers.get(id).filter(|p| p.enabled).cloned()
    }

    pub fn is_unpaired_pubkey(&self, pubkey: &[u8; 32]) -> bool {
        lock(&self.state).unpaired_pubkeys.contains(pubkey)
    }

    pub fn upsert_peer(&self, mut peer: TrustedPeer) -> anyhow::Result<TrustedPeer> {
        let pk = peer.public_key()?;
        let (rev, snapshot) = {
            let mut state = lock(&self.state);
            if let Some(old) = state.peers.get(&peer.device_id) {
                // Pairing again with a device keeps the name the person gave it.
                if peer.label.is_none() {
                    peer.label = old.label.clone();
                }
                if let Ok(old_pk) = old.public_key() {
                    state.by_pubkey.remove(&old_pk);
                }
            }
            state.unpaired_pubkeys.remove(&pk);
            state.by_pubkey.insert(pk, peer.device_id.clone());
            state.peers.insert(peer.device_id.clone(), peer.clone());
            self.snapshot_locked(&state)
        };
        self.persist_snapshot(rev, snapshot)?;
        Ok(peer)
    }

    pub fn remove_peer(&self, device_id: &str) -> anyhow::Result<bool> {
        self.remove_peer_with_record(device_id, true)
    }

    pub fn remove_peer_with_record(
        &self,
        device_id: &str,
        record_unpaired: bool,
    ) -> anyhow::Result<bool> {
        let (rev, snapshot) = {
            let mut state = lock(&self.state);
            let Some(removed) = state.peers.remove(device_id) else {
                return Ok(false);
            };
            if let Ok(pk) = removed.public_key() {
                state.by_pubkey.remove(&pk);
                if record_unpaired {
                    state.unpaired_pubkeys.insert(pk);
                } else {
                    state.unpaired_pubkeys.remove(&pk);
                }
            }
            self.snapshot_locked(&state)
        };
        self.persist_snapshot(rev, snapshot)?;
        Ok(true)
    }

    pub fn add_route(&self, device_id: &str, route: PeerRoute) -> anyhow::Result<Option<TrustedPeer>> {
        let (updated, rev, snapshot) = {
            let mut state = lock(&self.state);
            let Some(peer) = state.peers.get_mut(device_id) else {
                return Ok(None);
            };
            peer.suppressed_routes.retain(|id| id != &route.id);
            if let Some(existing) = peer.routes.iter_mut().find(|r| r.id == route.id) {
                existing.kind = route.kind;
                if !route.learned {
                    existing.learned = false;
                }
            } else {
                peer.routes.push(route);
                sort_routes(&mut peer.routes);
            }
            let updated = peer.clone();
            let (rev, snapshot) = self.snapshot_locked(&state);
            (updated, rev, snapshot)
        };
        self.persist_snapshot(rev, snapshot)?;
        Ok(Some(updated))
    }

    pub fn remove_route(&self, device_id: &str, route_id: &str) -> anyhow::Result<Option<TrustedPeer>> {
        let (updated, persist) = {
            let mut state = lock(&self.state);
            let Some(peer) = state.peers.get_mut(device_id) else {
                return Ok(None);
            };
            let before = peer.routes.len();
            peer.routes.retain(|r| r.id != route_id);
            if peer.routes.len() == before {
                return Ok(Some(peer.clone()));
            }
            if !peer.suppressed_routes.iter().any(|id| id == route_id) {
                peer.suppressed_routes.push(route_id.to_string());
            }
            let updated = peer.clone();
            let snap = self.snapshot_locked(&state);
            (updated, snap)
        };
        self.persist_snapshot(persist.0, persist.1)?;
        Ok(Some(updated))
    }

    /// Clear all suppressed auto-discovered route IDs for a peer so auto-discovered routes
    /// can be restored.
    /// Give a paired device a name of the person's own on this device. `None` or a blank
    /// name goes back to the name the device announces.
    pub fn set_label(&self, device_id: &str, label: Option<&str>) -> anyhow::Result<Option<TrustedPeer>> {
        let label = label.map(str::trim).filter(|l| !l.is_empty()).map(str::to_string);
        let (updated, persist) = {
            let mut state = lock(&self.state);
            let Some(peer) = state.peers.get_mut(device_id) else {
                return Ok(None);
            };
            if peer.label == label {
                return Ok(Some(peer.clone()));
            }
            peer.label = label;
            let updated = peer.clone();
            let snap = self.snapshot_locked(&state);
            (updated, snap)
        };
        self.persist_snapshot(persist.0, persist.1)?;
        Ok(Some(updated))
    }

    /// Set the local trust direction for a paired device (`full` or `outboundOnly`).
    pub fn set_access(&self, device_id: &str, access: PeerAccess) -> anyhow::Result<Option<TrustedPeer>> {
        let (updated, persist) = {
            let mut state = lock(&self.state);
            let Some(peer) = state.peers.get_mut(device_id) else {
                return Ok(None);
            };
            if peer.access == access {
                return Ok(Some(peer.clone()));
            }
            peer.access = access;
            let updated = peer.clone();
            let snap = self.snapshot_locked(&state);
            (updated, snap)
        };
        self.persist_snapshot(persist.0, persist.1)?;
        Ok(Some(updated))
    }

    pub fn clear_suppressed_routes(&self, device_id: &str) -> anyhow::Result<Option<TrustedPeer>> {
        let (updated, persist) = {
            let mut state = lock(&self.state);
            let Some(peer) = state.peers.get_mut(device_id) else {
                return Ok(None);
            };
            if peer.suppressed_routes.is_empty() {
                return Ok(Some(peer.clone()));
            }
            peer.suppressed_routes.clear();
            let updated = peer.clone();
            let snap = self.snapshot_locked(&state);
            (updated, snap)
        };
        self.persist_snapshot(persist.0, persist.1)?;
        Ok(Some(updated))
    }

    /// Incrementally record a newly discovered route (e.g. from mDNS) without wiping
    /// previously learned routes (such as Tailscale MagicDNS). Returns `true` if added.
    pub fn add_learned_route(&self, device_id: &str, mut route: PeerRoute) -> anyhow::Result<bool> {
        let persist = {
            let mut state = lock(&self.state);
            let Some(peer) = state.peers.get_mut(device_id) else {
                return Ok(false);
            };
            if peer.suppressed_routes.iter().any(|id| id == &route.id) {
                return Ok(false);
            }
            if peer.routes.iter().any(|r| r.id == route.id) {
                return Ok(false);
            }
            route.learned = true;
            peer.routes.push(route);
            sort_routes(&mut peer.routes);
            self.snapshot_locked(&state)
        };
        self.persist_snapshot(persist.0, persist.1)?;
        Ok(true)
    }

    /// Merge dynamically advertised routes from a connected peer while preserving all
    /// manually configured (non-learned) routes, respecting user-suppressed routes,
    /// and removing stale learned ones.
    pub fn merge_learned_routes(
        &self,
        device_id: &str,
        advertised: &[PeerRoute],
        name: Option<&str>,
        platform: Option<&str>,
    ) -> anyhow::Result<Option<TrustedPeer>> {
        let (updated, persist) = {
            let mut state = lock(&self.state);
            let Some(peer) = state.peers.get_mut(device_id) else {
                return Ok(None);
            };
            let mut changed = false;
            if let Some(n) = name.filter(|s| !s.is_empty())
                && peer.name != n
            {
                peer.name = n.to_string();
                changed = true;
            }
            if let Some(p) = platform.filter(|s| !s.is_empty())
                && peer.platform != p
            {
                peer.platform = p.to_string();
                changed = true;
            }

            let mut next: Vec<PeerRoute> = peer
                .routes
                .iter()
                .filter(|r| !r.learned)
                .cloned()
                .collect();
            for adv in advertised {
                if peer.suppressed_routes.iter().any(|id| id == &adv.id) {
                    continue;
                }
                if let Some(existing) = next.iter_mut().find(|r| r.id == adv.id) {
                    if existing.kind != adv.kind {
                        existing.kind = adv.kind;
                    }
                } else {
                    let mut r = adv.clone();
                    r.learned = true;
                    next.push(r);
                }
            }
            sort_routes(&mut next);
            if next != peer.routes {
                peer.routes = next;
                changed = true;
            }
            let updated = peer.clone();
            let persist = changed.then(|| self.snapshot_locked(&state));
            (updated, persist)
        };
        if let Some((rev, snapshot)) = persist {
            self.persist_snapshot(rev, snapshot)?;
        }
        Ok(Some(updated))
    }

    pub fn note_seen(&self, device_id: &str, route_id: &str, rtt_ms: Option<u32>) {
        let persist = {
            let mut state = lock(&self.state);
            let Some(peer) = state.peers.get_mut(device_id) else {
                return;
            };
            let ts = now_ms();
            let should_persist = peer.last_seen_ms.is_none_or(|prev| ts - prev > 30_000);
            peer.last_seen_ms = Some(ts);
            if let Some(rtt) = rtt_ms
                && let Some(route) = peer.routes.iter_mut().find(|r| r.id == route_id)
            {
                route.last_rtt_ms = Some(rtt);
            }
            should_persist.then(|| self.snapshot_locked(&state))
        };
        if let Some((rev, snapshot)) = persist {
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                let path = self.path.clone();
                let io_lock = self.io_lock.clone();
                let persist_gen = self.persist_gen.clone();
                let written_gen = self.written_gen.clone();
                handle.spawn_blocking(move || {
                    let _ = write_snapshot_if_needed(
                        &path,
                        &io_lock,
                        Some(&persist_gen),
                        &written_gen,
                        rev,
                        snapshot,
                    );
                });
            } else {
                let _ = self.persist_snapshot(rev, snapshot);
            }
        }
    }

    pub fn create_grant(&self, ttl: Duration, label: Option<String>) -> anyhow::Result<PairingGrant> {
        self.create_grant_with_access(ttl, label, PeerAccess::Full)
    }

    pub fn create_grant_with_access(
        &self,
        ttl: Duration,
        label: Option<String>,
        access: PeerAccess,
    ) -> anyhow::Result<PairingGrant> {
        let mut secret_bytes = [0u8; 24];
        SystemRandom::new()
            .fill(&mut secret_bytes)
            .map_err(|_| anyhow::anyhow!("random secret generation failed"))?;
        let secret = B64URL.encode(secret_bytes);
        let created = now_ms();
        let grant = PairingGrant {
            id: uuid::Uuid::new_v4().to_string(),
            secret,
            label,
            access,
            created_at_ms: created,
            expires_at_ms: created + ttl.as_millis() as i64,
        };
        let mut state = lock(&self.state);
        prune_expired_grants(&mut state.grants, created);
        state.grants.insert(grant.id.clone(), grant.clone());
        Ok(grant)
    }

    pub fn revoke_grant(&self, id: &str) -> bool {
        lock(&self.state).grants.remove(id).is_some()
    }

    /// Atomically validate and consume a single-use pairing secret.
    pub fn consume_grant(&self, secret: &str) -> Option<PairingGrant> {
        let now = now_ms();
        let mut state = lock(&self.state);
        prune_expired_grants(&mut state.grants, now);
        let found_id = state
            .grants
            .iter()
            .find(|(_, g)| constant_time_eq(g.secret.as_bytes(), secret.as_bytes()))
            .map(|(id, _)| id.clone())?;
        state.grants.remove(&found_id)
    }

    fn snapshot_locked(&self, state: &StoreState) -> (u64, PersistedPeers) {
        let rev = self.persist_gen.fetch_add(1, Ordering::AcqRel) + 1;
        let mut peers: Vec<_> = state.peers.values().cloned().collect();
        peers.sort_by(|a, b| a.device_id.cmp(&b.device_id));
        let mut unpaired_pubkeys: Vec<String> = state
            .unpaired_pubkeys
            .iter()
            .map(crate::identity::encode_public_key)
            .collect();
        unpaired_pubkeys.sort();
        (
            rev,
            PersistedPeers {
                version: 1,
                peers,
                unpaired_pubkeys,
            },
        )
    }

    fn persist_snapshot(&self, rev: u64, snapshot: PersistedPeers) -> anyhow::Result<()> {
        write_snapshot_if_needed(
            &self.path,
            &self.io_lock,
            None,
            &self.written_gen,
            rev,
            snapshot,
        )
    }
}

fn write_snapshot_if_needed(
    path: &Path,
    io_lock: &Mutex<()>,
    skip_if_superseded: Option<&AtomicU64>,
    written_gen: &AtomicU64,
    rev: u64,
    snapshot: PersistedPeers,
) -> anyhow::Result<()> {
    if let Some(latest) = skip_if_superseded
        && latest.load(Ordering::Acquire) != rev
    {
        return Ok(());
    }
    let bytes = serde_json::to_vec_pretty(&snapshot)?;
    let _io = lock(io_lock);
    if written_gen.load(Ordering::Acquire) >= rev {
        return Ok(());
    }
    if let Some(latest) = skip_if_superseded
        && latest.load(Ordering::Acquire) != rev
    {
        return Ok(());
    }
    let tmp = path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&tmp, path)?;
    written_gen.store(rev, Ordering::Release);
    Ok(())
}

fn sort_routes(routes: &mut [PeerRoute]) {
    routes.sort_by_key(|r| (r.kind.priority_rank(), r.learned, r.id.clone()));
}

fn prune_expired_grants(grants: &mut HashMap<String, PairingGrant>, now_ms: i64) {
    grants.retain(|_, g| g.expires_at_ms > now_ms);
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn pct_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b':' | b',' | b'[' | b']') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn pct_decode(s: &str) -> anyhow::Result<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3])?;
            let val = u8::from_str_radix(hex, 16)?;
            out.push(val);
            i += 3;
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    Ok(String::from_utf8(out)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peer(device_id: &str, name: &str, key: u8) -> TrustedPeer {
        TrustedPeer {
            device_id: device_id.into(),
            name: name.into(),
            label: None,
            platform: "ios".into(),
            public_key_b64: crate::identity::encode_public_key(&[key; 32]),
            routes: Vec::new(),
            suppressed_routes: Vec::new(),
            paired_at_ms: 1,
            last_seen_ms: None,
            enabled: true,
            access: PeerAccess::Full,
        }
    }

    #[test]
    fn a_name_given_here_outlasts_hello_repairing_and_restarts() {
        let dir = tempfile::tempdir().unwrap();
        let store = PeerStore::open(dir.path()).unwrap();
        store.upsert_peer(peer("phone", "iPhone", 7)).unwrap();
        assert!(store.set_label("missing", Some("x")).unwrap().is_none());

        let named = store.set_label("phone", Some("  Pocket  ")).unwrap().unwrap();
        assert_eq!(named.shown_name(), "Pocket");
        assert_eq!(named.name, "iPhone", "the device's own name is kept");

        store.merge_learned_routes("phone", &[], Some("iPhone 2"), None).unwrap();
        assert_eq!(store.get("phone").unwrap().shown_name(), "Pocket");
        assert_eq!(store.get("phone").unwrap().name, "iPhone 2");

        store.upsert_peer(peer("phone", "iPhone", 7)).unwrap();
        assert_eq!(store.get("phone").unwrap().shown_name(), "Pocket");

        let reopened = PeerStore::open(dir.path()).unwrap();
        assert_eq!(reopened.get("phone").unwrap().shown_name(), "Pocket");

        let cleared = reopened.set_label("phone", Some("   ")).unwrap().unwrap();
        assert_eq!(cleared.label, None);
        assert_eq!(cleared.shown_name(), "iPhone");
    }

    #[test]
    fn peers_written_without_a_label_still_load() {
        let dir = tempfile::tempdir().unwrap();
        let key = crate::identity::encode_public_key(&[3; 32]);
        let file = format!(
            r#"{{"version":1,"peers":[{{"deviceId":"box","name":"box","publicKeyB64":"{key}","pairedAtMs":1}}]}}"#
        );
        std::fs::write(dir.path().join(PEERS_FILE), file).unwrap();
        let store = PeerStore::open(dir.path()).unwrap();
        let box_peer = store.get("box").unwrap();
        assert_eq!(box_peer.label, None);
        assert_eq!(box_peer.shown_name(), "box");
        assert_eq!(box_peer.access, PeerAccess::Full);
        assert!(box_peer.allows_inbound());
    }

    #[test]
    fn access_mode_persists_across_restarts_and_survives_route_merges() {
        let dir = tempfile::tempdir().unwrap();
        let store = PeerStore::open(dir.path()).unwrap();
        let mut worker = peer("work-1", "work-1", 9);
        worker.access = PeerAccess::OutboundOnly;
        store.upsert_peer(worker).unwrap();
        assert!(store.set_access("missing", PeerAccess::Full).unwrap().is_none());

        assert_eq!(store.get("work-1").unwrap().access, PeerAccess::OutboundOnly);
        assert!(!store.get("work-1").unwrap().allows_inbound());

        store
            .merge_learned_routes("work-1", &[], Some("work-1-renamed"), Some("linux"))
            .unwrap();
        assert_eq!(store.get("work-1").unwrap().access, PeerAccess::OutboundOnly);

        let reopened = PeerStore::open(dir.path()).unwrap();
        assert_eq!(reopened.get("work-1").unwrap().access, PeerAccess::OutboundOnly);

        let upgraded = reopened.set_access("work-1", PeerAccess::Full).unwrap().unwrap();
        assert_eq!(upgraded.access, PeerAccess::Full);
        let reopened2 = PeerStore::open(dir.path()).unwrap();
        assert_eq!(reopened2.get("work-1").unwrap().access, PeerAccess::Full);
    }
}

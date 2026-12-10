//! Active RFC 6762 / DNS-SD mDNS announcer and browser for `_zeronium._udp.local.`.
//!
//! Runs zero-dependency multicast UDP on `224.0.0.251:5353` (with `SO_REUSEADDR` /
//! `SO_REUSEPORT` so it coexists cleanly with macOS mDNSResponder, Linux Avahi, and Windows).
//!
//! Two responsibilities:
//! 1. Surface nearby LAN devices before pairing (`nearby_lan_peers`).
//! 2. Automatically refresh learned `RouteKind::LanIp` addresses for already-paired peers
//!    whose pinned fingerprint matches an incoming announcement (healing DHCP IP changes
//!    and triggering make-before-break promotion when a device returns to the LAN).

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use socket2::{Domain, Protocol, Socket, Type};
use tokio::net::UdpSocket;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

pub const MDNS_SERVICE_TYPE: &str = "_zeronium._udp.local";
pub const MDNS_MULTICAST_V4: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);
pub const MDNS_PORT: u16 = 5353;

const ANNOUNCE_INTERVAL: Duration = Duration::from_secs(30);
const PRUNE_INTERVAL: Duration = Duration::from_secs(15);
const PEER_TTL_MS: i64 = 120_000;

const DNS_TYPE_A: u16 = 1;
const DNS_TYPE_PTR: u16 = 12;
const DNS_TYPE_TXT: u16 = 16;
const DNS_TYPE_SRV: u16 = 33;
const DNS_CLASS_IN: u16 = 1;
const DNS_CLASS_IN_FLUSH: u16 = 0x8001;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredLanPeer {
    pub device_id: String,
    pub name: String,
    pub platform: String,
    pub fingerprint: String,
    pub addr: String,
    pub port: u16,
    pub seen_at_ms: i64,
    #[serde(default)]
    pub lan_pair: bool,
}

#[derive(Debug, Clone)]
pub struct MdnsAnnouncement {
    pub device_id: String,
    pub name: String,
    pub platform: String,
    pub fingerprint: String,
    pub port: u16,
    pub ipv4_addrs: Vec<Ipv4Addr>,
    pub lan_pair: bool,
}

pub type OnPeerDiscovered = Arc<dyn Fn(DiscoveredLanPeer) + Send + Sync>;
pub type OnNearbyChanged = Arc<dyn Fn(Vec<DiscoveredLanPeer>) + Send + Sync>;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

pub struct MdnsService {
    discovered: Arc<Mutex<HashMap<String, DiscoveredLanPeer>>>,
    local: Arc<Mutex<MdnsAnnouncement>>,
    sock: Arc<UdpSocket>,
    target: SocketAddr,
    nudge: Arc<Notify>,
    stop: CancellationToken,
}

impl MdnsService {
    /// Start RFC 6762 mDNS announcing and browsing on `224.0.0.251:5353`.
    /// Never fails `PeerNode` startup: returns `None` if multicast sockets are blocked.
    pub fn start(
        local: MdnsAnnouncement,
        on_discovered: OnPeerDiscovered,
        on_changed: OnNearbyChanged,
        stop: CancellationToken,
    ) -> Option<Self> {
        let target = SocketAddr::V4(SocketAddrV4::new(MDNS_MULTICAST_V4, MDNS_PORT));
        let socket = match bind_multicast_socket(MDNS_MULTICAST_V4, MDNS_PORT, &local.ipv4_addrs) {
            Ok(sock) => sock,
            Err(err) => {
                tracing::debug!(error = %err, "mDNS multicast unavailable; continuing with passive routes");
                return None;
            }
        };
        Some(Self::start_with_socket(
            socket,
            target,
            local,
            on_discovered,
            on_changed,
            stop,
        ))
    }

    /// Start using an explicit bound UDP socket + destination (used in deterministic tests).
    pub fn start_with_socket(
        socket: UdpSocket,
        target: SocketAddr,
        local: MdnsAnnouncement,
        on_discovered: OnPeerDiscovered,
        on_changed: OnNearbyChanged,
        stop: CancellationToken,
    ) -> Self {
        let discovered = Arc::new(Mutex::new(HashMap::new()));
        let local_id = local.device_id.clone();
        let local_shared = Arc::new(Mutex::new(local));
        let nudge = Arc::new(Notify::new());
        let sock = Arc::new(socket);
        let service = Self {
            discovered: discovered.clone(),
            local: local_shared.clone(),
            sock: sock.clone(),
            target,
            nudge: nudge.clone(),
            stop: stop.clone(),
        };

        // Announcer, periodic PTR query, and stale-peer pruner task.
        {
            let sock_tx = sock.clone();
            let nudge_tx = nudge.clone();
            let stop_tx = stop.clone();
            let local_tx = local_shared.clone();
            let discovered_prune = discovered.clone();
            let on_changed_prune = on_changed.clone();
            tokio::spawn(async move {
                let query_pkt = encode_ptr_query(MDNS_SERVICE_TYPE);
                let announce_pkt = encode_announcement(&lock(&local_tx));
                let _ = sock_tx.send_to(&announce_pkt, target).await;
                let _ = sock_tx.send_to(&query_pkt, target).await;

                let mut announce_tick = tokio::time::interval(ANNOUNCE_INTERVAL);
                announce_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                announce_tick.tick().await;

                let mut prune_tick = tokio::time::interval(PRUNE_INTERVAL);
                prune_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                prune_tick.tick().await;

                loop {
                    tokio::select! {
                        _ = stop_tx.cancelled() => break,
                        _ = announce_tick.tick() => {
                            let pkt = encode_announcement(&lock(&local_tx));
                            let _ = sock_tx.send_to(&pkt, target).await;
                            let _ = sock_tx.send_to(&query_pkt, target).await;
                        }
                        _ = prune_tick.tick() => {
                            let changed_list = {
                                let cutoff = now_ms() - PEER_TTL_MS;
                                let mut map = lock(&discovered_prune);
                                let before = map.len();
                                map.retain(|_, p| p.seen_at_ms >= cutoff);
                                (map.len() != before).then(|| sorted_peers(&map))
                            };
                            if let Some(list) = changed_list {
                                on_changed_prune(list);
                            }
                        }
                        _ = nudge_tx.notified() => {
                            let pkt = encode_announcement(&lock(&local_tx));
                            let _ = sock_tx.send_to(&pkt, target).await;
                            let _ = sock_tx.send_to(&query_pkt, target).await;
                        }
                    }
                }
            });
        }

        // Listener task: answer PTR queries and ingest peer announcements/goodbyes.
        {
            let sock_rx = sock;
            let stop_rx = stop;
            let discovered_rx = discovered;
            let local_rx = local_shared;
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                loop {
                    let recv = tokio::select! {
                        _ = stop_rx.cancelled() => break,
                        res = sock_rx.recv_from(&mut buf) => res,
                    };
                    let Ok((len, from)) = recv else {
                        tokio::time::sleep(Duration::from_millis(250)).await;
                        continue;
                    };
                    let packet = &buf[..len];
                    if is_ptr_query_for(packet, MDNS_SERVICE_TYPE) {
                        let pkt = encode_announcement(&lock(&local_rx));
                        let _ = sock_rx.send_to(&pkt, target).await;
                    }
                    match decode_packet(packet, from.ip()) {
                        Some(DecodedPacket::Announce(peer)) => {
                            if peer.device_id == local_id {
                                continue;
                            }
                            let list = {
                                let mut map = lock(&discovered_rx);
                                let cutoff = now_ms() - PEER_TTL_MS;
                                map.retain(|_, p| p.seen_at_ms >= cutoff);
                                map.insert(peer.device_id.clone(), peer.clone());
                                sorted_peers(&map)
                            };
                            on_discovered(peer);
                            on_changed(list);
                        }
                        Some(DecodedPacket::Goodbye { device_id }) => {
                            if device_id == local_id {
                                continue;
                            }
                            let list = {
                                let mut map = lock(&discovered_rx);
                                map.remove(&device_id).map(|_| sorted_peers(&map))
                            };
                            if let Some(list) = list {
                                on_changed(list);
                            }
                        }
                        None => {}
                    }
                }
            });
        }

        service
    }

    pub fn update_announcement(&self, updated: MdnsAnnouncement) {
        *lock(&self.local) = updated;
        self.nudge.notify_one();
    }

    pub fn nudge(&self) {
        self.nudge.notify_one();
    }

    pub fn nearby_peers(&self) -> Vec<DiscoveredLanPeer> {
        let cutoff = now_ms() - PEER_TTL_MS;
        let mut map = lock(&self.discovered);
        map.retain(|_, p| p.seen_at_ms >= cutoff);
        sorted_peers(&map)
    }

    pub fn shutdown(&self) {
        // Send an RFC 6762 TTL=0 goodbye packet so peers disappear immediately on quit.
        let goodbye = encode_goodbye(&lock(&self.local));
        let _ = self.sock.try_send_to(&goodbye, self.target);
        self.stop.cancel();
    }
}

fn sorted_peers(map: &HashMap<String, DiscoveredLanPeer>) -> Vec<DiscoveredLanPeer> {
    let mut list: Vec<DiscoveredLanPeer> = map.values().cloned().collect();
    list.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.device_id.cmp(&b.device_id)));
    list
}

fn bind_multicast_socket(
    group: Ipv4Addr,
    port: u16,
    lan_ipv4_addrs: &[Ipv4Addr],
) -> std::io::Result<UdpSocket> {
    let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    sock.set_reuse_address(true)?;
    #[cfg(unix)]
    let _ = sock.set_reuse_port(true);
    sock.set_nonblocking(true)?;
    sock.bind(&SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port)).into())?;
    let mut joined_any = false;
    for ip in lan_ipv4_addrs {
        if !ip.is_unspecified() && !ip.is_loopback() && sock.join_multicast_v4(&group, ip).is_ok() {
            joined_any = true;
        }
    }
    if !joined_any {
        sock.join_multicast_v4(&group, &Ipv4Addr::UNSPECIFIED)?;
    } else {
        let _ = sock.join_multicast_v4(&group, &Ipv4Addr::UNSPECIFIED);
    }
    let _ = sock.set_multicast_ttl_v4(255);
    let _ = sock.set_multicast_loop_v4(true);
    let std_sock: std::net::UdpSocket = sock.into();
    UdpSocket::from_std(std_sock)
}

fn write_dns_name(out: &mut Vec<u8>, name: &str) {
    for label in name.trim_end_matches('.').split('.') {
        if label.is_empty() {
            continue;
        }
        let bytes = label.as_bytes();
        let len = bytes.len().min(63);
        out.push(len as u8);
        out.extend_from_slice(&bytes[..len]);
    }
    out.push(0);
}

fn read_dns_name(packet: &[u8], offset: &mut usize) -> Option<String> {
    let mut labels = Vec::new();
    let mut pos = *offset;
    let mut jumped = false;
    let mut guard = 0usize;

    loop {
        if pos >= packet.len() || guard > 64 {
            return None;
        }
        guard += 1;
        let len = packet[pos];
        if len == 0 {
            if !jumped {
                *offset = pos + 1;
            }
            break;
        }
        if (len & 0xC0) == 0xC0 {
            if pos + 1 >= packet.len() {
                return None;
            }
            let ptr = (((len & 0x3F) as usize) << 8) | (packet[pos + 1] as usize);
            if !jumped {
                *offset = pos + 2;
                jumped = true;
            }
            pos = ptr;
            continue;
        }
        let l = len as usize;
        pos += 1;
        if pos + l > packet.len() {
            return None;
        }
        labels.push(String::from_utf8_lossy(&packet[pos..pos + l]).into_owned());
        pos += l;
    }

    Some(labels.join("."))
}

pub fn encode_ptr_query(service: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(64);
    // Header: ID=0, Flags=0 (standard query), QDCOUNT=1, AN=0, NS=0, AR=0
    out.extend_from_slice(&[0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
    write_dns_name(&mut out, service);
    out.extend_from_slice(&DNS_TYPE_PTR.to_be_bytes());
    out.extend_from_slice(&DNS_CLASS_IN.to_be_bytes());
    out
}

pub fn is_ptr_query_for(packet: &[u8], service: &str) -> bool {
    if packet.len() < 12 {
        return false;
    }
    let flags = u16::from_be_bytes([packet[2], packet[3]]);
    // QR bit == 0 means query.
    if (flags & 0x8000) != 0 {
        return false;
    }
    let qdcount = u16::from_be_bytes([packet[4], packet[5]]);
    let mut offset = 12;
    for _ in 0..qdcount {
        let Some(name) = read_dns_name(packet, &mut offset) else {
            return false;
        };
        if offset + 4 > packet.len() {
            return false;
        }
        let qtype = u16::from_be_bytes([packet[offset], packet[offset + 1]]);
        offset += 4;
        if qtype == DNS_TYPE_PTR && name.eq_ignore_ascii_case(service) {
            return true;
        }
    }
    false
}

fn sanitize_instance_label(device_id: &str) -> String {
    let clean: String = device_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(48)
        .collect();
    if clean.is_empty() {
        "zeronium".into()
    } else {
        clean
    }
}

pub fn encode_announcement(info: &MdnsAnnouncement) -> Vec<u8> {
    encode_announcement_with_ttl(info, 120)
}

pub fn encode_goodbye(info: &MdnsAnnouncement) -> Vec<u8> {
    encode_announcement_with_ttl(info, 0)
}

fn encode_announcement_with_ttl(info: &MdnsAnnouncement, ttl: u32) -> Vec<u8> {
    let instance_label = sanitize_instance_label(&info.device_id);
    let instance_name = format!("{instance_label}.{MDNS_SERVICE_TYPE}");
    let host_name = format!("{instance_label}.local");

    let ancount: u16 = 3 + (info.ipv4_addrs.len().min(4) as u16);
    let mut out = Vec::with_capacity(256);
    // Header: ID=0, Flags=0x8400 (authoritative response), QD=0, AN=ancount, NS=0, AR=0
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&0x8400u16.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&ancount.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());

    // 1. PTR record: _zeronium._udp.local -> <instance>._zeronium._udp.local
    write_dns_name(&mut out, MDNS_SERVICE_TYPE);
    out.extend_from_slice(&DNS_TYPE_PTR.to_be_bytes());
    out.extend_from_slice(&DNS_CLASS_IN.to_be_bytes());
    out.extend_from_slice(&ttl.to_be_bytes());
    let mut ptr_rdata = Vec::new();
    write_dns_name(&mut ptr_rdata, &instance_name);
    out.extend_from_slice(&(ptr_rdata.len() as u16).to_be_bytes());
    out.extend_from_slice(&ptr_rdata);

    // 2. SRV record: <instance>._zeronium._udp.local -> port + host_name
    write_dns_name(&mut out, &instance_name);
    out.extend_from_slice(&DNS_TYPE_SRV.to_be_bytes());
    out.extend_from_slice(&DNS_CLASS_IN_FLUSH.to_be_bytes());
    out.extend_from_slice(&ttl.to_be_bytes());
    let mut srv_rdata = Vec::new();
    srv_rdata.extend_from_slice(&0u16.to_be_bytes()); // priority
    srv_rdata.extend_from_slice(&0u16.to_be_bytes()); // weight
    srv_rdata.extend_from_slice(&info.port.to_be_bytes());
    write_dns_name(&mut srv_rdata, &host_name);
    out.extend_from_slice(&(srv_rdata.len() as u16).to_be_bytes());
    out.extend_from_slice(&srv_rdata);

    // 3. TXT record with key=value pairs
    let txt_pairs = [
        "v=1".to_string(),
        format!("id={}", info.device_id),
        format!("fp={}", info.fingerprint),
        format!("name={}", info.name),
        format!("plat={}", info.platform),
        format!("lp={}", if info.lan_pair { "1" } else { "0" }),
    ];
    let mut txt_rdata = Vec::new();
    for kv in &txt_pairs {
        let b = kv.as_bytes();
        let len = b.len().min(255);
        txt_rdata.push(len as u8);
        txt_rdata.extend_from_slice(&b[..len]);
    }
    write_dns_name(&mut out, &instance_name);
    out.extend_from_slice(&DNS_TYPE_TXT.to_be_bytes());
    out.extend_from_slice(&DNS_CLASS_IN_FLUSH.to_be_bytes());
    out.extend_from_slice(&ttl.to_be_bytes());
    out.extend_from_slice(&(txt_rdata.len() as u16).to_be_bytes());
    out.extend_from_slice(&txt_rdata);

    // 4. A records for local LAN IPv4 addresses
    for ip in info.ipv4_addrs.iter().take(4) {
        write_dns_name(&mut out, &host_name);
        out.extend_from_slice(&DNS_TYPE_A.to_be_bytes());
        out.extend_from_slice(&DNS_CLASS_IN_FLUSH.to_be_bytes());
        out.extend_from_slice(&ttl.to_be_bytes());
        out.extend_from_slice(&4u16.to_be_bytes());
        out.extend_from_slice(&ip.octets());
    }

    out
}

enum DecodedPacket {
    Announce(DiscoveredLanPeer),
    Goodbye { device_id: String },
}

pub fn decode_announcement(packet: &[u8], source_ip: IpAddr) -> Option<DiscoveredLanPeer> {
    match decode_packet(packet, source_ip)? {
        DecodedPacket::Announce(peer) => Some(peer),
        DecodedPacket::Goodbye { .. } => None,
    }
}

fn decode_packet(packet: &[u8], source_ip: IpAddr) -> Option<DecodedPacket> {
    if packet.len() < 12 {
        return None;
    }
    let flags = u16::from_be_bytes([packet[2], packet[3]]);
    // Must be a response (QR == 1).
    if (flags & 0x8000) == 0 {
        return None;
    }
    let qdcount = u16::from_be_bytes([packet[4], packet[5]]) as usize;
    let ancount = u16::from_be_bytes([packet[6], packet[7]]) as usize;
    let nscount = u16::from_be_bytes([packet[8], packet[9]]) as usize;
    let arcount = u16::from_be_bytes([packet[10], packet[11]]) as usize;

    let mut offset = 12usize;
    for _ in 0..qdcount {
        read_dns_name(packet, &mut offset)?;
        if offset + 4 > packet.len() {
            return None;
        }
        offset += 4;
    }

    let mut matched_service = false;
    let mut is_goodbye = false;
    let mut srv_port: Option<u16> = None;
    let mut txt_map: HashMap<String, String> = HashMap::new();
    let mut a_ips: Vec<Ipv4Addr> = Vec::new();

    for _ in 0..(ancount + nscount + arcount) {
        let name = read_dns_name(packet, &mut offset)?;
        if offset + 10 > packet.len() {
            return None;
        }
        let rtype = u16::from_be_bytes([packet[offset], packet[offset + 1]]);
        let _rclass = u16::from_be_bytes([packet[offset + 2], packet[offset + 3]]);
        let ttl = u32::from_be_bytes([
            packet[offset + 4],
            packet[offset + 5],
            packet[offset + 6],
            packet[offset + 7],
        ]);
        let rdlength = u16::from_be_bytes([packet[offset + 8], packet[offset + 9]]) as usize;
        offset += 10;
        if offset + rdlength > packet.len() {
            return None;
        }
        let rdata_start = offset;
        let rdata_end = offset + rdlength;

        match rtype {
            DNS_TYPE_PTR if name.eq_ignore_ascii_case(MDNS_SERVICE_TYPE) => {
                matched_service = true;
                if ttl == 0 {
                    is_goodbye = true;
                }
            }
            DNS_TYPE_SRV if name.to_ascii_lowercase().ends_with(&format!(".{MDNS_SERVICE_TYPE}")) => {
                matched_service = true;
                if ttl == 0 {
                    is_goodbye = true;
                }
                if rdlength >= 6 {
                    srv_port = Some(u16::from_be_bytes([
                        packet[rdata_start + 4],
                        packet[rdata_start + 5],
                    ]));
                }
            }
            DNS_TYPE_TXT if name.to_ascii_lowercase().ends_with(&format!(".{MDNS_SERVICE_TYPE}")) => {
                matched_service = true;
                let mut p = rdata_start;
                while p < rdata_end {
                    let l = packet[p] as usize;
                    p += 1;
                    if p + l > rdata_end {
                        break;
                    }
                    let entry = String::from_utf8_lossy(&packet[p..p + l]);
                    if let Some((k, v)) = entry.split_once('=') {
                        txt_map.insert(k.to_string(), v.to_string());
                    }
                    p += l;
                }
            }
            DNS_TYPE_A if rdlength == 4 => {
                a_ips.push(Ipv4Addr::new(
                    packet[rdata_start],
                    packet[rdata_start + 1],
                    packet[rdata_start + 2],
                    packet[rdata_start + 3],
                ));
            }
            _ => {}
        }
        offset = rdata_end;
    }

    if !matched_service {
        return None;
    }
    let device_id = txt_map.remove("id").filter(|s| !s.is_empty())?;
    if is_goodbye {
        return Some(DecodedPacket::Goodbye { device_id });
    }
    let port = srv_port.filter(|p| *p > 0)?;
    let fingerprint = txt_map.remove("fp").filter(|s| !s.is_empty())?;
    let name = txt_map.remove("name").unwrap_or_else(|| device_id.clone());
    let platform = txt_map.remove("plat").unwrap_or_else(|| "unknown".into());
    let lan_pair = txt_map
        .remove("lp")
        .map(|v| v == "1")
        .unwrap_or(platform != "ios");

    let addr = a_ips
        .into_iter()
        .find(|ip| !ip.is_unspecified())
        .map(|ip| ip.to_string())
        .unwrap_or_else(|| source_ip.to_string());

    Some(DecodedPacket::Announce(DiscoveredLanPeer {
        device_id,
        name,
        platform,
        fingerprint,
        addr,
        port,
        seen_at_ms: now_ms(),
        lan_pair,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_mdns_query_and_announcement() {
        let query = encode_ptr_query(MDNS_SERVICE_TYPE);
        assert!(is_ptr_query_for(&query, MDNS_SERVICE_TYPE));
        assert!(!is_ptr_query_for(&query, "_other._tcp.local"));

        let ann = MdnsAnnouncement {
            device_id: "dev-studio-1".into(),
            name: "Studio Mac".into(),
            platform: "macos".into(),
            fingerprint: "deadbeef01234567".into(),
            port: 27656,
            ipv4_addrs: vec![Ipv4Addr::new(192, 168, 1, 55)],
            lan_pair: true,
        };
        let pkt = encode_announcement(&ann);
        assert!(!is_ptr_query_for(&pkt, MDNS_SERVICE_TYPE));
        let parsed = decode_announcement(&pkt, IpAddr::V4(Ipv4Addr::new(192, 168, 1, 99)))
            .expect("decode announcement");
        assert_eq!(parsed.device_id, "dev-studio-1");
        assert_eq!(parsed.name, "Studio Mac");
        assert_eq!(parsed.platform, "macos");
        assert_eq!(parsed.fingerprint, "deadbeef01234567");
        assert_eq!(parsed.port, 27656);
        assert_eq!(parsed.addr, "192.168.1.55");
        assert!(parsed.lan_pair);

        let bye = encode_goodbye(&ann);
        assert!(decode_announcement(&bye, IpAddr::V4(Ipv4Addr::new(192, 168, 1, 99))).is_none());
    }

    #[tokio::test]
    async fn mdns_service_discovers_peer_over_real_udp_sockets() {
        let sock_a = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let sock_b = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr_a = sock_a.local_addr().unwrap();
        let addr_b = sock_b.local_addr().unwrap();

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let (chg_tx, mut chg_rx) = tokio::sync::mpsc::unbounded_channel();
        let stop_a = CancellationToken::new();
        let stop_b = CancellationToken::new();

        let svc_a = MdnsService::start_with_socket(
            sock_a,
            addr_b,
            MdnsAnnouncement {
                device_id: "dev-a".into(),
                name: "Laptop A".into(),
                platform: "macos".into(),
                fingerprint: "aaaa1111bbbb2222".into(),
                port: 27656,
                ipv4_addrs: vec![Ipv4Addr::new(127, 0, 0, 1)],
                lan_pair: true,
            },
            Arc::new(move |peer| {
                let _ = tx.send(peer);
            }),
            Arc::new(move |list| {
                let _ = chg_tx.send(list);
            }),
            stop_a.clone(),
        );
        let svc_b = MdnsService::start_with_socket(
            sock_b,
            addr_a,
            MdnsAnnouncement {
                device_id: "dev-b".into(),
                name: "Workstation B".into(),
                platform: "linux".into(),
                fingerprint: "cccc3333dddd4444".into(),
                port: 27657,
                ipv4_addrs: vec![Ipv4Addr::new(127, 0, 0, 1)],
                lan_pair: true,
            },
            Arc::new(|_| {}),
            Arc::new(|_| {}),
            stop_b.clone(),
        );

        let found = tokio::time::timeout(Duration::from_secs(3), rx.recv())
            .await
            .expect("mdns receive timeout")
            .expect("discovered peer");
        assert_eq!(found.device_id, "dev-b");
        assert_eq!(found.port, 27657);
        assert!(found.lan_pair);
        assert_eq!(svc_a.nearby_peers().len(), 1);

        // Shutdown B sends goodbye packet -> A drops B from nearby_peers immediately.
        svc_b.shutdown();
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while std::time::Instant::now() < deadline && !svc_a.nearby_peers().is_empty() {
            let _ = tokio::time::timeout(Duration::from_millis(50), chg_rx.recv()).await;
        }
        assert!(svc_a.nearby_peers().is_empty(), "expected goodbye to remove peer");

        svc_a.shutdown();
    }
}

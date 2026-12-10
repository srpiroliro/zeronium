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
}

#[derive(Debug, Clone)]
pub struct MdnsAnnouncement {
    pub device_id: String,
    pub name: String,
    pub platform: String,
    pub fingerprint: String,
    pub port: u16,
    pub ipv4_addrs: Vec<Ipv4Addr>,
}

pub type OnPeerDiscovered = Arc<dyn Fn(DiscoveredLanPeer) + Send + Sync>;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

pub struct MdnsService {
    discovered: Arc<Mutex<HashMap<String, DiscoveredLanPeer>>>,
    nudge: Arc<Notify>,
    stop: CancellationToken,
}

impl MdnsService {
    /// Start RFC 6762 mDNS announcing and browsing on `224.0.0.251:5353`.
    /// Never fails `PeerNode` startup: returns `None` if multicast sockets are blocked.
    pub fn start(
        local: MdnsAnnouncement,
        on_discovered: OnPeerDiscovered,
        stop: CancellationToken,
    ) -> Option<Self> {
        let target = SocketAddr::V4(SocketAddrV4::new(MDNS_MULTICAST_V4, MDNS_PORT));
        let socket = match bind_multicast_socket(MDNS_MULTICAST_V4, MDNS_PORT) {
            Ok(sock) => sock,
            Err(err) => {
                tracing::debug!(error = %err, "mDNS multicast unavailable; continuing with passive routes");
                return None;
            }
        };
        Some(Self::start_with_socket(socket, target, local, on_discovered, stop))
    }

    /// Start using an explicit bound UDP socket + destination (used in deterministic tests).
    pub fn start_with_socket(
        socket: UdpSocket,
        target: SocketAddr,
        local: MdnsAnnouncement,
        on_discovered: OnPeerDiscovered,
        stop: CancellationToken,
    ) -> Self {
        let discovered = Arc::new(Mutex::new(HashMap::new()));
        let nudge = Arc::new(Notify::new());
        let service = Self {
            discovered: discovered.clone(),
            nudge: nudge.clone(),
            stop: stop.clone(),
        };

        let sock = Arc::new(socket);
        let local_id = local.device_id.clone();

        // Announcer & periodic PTR query task.
        {
            let sock_tx = sock.clone();
            let nudge_tx = nudge.clone();
            let stop_tx = stop.clone();
            let local_tx = local.clone();
            tokio::spawn(async move {
                let query_pkt = encode_ptr_query(MDNS_SERVICE_TYPE);
                let announce_pkt = encode_announcement(&local_tx);
                let _ = sock_tx.send_to(&announce_pkt, target).await;
                let _ = sock_tx.send_to(&query_pkt, target).await;

                let mut interval = tokio::time::interval(ANNOUNCE_INTERVAL);
                interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                interval.tick().await;
                loop {
                    tokio::select! {
                        _ = stop_tx.cancelled() => break,
                        _ = interval.tick() => {
                            let _ = sock_tx.send_to(&announce_pkt, target).await;
                            let _ = sock_tx.send_to(&query_pkt, target).await;
                        }
                        _ = nudge_tx.notified() => {
                            let _ = sock_tx.send_to(&announce_pkt, target).await;
                            let _ = sock_tx.send_to(&query_pkt, target).await;
                        }
                    }
                }
            });
        }

        // Listener task: answer PTR queries and ingest peer announcements.
        {
            let sock_rx = sock;
            let stop_rx = stop;
            let discovered_rx = discovered;
            let announce_pkt = encode_announcement(&local);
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
                        let _ = sock_rx.send_to(&announce_pkt, target).await;
                    }
                    if let Some(peer) = decode_announcement(packet, from.ip()) {
                        if peer.device_id == local_id {
                            continue;
                        }
                        {
                            let mut map = lock(&discovered_rx);
                            let cutoff = now_ms() - PEER_TTL_MS;
                            map.retain(|_, p| p.seen_at_ms >= cutoff);
                            map.insert(peer.device_id.clone(), peer.clone());
                        }
                        on_discovered(peer);
                    }
                }
            });
        }

        service
    }

    pub fn nudge(&self) {
        self.nudge.notify_one();
    }

    pub fn nearby_peers(&self) -> Vec<DiscoveredLanPeer> {
        let cutoff = now_ms() - PEER_TTL_MS;
        let mut map = lock(&self.discovered);
        map.retain(|_, p| p.seen_at_ms >= cutoff);
        let mut list: Vec<DiscoveredLanPeer> = map.values().cloned().collect();
        list.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.device_id.cmp(&b.device_id)));
        list
    }

    pub fn shutdown(&self) {
        self.stop.cancel();
    }
}

fn bind_multicast_socket(group: Ipv4Addr, port: u16) -> std::io::Result<UdpSocket> {
    let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    sock.set_reuse_address(true)?;
    #[cfg(unix)]
    let _ = sock.set_reuse_port(true);
    sock.set_nonblocking(true)?;
    sock.bind(&SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port)).into())?;
    sock.join_multicast_v4(&group, &Ipv4Addr::UNSPECIFIED)?;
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
    out.extend_from_slice(&120u32.to_be_bytes());
    let mut ptr_rdata = Vec::new();
    write_dns_name(&mut ptr_rdata, &instance_name);
    out.extend_from_slice(&(ptr_rdata.len() as u16).to_be_bytes());
    out.extend_from_slice(&ptr_rdata);

    // 2. SRV record: <instance>._zeronium._udp.local -> port + host_name
    write_dns_name(&mut out, &instance_name);
    out.extend_from_slice(&DNS_TYPE_SRV.to_be_bytes());
    out.extend_from_slice(&DNS_CLASS_IN_FLUSH.to_be_bytes());
    out.extend_from_slice(&120u32.to_be_bytes());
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
    out.extend_from_slice(&120u32.to_be_bytes());
    out.extend_from_slice(&(txt_rdata.len() as u16).to_be_bytes());
    out.extend_from_slice(&txt_rdata);

    // 4. A records for local LAN IPv4 addresses
    for ip in info.ipv4_addrs.iter().take(4) {
        write_dns_name(&mut out, &host_name);
        out.extend_from_slice(&DNS_TYPE_A.to_be_bytes());
        out.extend_from_slice(&DNS_CLASS_IN_FLUSH.to_be_bytes());
        out.extend_from_slice(&120u32.to_be_bytes());
        out.extend_from_slice(&4u16.to_be_bytes());
        out.extend_from_slice(&ip.octets());
    }

    out
}

pub fn decode_announcement(packet: &[u8], source_ip: IpAddr) -> Option<DiscoveredLanPeer> {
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
        let _ttl = u32::from_be_bytes([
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
            }
            DNS_TYPE_SRV if name.to_ascii_lowercase().ends_with(&format!(".{MDNS_SERVICE_TYPE}")) => {
                matched_service = true;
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
    let port = srv_port.filter(|p| *p > 0)?;
    let device_id = txt_map.remove("id").filter(|s| !s.is_empty())?;
    let fingerprint = txt_map.remove("fp").filter(|s| !s.is_empty())?;
    let name = txt_map.remove("name").unwrap_or_else(|| device_id.clone());
    let platform = txt_map.remove("plat").unwrap_or_else(|| "unknown".into());

    let addr = a_ips
        .into_iter()
        .find(|ip| !ip.is_unspecified())
        .map(|ip| ip.to_string())
        .unwrap_or_else(|| source_ip.to_string());

    Some(DiscoveredLanPeer {
        device_id,
        name,
        platform,
        fingerprint,
        addr,
        port,
        seen_at_ms: now_ms(),
    })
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
    }

    #[tokio::test]
    async fn mdns_service_discovers_peer_over_real_udp_sockets() {
        let sock_a = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let sock_b = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr_a = sock_a.local_addr().unwrap();
        let addr_b = sock_b.local_addr().unwrap();

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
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
            },
            Arc::new(move |peer| {
                let _ = tx.send(peer);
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
            },
            Arc::new(|_| {}),
            stop_b.clone(),
        );

        let found = tokio::time::timeout(Duration::from_secs(3), rx.recv())
            .await
            .expect("mdns receive timeout")
            .expect("discovered peer");
        assert_eq!(found.device_id, "dev-b");
        assert_eq!(found.port, 27657);
        assert_eq!(svc_a.nearby_peers().len(), 1);

        svc_a.shutdown();
        svc_b.shutdown();
    }
}

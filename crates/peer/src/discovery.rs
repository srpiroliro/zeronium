use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::time::Duration;

use crate::routes::{PeerRoute, RouteKind, is_rfc1918_ipv4, is_tailscale_ipv4, is_tailscale_ipv6};

/// Enumerate all reachable LAN, mDNS, and Tailscale routes for the local host on `port`.
/// Filters loopback, link-local, Docker/VM virtual interfaces, and isolated Linux bridges
/// (adapted from `t3code@e036e0ae:apps/server/src/environment/DirectEndpoints.ts`).
pub async fn discover_local_routes(port: u16) -> Vec<PeerRoute> {
    let mut routes = Vec::new();
    let mut seen = HashSet::new();

    for (iface, ip) in enumerate_interfaces() {
        if is_virtual_interface(&iface) {
            continue;
        }
        #[cfg(target_os = "linux")]
        if is_isolated_linux_bridge(&iface) {
            continue;
        }
        let kind = match ip {
            IpAddr::V4(v4) => {
                if v4.is_loopback() || v4.is_link_local() || v4.is_unspecified() {
                    continue;
                }
                if is_tailscale_ipv4(v4) {
                    RouteKind::TailscaleIp
                } else if is_rfc1918_ipv4(v4) {
                    RouteKind::LanIp
                } else {
                    continue;
                }
            }
            IpAddr::V6(v6) => {
                if v6.is_loopback() || v6.is_unspecified() || is_ipv6_link_local(v6) {
                    continue;
                }
                if is_tailscale_ipv6(v6) {
                    RouteKind::TailscaleIp
                } else {
                    continue;
                }
            }
        };
        let route = PeerRoute::new(kind, ip.to_string(), port, true);
        if seen.insert(route.id.clone()) {
            routes.push(route);
        }
    }

    // Add local mDNS hostname if we have at least one LAN IP.
    if routes.iter().any(|r| r.kind == RouteKind::LanIp)
        && let Some(host) = local_mdns_hostname()
    {
        let route = PeerRoute::new(RouteKind::Mdns, host, port, true);
        if seen.insert(route.id.clone()) {
            routes.push(route);
        }
    }

    // Fast, non-blocking Tailscale MagicDNS lookup via LocalAPI Unix socket (zero CLI spawn).
    if let Some(dns_name) = query_tailscale_magic_dns().await {
        let route = PeerRoute::new(RouteKind::TailscaleMagicDns, dns_name, port, true);
        if seen.insert(route.id.clone()) {
            routes.push(route);
        }
    }

    routes.sort_by_key(|r| (r.kind.priority_rank(), r.addr.clone()));
    routes
}

fn is_ipv6_link_local(ip: Ipv6Addr) -> bool {
    (ip.segments()[0] & 0xffc0) == 0xfe80
}

fn is_virtual_interface(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    // Keep Tailscale interfaces (`tailscale*`, macOS `utun*` filtered by IP range).
    if lower.starts_with("tailscale") || lower.starts_with("utun") {
        return false;
    }
    const PREFIXES: &[&str] = &[
        "lo",
        "docker",
        "br-",
        "veth",
        "virbr",
        "vboxnet",
        "vmnet",
        "cni",
        "flannel",
        "calico",
        "podman",
        "awdl",
        "llw",
        "anpi",
        "ap1",
        "bridge",
        "gif",
        "stf",
        "zt",
    ];
    PREFIXES.iter().any(|p| lower.starts_with(p))
}

#[cfg(target_os = "linux")]
fn is_isolated_linux_bridge(name: &str) -> bool {
    let bridge_dir = std::path::Path::new("/sys/class/net").join(name).join("bridge");
    if !bridge_dir.exists() {
        return false;
    }
    let brif = std::path::Path::new("/sys/class/net").join(name).join("brif");
    let Ok(entries) = std::fs::read_dir(brif) else {
        return true;
    };
    for entry in entries.flatten() {
        let port = entry.file_name();
        if reaches_hardware(&port.to_string_lossy(), 3) {
            return false;
        }
    }
    true
}

#[cfg(target_os = "linux")]
fn reaches_hardware(name: &str, depth: u8) -> bool {
    let root = std::path::Path::new("/sys/class/net").join(name);
    if root.join("device").exists() {
        return true;
    }
    if depth == 0 {
        return false;
    }
    let Ok(entries) = std::fs::read_dir(&root) else {
        return false;
    };
    for entry in entries.flatten() {
        let fname = entry.file_name();
        if let Some(lower) = fname.to_string_lossy().strip_prefix("lower_")
            && reaches_hardware(lower, depth - 1)
        {
            return true;
        }
    }
    false
}

fn local_mdns_hostname() -> Option<String> {
    let host = gethostname::gethostname().to_string_lossy().trim().to_string();
    if host.is_empty() || host.eq_ignore_ascii_case("localhost") {
        return None;
    }
    let base = host.trim_end_matches(".local").trim_end_matches('.');
    if base.is_empty() || base.contains('.') {
        return None;
    }
    Some(format!("{}.local", base.to_ascii_lowercase()))
}

#[cfg(unix)]
fn enumerate_interfaces() -> Vec<(String, IpAddr)> {
    let mut out = Vec::new();
    unsafe {
        let mut ifap: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut ifap) != 0 {
            return out;
        }
        let mut cur = ifap;
        while !cur.is_null() {
            let ifa = &*cur;
            let flags = ifa.ifa_flags as i32;
            let up = (flags & libc::IFF_UP) != 0 && (flags & libc::IFF_RUNNING) != 0;
            if up && !ifa.ifa_addr.is_null() && !ifa.ifa_name.is_null() {
                let name = std::ffi::CStr::from_ptr(ifa.ifa_name)
                    .to_string_lossy()
                    .into_owned();
                let family = (*ifa.ifa_addr).sa_family as i32;
                if family == libc::AF_INET {
                    let sin = &*(ifa.ifa_addr as *const libc::sockaddr_in);
                    let ip = Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr));
                    out.push((name, IpAddr::V4(ip)));
                } else if family == libc::AF_INET6 {
                    let sin6 = &*(ifa.ifa_addr as *const libc::sockaddr_in6);
                    let ip = Ipv6Addr::from(sin6.sin6_addr.s6_addr);
                    out.push((name, IpAddr::V6(ip)));
                }
            }
            cur = ifa.ifa_next;
        }
        libc::freeifaddrs(ifap);
    }
    out
}

#[cfg(not(unix))]
fn enumerate_interfaces() -> Vec<(String, IpAddr)> {
    // Fallback via UDP route probe on non-Unix platforms (Windows).
    let mut out = Vec::new();
    if let Ok(sock) = std::net::UdpSocket::bind("0.0.0.0:0")
        && sock.connect("192.0.2.1:80").is_ok()
        && let Ok(addr) = sock.local_addr()
    {
        out.push(("default".to_string(), addr.ip()));
    }
    out
}

/// Fast Tailscale MagicDNS query via tailscaled LocalAPI Unix socket (no CLI spawn on hot path).
#[cfg(unix)]
async fn query_tailscale_magic_dns() -> Option<String> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::UnixStream;

    const SOCKETS: &[&str] = &[
        "/var/run/tailscale/tailscaled.sock",
        "/run/tailscale/tailscaled.sock",
    ];
    for sock_path in SOCKETS {
        if !std::path::Path::new(sock_path).exists() {
            continue;
        }
        let Ok(Ok(mut stream)) =
            tokio::time::timeout(Duration::from_millis(200), UnixStream::connect(sock_path)).await
        else {
            continue;
        };
        let req = b"GET /localapi/v0/status HTTP/1.1\r\nHost: local-tailscaled.sock\r\nConnection: close\r\n\r\n";
        if tokio::time::timeout(Duration::from_millis(200), stream.write_all(req))
            .await
            .is_err()
        {
            continue;
        }
        let mut buf = Vec::with_capacity(4096);
        let _ = tokio::time::timeout(Duration::from_millis(400), stream.read_to_end(&mut buf)).await;
        if let Some(name) = parse_tailscale_status_http(&buf) {
            return Some(name);
        }
    }
    None
}

#[cfg(not(unix))]
async fn query_tailscale_magic_dns() -> Option<String> {
    None
}

fn parse_tailscale_status_http(raw: &[u8]) -> Option<String> {
    let sep = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    let body = &raw[sep + 4..];
    let val: serde_json::Value = serde_json::from_slice(body).ok()?;
    if val.get("BackendState").and_then(|v| v.as_str()) != Some("Running") {
        return None;
    }
    let dns = val
        .get("Self")
        .and_then(|s| s.get("DNSName"))
        .and_then(|d| d.as_str())?
        .trim()
        .trim_end_matches('.');
    if dns.is_empty() {
        None
    } else {
        Some(dns.to_ascii_lowercase())
    }
}

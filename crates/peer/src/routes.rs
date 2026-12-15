use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

pub const DEFAULT_PEER_PORT: u16 = 27655;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RouteKind {
    Loopback,
    LanIp,
    Mdns,
    TailscaleIp,
    TailscaleMagicDns,
    DirectCustom,
}

impl RouteKind {
    /// Small head-start bias (ms) for parallel Happy-Eyeballs route racing:
    /// LAN/mDNS/loopback start immediately (0ms), while Tailscale/direct routes
    /// start after 35ms so same-LAN wins cleanly without stalling 500ms if LAN is dead.
    pub fn race_bias(self) -> Duration {
        match self {
            Self::Loopback | Self::LanIp | Self::Mdns => Duration::ZERO,
            Self::TailscaleIp | Self::TailscaleMagicDns | Self::DirectCustom => {
                Duration::from_millis(35)
            }
        }
    }

    pub fn is_tailscale(self) -> bool {
        matches!(self, Self::TailscaleIp | Self::TailscaleMagicDns)
    }

    pub fn is_local_network(self) -> bool {
        matches!(self, Self::Loopback | Self::LanIp | Self::Mdns)
    }

    pub fn priority_rank(self) -> u8 {
        match self {
            Self::Loopback => 0,
            Self::LanIp => 1,
            Self::Mdns => 2,
            Self::TailscaleIp => 3,
            Self::TailscaleMagicDns => 4,
            Self::DirectCustom => 5,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Loopback => "Loopback",
            Self::LanIp => "LAN",
            Self::Mdns => "mDNS",
            Self::TailscaleIp => "Tailscale IP",
            Self::TailscaleMagicDns => "Tailscale",
            Self::DirectCustom => "Direct",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerRoute {
    pub id: String,
    pub kind: RouteKind,
    pub addr: String,
    pub port: u16,
    #[serde(default)]
    pub learned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_rtt_ms: Option<u32>,
}

impl PeerRoute {
    pub fn new(kind: RouteKind, addr: impl Into<String>, port: u16, learned: bool) -> Self {
        let addr = normalize_addr(&addr.into());
        let id = route_id(&addr, port);
        Self {
            id,
            kind,
            addr,
            port,
            learned,
            last_rtt_ms: None,
        }
    }

    pub fn from_addr_str(raw: &str, default_port: u16, learned: bool) -> anyhow::Result<Self> {
        let trimmed = raw.trim();
        anyhow::ensure!(!trimmed.is_empty(), "empty route address");
        let (host, port) = split_host_port(trimmed, default_port)?;
        let kind = classify_host(&host);
        Ok(Self::new(kind, host, port, learned))
    }

    pub fn socket_host_port(&self) -> String {
        if self.addr.contains(':') && !self.addr.starts_with('[') {
            format!("[{}]:{}", self.addr, self.port)
        } else {
            format!("{}:{}", self.addr, self.port)
        }
    }
}

pub fn route_id(addr: &str, port: u16) -> String {
    format!("{}:{port}", normalize_addr(addr))
}

pub fn normalize_addr(raw: &str) -> String {
    raw.trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase()
}

pub fn split_host_port(raw: &str, default_port: u16) -> anyhow::Result<(String, u16)> {
    let s = raw
        .trim()
        .trim_start_matches("quic://")
        .trim_start_matches("tls://")
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_end_matches('/');
    if let Some(rest) = s.strip_prefix('[') {
        let Some((ip, after)) = rest.split_once(']') else {
            anyhow::bail!("unclosed IPv6 bracket in route `{raw}`");
        };
        let port = if let Some(p) = after.strip_prefix(':') {
            p.parse::<u16>()
                .map_err(|_| anyhow::anyhow!("invalid port `{p}` in route `{raw}`"))?
        } else {
            default_port
        };
        return Ok((normalize_addr(ip), port));
    }
    if s.parse::<Ipv6Addr>().is_ok() {
        return Ok((normalize_addr(s), default_port));
    }
    if let Some((host, p)) = s.rsplit_once(':')
        && !host.contains(':')
        && !p.is_empty()
    {
        let port = p
            .parse::<u16>()
            .map_err(|_| anyhow::anyhow!("invalid port `{p}` in route `{raw}`"))?;
        return Ok((normalize_addr(host), port));
    }
    Ok((normalize_addr(s), default_port))
}

pub fn is_tailscale_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    a == 100 && (64..=127).contains(&b)
}

pub fn is_tailscale_ipv6(ip: Ipv6Addr) -> bool {
    let segs = ip.segments();
    segs[0] == 0xfd7a && segs[1] == 0x115c && segs[2] == 0xa1e0
}

pub fn is_rfc1918_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    a == 10 || (a == 172 && (16..=31).contains(&b)) || (a == 192 && b == 168)
}

pub fn classify_host(host: &str) -> RouteKind {
    let h = normalize_addr(host);
    if h == "localhost" {
        return RouteKind::Loopback;
    }
    if let Ok(ip) = h.parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(v4) => {
                if v4.is_loopback() {
                    RouteKind::Loopback
                } else if is_tailscale_ipv4(v4) {
                    RouteKind::TailscaleIp
                } else if is_rfc1918_ipv4(v4) {
                    RouteKind::LanIp
                } else {
                    RouteKind::DirectCustom
                }
            }
            IpAddr::V6(v6) => {
                if v6.is_loopback() {
                    RouteKind::Loopback
                } else if is_tailscale_ipv6(v6) {
                    RouteKind::TailscaleIp
                } else if (v6.segments()[0] & 0xfe00) == 0xfc00 {
                    RouteKind::LanIp
                } else {
                    RouteKind::DirectCustom
                }
            }
        };
    }
    if h.ends_with(".ts.net") {
        RouteKind::TailscaleMagicDns
    } else if h.ends_with(".local") {
        RouteKind::Mdns
    } else {
        RouteKind::DirectCustom
    }
}

/// Per-route runtime failure tracking for exponential silent-route backoff & flap cooldown.
///
/// Two independent timers: `backoff_until` (the route failed; skip it when dialing) and
/// `probe_after` (the route works but was not faster than the active link; skip it when
/// probing for a better route, but keep it as a failover candidate).
#[derive(Debug, Default, Clone)]
pub struct RouteHealth {
    pub failures: u32,
    pub backoff_until: Option<Instant>,
    pub last_rtt_ms: Option<u32>,
    pub not_faster: u32,
    pub probe_after: Option<Instant>,
}

/// First "probe succeeded but not faster" deferral; doubles per repeat up to the cap.
pub const PROBE_DEFER_BASE: Duration = Duration::from_secs(60);
pub const PROBE_DEFER_MAX: Duration = Duration::from_secs(600);

impl RouteHealth {
    pub fn record_failure(&mut self, now: Instant) {
        self.failures = self.failures.saturating_add(1);
        let secs = (15u64.saturating_mul(1u64 << self.failures.min(6))).min(600);
        self.backoff_until = Some(now + Duration::from_secs(secs));
    }

    pub fn record_success(&mut self, rtt_ms: u32) {
        self.failures = 0;
        self.backoff_until = None;
        self.last_rtt_ms = Some(rtt_ms);
    }

    /// The route connected but did not beat the active link: don't probe it again for a
    /// while (60 s, doubling to 10 min). Dialing it on failover is unaffected.
    pub fn defer_probe(&mut self, now: Instant) {
        let step = PROBE_DEFER_BASE.saturating_mul(1u32 << self.not_faster.min(4));
        self.not_faster = self.not_faster.saturating_add(1);
        self.probe_after = Some(now + step.min(PROBE_DEFER_MAX));
    }

    pub fn probe_deferred(&self, now: Instant) -> bool {
        self.probe_after.is_some_and(|until| until > now)
    }

    pub fn is_cooled_down(&self, now: Instant) -> bool {
        self.backoff_until.is_some_and(|until| until > now)
    }

    /// Network changed (or the person asked to retry): every route gets a fresh chance,
    /// both for dialing and for probing.
    pub fn reset_backoff(&mut self) {
        self.failures = 0;
        self.backoff_until = None;
        self.not_faster = 0;
        self.probe_after = None;
    }
}

/// Decide whether switching from `(current_kind, current_is_quic, current_rtt)` to a candidate
/// route clears the hysteresis margin so flaky routes cannot bounce back and forth.
pub fn should_promote_route(
    current_kind: RouteKind,
    current_is_quic: bool,
    current_rtt_ms: u32,
    candidate_kind: RouteKind,
    candidate_is_quic: bool,
    candidate_rtt_ms: u32,
) -> bool {
    // Always prefer QUIC over TCP fallback when latency is comparable or better.
    if !current_is_quic && candidate_is_quic && candidate_rtt_ms <= current_rtt_ms.saturating_add(15) {
        return true;
    }
    // Prefer local LAN over Tailscale when LAN is healthy and at least as fast (+5ms slack).
    if !current_kind.is_local_network()
        && candidate_kind.is_local_network()
        && candidate_rtt_ms <= current_rtt_ms.saturating_add(5)
    {
        return true;
    }
    // Otherwise require meaningful RTT improvement: >= 10ms faster AND < 70% of current RTT.
    current_rtt_ms >= candidate_rtt_ms.saturating_add(10)
        && candidate_rtt_ms.saturating_mul(10) < current_rtt_ms.saturating_mul(7)
}

use serde::{Deserialize, Serialize};
use zeronium_proto::PreviewService;

use crate::routes::PeerRoute;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum CtrlMessage {
    Hello {
        device_id: String,
        name: String,
        platform: String,
        version: String,
        #[serde(default)]
        capabilities: Vec<String>,
        #[serde(default)]
        routes: Vec<PeerRoute>,
        /// How often the sender sends `Ping` on this link (ms). Peers that understand it
        /// (`peer-heartbeat-v1`) settle on the slower of the two intervals and only the
        /// slower side pings; older peers ignore the field and keep their 5 s pings.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        heartbeat_ms: Option<u32>,
    },
    RoutesUpdate {
        routes: Vec<PeerRoute>,
    },
    Ping {
        nonce: u64,
        sent_ms: i64,
    },
    Pong {
        nonce: u64,
        sent_ms: i64,
    },
    PreviewCatalog {
        services: Vec<PreviewService>,
    },
    WakeDoc {
        chat_id: String,
    },
    Migrate {
        reason: String,
    },
    /// Authenticated notification that the sender has unpaired this device.
    Unpair,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairRequest {
    pub secret: String,
    pub device_id: String,
    pub name: String,
    pub platform: String,
    #[serde(default)]
    pub routes: Vec<PeerRoute>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairResponse {
    pub accepted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default)]
    pub device_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub platform: String,
    #[serde(default)]
    pub routes: Vec<PeerRoute>,
}

/// Interactive same-LAN 6-digit code pairing frames exchanged over `ALPN_PAIR_LAN`
/// (`StreamKind::Pair`) using RFC 9382 SPAKE2 (`Ed25519Group`) + mutual HMAC-SHA256
/// key confirmation bound to both peers' mTLS Ed25519 public keys.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum LanPairMsg {
    /// Requester -> Responder: start a pairing request and display a 6-digit code on Responder.
    Request {
        device_id: String,
        name: String,
        platform: String,
        #[serde(default)]
        routes: Vec<PeerRoute>,
    },
    /// Responder -> Requester: code is being displayed on Responder's screen.
    Challenge {
        session_id: String,
        device_id: String,
        name: String,
        platform: String,
        expires_at_ms: i64,
        max_attempts: u8,
    },
    /// Requester -> Responder: SPAKE2 message A derived from the entered 6-digit code.
    SpakeA {
        session_id: String,
        msg_a_b64: String,
    },
    /// Responder -> Requester: SPAKE2 message B and key-confirmation MAC_B.
    SpakeB {
        msg_b_b64: String,
        mac_b_b64: String,
    },
    /// Requester -> Responder: key-confirmation MAC_A (or `ok: false` if MAC_B failed locally).
    Confirm {
        ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mac_a_b64: Option<String>,
    },
    /// Responder -> Requester: code did not match, but retry attempts remain.
    Retry {
        attempts_remaining: u8,
    },
    /// Responder -> Requester: terminal pairing outcome.
    Complete {
        accepted: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
        #[serde(default)]
        device_id: String,
        #[serde(default)]
        name: String,
        #[serde(default)]
        platform: String,
        #[serde(default)]
        routes: Vec<PeerRoute>,
    },
    /// Responder -> Requester: Responder explicitly declined the pairing request.
    Declined,
}

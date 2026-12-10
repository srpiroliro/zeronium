//! Interactive same-LAN 6-digit code pairing using RFC 9382 SPAKE2 (`Ed25519Group`)
//! with mutual HMAC-SHA256 key confirmation bound to both peers' mTLS Ed25519 public keys.

use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64URL;
use ring::hmac;
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use spake2::{Ed25519Group, Identity, Password, Spake2};

use crate::identity::encode_public_key;
use crate::store::TrustedPeer;

pub const LAN_PAIRING_TTL: Duration = Duration::from_secs(120);
pub const LAN_PAIRING_MAX_ATTEMPTS: u8 = 3;
pub const LAN_PAIRING_MAX_CONCURRENT_INCOMING: usize = 3;
pub const LAN_PAIRING_RATE_LIMIT_WINDOW: Duration = Duration::from_secs(60);
pub const LAN_PAIRING_RATE_LIMIT_MAX: usize = 5;

pub const ROLE_REQUESTER: &[u8] = b"zeronium-lan-pair-v1-a";
pub const ROLE_RESPONDER: &[u8] = b"zeronium-lan-pair-v1-b";

/// Pending incoming LAN pairing prompt shown on the responder device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IncomingLanPairing {
    pub session_id: String,
    pub device_id: String,
    pub name: String,
    pub platform: String,
    /// Six-digit numeric verification code (e.g. `"482917"`).
    pub code: String,
    pub created_at_ms: i64,
    pub expires_at_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OutgoingPairingStatus {
    WaitingForCode,
    Verifying,
    Completed,
    Declined,
    Expired,
    Cancelled,
    Failed,
}

/// Live state of an active outgoing LAN pairing request on the requester device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutgoingLanPairing {
    pub session_id: String,
    pub device_id: String,
    pub name: String,
    pub platform: String,
    pub expires_at_ms: i64,
    pub attempts_remaining: u8,
    pub status: OutgoingPairingStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Result returned when submitting a 6-digit code for an outgoing LAN pairing session.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "camelCase")]
pub enum SubmitCodeOutcome {
    Paired {
        peer: TrustedPeer,
    },
    WrongCode {
        attempts_remaining: u8,
    },
}

/// Generate a uniform cryptographically random 6-digit numeric pairing code (`000000`–`999999`)
/// using rejection sampling to avoid modulo bias.
pub fn generate_six_digit_code() -> anyhow::Result<String> {
    let rng = SystemRandom::new();
    const MOD: u32 = 1_000_000;
    let limit = (u32::MAX / MOD) * MOD;
    let mut buf = [0u8; 4];
    loop {
        rng.fill(&mut buf)
            .map_err(|_| anyhow::anyhow!("random pairing code generation failed"))?;
        let val = u32::from_be_bytes(buf);
        if val < limit {
            return Ok(format!("{:06}", val % MOD));
        }
    }
}

/// Strip spaces and dashes and validate a user-entered 6-digit pairing code.
pub fn normalize_code(raw: &str) -> anyhow::Result<String> {
    let digits: String = raw
        .chars()
        .filter(|c| !c.is_ascii_whitespace() && *c != '-')
        .collect();
    anyhow::ensure!(
        digits.len() == 6 && digits.chars().all(|c| c.is_ascii_digit()),
        "Enter the 6-digit code shown on the other device"
    );
    Ok(digits)
}

/// Build role-bound SPAKE2 identities that cryptographically tie both device IDs and
/// TLS-verified Ed25519 public keys into the PAKE transcript.
pub fn spake_identities(
    requester_device_id: &str,
    requester_pubkey: &[u8; 32],
    responder_device_id: &str,
    responder_pubkey: &[u8; 32],
) -> (Identity, Identity) {
    let id_a = format!(
        "zeronium-lan-pair-v1:A:{requester_device_id}:{}",
        encode_public_key(requester_pubkey)
    );
    let id_b = format!(
        "zeronium-lan-pair-v1:B:{responder_device_id}:{}",
        encode_public_key(responder_pubkey)
    );
    (Identity::new(id_a.as_bytes()), Identity::new(id_b.as_bytes()))
}

pub fn start_spake_requester(
    code: &str,
    requester_device_id: &str,
    requester_pubkey: &[u8; 32],
    responder_device_id: &str,
    responder_pubkey: &[u8; 32],
) -> (Spake2<Ed25519Group>, String) {
    let (id_a, id_b) = spake_identities(
        requester_device_id,
        requester_pubkey,
        responder_device_id,
        responder_pubkey,
    );
    let (state, msg) = Spake2::<Ed25519Group>::start_a(&Password::new(code.as_bytes()), &id_a, &id_b);
    (state, B64URL.encode(msg))
}

pub fn run_spake_responder(
    code: &str,
    requester_device_id: &str,
    requester_pubkey: &[u8; 32],
    responder_device_id: &str,
    responder_pubkey: &[u8; 32],
    msg_a_b64: &str,
) -> anyhow::Result<(Vec<u8>, String)> {
    let msg_a = B64URL
        .decode(msg_a_b64.trim())
        .map_err(|e| anyhow::anyhow!("invalid SPAKE2 message A encoding: {e}"))?;
    let (id_a, id_b) = spake_identities(
        requester_device_id,
        requester_pubkey,
        responder_device_id,
        responder_pubkey,
    );
    let (state, msg_b) =
        Spake2::<Ed25519Group>::start_b(&Password::new(code.as_bytes()), &id_a, &id_b);
    let shared_key = state
        .finish(&msg_a)
        .map_err(|_| anyhow::anyhow!("SPAKE2 key agreement failed"))?;
    Ok((shared_key, B64URL.encode(msg_b)))
}

pub fn finish_spake_requester(
    state: Spake2<Ed25519Group>,
    msg_b_b64: &str,
) -> anyhow::Result<Vec<u8>> {
    let msg_b = B64URL
        .decode(msg_b_b64.trim())
        .map_err(|e| anyhow::anyhow!("invalid SPAKE2 message B encoding: {e}"))?;
    state
        .finish(&msg_b)
        .map_err(|_| anyhow::anyhow!("SPAKE2 key agreement failed"))
}

fn confirm_payload(
    role_tag: &[u8],
    session_id: &str,
    requester_pubkey: &[u8; 32],
    responder_pubkey: &[u8; 32],
) -> Vec<u8> {
    let mut msg = Vec::with_capacity(role_tag.len() + 1 + session_id.len() + 64);
    msg.extend_from_slice(role_tag);
    msg.push(b':');
    msg.extend_from_slice(session_id.as_bytes());
    msg.extend_from_slice(requester_pubkey);
    msg.extend_from_slice(responder_pubkey);
    msg
}

pub fn compute_confirm_mac_b64(
    shared_key: &[u8],
    role_tag: &[u8],
    session_id: &str,
    requester_pubkey: &[u8; 32],
    responder_pubkey: &[u8; 32],
) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, shared_key);
    let payload = confirm_payload(role_tag, session_id, requester_pubkey, responder_pubkey);
    let tag = hmac::sign(&key, &payload);
    B64URL.encode(tag.as_ref())
}

pub fn verify_confirm_mac_b64(
    shared_key: &[u8],
    role_tag: &[u8],
    session_id: &str,
    requester_pubkey: &[u8; 32],
    responder_pubkey: &[u8; 32],
    provided_b64: &str,
) -> bool {
    let Ok(provided) = B64URL.decode(provided_b64.trim()) else {
        return false;
    };
    let key = hmac::Key::new(hmac::HMAC_SHA256, shared_key);
    let payload = confirm_payload(role_tag, session_id, requester_pubkey, responder_pubkey);
    hmac::verify(&key, &payload, &provided).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_generation_and_normalization() {
        for _ in 0..32 {
            let code = generate_six_digit_code().unwrap();
            assert_eq!(code.len(), 6);
            assert!(code.chars().all(|c| c.is_ascii_digit()));
        }
        assert_eq!(normalize_code("482 917").unwrap(), "482917");
        assert_eq!(normalize_code(" 482-917 ").unwrap(), "482917");
        assert!(normalize_code("12345").is_err());
        assert!(normalize_code("12345a").is_err());
    }

    #[test]
    fn spake2_roundtrip_and_mitm_pubkey_binding() {
        let pk_a = [1u8; 32];
        let pk_b = [2u8; 32];
        let pk_mitm = [9u8; 32];
        let sid = "sess-123";

        // Matching code + matching pubkeys succeed
        let (st_a, msg_a) = start_spake_requester("482917", "dev-a", &pk_a, "dev-b", &pk_b);
        let (key_b, msg_b) =
            run_spake_responder("482917", "dev-a", &pk_a, "dev-b", &pk_b, &msg_a).unwrap();
        let key_a = finish_spake_requester(st_a, &msg_b).unwrap();
        assert_eq!(key_a, key_b);

        let mac_b = compute_confirm_mac_b64(&key_b, ROLE_RESPONDER, sid, &pk_a, &pk_b);
        assert!(verify_confirm_mac_b64(&key_a, ROLE_RESPONDER, sid, &pk_a, &pk_b, &mac_b));
        // Swapping pubkey (MITM) fails MAC verification
        assert!(!verify_confirm_mac_b64(&key_a, ROLE_RESPONDER, sid, &pk_a, &pk_mitm, &mac_b));

        // Wrong code produces different keys and fails MAC verification
        let (st_bad, msg_bad) = start_spake_requester("000000", "dev-a", &pk_a, "dev-b", &pk_b);
        let (key_b2, msg_b2) =
            run_spake_responder("482917", "dev-a", &pk_a, "dev-b", &pk_b, &msg_bad).unwrap();
        let key_a2 = finish_spake_requester(st_bad, &msg_b2).unwrap();
        assert_ne!(key_a2, key_b2);
        let mac_b2 = compute_confirm_mac_b64(&key_b2, ROLE_RESPONDER, sid, &pk_a, &pk_b);
        assert!(!verify_confirm_mac_b64(&key_a2, ROLE_RESPONDER, sid, &pk_a, &pk_b, &mac_b2));
    }
}

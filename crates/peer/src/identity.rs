use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64URL;
use rcgen::{CertificateParams, DistinguishedName, DnType, KeyPair as RcgenKeyPair, PKCS_ED25519, SanType};
use ring::signature::{ED25519, Ed25519KeyPair, KeyPair, UnparsedPublicKey};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::ring as rustls_ring;
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{DigitallySignedStruct, DistinguishedName as RustlsDn, Error as TlsError, SignatureScheme};
use sha2::{Digest, Sha256};

use crate::store::PeerStore;

pub const ALPN_PEER: &[u8] = b"zeronium-peer/1";
pub const ALPN_PAIR: &[u8] = b"zeronium-pair/1";
pub const ALPN_PAIR_LAN: &[u8] = b"zeronium-pair-lan/1";
const IDENTITY_KEY_FILE: &str = "peer-identity.key";

pub fn crypto_provider() -> Arc<CryptoProvider> {
    Arc::new(rustls_ring::default_provider())
}

#[derive(Clone)]
pub struct PeerIdentity {
    pub device_id: String,
    pub public_key: [u8; 32],
    pub public_key_b64: String,
    pub fingerprint: String,
    pkcs8_der: Vec<u8>,
    cert_der: CertificateDer<'static>,
}

impl std::fmt::Debug for PeerIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PeerIdentity")
            .field("device_id", &self.device_id)
            .field("fingerprint", &self.fingerprint)
            .finish()
    }
}

impl PeerIdentity {
    pub fn load_or_create(data_dir: &Path, device_id: &str) -> anyhow::Result<Self> {
        std::fs::create_dir_all(data_dir)?;
        let path = data_dir.join(IDENTITY_KEY_FILE);
        let pkcs8_der = match std::fs::read(&path) {
            Ok(bytes) if Ed25519KeyPair::from_pkcs8(&bytes).is_ok() => bytes,
            _ => {
                let rng = ring::rand::SystemRandom::new();
                let doc = Ed25519KeyPair::generate_pkcs8(&rng)
                    .map_err(|_| anyhow::anyhow!("failed to generate Ed25519 peer identity key"))?;
                let bytes = doc.as_ref().to_vec();
                write_key_file(&path, &bytes)?;
                bytes
            }
        };
        Self::from_pkcs8(device_id, pkcs8_der)
    }

    pub fn ephemeral(device_id: &str) -> anyhow::Result<Self> {
        let rng = ring::rand::SystemRandom::new();
        let doc = Ed25519KeyPair::generate_pkcs8(&rng)
            .map_err(|_| anyhow::anyhow!("failed to generate ephemeral Ed25519 key"))?;
        Self::from_pkcs8(device_id, doc.as_ref().to_vec())
    }

    pub fn from_pkcs8(device_id: &str, pkcs8_der: Vec<u8>) -> anyhow::Result<Self> {
        let pair = Ed25519KeyPair::from_pkcs8(&pkcs8_der)
            .map_err(|_| anyhow::anyhow!("invalid PKCS#8 Ed25519 peer key"))?;
        let pub_slice = pair.public_key().as_ref();
        let mut public_key = [0u8; 32];
        public_key.copy_from_slice(pub_slice);
        let public_key_b64 = B64URL.encode(public_key);
        let fingerprint = format_fingerprint(&public_key);

        let cert_der = build_self_signed_cert(device_id, &pkcs8_der)?;
        Ok(Self {
            device_id: device_id.to_string(),
            public_key,
            public_key_b64,
            fingerprint,
            pkcs8_der,
            cert_der,
        })
    }

    pub fn cert_chain(&self) -> Vec<CertificateDer<'static>> {
        vec![self.cert_der.clone()]
    }

    pub fn private_key(&self) -> PrivateKeyDer<'static> {
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.pkcs8_der.clone()))
    }

    pub fn server_tls_config(
        &self,
        store: Arc<PeerStore>,
        alpn_protocols: Vec<Vec<u8>>,
        allow_untrusted_for_pairing: bool,
    ) -> anyhow::Result<Arc<rustls::ServerConfig>> {
        let verifier: Arc<dyn ClientCertVerifier> = if allow_untrusted_for_pairing {
            Arc::new(PairingClientVerifier::new())
        } else {
            Arc::new(TrustedClientVerifier::new(store))
        };
        let mut cfg = rustls::ServerConfig::builder_with_provider(crypto_provider())
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_client_cert_verifier(verifier)
            .with_single_cert(self.cert_chain(), self.private_key())?;
        cfg.alpn_protocols = alpn_protocols;
        Ok(Arc::new(cfg))
    }

    pub fn client_tls_config(
        &self,
        expected_server_pubkey: [u8; 32],
        alpn_protocols: Vec<Vec<u8>>,
    ) -> anyhow::Result<Arc<rustls::ClientConfig>> {
        let verifier = Arc::new(PinnedServerVerifier::new(expected_server_pubkey));
        let mut cfg = rustls::ClientConfig::builder_with_provider(crypto_provider())
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_client_auth_cert(self.cert_chain(), self.private_key())?;
        cfg.alpn_protocols = alpn_protocols;
        Ok(Arc::new(cfg))
    }

    /// TLS 1.3 client config for interactive LAN pairing (`ALPN_PAIR_LAN`).
    /// Verifies the server presents a valid self-signed Ed25519 certificate (and optionally
    /// matches the mDNS fingerprint hint), while actual identity authentication is enforced
    /// via SPAKE2 + key confirmation bound to both Ed25519 public keys.
    pub fn client_tls_config_unpinned(
        &self,
        expected_fingerprint: Option<String>,
        alpn_protocols: Vec<Vec<u8>>,
    ) -> anyhow::Result<Arc<rustls::ClientConfig>> {
        let verifier = Arc::new(UnpinnedEd25519ServerVerifier::new(expected_fingerprint));
        let mut cfg = rustls::ClientConfig::builder_with_provider(crypto_provider())
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_client_auth_cert(self.cert_chain(), self.private_key())?;
        cfg.alpn_protocols = alpn_protocols;
        Ok(Arc::new(cfg))
    }

    pub fn server_quic_config(&self, store: Arc<PeerStore>) -> anyhow::Result<quinn::ServerConfig> {
        // Accept trusted peer ALPN, URI pairing ALPN, and interactive LAN pairing ALPN on
        // the same QUIC endpoint; post-handshake dispatch enforces trust / pairing rules.
        let tls = self.server_tls_config(
            store,
            vec![
                ALPN_PEER.to_vec(),
                ALPN_PAIR.to_vec(),
                ALPN_PAIR_LAN.to_vec(),
            ],
            true,
        )?;
        let quic_crypto = quinn::crypto::rustls::QuicServerConfig::try_from(tls)?;
        let mut server_cfg = quinn::ServerConfig::with_crypto(Arc::new(quic_crypto));
        let mut transport = quinn::TransportConfig::default();
        let timers = QuicTimers::SERVER;
        transport.max_idle_timeout(Some(timers.idle_timeout.try_into()?));
        transport.keep_alive_interval(timers.keep_alive);
        transport.max_concurrent_bidi_streams(256u32.into());
        transport.max_concurrent_uni_streams(64u32.into());
        // Larger flow-control windows avoid mid-snapshot pauses on higher-BDP Tailscale links.
        transport.stream_receive_window(quinn::VarInt::from_u32(4 * 1024 * 1024));
        transport.receive_window(quinn::VarInt::from_u32(16 * 1024 * 1024));
        transport.send_window(16 * 1024 * 1024);
        // Conservative initial MTU keeps Tailscale (1280B WireGuard MTU) free of PMTUD stalls.
        transport.initial_mtu(1200);
        transport.min_mtu(1200);
        server_cfg.transport_config(Arc::new(transport));
        Ok(server_cfg)
    }

    pub fn client_quic_config(
        &self,
        expected_server_pubkey: [u8; 32],
        alpn: &[u8],
        clamp_mtu_1200: bool,
        timers: QuicTimers,
    ) -> anyhow::Result<quinn::ClientConfig> {
        let tls = self.client_tls_config(expected_server_pubkey, vec![alpn.to_vec()])?;
        build_client_quic_config(tls, clamp_mtu_1200, timers)
    }

    pub fn client_quic_config_unpinned(
        &self,
        expected_fingerprint: Option<String>,
        alpn: &[u8],
        clamp_mtu_1200: bool,
        timers: QuicTimers,
    ) -> anyhow::Result<quinn::ClientConfig> {
        let tls = self.client_tls_config_unpinned(expected_fingerprint, vec![alpn.to_vec()])?;
        build_client_quic_config(tls, clamp_mtu_1200, timers)
    }
}

/// QUIC idle timeout and transport keep-alive for one side of a connection.
///
/// The idle timeout is negotiated as the minimum of both sides, so a server
/// offering 60 s keeps desktop dialers at their own 20 s while a phone that
/// asks for 60 s gets it. Keep-alive is sent by each side independently and
/// only when it has sent nothing else for that long; links already carry the
/// app-level `Ping` heartbeat, so the server (which never needs to keep a NAT
/// binding open) and phones (whose `Ping` is the heartbeat) send none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuicTimers {
    pub idle_timeout: Duration,
    pub keep_alive: Option<Duration>,
}

impl QuicTimers {
    /// Desktop/server dialers: unchanged from the original transport.
    pub const DESKTOP_CLIENT: Self = Self {
        idle_timeout: Duration::from_secs(20),
        keep_alive: Some(Duration::from_secs(5)),
    };
    /// Phones: the app-level heartbeat keeps the link and its NAT binding alive.
    pub const MOBILE_CLIENT: Self = Self {
        idle_timeout: Duration::from_secs(60),
        keep_alive: None,
    };
    /// Every accepting endpoint.
    pub const SERVER: Self = Self {
        idle_timeout: Duration::from_secs(60),
        keep_alive: None,
    };
}

fn build_client_quic_config(
    tls: Arc<rustls::ClientConfig>,
    clamp_mtu_1200: bool,
    timers: QuicTimers,
) -> anyhow::Result<quinn::ClientConfig> {
    let quic_crypto = quinn::crypto::rustls::QuicClientConfig::try_from(tls)?;
    let mut client_cfg = quinn::ClientConfig::new(Arc::new(quic_crypto));
    let mut transport = quinn::TransportConfig::default();
    transport.max_idle_timeout(Some(timers.idle_timeout.try_into()?));
    transport.keep_alive_interval(timers.keep_alive);
    transport.max_concurrent_bidi_streams(256u32.into());
    transport.max_concurrent_uni_streams(64u32.into());
    if timers == QuicTimers::MOBILE_CLIENT {
        transport.stream_receive_window(quinn::VarInt::from_u32(2 * 1024 * 1024));
        transport.receive_window(quinn::VarInt::from_u32(4 * 1024 * 1024));
        transport.send_window(4 * 1024 * 1024);
    } else {
        transport.stream_receive_window(quinn::VarInt::from_u32(4 * 1024 * 1024));
        transport.receive_window(quinn::VarInt::from_u32(16 * 1024 * 1024));
        transport.send_window(16 * 1024 * 1024);
    }
    if clamp_mtu_1200 {
        transport.initial_mtu(1200);
        transport.min_mtu(1200);
        transport.mtu_discovery_config(None);
    }
    client_cfg.transport_config(Arc::new(transport));
    Ok(client_cfg)
}

pub fn decode_public_key(b64: &str) -> anyhow::Result<[u8; 32]> {
    let bytes = B64URL
        .decode(b64.trim())
        .map_err(|e| anyhow::anyhow!("invalid base64url public key: {e}"))?;
    let key: [u8; 32] = bytes
        .try_into()
        .map_err(|_| anyhow::anyhow!("Ed25519 public key must be 32 bytes"))?;
    Ok(key)
}

pub fn encode_public_key(pubkey: &[u8; 32]) -> String {
    B64URL.encode(pubkey)
}

pub fn format_fingerprint(pubkey: &[u8; 32]) -> String {
    let digest = Sha256::digest(pubkey);
    let hex: String = digest[..8].iter().map(|b| format!("{b:02X}")).collect();
    format!(
        "{}-{}-{}-{}",
        &hex[0..4],
        &hex[4..8],
        &hex[8..12],
        &hex[12..16]
    )
}

pub fn extract_ed25519_pubkey(cert: &CertificateDer<'_>) -> Result<[u8; 32], TlsError> {
    let (_, parsed) = x509_parser::parse_x509_certificate(cert.as_ref())
        .map_err(|_| TlsError::InvalidCertificate(rustls::CertificateError::BadEncoding))?;
    // Verify self-signature on the certificate using its own Ed25519 SPKI.
    let spki = parsed.public_key();
    let raw_key = spki.subject_public_key.data.as_ref();
    let key: [u8; 32] = raw_key
        .try_into()
        .map_err(|_| TlsError::InvalidCertificate(rustls::CertificateError::BadSignature))?;
    let tbs = parsed.tbs_certificate.as_ref();
    let sig = parsed.signature_value.data.as_ref();
    UnparsedPublicKey::new(&ED25519, &key)
        .verify(tbs, sig)
        .map_err(|_| TlsError::InvalidCertificate(rustls::CertificateError::BadSignature))?;
    Ok(key)
}

fn build_self_signed_cert(
    device_id: &str,
    pkcs8_der: &[u8],
) -> anyhow::Result<CertificateDer<'static>> {
    let pkcs8 = PrivatePkcs8KeyDer::from(pkcs8_der.to_vec());
    let key_pair = RcgenKeyPair::from_pkcs8_der_and_sign_algo(&pkcs8, &PKCS_ED25519)?;
    let mut params = CertificateParams::default();
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, format!("zeronium-{device_id}"));
    params.distinguished_name = dn;
    let san_dns = format!("{}.device.zeronium.local", sanitize_dns_label(device_id));
    if let Ok(name) = san_dns.try_into() {
        params.subject_alt_names = vec![SanType::DnsName(name)];
    }
    let cert = params.self_signed(&key_pair)?;
    Ok(cert.der().clone())
}

fn sanitize_dns_label(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .take(50)
        .collect();
    if cleaned.is_empty() {
        "peer".to_string()
    } else {
        cleaned.to_ascii_lowercase()
    }
}

fn write_key_file(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    let tmp = path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = file.set_permissions(std::fs::Permissions::from_mode(0o600));
    }
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[derive(Debug)]
struct PinnedServerVerifier {
    expected: [u8; 32],
    provider: Arc<CryptoProvider>,
}

impl PinnedServerVerifier {
    fn new(expected: [u8; 32]) -> Self {
        Self {
            expected,
            provider: crypto_provider(),
        }
    }
}

impl ServerCertVerifier for PinnedServerVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        let key = extract_ed25519_pubkey(end_entity)?;
        if key == self.expected {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(TlsError::InvalidCertificate(
                rustls::CertificateError::UnknownIssuer,
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls12_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }
}

#[derive(Debug)]
struct UnpinnedEd25519ServerVerifier {
    expected_fingerprint: Option<String>,
    provider: Arc<CryptoProvider>,
}

impl UnpinnedEd25519ServerVerifier {
    fn new(expected_fingerprint: Option<String>) -> Self {
        Self {
            expected_fingerprint,
            provider: crypto_provider(),
        }
    }
}

impl ServerCertVerifier for UnpinnedEd25519ServerVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        let key = extract_ed25519_pubkey(end_entity)?;
        if let Some(expected) = &self.expected_fingerprint
            && !expected.is_empty()
            && format_fingerprint(&key) != *expected
        {
            return Err(TlsError::InvalidCertificate(
                rustls::CertificateError::UnknownIssuer,
            ));
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls12_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }
}

#[derive(Debug)]
struct TrustedClientVerifier {
    store: Arc<PeerStore>,
    provider: Arc<CryptoProvider>,
}

impl TrustedClientVerifier {
    fn new(store: Arc<PeerStore>) -> Self {
        Self {
            store,
            provider: crypto_provider(),
        }
    }
}

impl ClientCertVerifier for TrustedClientVerifier {
    fn root_hint_subjects(&self) -> &[RustlsDn] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, TlsError> {
        let key = extract_ed25519_pubkey(end_entity)?;
        if self.store.find_by_pubkey(&key).is_some() {
            Ok(ClientCertVerified::assertion())
        } else {
            Err(TlsError::InvalidCertificate(
                rustls::CertificateError::UnknownIssuer,
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls12_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }
}

/// Accepts any valid self-signed Ed25519 client certificate during TLS handshake;
/// the accept loop immediately enforces `PeerStore` membership for `ALPN_PEER`
/// and one-time pairing secret verification for `ALPN_PAIR`.
#[derive(Debug)]
struct PairingClientVerifier {
    provider: Arc<CryptoProvider>,
}

impl PairingClientVerifier {
    fn new() -> Self {
        Self {
            provider: crypto_provider(),
        }
    }
}

impl ClientCertVerifier for PairingClientVerifier {
    fn root_hint_subjects(&self) -> &[RustlsDn] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, TlsError> {
        let _ = extract_ed25519_pubkey(end_entity)?;
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls12_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }
}

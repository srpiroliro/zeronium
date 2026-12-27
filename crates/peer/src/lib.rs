pub mod discovery;
pub mod identity;
pub mod lan_pair;
pub mod mdns;
pub mod node;
pub mod protocol;
pub mod routes;
pub mod store;
pub mod stream;
pub mod tcp_mux;

pub use discovery::discover_local_routes;
pub use identity::{
    ALPN_PAIR, ALPN_PAIR_LAN, ALPN_PEER, PeerIdentity, QuicTimers, decode_public_key,
    encode_public_key, format_fingerprint,
};
pub use lan_pair::{
    IncomingLanPairing, LAN_PAIRING_MAX_ATTEMPTS, LAN_PAIRING_TTL, OutgoingLanPairing,
    OutgoingPairingStatus, SubmitCodeOutcome,
};
pub use mdns::{DiscoveredLanPeer, MDNS_SERVICE_TYPE};
pub use node::{
    IncomingStreamHandler, LocalPeerInfo, PeerError, PeerEvent, PeerNode, PeerNodeConfig,
    PeerSnapshot, PeerStatus,
};
pub use protocol::{CtrlMessage, LanPairMsg, PairRequest, PairResponse};
pub use routes::{DEFAULT_PEER_PORT, PeerRoute, RouteHealth, RouteKind, classify_host, should_promote_route};
pub use store::{DEFAULT_PAIRING_TTL, PairingBundle, PairingGrant, PeerAccess, PeerStore, TrustedPeer};
pub use stream::{
    DOC_FRAME_DELTA, DOC_FRAME_DELTA_DEFLATE, DOC_FRAME_VV, FrameReader, MAX_FRAME_BYTES,
    PeerConnection, PeerStream, PeerTransport, StreamKind, decode_doc_delta_frame,
    encode_doc_delta_frame, encode_doc_vv_frame, read_frame, read_stream_header, write_frame,
    write_stream_header, write_stream_header_with_frame,
};

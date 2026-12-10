pub mod discovery;
pub mod identity;
pub mod mdns;
pub mod node;
pub mod protocol;
pub mod routes;
pub mod store;
pub mod stream;
pub mod tcp_mux;

pub use discovery::discover_local_routes;
pub use identity::{ALPN_PAIR, ALPN_PEER, PeerIdentity, decode_public_key, encode_public_key, format_fingerprint};
pub use mdns::{DiscoveredLanPeer, MDNS_SERVICE_TYPE};
pub use node::{
    IncomingStreamHandler, LocalPeerInfo, PeerError, PeerEvent, PeerNode, PeerNodeConfig,
    PeerSnapshot, PeerStatus,
};
pub use protocol::{CtrlMessage, PairRequest, PairResponse};
pub use routes::{DEFAULT_PEER_PORT, PeerRoute, RouteHealth, RouteKind, classify_host, should_promote_route};
pub use store::{DEFAULT_PAIRING_TTL, PairingBundle, PairingGrant, PeerStore, TrustedPeer};
pub use stream::{
    FrameReader, MAX_FRAME_BYTES, PeerConnection, PeerStream, PeerTransport, StreamKind,
    read_frame, read_stream_header, write_frame, write_stream_header,
};

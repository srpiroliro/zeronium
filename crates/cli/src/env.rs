pub const DEFAULT_EDGE_URL: &str = "";

pub const DEFAULT_WORKOS_CLIENT_ID: &str = "";

pub fn edge_url_from_env() -> String {
    String::new()
}

pub fn workos_client_id_from_env(_edge_token: &Option<String>) -> Option<String> {
    None
}

pub fn ipc_port_from_env() -> u16 {
    ipc_port_from(std::env::var("ZERONIUM_IPC_PORT").ok().as_deref())
}

pub fn ipc_port_from(value: Option<&str>) -> u16 {
    value.and_then(|p| p.parse().ok()).unwrap_or(DEFAULT_IPC_PORT)
}

pub const DEFAULT_IPC_PORT: u16 = 27654;

pub const DEFAULT_PEER_PORT: u16 = 27655;

pub fn peer_port_from_env() -> u16 {
    std::env::var("ZERONIUM_PEER_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(DEFAULT_PEER_PORT)
}

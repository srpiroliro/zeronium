pub fn ipc_port_from_env() -> u16 {
    ipc_port_from(std::env::var("ZERONIUM_IPC_PORT").ok().as_deref())
}

pub fn ipc_port_from(value: Option<&str>) -> u16 {
    value.and_then(|p| p.parse().ok()).unwrap_or(DEFAULT_IPC_PORT)
}

/// Zeronium's own port: upstream Zeron's engine listens on [`OLD_IPC_PORT`], and both
/// apps can be installed on one device.
pub const DEFAULT_IPC_PORT: u16 = 27754;

/// The default up to Zeronium 0.3.30, and still upstream Zeron's. The desktop app looks
/// here for an older Zeronium engine that is still running after an update.
pub const OLD_IPC_PORT: u16 = 27654;

pub const DEFAULT_PEER_PORT: u16 = 27655;

pub fn peer_port_from_env() -> u16 {
    std::env::var("ZERONIUM_PEER_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(DEFAULT_PEER_PORT)
}

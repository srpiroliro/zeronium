pub async fn status(config: zeronium_engine::EngineConfig) -> anyhow::Result<()> {
    println!("Data dir: {}", config.data_dir.display());
    println!("Mode:     local-first (direct P2P)");
    match zeronium_engine::InstanceLock::holder(&config.data_dir) {
        Some(pid) => println!("Engine:   running (pid {pid})"),
        None => println!("Engine:   not running"),
    }
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], config.ipc_port));
    let ipc = std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(500));
    println!(
        "IPC:      {} 127.0.0.1:{}",
        if ipc.is_ok() {
            "listening on"
        } else {
            "not listening on"
        },
        config.ipc_port
    );
    Ok(())
}

pub async fn sync_cli(ipc_port: u16, data_dir: &std::path::Path) -> anyhow::Result<()> {
    let client = zeronium_rpc::connect_ipc(ipc_port, Some(data_dir))
        .await
        .map_err(|e| {
            anyhow::anyhow!("no engine listening on 127.0.0.1:{ipc_port} ({e}) — is zeronium running?")
        })?;
    let status = client
        .call(zeronium_rpc::methods::SYNC_STATUS, serde_json::json!({}))
        .await
        .map_err(|e| anyhow::anyhow!("SyncStatus failed: {e}"))?;
    println!(
        "Device: {}",
        status
            .get("deviceId")
            .and_then(|v| v.as_str())
            .unwrap_or("?")
    );
    let chats = status
        .get("chats")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    if chats.is_empty() {
        println!("Chats:  none open");
    }
    for chat in &chats {
        let id = chat
            .get("chatId")
            .and_then(|v| v.as_str())
            .map(|s| &s[..s.len().min(8)])
            .unwrap_or("?");
        let state = chat
            .get("state")
            .and_then(|v| v.as_str())
            .unwrap_or("local");
        println!("Chat {id}: {state}");
    }
    Ok(())
}

use std::path::Path;

use zeronium_cli::PeerCommand;
use zeronium_rpc::methods;

async fn connect(ipc_port: u16, data_dir: &Path) -> anyhow::Result<zeronium_rpc::RpcClient> {
    zeronium_rpc::connect_ipc(ipc_port, Some(data_dir))
        .await
        .map_err(|e| {
            anyhow::anyhow!(
                "no engine listening on 127.0.0.1:{ipc_port} ({e}) — start `zeronium headless` or the Zeronium desktop app first"
            )
        })
}

pub async fn pair(
    ttl_secs: Option<u64>,
    label: Option<String>,
    json: bool,
    ipc_port: u16,
    data_dir: &Path,
) -> anyhow::Result<()> {
    let client = connect(ipc_port, data_dir).await?;
    let mut params = serde_json::Map::new();
    if let Some(ttl) = ttl_secs {
        params.insert("ttlSecs".into(), serde_json::json!(ttl));
    }
    if let Some(label) = label {
        params.insert("label".into(), serde_json::json!(label));
    }
    let reply = client
        .call(methods::CREATE_PAIRING, serde_json::Value::Object(params))
        .await
        .map_err(|e| anyhow::anyhow!("CreatePairing failed: {e}"))?;
    if json {
        println!("{}", serde_json::to_string_pretty(&reply)?);
        return Ok(());
    }
    let uri = reply["uri"].as_str().unwrap_or_default();
    let fingerprint = reply["fingerprint"].as_str().unwrap_or_default();
    let device_id = reply["deviceId"].as_str().unwrap_or_default();
    let name = reply["name"].as_str().unwrap_or_default();
    println!("Pairing ready for {name} ({device_id})");
    println!("Fingerprint: {fingerprint}");
    if let Some(routes) = reply["routes"].as_array() {
        let addrs: Vec<String> = routes
            .iter()
            .filter_map(|r| {
                Some(format!(
                    "{}:{} [{}]",
                    r["addr"].as_str()?,
                    r["port"].as_u64()?,
                    r["kind"].as_str()?
                ))
            })
            .collect();
        if !addrs.is_empty() {
            println!("Routes:      {}", addrs.join(", "));
        }
    }
    println!();
    println!("Run on the other device:");
    println!("  zeronium peer add '{uri}'");
    println!();
    println!("Or paste this URI into Settings → Devices → Connect to Device:");
    println!("  {uri}");
    Ok(())
}

pub async fn run(
    command: PeerCommand,
    ipc_port: u16,
    data_dir: &Path,
) -> anyhow::Result<()> {
    let client = connect(ipc_port, data_dir).await?;
    match command {
        PeerCommand::Info { json } => {
            let info = client
                .call(methods::PEER_INFO, serde_json::json!({}))
                .await
                .map_err(|e| anyhow::anyhow!("PeerInfo failed: {e}"))?;
            if json {
                println!("{}", serde_json::to_string_pretty(&info)?);
                return Ok(());
            }
            println!(
                "Device:      {} ({})",
                info["name"].as_str().unwrap_or("?"),
                info["deviceId"].as_str().unwrap_or("?")
            );
            println!("Platform:    {}", info["platform"].as_str().unwrap_or("?"));
            println!("Fingerprint: {}", info["fingerprint"].as_str().unwrap_or("?"));
            println!("Peer Port:   {}", info["port"].as_u64().unwrap_or(0));
            let routes = info["routes"].as_array().cloned().unwrap_or_default();
            if routes.is_empty() {
                println!("Routes:      (none)");
            } else {
                println!("Routes:");
                for r in routes {
                    println!(
                        "  - {}:{} ({})",
                        r["addr"].as_str().unwrap_or("?"),
                        r["port"].as_u64().unwrap_or(0),
                        r["kind"].as_str().unwrap_or("?"),
                    );
                }
            }
            Ok(())
        }
        PeerCommand::List { json } => {
            let peers = client
                .call(methods::LIST_PEERS, serde_json::json!({}))
                .await
                .map_err(|e| anyhow::anyhow!("ListPeers failed: {e}"))?;
            if json {
                println!("{}", serde_json::to_string_pretty(&peers)?);
                return Ok(());
            }
            let list = peers.as_array().cloned().unwrap_or_default();
            if list.is_empty() {
                println!("No paired devices yet. Run `zeronium pair` on another device and `zeronium peer add <uri>` here.");
                return Ok(());
            }
            for peer in list {
                let name = peer["name"].as_str().unwrap_or("?");
                let id = peer["deviceId"].as_str().unwrap_or("?");
                let fp = peer["fingerprint"].as_str().unwrap_or("?");
                let status = &peer["status"];
                let state = status["state"].as_str().unwrap_or("unknown");
                let summary = match state {
                    "online" => {
                        let addr = status["addr"].as_str().unwrap_or("?");
                        let kind = status["routeKind"].as_str().unwrap_or("?");
                        let transport = status["transport"].as_str().unwrap_or("?");
                        let rtt = status["rttMs"]
                            .as_u64()
                            .map(|ms| format!(" · {ms}ms"))
                            .unwrap_or_default();
                        format!("ONLINE via {addr} ({kind}/{transport}{rtt})")
                    }
                    "reconnecting" => {
                        let err = status["lastError"]
                            .as_str()
                            .map(|e| format!(" ({e})"))
                            .unwrap_or_default();
                        format!("reconnecting{err}")
                    }
                    "connecting" => "connecting".into(),
                    "offline" => {
                        let err = status["lastError"]
                            .as_str()
                            .map(|e| format!(" ({e})"))
                            .unwrap_or_default();
                        format!("offline{err}")
                    }
                    other => other.to_string(),
                };
                println!("{name}  [{id}]  fp:{fp}");
                println!("  Status: {summary}");
                if let Some(routes) = peer["routes"].as_array() {
                    let parts: Vec<String> = routes
                        .iter()
                        .filter_map(|r| {
                            Some(format!(
                                "{} [{}]{}",
                                r["id"].as_str()?,
                                r["kind"].as_str()?,
                                if r["learned"].as_bool() == Some(true) {
                                    " (learned)"
                                } else {
                                    ""
                                }
                            ))
                        })
                        .collect();
                    if !parts.is_empty() {
                        println!("  Routes: {}", parts.join(", "));
                    }
                }
            }
            Ok(())
        }
        PeerCommand::Add { uri, json } => {
            let reply = client
                .call(methods::REDEEM_PAIRING, serde_json::json!({ "uri": uri }))
                .await
                .map_err(|e| anyhow::anyhow!("pairing failed: {e}"))?;
            if json {
                println!("{}", serde_json::to_string_pretty(&reply)?);
                return Ok(());
            }
            let peer = &reply["peer"];
            println!(
                "Paired with {} ({})",
                peer["name"].as_str().unwrap_or("?"),
                peer["deviceId"].as_str().unwrap_or("?"),
            );
            Ok(())
        }
        PeerCommand::Remove { device_id } => {
            let reply = client
                .call(methods::REMOVE_PEER, serde_json::json!({ "deviceId": device_id }))
                .await
                .map_err(|e| anyhow::anyhow!("RemovePeer failed: {e}"))?;
            if reply["removed"].as_bool() == Some(true) {
                println!("Unpaired {device_id}.");
            } else {
                println!("Peer {device_id} was not paired.");
            }
            Ok(())
        }
        PeerCommand::RouteAdd {
            device_id,
            addr,
            port,
        } => {
            let mut params = serde_json::json!({ "deviceId": device_id, "addr": addr });
            if let Some(p) = port {
                params["port"] = serde_json::json!(p);
            }
            client
                .call(methods::ADD_PEER_ROUTE, params)
                .await
                .map_err(|e| anyhow::anyhow!("AddPeerRoute failed: {e}"))?;
            println!("Added route `{addr}` to {device_id}.");
            Ok(())
        }
        PeerCommand::RouteRemove {
            device_id,
            route_id,
        } => {
            client
                .call(
                    methods::REMOVE_PEER_ROUTE,
                    serde_json::json!({ "deviceId": device_id, "routeId": route_id }),
                )
                .await
                .map_err(|e| anyhow::anyhow!("RemovePeerRoute failed: {e}"))?;
            println!("Removed route `{route_id}` from {device_id}.");
            Ok(())
        }
        PeerCommand::Retry { device_id } => {
            client
                .call(methods::RETRY_PEER, serde_json::json!({ "deviceId": device_id }))
                .await
                .map_err(|e| anyhow::anyhow!("RetryPeer failed: {e}"))?;
            println!("Triggered reconnect to {device_id}.");
            Ok(())
        }
    }
}

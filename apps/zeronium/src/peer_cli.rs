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
    one_way: bool,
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
    if one_way {
        params.insert("access".into(), serde_json::json!("outboundOnly"));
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
                if peer["access"].as_str() == Some("outboundOnly") {
                    println!("  Access: One-way (outbound only)");
                }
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
        PeerCommand::Add { uri, one_way, json } => {
            let mut params = serde_json::json!({ "uri": uri });
            if one_way {
                params["access"] = serde_json::json!("outboundOnly");
            }
            let reply = client
                .call(methods::REDEEM_PAIRING, params)
                .await
                .map_err(|e| anyhow::anyhow!("pairing failed: {e}"))?;
            if json {
                println!("{}", serde_json::to_string_pretty(&reply)?);
                return Ok(());
            }
            let peer = &reply["peer"];
            let mode_note = if peer["access"].as_str() == Some("outboundOnly") {
                " (one-way, outbound only)"
            } else {
                ""
            };
            println!(
                "Paired with {} ({}){mode_note}",
                peer["name"].as_str().unwrap_or("?"),
                peer["deviceId"].as_str().unwrap_or("?"),
            );
            Ok(())
        }
        PeerCommand::Access { device_id, mode } => {
            let access = match mode.trim().to_ascii_lowercase().as_str() {
                "full" | "two-way" | "twoway" | "bidirectional" => "full",
                "one-way" | "oneway" | "outbound-only" | "outboundonly" => "outboundOnly",
                other => anyhow::bail!(
                    "unknown access mode {other:?}; expected `full` or `one-way`"
                ),
            };
            let reply = client
                .call(
                    methods::SET_PEER_ACCESS,
                    serde_json::json!({ "deviceId": device_id, "access": access }),
                )
                .await
                .map_err(|e| anyhow::anyhow!("SetPeerAccess failed: {e}"))?;
            let name = reply["peer"]["name"].as_str().unwrap_or(&device_id);
            if access == "outboundOnly" {
                println!("{name} ({device_id}) is now one-way (outbound only).");
            } else {
                println!("{name} ({device_id}) now has full two-way access.");
            }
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
        PeerCommand::Nearby { json } => {
            let nearby = nearby(&client).await?;
            let paired = paired_ids(&client).await?;
            if json {
                let list: Vec<serde_json::Value> = nearby
                    .into_iter()
                    .map(|mut d| {
                        let id = d["deviceId"].as_str().unwrap_or_default().to_owned();
                        d["paired"] = serde_json::json!(paired.contains(&id));
                        d
                    })
                    .collect();
                println!("{}", serde_json::to_string_pretty(&list)?);
                return Ok(());
            }
            if nearby.is_empty() {
                println!("No Zeronium devices found on this network.");
                println!("On the other device, open Zeronium or run `zeronium headless` there; both must be on the same network.");
                return Ok(());
            }
            for d in &nearby {
                let id = d["deviceId"].as_str().unwrap_or("?");
                let state = if paired.iter().any(|p| p == id) {
                    "paired"
                } else if d["lanPair"].as_bool() == Some(true) {
                    "pair with `zeronium peer pair`"
                } else {
                    "pairs only by link (`zeronium pair` there)"
                };
                println!(
                    "{}  ({})  {}:{}  [{id}]  {state}",
                    d["name"].as_str().unwrap_or("?"),
                    d["platform"].as_str().unwrap_or("?"),
                    d["addr"].as_str().unwrap_or("?"),
                    d["port"].as_u64().unwrap_or(0),
                );
            }
            Ok(())
        }
        PeerCommand::Pair { device, one_way } => pair_on_lan(&client, &device, one_way).await,
        PeerCommand::Listen => listen(&client).await,
    }
}

/// The devices mDNS has found on this network, after asking for a fresh look.
async fn nearby(client: &zeronium_rpc::RpcClient) -> anyhow::Result<Vec<serde_json::Value>> {
    client
        .call(methods::SCAN_NEARBY_PEERS, serde_json::json!({}))
        .await
        .map_err(|e| anyhow::anyhow!("ScanNearbyPeers failed: {e}"))?;
    let mut rx = client
        .subscribe(methods::WATCH_NEARBY_PEERS, serde_json::json!({}))
        .await
        .map_err(|e| anyhow::anyhow!("WatchNearbyPeers failed: {e}"))?;
    // Answers come back over a second or two: keep the newest list seen in 3 s.
    let mut latest = Vec::new();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
    while let Ok(Some(list)) = tokio::time::timeout_at(deadline, rx.recv()).await {
        latest = list.as_array().cloned().unwrap_or_default();
    }
    Ok(latest)
}

async fn paired_ids(client: &zeronium_rpc::RpcClient) -> anyhow::Result<Vec<String>> {
    let peers = client
        .call(methods::LIST_PEERS, serde_json::json!({}))
        .await
        .map_err(|e| anyhow::anyhow!("ListPeers failed: {e}"))?;
    Ok(peers
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| p["deviceId"].as_str().map(str::to_owned))
        .collect())
}

/// The nearby device `key` names: by id, or by name (any case).
fn pick_nearby<'a>(nearby: &'a [serde_json::Value], key: &str) -> anyhow::Result<&'a serde_json::Value> {
    if let Some(d) = nearby.iter().find(|d| d["deviceId"] == key) {
        return Ok(d);
    }
    let named: Vec<&serde_json::Value> = nearby
        .iter()
        .filter(|d| d["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(key)))
        .collect();
    match named.as_slice() {
        [one] => Ok(one),
        [] => anyhow::bail!(
            "No device called {key:?} on this network. Found: {}",
            if nearby.is_empty() {
                "none (see `zeronium peer nearby`)".to_owned()
            } else {
                nearby
                    .iter()
                    .map(|d| d["name"].as_str().unwrap_or("?").to_owned())
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        ),
        many => anyhow::bail!(
            "{} devices are called {key:?}; use an id: {}",
            many.len(),
            many.iter().map(|d| d["deviceId"].as_str().unwrap_or("?")).collect::<Vec<_>>().join(", ")
        ),
    }
}

/// One line from stdin: typed at the prompt, or piped in by a script (the code
/// exists only once the other device has the request, so it can't be an argument).
fn read_code(name: &str) -> anyhow::Result<Option<String>> {
    use std::io::Write as _;
    print!("Type the 6-digit code {name} shows: ");
    std::io::stdout().flush()?;
    let mut line = String::new();
    if std::io::stdin().read_line(&mut line)? == 0 {
        return Ok(None);
    }
    Ok(Some(line.trim().to_owned()))
}

async fn pair_on_lan(client: &zeronium_rpc::RpcClient, key: &str, one_way: bool) -> anyhow::Result<()> {
    let nearby = nearby(client).await?;
    let target = pick_nearby(&nearby, key)?;
    let device_id = target["deviceId"].as_str().unwrap_or_default().to_owned();
    let name = target["name"].as_str().unwrap_or("the other device").to_owned();
    let mut start_params = serde_json::json!({ "deviceId": device_id });
    if one_way {
        start_params["access"] = serde_json::json!("outboundOnly");
    }
    let session = client
        .call(methods::START_LAN_PAIRING, start_params)
        .await
        .map_err(|e| anyhow::anyhow!("Couldn't ask {name} to pair: {e}"))?;
    let session_id = session["sessionId"].as_str().unwrap_or_default().to_owned();
    println!("Asked {name} to pair. It shows a 6-digit code now (in its window, or in `zeronium peer listen` there).");
    let outcome = async {
        loop {
            let asked = name.clone();
            let Some(code) = tokio::task::spawn_blocking(move || read_code(&asked)).await?? else {
                anyhow::bail!("No code typed.");
            };
            let reply = client
                .call(
                    methods::SUBMIT_LAN_PAIRING_CODE,
                    serde_json::json!({ "sessionId": session_id, "code": code }),
                )
                .await
                .map_err(|e| anyhow::anyhow!("Pairing with {name} didn't finish: {e}"))?;
            match reply["outcome"].as_str() {
                Some("paired") => {
                    let peer = &reply["peer"];
                    println!(
                        "Paired with {} ({}). Its chats and projects sync here from now on.",
                        peer["name"].as_str().unwrap_or(&name),
                        peer["deviceId"].as_str().unwrap_or(&device_id)
                    );
                    return Ok(());
                }
                Some("wrongCode") => {
                    // `SubmitCodeOutcome` renames its variants, not their fields.
                    let left = reply["attempts_remaining"]
                        .as_u64()
                        .or_else(|| reply["attemptsRemaining"].as_u64())
                        .unwrap_or(0);
                    if left == 0 {
                        anyhow::bail!("That code was wrong, and there are no tries left. Start again.");
                    }
                    println!("That's not the code. {left} {} left.", if left == 1 { "try" } else { "tries" });
                }
                _ => anyhow::bail!("Pairing with {name} gave an answer this Zeronium doesn't know: {reply}"),
            }
        }
    }
    .await;
    if outcome.is_err() {
        let _ = client
            .call(methods::CANCEL_LAN_PAIRING, serde_json::json!({ "sessionId": session_id }))
            .await;
    }
    outcome
}

async fn listen(client: &zeronium_rpc::RpcClient) -> anyhow::Result<()> {
    let info = client
        .call(methods::PEER_INFO, serde_json::json!({}))
        .await
        .map_err(|e| anyhow::anyhow!("PeerInfo failed: {e}"))?;
    let name = info["name"].as_str().unwrap_or("this device");
    let routes: Vec<String> = info["routes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| r["kind"] == "lan")
        .filter_map(|r| Some(format!("{}:{}", r["addr"].as_str()?, r["port"].as_u64()?)))
        .collect();
    println!(
        "{name} is visible on this network{}.",
        if routes.is_empty() { String::new() } else { format!(" at {}", routes.join(", ")) }
    );
    println!("On the other device run `zeronium peer pair {name}` (or pick {name} in Settings → Devices). Ctrl-C stops.");
    let mut rx = client
        .subscribe(methods::WATCH_INCOMING_PAIRINGS, serde_json::json!({}))
        .await
        .map_err(|e| anyhow::anyhow!("WatchIncomingPairings failed: {e}"))?;
    let mut pending: Vec<(String, String, String)> = Vec::new();
    loop {
        let list = tokio::select! {
            item = rx.recv() => match item {
                Some(list) => list,
                None => anyhow::bail!("Zeronium stopped."),
            },
            _ = tokio::signal::ctrl_c() => {
                for (session, _, _) in &pending {
                    let _ = client
                        .call(methods::DECLINE_INCOMING_PAIRING, serde_json::json!({ "sessionId": session }))
                        .await;
                }
                println!();
                return Ok(());
            }
        };
        let now: Vec<serde_json::Value> = list.as_array().cloned().unwrap_or_default();
        for request in &now {
            let session = request["sessionId"].as_str().unwrap_or_default();
            if pending.iter().any(|(s, _, _)| s == session) {
                continue;
            }
            let device = request["deviceId"].as_str().unwrap_or_default().to_owned();
            let from = request["name"].as_str().unwrap_or("A device").to_owned();
            let secs = (request["expiresAtMs"].as_i64().unwrap_or(0) - chrono_now_ms()).max(0) / 1000;
            println!(
                "{from} ({}) wants to pair. Type this code there: {}   (good for {}s)",
                request["platform"].as_str().unwrap_or("?"),
                request["code"].as_str().unwrap_or("?"),
                secs
            );
            pending.push((session.to_owned(), device, from));
        }
        let ended: Vec<(String, String, String)> = pending
            .iter()
            .filter(|(s, _, _)| !now.iter().any(|r| r["sessionId"] == s.as_str()))
            .cloned()
            .collect();
        if ended.is_empty() {
            continue;
        }
        pending.retain(|(s, _, _)| now.iter().any(|r| r["sessionId"] == s.as_str()));
        let paired = paired_ids(client).await.unwrap_or_default();
        for (_, device, from) in ended {
            if paired.contains(&device) {
                println!("Paired with {from}.");
            } else {
                println!("{from}'s request ended without pairing (a wrong code, cancelled, or out of time).");
            }
        }
    }
}

fn chrono_now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_nearby_device_is_named_by_id_or_name() {
        let nearby = vec![
            serde_json::json!({ "deviceId": "d1", "name": "Imperium" }),
            serde_json::json!({ "deviceId": "d2", "name": "empire" }),
            serde_json::json!({ "deviceId": "d3", "name": "Empire" }),
        ];
        assert_eq!(pick_nearby(&nearby, "imperium").unwrap()["deviceId"], "d1");
        assert_eq!(pick_nearby(&nearby, "d3").unwrap()["deviceId"], "d3");
        assert!(pick_nearby(&nearby, "Empire").unwrap_err().to_string().contains("use an id"));
        assert!(pick_nearby(&nearby, "nope").unwrap_err().to_string().contains("Found: Imperium"));
        assert!(pick_nearby(&[], "x").unwrap_err().to_string().contains("none"));
    }
}

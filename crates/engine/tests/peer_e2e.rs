//! Real end-to-end application flow tests for zeronium's direct multi-route P2P architecture.
//!
//! Every test spins up complete `EngineRuntime` instances (real SQLite `DocsStore`, real
//! `WorkspaceHost`, real `DocHost`, real `SessionsEngine` + `MockHarness`, real git repos,
//! real `/bin/sh` PTYs, real HTTP servers, real `PeerNode` mTLS QUIC + TLS/TCP sockets, and
//! real `zeronium-client` mobile core) with ZERO cloud accounts and ZERO mocked transports.

use std::net::{IpAddr, Ipv4Addr};
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use zeronium_doc::SessionCommandPayload;
use zeronium_engine::{
    Engine, EngineConfig, EngineProfile, EngineRuntime, HarnessId, HarnessRegistry, WorkspaceScope,
};
use zeronium_harness::mock::MockHarness;
use zeronium_peer::{PairingBundle, PeerNodeConfig, PeerRoute, RouteKind};
use zeronium_proto::{
    AccessMode, AgentEvent, ChatConfig, DoneStatus, ListWorkspaceDirectoryRequest,
    ReadWorkspaceFileRequest, RunRequest, SandboxLevel, SearchWorkspaceContentRequest,
    SearchWorkspaceFilesRequest, WorkspaceTarget, WorkspaceWritableEncoding,
    WorkspaceWritableLineEnding, WriteWorkspaceFileRequest,
};
use zeronium_rpc::{RpcClient, memory_client, methods};

const TEST_TIMEOUT: Duration = Duration::from_secs(15);

fn mock_registry(reply_prefix: &'static str) -> Arc<HarnessRegistry> {
    let registry = HarnessRegistry::new();
    let harness = Arc::new(MockHarness {
        script: vec![
            AgentEvent::TextDelta {
                text: format!("{reply_prefix}: "),
            },
            AgentEvent::TextDelta {
                text: "direct-p2p-ok".into(),
            },
            AgentEvent::Done {
                status: DoneStatus::Completed,
                result: None,
                error: None,
                session_id: None,
            },
        ],
    });
    registry.register(harness);
    Arc::new(registry)
}

fn make_run_request(prompt: &str, cwd: &Path, attachments: Vec<String>) -> RunRequest {
    RunRequest {
        prompt: prompt.to_string(),
        harness: Some(HarnessId::Mock),
        model: None,
        reasoning: None,
        model_options: Default::default(),
        cwd: cwd.to_string_lossy().into_owned(),
        sandbox: SandboxLevel::WorkspaceWrite,
        auto_approve: true,
        access: AccessMode::FullAccess,
        plan: false,
        code_mode: false,
        zeronium_mcp_only: false,
        resume: None,
        attachments,
        worktree: None,
        mcp: None,
        extra_mcp: Vec::new(),
        env: Default::default(),
        system_instructions: None,
        disable_native_subagents: false,
    }
}

async fn start_peer_engine(
    data_dir: &Path,
    name: &str,
    port: u16,
    disable_quic: bool,
    reply_prefix: &'static str,
) -> (EngineRuntime, RpcClient) {
    let config = EngineConfig {
        data_dir: data_dir.to_path_buf(),
        ipc_port: 0,
        peer_port: port,
        default_harness: HarnessId::Mock,
    };
    let scope = WorkspaceScope::Local;
    let profile = EngineProfile::local(data_dir).expect("resolve local profile");

    let device_id = Engine::engine_info(&config, scope)
        .expect("engine info")
        .device_id;
    let mut peer_cfg = PeerNodeConfig::new(
        data_dir.to_path_buf(),
        device_id,
        name.to_string(),
        "macos".into(),
    );
    peer_cfg.listen_addr = IpAddr::V4(Ipv4Addr::LOCALHOST);
    peer_cfg.port = port;
    peer_cfg.enable_discovery = false;
    peer_cfg.disable_quic = disable_quic;

    let runtime = Engine::assemble_runtime_with_peer_config(
        &config,
        profile,
        mock_registry(reply_prefix),
        peer_cfg,
    )
    .await
    .expect("assemble peer engine");

    let rpc = memory_client(runtime.core().rpc_service());
    (runtime, rpc)
}

async fn wait_for<F, Fut>(desc: &str, mut cond: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = Instant::now() + TEST_TIMEOUT;
    loop {
        if cond().await {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for: {desc}"
        );
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
}

async fn pair_engines(client_a: &RpcClient, client_b: &RpcClient) -> (String, String) {
    let info_a = client_a.call(methods::PEER_INFO, json!({})).await.unwrap();
    let info_b = client_b.call(methods::PEER_INFO, json!({})).await.unwrap();
    let id_a = info_a["deviceId"].as_str().unwrap().to_string();
    let id_b = info_b["deviceId"].as_str().unwrap().to_string();

    let bundle = client_b
        .call(methods::CREATE_PAIRING, json!({ "ttlSecs": 120 }))
        .await
        .expect("CreatePairing on B");
    let uri = bundle["uri"].as_str().expect("pairing uri");

    client_a
        .call(methods::REDEEM_PAIRING, json!({ "uri": uri }))
        .await
        .expect("RedeemPairing on A");

    wait_for("A sees B online", || async {
        let peers = client_a.call(methods::LIST_PEERS, json!({})).await.unwrap();
        peers.as_array().is_some_and(|arr| {
            arr.iter()
                .any(|p| p["deviceId"] == id_b && p["status"]["state"] == "online")
        })
    })
    .await;

    wait_for("B sees A online", || async {
        let peers = client_b.call(methods::LIST_PEERS, json!({})).await.unwrap();
        peers.as_array().is_some_and(|arr| {
            arr.iter()
                .any(|p| p["deviceId"] == id_a && p["status"]["state"] == "online")
        })
    })
    .await;

    (id_a, id_b)
}

fn with_target(mut params: Value, target_device_id: &str) -> Value {
    params["targetDeviceId"] = Value::String(target_device_id.to_string());
    params
}

fn init_git_repo(dir: &Path) {
    let run = |args: &[&str]| {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "Zeronium Test")
            .env("GIT_AUTHOR_EMAIL", "test@zeronium.local")
            .env("GIT_COMMITTER_NAME", "Zeronium Test")
            .env("GIT_COMMITTER_EMAIL", "test@zeronium.local")
            .output()
            .expect("run git");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("README.md"), "# Zeronium Remote Repo\n").unwrap();
    std::fs::write(
        dir.join("src/lib.rs"),
        "pub fn greeting() -> &'static str {\n    \"hello\"\n}\n",
    )
    .unwrap();
    run(&["init", "-b", "main"]);
    run(&["add", "."]);
    run(&["commit", "-m", "initial commit"]);
    run(&["branch", "feature-p2p"]);
}

/// 1. Zero-account boot, direct mTLS QUIC pairing, single-use enforcement,
///    pairwise RegistryDoc sync, and automatic reconnect after full engine restart.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_zero_account_boot_pairing_and_restart_persistence() {
    let dir_a = tempfile::tempdir().unwrap();
    let dir_b = tempfile::tempdir().unwrap();

    let (rt_a, rpc_a) = start_peer_engine(dir_a.path(), "Laptop-A", 0, false, "A").await;
    let (rt_b, rpc_b) = start_peer_engine(dir_b.path(), "Workstation-B", 0, false, "B").await;

    // Verify local-first engine info & direct-peer-v1 capability.
    let engine_info = rpc_a.call(methods::ENGINE_INFO, json!({})).await.unwrap();
    assert_eq!(engine_info["workspaceScope"], "local");
    let caps = engine_info["capabilities"].as_array().unwrap();
    assert!(
        caps.iter()
            .any(|c| c == zeronium_proto::capabilities::DIRECT_PEER_V1),
        "missing direct-peer-v1 capability"
    );

    // Mint pairing URI on B and pair from A.
    let bundle = rpc_b
        .call(methods::CREATE_PAIRING, json!({ "ttlSecs": 120, "label": "test" }))
        .await
        .unwrap();
    let uri = bundle["uri"].as_str().unwrap().to_string();
    assert!(uri.starts_with("zeronium://pair?v=1&"));

    let redeem = rpc_a
        .call(methods::REDEEM_PAIRING, json!({ "uri": uri }))
        .await
        .expect("pairing must succeed");
    let id_b = redeem["peer"]["deviceId"].as_str().unwrap().to_string();
    assert_eq!(id_b, rt_b.core().device_id);

    // Single-use enforcement: reusing the same pairing URI must fail.
    let second = rpc_a
        .call(methods::REDEEM_PAIRING, json!({ "uri": uri }))
        .await;
    assert!(second.is_err(), "pairing URI must be single-use");

    // Verify WatchPeers reports QUIC online on A and WatchDevices replicates B's device row.
    wait_for("A sees B online over QUIC", || async {
        let peers = rpc_a.call(methods::LIST_PEERS, json!({})).await.unwrap();
        peers.as_array().is_some_and(|arr| {
            arr.iter().any(|p| {
                p["deviceId"] == id_b
                    && p["status"]["state"] == "online"
                    && p["status"]["transport"] == "quic"
            })
        })
    })
    .await;

    wait_for("Registry synced B's device row to A", || async {
        rt_a.core()
            .workspace
            .read_devices()
            .unwrap_or_default()
            .iter()
            .any(|d| d.id == id_b)
    })
    .await;

    // Shut down Engine A completely and restart from the same data_dir.
    let id_a = rt_a.core().device_id.clone();
    drop(rpc_a);
    rt_a.shutdown().await;
    drop(rt_a);

    wait_for("B observes A offline after shutdown", || async {
        let peers = rpc_b.call(methods::LIST_PEERS, json!({})).await.unwrap();
        peers.as_array().is_some_and(|arr| {
            arr.iter()
                .any(|p| p["deviceId"] == id_a && p["status"]["state"] != "online")
        })
    })
    .await;

    let (rt_a2, rpc_a2) = start_peer_engine(dir_a.path(), "Laptop-A", 0, false, "A").await;
    assert_eq!(rt_a2.core().device_id, id_a, "device_id must persist across restart");

    // A must reconnect to B automatically from peers.json with zero re-pairing.
    wait_for("Restarted A automatically reconnects to B", || async {
        let peers = rpc_a2.call(methods::LIST_PEERS, json!({})).await.unwrap();
        peers.as_array().is_some_and(|arr| {
            arr.iter()
                .any(|p| p["deviceId"] == id_b && p["status"]["state"] == "online")
        })
    })
    .await;

    // Verify forwarded RPC works immediately after auto-reconnect.
    let remote_harnesses = rpc_a2
        .call(
            methods::LIST_HARNESSES,
            with_target(json!({}), &id_b),
        )
        .await
        .expect("forwarded ListHarnesses after auto-reconnect");
    assert!(remote_harnesses.as_array().is_some_and(|a| !a.is_empty()));

    rt_a2.shutdown().await;
    rt_b.shutdown().await;
}

/// 2. Multi-route dead-route failover, automatic TCP/TLS fallback when UDP/QUIC is blocked,
///    manual route add/remove RPCs, and live connection-drop recovery.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_multi_route_dead_route_failover_and_tcp_tls_fallback() {
    let dir_a = tempfile::tempdir().unwrap();
    let dir_b = tempfile::tempdir().unwrap();

    let (rt_a, rpc_a) = start_peer_engine(dir_a.path(), "Client-A", 0, false, "A").await;
    // Engine B has QUIC disabled -> forces TCP/TLS 1.3 fallback!
    let (rt_b, rpc_b) = start_peer_engine(dir_b.path(), "Firewall-B", 0, true, "B").await;
    let id_b = rt_b.core().device_id.clone();

    // Mint pairing bundle on B and prepend a dead blackhole LAN route ahead of B's real address.
    let raw_bundle = rpc_b
        .call(methods::CREATE_PAIRING, json!({ "ttlSecs": 120 }))
        .await
        .unwrap();
    let bundle = PairingBundle::parse_uri(raw_bundle["uri"].as_str().unwrap()).unwrap();
    let mut routes = vec![PeerRoute::new(RouteKind::LanIp, "192.0.2.1", 27655, false)];
    routes.extend(bundle.routes.clone());
    let pubkey = zeronium_peer::identity::decode_public_key(&bundle.public_key_b64).unwrap();
    let rebuilt = PairingBundle::build(
        bundle.device_id,
        bundle.name,
        pubkey,
        bundle.public_key_b64,
        bundle.secret,
        routes,
        bundle.expires_at_ms,
    );
    let dead_first_uri = rebuilt.uri;

    rpc_a
        .call(methods::REDEEM_PAIRING, json!({ "uri": dead_first_uri }))
        .await
        .expect("Happy-Eyeballs must bypass dead 192.0.2.1 and fall back to TCP/TLS");

    wait_for("A connected to B over TCP/TLS fallback", || async {
        let peers = rpc_a.call(methods::LIST_PEERS, json!({})).await.unwrap();
        peers.as_array().is_some_and(|arr| {
            arr.iter().any(|p| {
                p["deviceId"] == id_b
                    && p["status"]["state"] == "online"
                    && p["status"]["transport"] == "tcpTls"
            })
        })
    })
    .await;

    // Exercise AddPeerRoute & RemovePeerRoute RPCs.
    let added = rpc_a
        .call(
            methods::ADD_PEER_ROUTE,
            json!({ "deviceId": id_b, "addr": "100.64.10.20", "port": 27655 }),
        )
        .await
        .expect("AddPeerRoute");
    let routes_arr = added["peer"]["routes"].as_array().unwrap();
    assert!(
        routes_arr
            .iter()
            .any(|r| r["id"] == "100.64.10.20:27655" && r["kind"] == "tailscaleIp"),
        "Tailscale IP route must be classified as tailscaleIp"
    );

    let removed = rpc_a
        .call(
            methods::REMOVE_PEER_ROUTE,
            json!({ "deviceId": id_b, "routeId": "100.64.10.20:27655" }),
        )
        .await
        .expect("RemovePeerRoute");
    assert!(
        !removed["peer"]["routes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["id"] == "100.64.10.20:27655")
    );

    // Drop the active TCP/TLS connection abruptly and verify seamless reconnect + RPC recovery.
    rt_a.core()
        .peer_node()
        .unwrap()
        .drop_active_connection(&id_b);

    wait_for("A recovers connection to B after abrupt drop", || async {
        let peers = rpc_a.call(methods::LIST_PEERS, json!({})).await.unwrap();
        peers.as_array().is_some_and(|arr| {
            arr.iter()
                .any(|p| p["deviceId"] == id_b && p["status"]["state"] == "online")
        })
    })
    .await;

    let remote_harnesses = rpc_a
        .call(methods::LIST_HARNESSES, with_target(json!({}), &id_b))
        .await
        .expect("RPC succeeds cleanly over recovered TCP/TLS connection");
    assert!(remote_harnesses.as_array().is_some_and(|a| !a.is_empty()));

    rt_a.shutdown().await;
    rt_b.shutdown().await;
}

/// 3. Full remote chat lifecycle: space/chat sync -> QueueCommand -> host MockHarness streams
///    reply over direct Loro VV sync -> host goes OFFLINE -> fail-fast RPC + cached transcript +
///    offline command + offline attachment queueing -> host returns ONLINE -> automatic flush!
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_remote_chat_streaming_offline_queueing_and_attachment_delivery() {
    let dir_a = tempfile::tempdir().unwrap();
    let dir_b = tempfile::tempdir().unwrap();
    let work_b = tempfile::tempdir().unwrap();

    let (rt_a, rpc_a) = start_peer_engine(dir_a.path(), "Laptop-A", 0, false, "A").await;
    let (rt_b, rpc_b) = start_peer_engine(dir_b.path(), "Host-B", 0, false, "HOST-B").await;
    let b_port = rt_b.core().peer_node().unwrap().port();
    let (_id_a, id_b) = pair_engines(&rpc_a, &rpc_b).await;

    // Create a Space on Engine B -> must sync automatically to Engine A.
    let space_id = "space-remote-chat";
    rpc_b
        .call(
            methods::MUTATE,
            json!({
                "op": "createSpace",
                "spaceId": space_id,
                "deviceId": id_b,
                "path": work_b.path().to_string_lossy(),
                "name": "Remote Workspace",
                "gitDetected": false,
            }),
        )
        .await
        .expect("createSpace on B");

    wait_for("Space synced to A", || async {
        rt_a.core()
            .workspace
            .space(space_id)
            .ok()
            .flatten()
            .is_some()
    })
    .await;

    // Create a Chat hosted on B FROM Engine A.
    let chat_id = "chat-p2p-e2e-1";
    rpc_a
        .call(
            methods::MUTATE,
            json!({
                "op": "createChat",
                "chatId": chat_id,
                "spaceId": space_id,
                "config": { "harness": "mock", "sandbox": "workspace-write" },
            }),
        )
        .await
        .expect("createChat on A");

    wait_for("Chat row synced to B", || async {
        rt_b.core().workspace.chat(chat_id).ok().flatten().is_some()
    })
    .await;

    // Send turn 1 from Engine A via QueueCommand.
    let run1 = SessionCommandPayload::Run {
        message_id: "msg-turn-1".into(),
        request: make_run_request("hello remote host", work_b.path(), Vec::new()),
    };
    rpc_a
        .call(
            methods::QUEUE_COMMAND,
            json!({ "chatId": chat_id, "command": run1 }),
        )
        .await
        .expect("QueueCommand turn 1 on A");

    // Verify Engine B executes turn 1 and streams assistant reply back to Engine A via Loro VV sync.
    wait_for("Turn 1 reply synced back to A", || async {
        let Ok(handle) = rt_a.core().doc_host.open(chat_id) else {
            return false;
        };
        let entries = handle.doc_ref().read_entries_shared().unwrap_or_default();
        entries.iter().any(|e| {
            e.role == zeronium_doc::MessageRole::Assistant
                && e.parts.iter().any(|p| match p {
                    zeronium_doc::MessagePart::Text { text, .. } => text.contains("HOST-B: direct-p2p-ok"),
                    _ => false,
                })
        })
    })
    .await;

    // === OFFLINE PHASE: shut down Engine B completely ===
    drop(rpc_b);
    rt_b.shutdown().await;
    drop(rt_b);

    wait_for("A detects B offline", || async {
        let peers = rpc_a.call(methods::LIST_PEERS, json!({})).await.unwrap();
        peers.as_array().is_some_and(|arr| {
            arr.iter()
                .any(|p| p["deviceId"] == id_b && p["status"]["state"] != "online")
        })
    })
    .await;

    // Cached transcript remains immediately readable on A while B is offline.
    let cached = rt_a
        .core()
        .doc_host
        .open(chat_id)
        .unwrap()
        .doc_ref()
        .read_entries_shared()
        .unwrap();
    assert!(
        cached.len() >= 2,
        "cached transcript must remain readable offline"
    );

    // Remote RPC to offline peer must fail fast (not hang 30s!).
    let start = Instant::now();
    let offline_rpc = rpc_a
        .call(methods::LIST_HARNESSES, with_target(json!({}), &id_b))
        .await;
    assert!(offline_rpc.is_err(), "RPC to offline peer must return error");
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "RPC to offline peer must fail fast, took {:?}",
        start.elapsed()
    );

    // Queue turn 2 WITH a staged attachment while Engine B is OFFLINE!
    let upload_id = "upld1234-offline-e2e";
    let b64 = base64::engine::general_purpose::STANDARD.encode(b"offline attachment bytes");
    rt_a.core()
        .uploads
        .append(upload_id, &b64, Some(0))
        .expect("append staged upload chunk on A");
    rt_a.core()
        .uploads
        .commit(upload_id, "note.txt")
        .expect("commit local upload on A");
    let pending_ref = zeronium_engine::uploads::pending_ref(upload_id, "note.txt");
    let run2 = SessionCommandPayload::Run {
        message_id: "msg-turn-2".into(),
        request: make_run_request("queued while offline", work_b.path(), vec![pending_ref]),
    };
    rpc_a
        .call(
            methods::QUEUE_COMMAND,
            json!({
                "chatId": chat_id,
                "command": run2,
                "transfers": [{ "uploadId": upload_id, "fileName": "note.txt" }],
            }),
        )
        .await
        .expect("QueueCommand while offline must succeed locally");

    // === RECOVERY PHASE: bring Engine B back ONLINE on the same port & data_dir ===
    let (rt_b2, _rpc_b2) = start_peer_engine(dir_b.path(), "Host-B", b_port, false, "HOST-B2").await;

    wait_for("A reconnects to restarted B", || async {
        let peers = rpc_a.call(methods::LIST_PEERS, json!({})).await.unwrap();
        peers.as_array().is_some_and(|arr| {
            arr.iter()
                .any(|p| p["deviceId"] == id_b && p["status"]["state"] == "online")
        })
    })
    .await;

    // Verify staged attachment arrived on Engine B AND turn 2 executed & synced reply back to Engine A!
    let expected_b_upload = rt_b2.core().uploads.dir().join("upld1234-note.txt");
    wait_for("Offline attachment transferred to B", || async {
        std::fs::read(&expected_b_upload).ok().as_deref()
            == Some(b"offline attachment bytes".as_slice())
    })
    .await;

    wait_for("Offline-queued turn 2 executed on B and synced reply to A", || async {
        let Ok(handle) = rt_a.core().doc_host.open(chat_id) else {
            return false;
        };
        let entries = handle.doc_ref().read_entries_shared().unwrap_or_default();
        entries.iter().any(|e| {
            e.role == zeronium_doc::MessageRole::Assistant
                && e.parts.iter().any(|p| match p {
                    zeronium_doc::MessagePart::Text { text, .. } => text.contains("HOST-B2: direct-p2p-ok"),
                    _ => false,
                })
        })
    })
    .await;

    rt_a.shutdown().await;
    rt_b2.shutdown().await;
}

/// 4. Full remote workspace files, file search, content search, git branches,
///    and live checkout git diffs over direct mTLS QUIC RPC forwarding.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_remote_workspace_files_search_git_and_checkout_diffs() {
    let dir_a = tempfile::tempdir().unwrap();
    let dir_b = tempfile::tempdir().unwrap();
    let repo_b = tempfile::tempdir().unwrap();
    init_git_repo(repo_b.path());
    let repo_path = repo_b.path().to_string_lossy().into_owned();

    let (rt_a, rpc_a) = start_peer_engine(dir_a.path(), "Client-A", 0, false, "A").await;
    let (rt_b, rpc_b) = start_peer_engine(dir_b.path(), "RepoHost-B", 0, false, "B").await;
    let (_id_a, id_b) = pair_engines(&rpc_a, &rpc_b).await;

    let space_id = "space-git-repo";
    rpc_b
        .call(
            methods::MUTATE,
            json!({
                "op": "createSpace",
                "spaceId": space_id,
                "deviceId": id_b,
                "path": repo_path,
                "name": "Demo Repo",
                "gitDetected": true,
            }),
        )
        .await
        .unwrap();

    wait_for("Git space synced to A", || async {
        rt_a.core()
            .workspace
            .space(space_id)
            .ok()
            .flatten()
            .is_some()
    })
    .await;

    let target = WorkspaceTarget {
        chat_id: None,
        space_id: Some(space_id.into()),
        checkout_path: Some(repo_path.clone()),
    };

    // 1) ListWorkspaceDirectory
    let list_req = serde_json::to_value(ListWorkspaceDirectoryRequest {
        target: target.clone(),
        directory: String::new(),
        include_ignored: false,
        cursor: None,
    })
    .unwrap();
    let listed = rpc_a
        .call(methods::LIST_WORKSPACE_DIRECTORY, with_target(list_req, &id_b))
        .await
        .expect("ListWorkspaceDirectory over P2P");
    let entries = listed["entries"].as_array().unwrap();
    assert!(entries.iter().any(|e| e["name"] == "README.md"));
    assert!(entries.iter().any(|e| e["name"] == "src"));

    // 2) ReadWorkspaceFile
    let read_req = serde_json::to_value(ReadWorkspaceFileRequest {
        target: target.clone(),
        path: "src/lib.rs".into(),
    })
    .unwrap();
    let file = rpc_a
        .call(methods::READ_WORKSPACE_FILE, with_target(read_req, &id_b))
        .await
        .expect("ReadWorkspaceFile over P2P");
    assert!(file["text"].as_str().unwrap().contains("\"hello\""));
    let checkout_id = file["checkoutId"].as_str().unwrap().to_string();
    let content_hash = file["contentHash"].as_str().unwrap().to_string();

    // 3) WriteWorkspaceFile
    let new_code = "pub fn greeting() -> &'static str {\n    \"hello-over-direct-quic-p2p\"\n}\n";
    let write_req = serde_json::to_value(WriteWorkspaceFileRequest {
        expected_checkout_id: checkout_id.clone(),
        target: target.clone(),
        path: "src/lib.rs".into(),
        text: new_code.into(),
        expected_content_hash: content_hash,
        encoding: WorkspaceWritableEncoding::Utf8,
        line_ending: WorkspaceWritableLineEnding::Lf,
    })
    .unwrap();
    rpc_a
        .call(methods::WRITE_WORKSPACE_FILE, with_target(write_req, &id_b))
        .await
        .expect("WriteWorkspaceFile over P2P");
    assert_eq!(
        std::fs::read_to_string(repo_b.path().join("src/lib.rs")).unwrap(),
        new_code
    );

    // 4) SearchWorkspaceFiles
    let search_files_req = serde_json::to_value(SearchWorkspaceFilesRequest {
        target: target.clone(),
        query: "lib.rs".into(),
        include_ignored: false,
        limit: Some(10),
    })
    .unwrap();
    let file_hits = rpc_a
        .call(
            methods::SEARCH_WORKSPACE_FILES,
            with_target(search_files_req, &id_b),
        )
        .await
        .expect("SearchWorkspaceFiles over P2P");
    assert!(
        file_hits
            .as_array()
            .unwrap()
            .iter()
            .any(|h| h["path"] == "src/lib.rs")
    );

    // 5) SearchWorkspaceContent
    let search_content_req = serde_json::to_value(SearchWorkspaceContentRequest {
        target: target.clone(),
        query: "hello-over-direct-quic-p2p".into(),
        limit: Some(10),
        per_file_limit: Some(5),
    })
    .unwrap();
    let content_hits = rpc_a
        .call(
            methods::SEARCH_WORKSPACE_CONTENT,
            with_target(search_content_req, &id_b),
        )
        .await
        .expect("SearchWorkspaceContent over P2P");
    assert!(
        content_hits["matches"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["path"] == "src/lib.rs"),
        "expected content hit in src/lib.rs, got {content_hits}"
    );

    // 6) ListBranches
    let branches = rpc_a
        .call(
            methods::LIST_BRANCHES,
            with_target(json!({ "repoPath": repo_path }), &id_b),
        )
        .await
        .expect("ListBranches over P2P");
    assert!(
        branches
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b == "feature-p2p"),
        "expected feature-p2p in remote branches, got {branches}"
    );

    // 7) GetCheckoutDiff & GetCheckoutFileDiffText
    let diff = rpc_a
        .call(
            methods::GET_CHECKOUT_DIFF,
            with_target(json!({ "cwd": repo_path, "mode": "workingTree" }), &id_b),
        )
        .await
        .expect("GetCheckoutDiff over P2P");
    let files = diff["files"].as_array().unwrap();
    assert!(files.iter().any(|f| f["path"] == "src/lib.rs"));

    let diff_checksum = diff["checksum"]
        .as_str()
        .or_else(|| diff["diffChecksum"].as_str())
        .unwrap_or_default()
        .to_string();
    let diff_text = rpc_a
        .call(
            methods::GET_CHECKOUT_FILE_DIFF_TEXT,
            with_target(
                json!({
                    "checkoutId": checkout_id,
                    "cwd": repo_path,
                    "path": "src/lib.rs",
                    "mode": "workingTree",
                    "diffChecksum": diff_checksum,
                }),
                &id_b,
            ),
        )
        .await
        .expect("GetCheckoutFileDiffText over P2P");
    let patch_text = diff_text.to_string();
    assert!(
        patch_text.contains("hello-over-direct-quic-p2p"),
        "expected remote git diff text to contain edit, got: {patch_text}"
    );

    rt_a.shutdown().await;
    rt_b.shutdown().await;
}

/// 5. Interactive remote PTY terminal over direct mTLS QUIC (`StreamKind::Terminal` / `term-link`),
///    including live resize and zero-gap recovery after dropping the peer connection.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_remote_interactive_pty_terminal_over_direct_quic_with_reconnect() {
    let dir_a = tempfile::tempdir().unwrap();
    let dir_b = tempfile::tempdir().unwrap();
    let cwd_b = tempfile::tempdir().unwrap();

    let (rt_a, rpc_a) = start_peer_engine(dir_a.path(), "Client-A", 0, false, "A").await;
    let (rt_b, rpc_b) = start_peer_engine(dir_b.path(), "TermHost-B", 0, false, "B").await;
    let (_id_a, id_b) = pair_engines(&rpc_a, &rpc_b).await;

    let opened = rpc_a
        .call(
            methods::OPEN_TERMINAL,
            with_target(
                json!({
                    "chatId": "chat-term-e2e",
                    "cols": 80,
                    "rows": 24,
                    "cwd": cwd_b.path().to_string_lossy(),
                }),
                &id_b,
            ),
        )
        .await
        .expect("OpenTerminal on remote peer B");
    let term_id = opened["id"].as_str().unwrap().to_string();

    let mut sub = rpc_a
        .subscribe(
            methods::SUBSCRIBE_TERMINAL,
            with_target(json!({ "terminalId": term_id }), &id_b),
        )
        .await
        .expect("SubscribeTerminal over P2P");

    // Collect terminal output into a shared buffer in background.
    let output = Arc::new(std::sync::Mutex::new(String::new()));
    let output_bg = output.clone();
    let reader = tokio::spawn(async move {
        while let Some(ev) = sub.recv().await {
            if ev["type"] == "data"
                && let Some(b64) = ev["data"].as_str()
                && let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64)
            {
                output_bg
                    .lock()
                    .unwrap()
                    .push_str(&String::from_utf8_lossy(&bytes));
            }
        }
    });

    // Resize + execute a real shell command on remote PTY.
    rpc_a
        .call(
            methods::RESIZE_TERMINAL,
            with_target(
                json!({ "terminalId": term_id, "cols": 100, "rows": 32 }),
                &id_b,
            ),
        )
        .await
        .expect("ResizeTerminal over P2P");

    rpc_a
        .call(
            methods::WRITE_TERMINAL,
            with_target(
                json!({
                    "terminalId": term_id,
                    "data": "echo P2P_TERM_$((21*2))\n",
                }),
                &id_b,
            ),
        )
        .await
        .expect("WriteTerminal over P2P");

    wait_for("Receive P2P_TERM_42 from remote PTY", || async {
        output.lock().unwrap().contains("P2P_TERM_42")
    })
    .await;

    // Cut the active QUIC connection and verify reconnect + continued terminal I/O!
    rt_a.core()
        .peer_node()
        .unwrap()
        .drop_active_connection(&id_b);

    wait_for("A reconnects to B after terminal drop", || async {
        let peers = rpc_a.call(methods::LIST_PEERS, json!({})).await.unwrap();
        peers.as_array().is_some_and(|arr| {
            arr.iter()
                .any(|p| p["deviceId"] == id_b && p["status"]["state"] == "online")
        })
    })
    .await;

    // Retry WriteTerminal briefly while RemoteTerminals re-attaches direct stream cleanly.
    let mut sent = false;
    for _ in 0..20 {
        if rpc_a
            .call(
                methods::WRITE_TERMINAL,
                with_target(
                    json!({
                        "terminalId": term_id,
                        "data": "echo AFTER_RECONNECT_OK\n",
                    }),
                    &id_b,
                ),
            )
            .await
            .is_ok()
        {
            sent = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(sent, "WriteTerminal should succeed after peer reconnect");

    wait_for("Receive AFTER_RECONNECT_OK from remote PTY", || async {
        output.lock().unwrap().contains("AFTER_RECONNECT_OK")
    })
    .await;

    reader.abort();
    rt_a.shutdown().await;
    rt_b.shutdown().await;
}

/// 6. Remote companion preview: Engine B serves a real local HTTP server -> publishes catalog over
///    Ctrl::PreviewCatalog -> Engine A proxies HTTP GET to Engine B over direct mTLS QUIC StreamKind::Preview.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_remote_companion_preview_proxy_over_direct_quic() {
    let dir_a = tempfile::tempdir().unwrap();
    let dir_b = tempfile::tempdir().unwrap();
    let project_b = tempfile::tempdir().unwrap();

    // Start a real local HTTP/1.1 dev server on Engine B's machine.
    let http_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http_addr = http_listener.local_addr().unwrap();
    let http_server = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = http_listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = [0u8; 2048];
                let _ = sock.read(&mut buf).await;
                let body = "hello-from-remote-dev";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });

    let (rt_a, rpc_a) = start_peer_engine(dir_a.path(), "Client-A", 0, false, "A").await;
    let (rt_b, rpc_b) = start_peer_engine(dir_b.path(), "PreviewHost-B", 0, false, "B").await;
    let (_id_a, id_b) = pair_engines(&rpc_a, &rpc_b).await;

    // Register the real local HTTP server in Engine B's preview catalog (with real process pid/started_at).
    let pid = std::process::id();
    let started_at = zeronium_preview::discovery::process_started_at(pid).expect("process started_at");
    let listener = zeronium_preview::discovery::Listener {
        pid,
        parent: 0,
        cwd: project_b.path().to_path_buf(),
        args: vec!["vite".into()],
        started_at,
        address: http_addr,
        zeronium_owned: true,
        origin: Some("chat:chat-preview".into()),
        chat_id: Some("chat-preview".into()),
        signing_in: false,
        test_run: false,
    };
    rt_b.core()
        .previews
        .catalog()
        .replace_local(vec![(project_b.path().to_path_buf(), listener)])
        .expect("register local preview on B");

    // Wait for Engine A's preview catalog to receive Engine B's remote preview over P2P Ctrl stream
    // AND for Engine A's local preview proxy to bind.
    let mut remote_host = String::new();
    let mut proxy_port = 0u16;
    wait_for("A receives B's remote preview catalog", || {
        let snap = rt_a.core().previews.catalog().snapshot();
        if let Some(svc) = snap.services.iter().find(|s| s.device_id == id_b)
            && snap.proxy_port > 0
            && snap.error.is_none()
        {
            remote_host = svc.hostname.clone();
            proxy_port = snap.proxy_port;
            return std::future::ready(true);
        }
        std::future::ready(false)
    })
    .await;

    // Issue a real HTTP GET through Engine A's local preview proxy -> tunneled over mTLS QUIC to B's HTTP server!
    let mut tcp = tokio::net::TcpStream::connect(("127.0.0.1", proxy_port))
        .await
        .expect("connect to A's local preview proxy");
    let req = format!("GET / HTTP/1.1\r\nHost: {remote_host}:{proxy_port}\r\nConnection: close\r\n\r\n");
    tcp.write_all(req.as_bytes()).await.unwrap();
    let mut raw_resp = String::new();
    tcp.read_to_string(&mut raw_resp).await.unwrap();

    assert!(
        raw_resp.starts_with("HTTP/1.1 200 OK"),
        "expected HTTP 200 through remote P2P preview proxy, got:\n{raw_resp}"
    );
    assert!(
        raw_resp.contains("hello-from-remote-dev"),
        "expected remote server body, got:\n{raw_resp}"
    );

    http_server.abort();
    rt_a.shutdown().await;
    rt_b.shutdown().await;
}

/// 7. Real Mobile `zeronium-client` <-> real `zeronium-engine` over direct mTLS QUIC:
///    zero-account mobile pairing -> Registry sync -> remote file listing -> remote chat turn!
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_mobile_client_pairs_syncs_and_runs_remote_chat_over_direct_quic() {
    struct NoopListener;
    impl zeronium_client::ClientListener for NoopListener {
        fn on_event(&self, _event: zeronium_client::ClientEvent) {}
    }

    let dir_host = tempfile::tempdir().unwrap();
    let dir_mobile = tempfile::tempdir().unwrap();
    let work_host = tempfile::tempdir().unwrap();

    let (rt_host, rpc_host) = start_peer_engine(dir_host.path(), "Desktop-Host", 0, false, "DESKTOP").await;
    let host_id = rt_host.core().device_id.clone();

    // Seed a space on the desktop host before pairing.
    let space_id = "space-mobile-e2e";
    rpc_host
        .call(
            methods::MUTATE,
            json!({
                "op": "createSpace",
                "spaceId": space_id,
                "deviceId": host_id,
                "path": work_host.path().to_string_lossy(),
                "name": "Mobile Test Project",
                "gitDetected": false,
            }),
        )
        .await
        .unwrap();

    // Boot `zeronium-client` in direct `Credentials::Peer` mode (zero Edge URL, zero WorkOS!).
    let mut mobile_cfg = zeronium_client::ClientConfig::peer(dir_mobile.path());
    mobile_cfg.device_name = "iPhone-E2E".into();
    let mobile = zeronium_client::Client::new(
        mobile_cfg,
        zeronium_client::Credentials::Peer,
        Arc::new(NoopListener),
    )
    .expect("boot mobile client in Peer mode");

    // Mint pairing URI on desktop host and redeem on mobile client.
    let bundle = rpc_host
        .call(methods::CREATE_PAIRING, json!({ "ttlSecs": 120 }))
        .await
        .unwrap();
    let uri = bundle["uri"].as_str().unwrap();

    let paired = mobile
        .redeem_pairing(uri)
        .await
        .expect("mobile redeem_pairing over mTLS QUIC");
    assert_eq!(paired.device_id, host_id);

    // Wait for mobile client to connect & receive desktop host's space via pairwise Registry sync!
    wait_for("Mobile client sees Desktop-Host space in workspace", || {
        let snap = mobile.workspace();
        std::future::ready(snap.project(space_id).is_some())
    })
    .await;

    // The phone reads the project's own picture (its app icon) from the folder on the desktop.
    assert_eq!(mobile.project_artwork(space_id).await.expect("artwork lookup"), None);
    let icon: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
        0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
        0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x00, 0x01, 0x00, 0x00,
        0x05, 0x00, 0x01, 0x0d, 0x0a, 0x2d, 0xb4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae,
        0x42, 0x60, 0x82,
    ];
    std::fs::create_dir_all(work_host.path().join("public")).unwrap();
    std::fs::write(work_host.path().join("public/logo.png"), b"not the first choice").unwrap();
    std::fs::write(work_host.path().join("public/favicon.png"), icon).unwrap();
    assert_eq!(
        mobile.project_artwork(space_id).await.expect("artwork read"),
        Some(icon.to_vec()),
        "the first of PROJECT_ARTWORK_PATHS there wins"
    );

    // Create a new session on Desktop-Host from the mobile client & send a real prompt!
    let chat_id = mobile
        .create_session(zeronium_client::NewSession {
            target: zeronium_client::SessionTarget::Project {
                space_id: space_id.into(),
            },
            config: Some(ChatConfig {
                harness: HarnessId::Mock,
                model: None,
                reasoning: None,
                model_options: Default::default(),
                sandbox: SandboxLevel::WorkspaceWrite,
                access: AccessMode::FullAccess,
                plan: false,
            }),
            branch: None,
            cwd: None,
            title: Some("Mobile P2P Chat".into()),
        })
        .expect("mobile create_session");
    let handle = mobile
        .open_session(&chat_id)
        .expect("mobile open_session");

    // Wait for chat row to sync to Desktop-Host.
    wait_for("Desktop-Host receives mobile-created chat", || async {
        rt_host.core().workspace.chat(&chat_id).ok().flatten().is_some()
    })
    .await;

    // Send message from mobile client -> Desktop-Host runs MockHarness -> streams reply back to mobile!
    handle
        .send(zeronium_client::SendRequest::text(
            "hello from iPhone direct P2P",
        ))
        .expect("mobile handle.send");

    wait_for("Mobile receives Desktop-Host reply over direct QUIC doc sync", || {
        let snap = handle.snapshot();
        let has_reply = snap.entries.iter().any(|e| {
            e.role() == zeronium_doc::MessageRole::Assistant
                && e.parts().iter().any(|p| match p {
                    zeronium_doc::MessagePart::Text { text, .. } => text.contains("DESKTOP: direct-p2p-ok"),
                    _ => false,
                })
        });
        std::future::ready(has_reply)
    })
    .await;

    // Verify direct StreamKind::Blob fetch from mobile client -> Desktop-Host.
    let blob_ref = "blob-mobile-sidecar-1";
    let blob_payload = b"large-tool-output-from-desktop-host".to_vec();
    rt_host
        .core()
        .doc_host
        .store_local_sidecar(blob_ref, blob_payload.clone());
    let fetched = mobile
        .fetch_peer_blob(&host_id, blob_ref)
        .await
        .expect("mobile fetch_peer_blob over StreamKind::Blob");
    assert_eq!(fetched, blob_payload);

    // Verify PreviewCatalog + direct StreamKind::Preview HTTP stream from mobile client -> Desktop-Host.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let http_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let http_addr = http_listener.local_addr().unwrap();
        let http_server = tokio::spawn(async move {
            if let Ok((mut sock, _)) = http_listener.accept().await {
                let mut buf = [0u8; 1024];
                let _ = sock.read(&mut buf).await;
                let body = "mobile-preview-ok";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });
        let pid = std::process::id();
        let started_at = zeronium_preview::discovery::process_started_at(pid).expect("process started_at");
        let listener = zeronium_preview::discovery::Listener {
            pid,
            parent: 0,
            cwd: work_host.path().to_path_buf(),
            args: vec!["next".into()],
            started_at,
            address: http_addr,
            zeronium_owned: true,
            origin: Some(format!("chat:{chat_id}")),
            chat_id: Some(chat_id.clone()),
            signing_in: false,
            test_run: false,
        };
        rt_host
            .core()
            .previews
            .catalog()
            .replace_local(vec![(work_host.path().to_path_buf(), listener)])
            .expect("register preview on desktop host");

        let mut service_id = String::new();
        wait_for("Mobile receives Desktop-Host PreviewCatalog", || {
            let previews = mobile.remote_previews();
            if let Some(svcs) = previews.get(&host_id)
                && let Some(first) = svcs.first()
            {
                service_id = first.id.clone();
                return std::future::ready(true);
            }
            std::future::ready(false)
        })
        .await;

        let mut stream = mobile
            .open_peer_preview_stream(&host_id, &service_id)
            .await
            .expect("mobile open_peer_preview_stream");
        stream
            .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut resp = String::new();
        stream.read_to_string(&mut resp).await.unwrap();
        assert!(
            resp.contains("mobile-preview-ok"),
            "expected mobile preview response body, got: {resp}"
        );
        http_server.abort();
    }

    // Exercise mobile network transition hook without breaking connectivity.
    mobile.network_path_changed();
    mobile.warm_direct(&chat_id);

    // The desktop recognizes the thin client (it never dials or pings it).
    let host_node = rt_host.core().peer_node().expect("host peer node");
    let phone_id = mobile.device_id().to_string();
    assert!(host_node.peer_is_mobile(&phone_id));

    // Background: once nothing is left to deliver, the phone closes its links...
    mobile.on_background();
    mobile.on_background_idle();
    wait_for("Desktop-Host sees the paused phone go offline", || {
        std::future::ready(!host_node.is_online(&phone_id))
    })
    .await;

    // ...and foreground redials, after which the chat keeps syncing both ways.
    mobile.on_foreground();
    wait_for("Desktop-Host sees the phone back", || {
        std::future::ready(host_node.is_online(&phone_id))
    })
    .await;
    handle
        .send(zeronium_client::SendRequest::text("again after a background pause"))
        .expect("mobile handle.send after resume");
    wait_for("Mobile receives the second reply after resume", || {
        let replies = handle
            .snapshot()
            .entries
            .iter()
            .filter(|e| {
                e.role() == zeronium_doc::MessageRole::Assistant
                    && e.parts().iter().any(|p| match p {
                        zeronium_doc::MessagePart::Text { text, .. } => text.contains("DESKTOP: direct-p2p-ok"),
                        _ => false,
                    })
            })
            .count();
        std::future::ready(replies >= 2)
    })
    .await;

    mobile.shutdown();
    rt_host.shutdown().await;
}

/// 6. Interactive same-LAN 6-digit code pairing & route suppression/reset via engine RPCs.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_lan_code_pairing_and_route_suppression_rpcs() {
    let dir_a = tempfile::tempdir().unwrap();
    let dir_b = tempfile::tempdir().unwrap();

    let (rt_a, rpc_a) = start_peer_engine(dir_a.path(), "imperium", 0, false, "A").await;
    let (rt_b, rpc_b) = start_peer_engine(dir_b.path(), "empire", 0, false, "B").await;

    let node_a = rt_a.core().peer_node().unwrap().clone();
    let node_b = rt_b.core().peer_node().unwrap().clone();
    let id_b = node_b.device_id().to_string();

    let mut incoming_b = rpc_b
        .subscribe(methods::WATCH_INCOMING_PAIRINGS, json!({}))
        .await
        .expect("subscribe WatchIncomingPairings on B");

    let target = zeronium_peer::PeerRoute::new(
        zeronium_peer::RouteKind::Loopback,
        "127.0.0.1",
        node_b.port(),
        true,
    );
    let session = node_a
        .start_lan_pairing_target(target, Some(node_b.identity().fingerprint.clone()))
        .await
        .expect("start LAN code pairing from A -> B");

    // Wait for WatchIncomingPairings on B to push the 6-digit code.
    let mut code = String::new();
    wait_for("WatchIncomingPairings delivers 6-digit code on B", || {
        let mut got = false;
        if let Some(p) = node_b.incoming_pairings().first() {
            code = p.code.clone();
            got = true;
        }
        std::future::ready(got)
    })
    .await;
    // Also verify the RPC watch stream itself emits the prompt.
    let mut saw_stream_code = false;
    for _ in 0..4 {
        if let Ok(Some(frame)) =
            tokio::time::timeout(Duration::from_millis(500), incoming_b.recv()).await
            && frame
                .as_array()
                .is_some_and(|arr| arr.iter().any(|p| p["code"].as_str() == Some(code.as_str())))
        {
            saw_stream_code = true;
            break;
        }
    }
    assert!(saw_stream_code, "expected WatchIncomingPairings RPC stream to carry code");

    // Submit the 6-digit code via Engine RPC on A.
    let submit = rpc_a
        .call(
            methods::SUBMIT_LAN_PAIRING_CODE,
            json!({ "sessionId": session.session_id, "code": code }),
        )
        .await
        .expect("SubmitLanPairingCode RPC");
    assert_eq!(submit["outcome"], "paired");
    assert_eq!(submit["peer"]["deviceId"], id_b);

    // Wait until A connects to B over ALPN_PEER mTLS.
    wait_for("A online with B after LAN code pairing", || async {
        let peers = rpc_a.call(methods::LIST_PEERS, json!({})).await.unwrap();
        peers.as_array().is_some_and(|arr| {
            arr.iter()
                .any(|p| p["deviceId"] == id_b && p["status"]["state"] == "online")
        })
    })
    .await;

    // Remove the learned route via RemovePeerRoute and verify ResetPeerRoutes clears suppression.
    let peers = rpc_a.call(methods::LIST_PEERS, json!({})).await.unwrap();
    let learned_id = peers[0]["routes"][0]["id"].as_str().unwrap().to_string();
    let after_rm = rpc_a
        .call(
            methods::REMOVE_PEER_ROUTE,
            json!({ "deviceId": id_b, "routeId": learned_id }),
        )
        .await
        .expect("RemovePeerRoute");
    assert!(
        after_rm["peer"]["suppressedRoutes"]
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v.as_str() == Some(learned_id.as_str())))
    );

    let after_reset = rpc_a
        .call(methods::RESET_PEER_ROUTES, json!({ "deviceId": id_b }))
        .await
        .expect("ResetPeerRoutes");
    assert!(
        after_reset["peer"]["suppressedRoutes"]
            .as_array()
            .is_none_or(|a| a.is_empty())
    );

    // RenamePeer names the paired device on A only; a blank name goes back to its own.
    let renamed = rpc_a
        .call(methods::RENAME_PEER, json!({ "deviceId": id_b, "name": "  Rack  " }))
        .await
        .expect("RenamePeer");
    assert_eq!(renamed["peer"]["label"], "Rack");
    assert_eq!(renamed["peer"]["name"], "empire", "the device's own name stays");
    let peers = rpc_a.call(methods::LIST_PEERS, json!({})).await.unwrap();
    assert_eq!(peers[0]["name"], "Rack");
    let cleared = rpc_a
        .call(methods::RENAME_PEER, json!({ "deviceId": id_b, "name": null }))
        .await
        .expect("RenamePeer back");
    assert!(cleared["peer"].get("label").is_none());
    let peers = rpc_a.call(methods::LIST_PEERS, json!({})).await.unwrap();
    assert_eq!(peers[0]["name"], "empire");
    assert!(
        rpc_a
            .call(methods::RENAME_PEER, json!({ "deviceId": "nobody", "name": "x" }))
            .await
            .is_err()
    );

    // Wait until both sides have replicated each other's Device row in RegistryDoc.
    let id_a = node_a.device_id().to_string();
    wait_for("A and B both have each other in WatchDevices", || async {
        let da = rt_a.core().workspace.read_devices().unwrap_or_default();
        let db = rt_b.core().workspace.read_devices().unwrap_or_default();
        da.iter().any(|d| d.id == id_b) && db.iter().any(|d| d.id == id_a)
    })
    .await;

    // Renaming the connected computer from A reaches B itself.
    rpc_a
        .call(
            methods::MUTATE,
            json!({ "op": "renameDevice", "deviceId": id_b, "name": "Build server" }),
        )
        .await
        .expect("renameDevice on A");
    wait_for("A shows B's new name", || async {
        rt_a.core()
            .workspace
            .read_devices()
            .unwrap_or_default()
            .iter()
            .any(|d| d.id == id_b && d.name == "Build server")
    })
    .await;
    wait_for("B learns its new name from A", || async {
        rt_b.core()
            .workspace
            .read_devices()
            .unwrap_or_default()
            .iter()
            .any(|d| d.id == id_b && d.name == "Build server")
    })
    .await;

    // Unpair B from A via RemovePeer RPC -> B must disappear from A's peers & RegistryDoc,
    // AND A must automatically disappear from B's peers & RegistryDoc too!
    let unpair_reply = rpc_a
        .call(methods::REMOVE_PEER, json!({ "deviceId": id_b }))
        .await
        .expect("RemovePeer on A");
    assert_eq!(unpair_reply["removed"], true);

    assert!(
        rt_a.core()
            .workspace
            .read_devices()
            .unwrap()
            .iter()
            .all(|d| d.id != id_b),
        "A must remove B from RegistryDoc on unpair"
    );

    wait_for("B automatically unpairs A and removes A from RegistryDoc", || async {
        let b_peers = rpc_b.call(methods::LIST_PEERS, json!({})).await.unwrap();
        let b_has_a_peer = b_peers
            .as_array()
            .is_some_and(|arr| arr.iter().any(|p| p["deviceId"] == id_a));
        let b_has_a_dev = rt_b
            .core()
            .workspace
            .read_devices()
            .unwrap_or_default()
            .iter()
            .any(|d| d.id == id_a);
        !b_has_a_peer && !b_has_a_dev
    })
    .await;

    // Re-pairing after a prior unpair must cleanly resurrect both Device rows on both sides!
    let (_a2, _b2) = pair_engines(&rpc_a, &rpc_b).await;
    wait_for("A and B resurrect both Device rows on re-pair", || async {
        let da = rt_a.core().workspace.read_devices().unwrap_or_default();
        let db = rt_b.core().workspace.read_devices().unwrap_or_default();
        da.iter().any(|d| d.id == id_b)
            && da.iter().any(|d| d.id == id_a)
            && db.iter().any(|d| d.id == id_a)
            && db.iter().any(|d| d.id == id_b)
    })
    .await;

    rt_a.shutdown().await;
    rt_b.shutdown().await;
}

fn make_text_entry(
    id: &str,
    role: zeronium_doc::MessageRole,
    text: &str,
    created_at: i64,
) -> zeronium_doc::SessionMessageEntry {
    zeronium_doc::SessionMessageEntry {
        id: id.into(),
        role,
        created_at,
        device_id: "host-device".into(),
        status: Some(zeronium_doc::MessageStatus::Complete),
        continuation_of: None,
        duration_ms: None,
        citations: Vec::new(),
        parts: vec![zeronium_doc::MessagePart::Text {
            id: format!("{id}-p0"),
            text: text.into(),
        }],
    }
}

fn build_compacted_shallow_doc(
    chat_id: &str,
    messages: &[(&str, zeronium_doc::MessageRole, &str)],
) -> Vec<u8> {
    let doc = zeronium_doc::SessionDoc::init(chat_id).expect("init doc");
    doc.doc().set_peer_id(1001).unwrap();
    for (idx, (id, role, text)) in messages.iter().enumerate() {
        doc.push_message(&make_text_entry(
            id,
            *role,
            text,
            1_700_000_000_000 + idx as i64,
        ))
        .expect("push initial message");
    }
    // Add enough streaming mutations so shallow compaction drops old history cleanly.
    let mut writer = zeronium_doc::SegmentWriter::begin(
        &doc,
        "m-stream-compact",
        "host-device",
        1_700_000_010_000,
    )
    .expect("begin writer");
    let mut buf = String::new();
    for i in 0..25 {
        buf.push_str(&format!("step-{i} "));
        writer
            .sync(&[zeronium_doc::MessagePart::Text {
                id: "p-stream".into(),
                text: buf.clone(),
            }])
            .expect("sync stream step");
    }
    writer
        .finish(
            &[zeronium_doc::MessagePart::Text {
                id: "p-stream".into(),
                text: format!("{buf}compacted-final"),
            }],
            zeronium_doc::MessageStatus::Complete,
        )
        .expect("finish writer");
    let compacted = doc
        .export_compacted_snapshot()
        .expect("export compacted snapshot");
    let check = zeronium_doc::SessionDoc::from_doc(loro::LoroDoc::new());
    check
        .import(&compacted)
        .expect("re-import compacted snapshot");
    assert!(
        check.doc().is_shallow(),
        "expected compacted snapshot to be shallow"
    );
    compacted
}

/// 8. Cold-opening a remote chat on Desktop via WatchDocMessages (without sending any command)
///    triggers peer sync, loads the full remote conversation, reports Synced, and streams live updates.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_cold_open_remote_chat_loads_without_sending() {
    let dir_a = tempfile::tempdir().unwrap();
    let dir_b = tempfile::tempdir().unwrap();
    let work_b = tempfile::tempdir().unwrap();

    let (rt_a, rpc_a) = start_peer_engine(dir_a.path(), "Viewer-A", 0, false, "A").await;
    let (rt_b, rpc_b) = start_peer_engine(dir_b.path(), "Host-B", 0, false, "HOST-B").await;
    let (_id_a, id_b) = pair_engines(&rpc_a, &rpc_b).await;

    let space_id = "space-cold-open";
    rpc_b
        .call(
            methods::MUTATE,
            json!({
                "op": "createSpace",
                "spaceId": space_id,
                "deviceId": id_b,
                "path": work_b.path().to_string_lossy(),
                "name": "Cold Open Workspace",
                "gitDetected": false,
            }),
        )
        .await
        .expect("createSpace on B");

    let chat_id = "chat-cold-open-e2e";
    rpc_b
        .call(
            methods::MUTATE,
            json!({
                "op": "createChat",
                "chatId": chat_id,
                "spaceId": space_id,
                "config": { "harness": "mock", "sandbox": "workspace-write" },
            }),
        )
        .await
        .expect("createChat on B");

    // Populate a conversation strictly on Host B before Viewer A ever opens the chat.
    let host_handle = rt_b.core().doc_host.open(chat_id).expect("open chat on B");
    host_handle
        .doc_ref()
        .push_message(&make_text_entry(
            "m-u1",
            zeronium_doc::MessageRole::User,
            "cold-open user prompt",
            1_700_000_000_001,
        ))
        .unwrap();
    host_handle
        .doc_ref()
        .push_message(&make_text_entry(
            "m-a1",
            zeronium_doc::MessageRole::Assistant,
            "cold-open assistant reply from host B",
            1_700_000_000_002,
        ))
        .unwrap();

    // Wait for Registry sync to deliver the space and chat metadata to Viewer A.
    wait_for("Viewer A receives chat row from Registry", || async {
        rt_a.core().workspace.chat(chat_id).ok().flatten().is_some()
    })
    .await;

    // Viewer A subscribes to WatchDocMessages directly without sending any command!
    let mut sub = rpc_a
        .subscribe(methods::WATCH_DOC_MESSAGES, json!({ "chatId": chat_id }))
        .await
        .expect("WatchDocMessages on A");

    let received = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let received_bg = received.clone();
    let reader = tokio::spawn(async move {
        while let Some(frame) = sub.recv().await {
            received_bg.lock().unwrap().push(frame.to_string());
        }
    });

    wait_for("Viewer A cold-open WatchDocMessages receives remote transcript", || async {
        let frames = received.lock().unwrap();
        frames
            .iter()
            .any(|f| f.contains("cold-open assistant reply from host B"))
    })
    .await;

    wait_for("Viewer A reports ChatSyncState::Synced", || async {
        rt_a.core().doc_host.chat_sync_state(chat_id) == zeronium_proto::ChatSyncState::Synced
    })
    .await;

    // Verify the same WatchDocMessages stream stays live for subsequent updates from Host B.
    host_handle
        .doc_ref()
        .push_message(&make_text_entry(
            "m-a2",
            zeronium_doc::MessageRole::Assistant,
            "second live message after cold open",
            1_700_000_000_003,
        ))
        .unwrap();

    wait_for("Viewer A receives live follow-up message on same watch stream", || async {
        let frames = received.lock().unwrap();
        frames
            .iter()
            .any(|f| f.contains("second live message after cold open"))
    })
    .await;

    reader.abort();
    rt_a.shutdown().await;
    rt_b.shutdown().await;
}

/// 9. Shallow-compacted remote chats load cleanly on cold open AND when forcing an in-place
///    shallow rebase on a viewer with pre-existing local state, keeping WatchDocMessages alive!
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_shallow_compacted_remote_chat_loads_and_keeps_watch_stream_alive() {
    let dir_a = tempfile::tempdir().unwrap();
    let dir_b = tempfile::tempdir().unwrap();
    let work_b = tempfile::tempdir().unwrap();

    let (rt_a, rpc_a) = start_peer_engine(dir_a.path(), "Viewer-A", 0, false, "A").await;
    let (rt_b, rpc_b) = start_peer_engine(dir_b.path(), "ShallowHost-B", 0, false, "HOST-B").await;
    let (_id_a, id_b) = pair_engines(&rpc_a, &rpc_b).await;

    let space_id = "space-shallow-e2e";
    rpc_b
        .call(
            methods::MUTATE,
            json!({
                "op": "createSpace",
                "spaceId": space_id,
                "deviceId": id_b,
                "path": work_b.path().to_string_lossy(),
                "name": "Shallow Workspace",
                "gitDetected": false,
            }),
        )
        .await
        .expect("createSpace on B");

    // Case A: cold-open against a shallow-compacted host doc.
    let cold_chat_id = "chat-shallow-cold-e2e";
    let compacted_cold = build_compacted_shallow_doc(
        cold_chat_id,
        &[
            ("u1", zeronium_doc::MessageRole::User, "shallow cold question"),
            ("a1", zeronium_doc::MessageRole::Assistant, "shallow cold answer"),
        ],
    );
    rt_b.core()
        .doc_host
        .store()
        .save_snapshot(cold_chat_id, &compacted_cold)
        .expect("save compacted cold snapshot on B");
    rpc_b
        .call(
            methods::MUTATE,
            json!({
                "op": "createChat",
                "chatId": cold_chat_id,
                "spaceId": space_id,
                "config": { "harness": "mock", "sandbox": "workspace-write" },
            }),
        )
        .await
        .expect("createChat cold on B");
    assert!(
        rt_b.core()
            .doc_host
            .open(cold_chat_id)
            .unwrap()
            .doc_ref()
            .doc()
            .is_shallow(),
        "Host B cold doc must be shallow"
    );

    wait_for("Viewer A sees shallow cold chat row", || async {
        rt_a.core().workspace.chat(cold_chat_id).ok().flatten().is_some()
    })
    .await;

    let mut cold_sub = rpc_a
        .subscribe(methods::WATCH_DOC_MESSAGES, json!({ "chatId": cold_chat_id }))
        .await
        .expect("WatchDocMessages shallow cold on A");
    let cold_frames = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let cold_frames_bg = cold_frames.clone();
    let cold_reader = tokio::spawn(async move {
        while let Some(frame) = cold_sub.recv().await {
            cold_frames_bg.lock().unwrap().push(frame.to_string());
        }
    });

    wait_for("Viewer A receives shallow compacted transcript on cold open", || async {
        let frames = cold_frames.lock().unwrap();
        frames
            .iter()
            .any(|f| f.contains("shallow cold answer") && f.contains("compacted-final"))
    })
    .await;
    cold_reader.abort();

    // Case B: Viewer A already has a divergent local snapshot (simulating legacy SessionDoc::init),
    // forcing ImportPeerOutcome::Rebased and in-place replace_rebased_doc while WatchDocMessages is active!
    let rebase_chat_id = "chat-shallow-rebase-e2e";
    let compacted_rebase = build_compacted_shallow_doc(
        rebase_chat_id,
        &[
            ("u2", zeronium_doc::MessageRole::User, "rebase question"),
            ("a2", zeronium_doc::MessageRole::Assistant, "rebase compacted answer"),
        ],
    );
    rt_b.core()
        .doc_host
        .store()
        .save_snapshot(rebase_chat_id, &compacted_rebase)
        .expect("save compacted rebase snapshot on B");

    // Seed Viewer A's SQLite store with a non-empty legacy placeholder doc (distinct peer id)
    // before the chat syncs, so needs_shallow_rebase() returns true.
    let stale_a = zeronium_doc::SessionDoc::init(rebase_chat_id).expect("init stale doc");
    stale_a.doc().set_peer_id(2002).unwrap();
    rt_a.core()
        .doc_host
        .store()
        .save_snapshot(rebase_chat_id, &stale_a.export_snapshot().unwrap())
        .expect("save stale placeholder on A");

    rpc_b
        .call(
            methods::MUTATE,
            json!({
                "op": "createChat",
                "chatId": rebase_chat_id,
                "spaceId": space_id,
                "config": { "harness": "mock", "sandbox": "workspace-write" },
            }),
        )
        .await
        .expect("createChat rebase on B");

    wait_for("Viewer A sees rebase chat row", || async {
        rt_a.core().workspace.chat(rebase_chat_id).ok().flatten().is_some()
    })
    .await;

    let mut rebase_sub = rpc_a
        .subscribe(methods::WATCH_DOC_MESSAGES, json!({ "chatId": rebase_chat_id }))
        .await
        .expect("WatchDocMessages rebase on A");
    let rebase_frames = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let rebase_frames_bg = rebase_frames.clone();
    let rebase_reader = tokio::spawn(async move {
        while let Some(frame) = rebase_sub.recv().await {
            rebase_frames_bg.lock().unwrap().push(frame.to_string());
        }
    });

    wait_for("Viewer A receives rebased transcript on active WatchDocMessages", || async {
        let frames = rebase_frames.lock().unwrap();
        frames
            .iter()
            .any(|f| f.contains("rebase compacted answer") && f.contains("compacted-final"))
    })
    .await;

    // Now Host B appends a new message AFTER the rebase. The exact same WatchDocMessages stream
    // on Viewer A must stay alive and deliver it!
    rt_b.core()
        .doc_host
        .open(rebase_chat_id)
        .unwrap()
        .doc_ref()
        .push_message(&make_text_entry(
            "a2-post-rebase",
            zeronium_doc::MessageRole::Assistant,
            "post-rebase live delta survives",
            1_700_000_020_000,
        ))
        .unwrap();

    wait_for("Same WatchDocMessages stream delivers post-rebase live delta", || async {
        let frames = rebase_frames.lock().unwrap();
        frames
            .iter()
            .any(|f| f.contains("post-rebase live delta survives"))
    })
    .await;

    rebase_reader.abort();
    rt_a.shutdown().await;
    rt_b.shutdown().await;
}

fn count_message_ids(doc: &zeronium_doc::SessionDoc, id: &str) -> usize {
    let messages = doc.doc().get_list("messages");
    (0..messages.len())
        .filter(|&i| {
            let Some(loro::ValueOrContainer::Container(loro::Container::Map(map))) =
                messages.get(i)
            else {
                return false;
            };
            matches!(
                map.get("id"),
                Some(loro::ValueOrContainer::Value(loro::LoroValue::String(s))) if s.as_str() == id
            )
        })
        .count()
}

/// 9b. A viewer stranded by an earlier rebase heals on its own. Its doc is shallow at the
///     host's seed, while the host also holds ops that hang off history from before that seed
///     (the viewer wrote them into an empty placeholder and pushed them before its first
///     snapshot made it rebase). Every update from the host then fails with Loro's
///     ImportUpdatesThatDependsOnOutdatedVersion. The viewer must ask for a fresh snapshot,
///     rebase onto it, and deliver its own unsent message to the host exactly once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_viewer_stranded_by_rebase_resyncs_from_fresh_host_snapshot() {
    let dir_a = tempfile::tempdir().unwrap();
    let dir_b = tempfile::tempdir().unwrap();
    let work_b = tempfile::tempdir().unwrap();

    let (rt_a, rpc_a) = start_peer_engine(dir_a.path(), "Viewer-A", 0, false, "A").await;
    let (rt_b, rpc_b) = start_peer_engine(dir_b.path(), "Host-B", 0, false, "HOST-B").await;
    let (_id_a, id_b) = pair_engines(&rpc_a, &rpc_b).await;

    let space_id = "space-stranded-e2e";
    rpc_b
        .call(
            methods::MUTATE,
            json!({
                "op": "createSpace",
                "spaceId": space_id,
                "deviceId": id_b,
                "path": work_b.path().to_string_lossy(),
                "name": "Stranded Workspace",
                "gitDetected": false,
            }),
        )
        .await
        .expect("createSpace on B");
    let chat_id = "chat-stranded-e2e";

    // Host B: the seed, then ops from a viewer placeholder that started from nothing
    // (empty deps), then the host's own reply on top.
    let host = zeronium_doc::SessionDoc::init(chat_id).expect("init host doc");
    let seed = host.export_compacted_snapshot().expect("export seed");
    let stray = zeronium_doc::SessionDoc::from_doc(loro::LoroDoc::new());
    stray.doc().set_peer_id(3003).unwrap();
    stray
        .push_message(&make_text_entry(
            "m-stray",
            zeronium_doc::MessageRole::User,
            "stray op from the empty placeholder",
            1_700_000_000_001,
        ))
        .unwrap();
    host.import(&stray.export(loro::ExportMode::all_updates()).unwrap())
        .expect("host imports stray ops");
    host.push_message(&make_text_entry(
        "m-host-reply",
        zeronium_doc::MessageRole::Assistant,
        "host reply after the stranded ops",
        1_700_000_000_002,
    ))
    .unwrap();
    host.commit();

    // Viewer A: shallow at the seed, plus a message of its own the host has never seen.
    let viewer = zeronium_doc::SessionDoc::from_doc(loro::LoroDoc::new());
    viewer.import(&seed).expect("viewer imports seed");
    assert!(viewer.doc().is_shallow(), "viewer doc must be shallow");
    viewer.doc().set_peer_id(4004).unwrap();
    viewer
        .push_message(&make_text_entry(
            "m-viewer-local",
            zeronium_doc::MessageRole::User,
            "viewer-only message",
            1_700_000_000_003,
        ))
        .unwrap();
    viewer.commit();

    // The stuck state itself: the host's updates can never land on this viewer.
    let probe = zeronium_doc::SessionDoc::from_doc(loro::LoroDoc::new());
    probe.import(&viewer.export_snapshot().unwrap()).unwrap();
    let updates = host
        .export_for_peer(&probe.doc().oplog_vv())
        .expect("host exports updates");
    assert!(
        probe.import_peer_bytes(&updates).is_err(),
        "fixture must reproduce ImportUpdatesThatDependsOnOutdatedVersion"
    );

    rt_b.core()
        .doc_host
        .store()
        .save_snapshot(chat_id, &host.export_snapshot().unwrap())
        .expect("save host doc on B");
    rt_a.core()
        .doc_host
        .store()
        .save_snapshot(chat_id, &viewer.export_snapshot().unwrap())
        .expect("save stranded viewer doc on A");

    rpc_b
        .call(
            methods::MUTATE,
            json!({
                "op": "createChat",
                "chatId": chat_id,
                "spaceId": space_id,
                "config": { "harness": "mock", "sandbox": "workspace-write" },
            }),
        )
        .await
        .expect("createChat on B");
    wait_for("Viewer A sees the chat row", || async {
        rt_a.core().workspace.chat(chat_id).ok().flatten().is_some()
    })
    .await;

    let mut sub = rpc_a
        .subscribe(methods::WATCH_DOC_MESSAGES, json!({ "chatId": chat_id }))
        .await
        .expect("WatchDocMessages on A");
    let frames = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let frames_bg = frames.clone();
    let reader = tokio::spawn(async move {
        while let Some(frame) = sub.recv().await {
            frames_bg.lock().unwrap().push(frame.to_string());
        }
    });

    wait_for("Viewer A heals and shows the host's transcript", || async {
        frames.lock().unwrap().iter().any(|f| {
            f.contains("host reply after the stranded ops")
                && f.contains("stray op from the empty placeholder")
                && f.contains("viewer-only message")
        })
    })
    .await;
    wait_for("Viewer A reports ChatSyncState::Synced", || async {
        rt_a.core().doc_host.chat_sync_state(chat_id) == zeronium_proto::ChatSyncState::Synced
    })
    .await;
    let host_handle = rt_b.core().doc_host.open(chat_id).expect("open chat on B");
    wait_for("Host B receives the viewer's own message", || async {
        count_message_ids(&host_handle.doc_ref(), "m-viewer-local") > 0
    })
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        count_message_ids(&host_handle.doc_ref(), "m-viewer-local"),
        1,
        "the viewer's message must reach the host exactly once"
    );

    // Live updates keep flowing after the heal.
    host_handle
        .doc_ref()
        .push_message(&make_text_entry(
            "m-host-after-heal",
            zeronium_doc::MessageRole::Assistant,
            "live message after the heal",
            1_700_000_000_004,
        ))
        .unwrap();
    wait_for("Viewer A receives a live message after healing", || async {
        frames
            .lock()
            .unwrap()
            .iter()
            .any(|f| f.contains("live message after the heal"))
    })
    .await;

    reader.abort();
    rt_a.shutdown().await;
    rt_b.shutdown().await;
}

/// 9c. The flow that strands a viewer: create a chat on a remote host, open it (doc sync starts
///     from an empty doc) and send the first message at once. Whatever order the frames take,
///     the viewer must end up able to take the host's updates, and the host must hold the
///     command once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_first_message_into_new_remote_chat_never_strands_the_viewer() {
    let dir_a = tempfile::tempdir().unwrap();
    let dir_b = tempfile::tempdir().unwrap();
    let work_b = tempfile::tempdir().unwrap();

    let (rt_a, rpc_a) = start_peer_engine(dir_a.path(), "Viewer-A", 0, false, "A").await;
    let (rt_b, rpc_b) = start_peer_engine(dir_b.path(), "Host-B", 0, false, "HOST-B").await;
    let (_id_a, id_b) = pair_engines(&rpc_a, &rpc_b).await;

    let space_id = "space-first-message";
    rpc_b
        .call(
            methods::MUTATE,
            json!({
                "op": "createSpace",
                "spaceId": space_id,
                "deviceId": id_b,
                "path": work_b.path().to_string_lossy(),
                "name": "First Message Workspace",
                "gitDetected": false,
            }),
        )
        .await
        .expect("createSpace on B");
    wait_for("Space synced to A", || async {
        rt_a.core().workspace.space(space_id).ok().flatten().is_some()
    })
    .await;

    for round in 0..4 {
        let chat_id = format!("chat-first-message-{round}");
        rpc_a
            .call(
                methods::MUTATE,
                json!({
                    "op": "createChat",
                    "chatId": chat_id,
                    "spaceId": space_id,
                    "config": { "harness": "mock", "sandbox": "workspace-write" },
                }),
            )
            .await
            .expect("createChat on A");
        let mut sub = rpc_a
            .subscribe(methods::WATCH_DOC_MESSAGES, json!({ "chatId": chat_id }))
            .await
            .expect("WatchDocMessages on A");
        let reader = tokio::spawn(async move { while sub.recv().await.is_some() {} });
        let message_id = format!("msg-first-{round}");
        let run = SessionCommandPayload::Run {
            message_id: message_id.clone(),
            request: make_run_request("first message", work_b.path(), Vec::new()),
        };
        let queued = rpc_a
            .call(
                methods::QUEUE_COMMAND,
                json!({ "chatId": chat_id, "command": run }),
            )
            .await
            .expect("QueueCommand on A");
        let command_id = queued
            .get("id")
            .or_else(|| queued.get("commandId"))
            .and_then(|v| v.as_str())
            .map(str::to_owned);

        wait_for("Host reply synced back to A", || async {
            let Ok(handle) = rt_a.core().doc_host.open(&chat_id) else {
                return false;
            };
            handle
                .doc_ref()
                .read_entries_shared()
                .unwrap_or_default()
                .iter()
                .any(|e| {
                    e.role == zeronium_doc::MessageRole::Assistant
                        && e.parts.iter().any(|p| matches!(
                            p,
                            zeronium_doc::MessagePart::Text { text, .. } if text.contains("HOST-B: direct-p2p-ok")
                        ))
                })
        })
        .await;
        wait_for("Viewer A reports ChatSyncState::Synced", || async {
            rt_a.core().doc_host.chat_sync_state(&chat_id) == zeronium_proto::ChatSyncState::Synced
        })
        .await;
        tokio::time::sleep(Duration::from_millis(300)).await;

        let a_doc = rt_a.core().doc_host.open(&chat_id).unwrap().doc_ref();
        let b_doc = rt_b.core().doc_host.open(&chat_id).unwrap().doc_ref();
        let probe = zeronium_doc::SessionDoc::from_doc(loro::LoroDoc::new());
        probe.import(&a_doc.export_snapshot().unwrap()).unwrap();
        let updates = b_doc
            .export(loro::ExportMode::updates(&probe.doc().oplog_vv()))
            .unwrap();
        assert!(
            probe.import(&updates).is_ok(),
            "round {round}: the viewer can no longer take the host's updates"
        );
        let commands = b_doc.read_commands().unwrap();
        let copies = match &command_id {
            Some(id) => commands.iter().filter(|c| &c.id == id).count(),
            None => commands.len(),
        };
        assert_eq!(copies, 1, "round {round}: the host holds the first command {copies} times");
        reader.abort();
    }

    rt_a.shutdown().await;
    rt_b.shutdown().await;
}

/// 10. Simultaneous dual-open of the same chat doc from both peers converges cleanly without
///     self-cancelling both streams.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_simultaneous_dual_open_doc_sync_converges_without_self_cancel() {
    let dir_a = tempfile::tempdir().unwrap();
    let dir_b = tempfile::tempdir().unwrap();
    let work_b = tempfile::tempdir().unwrap();

    let (rt_a, rpc_a) = start_peer_engine(dir_a.path(), "Peer-A", 0, false, "A").await;
    let (rt_b, rpc_b) = start_peer_engine(dir_b.path(), "Peer-B", 0, false, "B").await;
    let (id_a, id_b) = pair_engines(&rpc_a, &rpc_b).await;

    let space_id = "space-dual-open";
    rpc_b
        .call(
            methods::MUTATE,
            json!({
                "op": "createSpace",
                "spaceId": space_id,
                "deviceId": id_b,
                "path": work_b.path().to_string_lossy(),
                "name": "Dual Open Workspace",
                "gitDetected": false,
            }),
        )
        .await
        .expect("createSpace on B");

    let chat_id = "chat-dual-open-e2e";
    rpc_b
        .call(
            methods::MUTATE,
            json!({
                "op": "createChat",
                "chatId": chat_id,
                "spaceId": space_id,
                "config": { "harness": "mock", "sandbox": "workspace-write" },
            }),
        )
        .await
        .expect("createChat on B");

    let host_handle = rt_b.core().doc_host.open(chat_id).unwrap();
    host_handle
        .doc_ref()
        .push_message(&make_text_entry(
            "m-dual-1",
            zeronium_doc::MessageRole::Assistant,
            "dual-open-initial-payload",
            1_700_000_000_010,
        ))
        .unwrap();

    wait_for("Peer A sees chat row", || async {
        rt_a.core().workspace.chat(chat_id).ok().flatten().is_some()
    })
    .await;

    let mesh_a = rt_a.core().peer_mesh().expect("mesh A");
    let mesh_b = rt_b.core().peer_mesh().expect("mesh B");

    // Fire repeated simultaneous outbound opens from both peers to exercise deterministic tie-breaking.
    for _ in 0..5 {
        mesh_a.ensure_doc_sync_with(&id_b, chat_id, true);
        mesh_b.ensure_doc_sync_with(&id_a, chat_id, true);
        tokio::time::sleep(Duration::from_millis(15)).await;
    }

    wait_for("Peer A converges after simultaneous dual-open", || async {
        let Ok(h) = rt_a.core().doc_host.open_local(chat_id) else {
            return false;
        };
        let entries = h.doc_ref().read_entries_shared().unwrap_or_default();
        entries.iter().any(|e| {
            e.parts.iter().any(|p| match p {
                zeronium_doc::MessagePart::Text { text, .. } => {
                    text.contains("dual-open-initial-payload")
                }
                _ => false,
            })
        })
    })
    .await;

    // Follow-up live update continues flowing cleanly.
    host_handle
        .doc_ref()
        .push_message(&make_text_entry(
            "m-dual-2",
            zeronium_doc::MessageRole::Assistant,
            "dual-open-followup-ok",
            1_700_000_000_011,
        ))
        .unwrap();

    wait_for("Peer A receives follow-up after dual-open tie-break", || async {
        let Ok(h) = rt_a.core().doc_host.open_local(chat_id) else {
            return false;
        };
        let entries = h.doc_ref().read_entries_shared().unwrap_or_default();
        entries.iter().any(|e| {
            e.parts.iter().any(|p| match p {
                zeronium_doc::MessagePart::Text { text, .. } => {
                    text.contains("dual-open-followup-ok")
                }
                _ => false,
            })
        })
    })
    .await;

    rt_a.shutdown().await;
    rt_b.shutdown().await;
}

/// 11. Reconnecting with >256 historical remote chats in SQLite never fans out unbounded QUIC
///     doc streams, so opening a new remote chat succeeds immediately.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_high_chat_count_reconnect_never_exhausts_quic_stream_cap() {
    let dir_a = tempfile::tempdir().unwrap();
    let dir_b = tempfile::tempdir().unwrap();
    let work_b = tempfile::tempdir().unwrap();

    let (rt_a, rpc_a) = start_peer_engine(dir_a.path(), "Client-A", 0, false, "A").await;
    let (rt_b, rpc_b) = start_peer_engine(dir_b.path(), "Host-B", 0, false, "B").await;
    let (_id_a, id_b) = pair_engines(&rpc_a, &rpc_b).await;

    let space_id = "space-many-chats";
    rpc_b
        .call(
            methods::MUTATE,
            json!({
                "op": "createSpace",
                "spaceId": space_id,
                "deviceId": id_b,
                "path": work_b.path().to_string_lossy(),
                "name": "Large History Workspace",
                "gitDetected": false,
            }),
        )
        .await
        .expect("createSpace on B");

    wait_for("Client A sees space", || async {
        rt_a.core().workspace.space(space_id).ok().flatten().is_some()
    })
    .await;

    // Seed 270 historical remote chats in A's workspace & SQLite doc_snapshots without opening them.
    let dummy_snapshot = zeronium_doc::SessionDoc::init("dummy")
        .unwrap()
        .export_snapshot()
        .unwrap();
    for i in 0..270 {
        let cid = format!("chat-hist-{i:03}");
        rpc_a
            .call(
                methods::MUTATE,
                json!({
                    "op": "createChat",
                    "chatId": cid,
                    "spaceId": space_id,
                    "title": format!("Historical {i}"),
                    "config": { "harness": "mock", "sandbox": "workspace-write" },
                }),
            )
            .await
            .expect("seed historical chat row");
        rt_a.core()
            .doc_host
            .store()
            .save_snapshot(&cid, &dummy_snapshot)
            .expect("seed historical snapshot");
    }

    // Create target chat #271 on Host B with real transcript content.
    let target_chat_id = "chat-after-270-e2e";
    rpc_b
        .call(
            methods::MUTATE,
            json!({
                "op": "createChat",
                "chatId": target_chat_id,
                "spaceId": space_id,
                "config": { "harness": "mock", "sandbox": "workspace-write" },
            }),
        )
        .await
        .expect("createChat target on B");
    rt_b.core()
        .doc_host
        .open(target_chat_id)
        .unwrap()
        .doc_ref()
        .push_message(&make_text_entry(
            "m-271",
            zeronium_doc::MessageRole::Assistant,
            "chat-271-loaded-without-stream-exhaustion",
            1_700_000_000_271,
        ))
        .unwrap();

    wait_for("Client A sees target chat #271", || async {
        rt_a.core()
            .workspace
            .chat(target_chat_id)
            .ok()
            .flatten()
            .is_some()
    })
    .await;

    // Trigger peer disconnect + reconnect; chats_for_remote_host must stay strictly bounded.
    rt_a.core()
        .peer_node()
        .unwrap()
        .drop_active_connection(&id_b);

    wait_for("Client A reconnects to Host B", || async {
        let peers = rpc_a.call(methods::LIST_PEERS, json!({})).await.unwrap();
        peers.as_array().is_some_and(|arr| {
            arr.iter()
                .any(|p| p["deviceId"] == id_b && p["status"]["state"] == "online")
        })
    })
    .await;

    let synced_candidates = rt_a.core().doc_host.chats_for_remote_host(&id_b);
    assert!(
        synced_candidates.len() <= 48,
        "reconnect doc fan-out must stay bounded, got {} chats",
        synced_candidates.len()
    );

    // Cold-opening chat #271 must immediately load over QUIC without hitting the 256-stream cap.
    let mut sub = rpc_a
        .subscribe(
            methods::WATCH_DOC_MESSAGES,
            json!({ "chatId": target_chat_id }),
        )
        .await
        .expect("WatchDocMessages chat #271");
    let loaded = Arc::new(std::sync::Mutex::new(false));
    let loaded_bg = loaded.clone();
    let reader = tokio::spawn(async move {
        while let Some(frame) = sub.recv().await {
            if frame
                .to_string()
                .contains("chat-271-loaded-without-stream-exhaustion")
            {
                *loaded_bg.lock().unwrap() = true;
                break;
            }
        }
    });

    wait_for("Chat #271 loads cleanly after reconnect with 270 stored chats", || {
        std::future::ready(*loaded.lock().unwrap())
    })
    .await;

    reader.abort();
    rt_a.shutdown().await;
    rt_b.shutdown().await;
}

/// 12. Mobile client cold-opens a shallow-compacted desktop-hosted chat (without sending),
///     loads the transcript, reports real chat room connectivity, and stays live across
///     detach/re-enter within grace and background/foreground resume.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_mobile_cold_open_remote_chat_and_shallow_host_loads_reliably() {
    struct NoopListener;
    impl zeronium_client::ClientListener for NoopListener {
        fn on_event(&self, _event: zeronium_client::ClientEvent) {}
    }

    let dir_host = tempfile::tempdir().unwrap();
    let dir_mobile = tempfile::tempdir().unwrap();
    let work_host = tempfile::tempdir().unwrap();

    let (rt_host, rpc_host) =
        start_peer_engine(dir_host.path(), "Desktop-Host", 0, false, "DESKTOP").await;
    let host_id = rt_host.core().device_id.clone();

    let space_id = "space-mobile-cold";
    rpc_host
        .call(
            methods::MUTATE,
            json!({
                "op": "createSpace",
                "spaceId": space_id,
                "deviceId": host_id,
                "path": work_host.path().to_string_lossy(),
                "name": "Mobile Cold Project",
                "gitDetected": false,
            }),
        )
        .await
        .unwrap();

    let chat_id = "chat-mobile-cold-shallow";
    let compacted = build_compacted_shallow_doc(
        chat_id,
        &[
            ("mu1", zeronium_doc::MessageRole::User, "desktop authored question"),
            (
                "ma1",
                zeronium_doc::MessageRole::Assistant,
                "desktop compacted reply for mobile",
            ),
        ],
    );
    rt_host
        .core()
        .doc_host
        .store()
        .save_snapshot(chat_id, &compacted)
        .expect("save compacted snapshot on desktop host");
    rpc_host
        .call(
            methods::MUTATE,
            json!({
                "op": "createChat",
                "chatId": chat_id,
                "spaceId": space_id,
                "config": { "harness": "mock", "sandbox": "workspace-write" },
            }),
        )
        .await
        .unwrap();
    let host_handle = rt_host.core().doc_host.open(chat_id).unwrap();
    assert!(host_handle.doc_ref().doc().is_shallow());

    let mut mobile_cfg = zeronium_client::ClientConfig::peer(dir_mobile.path());
    mobile_cfg.device_name = "iPhone-Cold-E2E".into();
    let mobile = zeronium_client::Client::new(
        mobile_cfg,
        zeronium_client::Credentials::Peer,
        Arc::new(NoopListener),
    )
    .expect("boot mobile client");

    let bundle = rpc_host
        .call(methods::CREATE_PAIRING, json!({ "ttlSecs": 120 }))
        .await
        .unwrap();
    mobile
        .redeem_pairing(bundle["uri"].as_str().unwrap())
        .await
        .expect("mobile redeem pairing");

    wait_for("Mobile sees desktop-authored chat in workspace", || {
        let snap = mobile.workspace();
        std::future::ready(snap.session(chat_id).is_some())
    })
    .await;

    // Cold-open on mobile WITHOUT sending any message (mirroring iOS view attach).
    let handle = mobile.open_session(chat_id).expect("mobile open_session");
    handle.set_view_attached(true);

    wait_for("Mobile loads shallow-compacted remote transcript on cold open", || {
        let snap = handle.snapshot();
        let has_reply = snap.hydrated
            && snap.entries.iter().any(|e| {
                e.parts().iter().any(|p| match p {
                    zeronium_doc::MessagePart::Text { text, .. } => {
                        text.contains("desktop compacted reply for mobile")
                    }
                    _ => false,
                })
            });
        std::future::ready(has_reply)
    })
    .await;

    // Connectivity must report healthy synced room state (not degraded).
    wait_for("Mobile connectivity reports synced online chat room", || {
        let conn = mobile.connectivity();
        std::future::ready(
            conn.state == zeronium_client::ConnectivityState::Connected
                && !conn.degraded_chats.iter().any(|cid| cid == chat_id),
        )
    })
    .await;

    // Back out and re-enter within ROOM_GRACE (<12s), plus exercise warm_direct retry hook.
    handle.set_view_attached(false);
    drop(handle);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let handle2 = mobile
        .open_session(chat_id)
        .expect("mobile reopen within grace");
    handle2.set_view_attached(true);
    mobile.warm_direct(chat_id);

    host_handle
        .doc_ref()
        .push_message(&make_text_entry(
            "ma2",
            zeronium_doc::MessageRole::Assistant,
            "mobile-reenter-live-update",
            1_700_000_030_000,
        ))
        .unwrap();

    wait_for("Mobile receives live update after re-entering within grace", || {
        let snap = handle2.snapshot();
        let ok = snap.entries.iter().any(|e| {
            e.parts().iter().any(|p| match p {
                zeronium_doc::MessagePart::Text { text, .. } => {
                    text.contains("mobile-reenter-live-update")
                }
                _ => false,
            })
        });
        std::future::ready(ok)
    })
    .await;

    // Background + foreground resume must re-ensure doc sync without requiring user to send.
    let host_node = rt_host.core().peer_node().expect("host peer node");
    let phone_id = mobile.device_id().to_string();
    mobile.on_background();
    mobile.on_background_idle();
    wait_for("Host sees mobile go offline in background", || {
        std::future::ready(!host_node.is_online(&phone_id))
    })
    .await;

    host_handle
        .doc_ref()
        .push_message(&make_text_entry(
            "ma3",
            zeronium_doc::MessageRole::Assistant,
            "mobile-foreground-catchup-ok",
            1_700_000_040_000,
        ))
        .unwrap();

    mobile.on_foreground();
    wait_for("Mobile catches up missed desktop messages on foreground resume", || {
        let snap = handle2.snapshot();
        let ok = snap.entries.iter().any(|e| {
            e.parts().iter().any(|p| match p {
                zeronium_doc::MessagePart::Text { text, .. } => {
                    text.contains("mobile-foreground-catchup-ok")
                }
                _ => false,
            })
        });
        std::future::ready(ok)
    })
    .await;

    mobile.shutdown();
    rt_host.shutdown().await;
}

/// 13. Desktop peers proactively prewarm recent remote chats on peer connect & chat updates,
///     `FocusChat { prefetch: true }` warms an uncached remote chat on demand (using compressed
///     shallow snapshots), and messages are published before `Synced` is reported.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_desktop_prewarm_and_hover_prefetch_sync_deflated_remote_chats() {
    let dir_a = tempfile::tempdir().unwrap();
    let dir_b = tempfile::tempdir().unwrap();
    let work_b = tempfile::tempdir().unwrap();

    let (rt_a, rpc_a) = start_peer_engine(dir_a.path(), "Viewer-A", 0, false, "A").await;
    let (rt_b, rpc_b) = start_peer_engine(dir_b.path(), "Host-B", 0, false, "HOST-B").await;
    let (_id_a, id_b) = pair_engines(&rpc_a, &rpc_b).await;

    let space_id = "space-prewarm";
    rpc_b
        .call(
            methods::MUTATE,
            json!({
                "op": "createSpace",
                "spaceId": space_id,
                "deviceId": id_b,
                "path": work_b.path().to_string_lossy(),
                "name": "Prewarm Workspace",
                "gitDetected": false,
            }),
        )
        .await
        .expect("createSpace on B");

    // Create 10 chats on Host B so the oldest one falls outside the top-8 automatic prewarm window
    // and exercises explicit `FocusChat { prefetch: true }` (hover prefetch).
    let mut chat_ids = Vec::new();
    for i in 0..10usize {
        let cid = format!("chat-prewarm-{i:02}");
        rpc_b
            .call(
                methods::MUTATE,
                json!({
                    "op": "createChat",
                    "chatId": cid,
                    "spaceId": space_id,
                    "config": { "harness": "mock", "sandbox": "workspace-write" },
                }),
            )
            .await
            .expect("createChat on B");
        let handle = rt_b.core().doc_host.open(&cid).expect("open chat on B");
        // Include >4 KiB repetitive text so the deflated peer frame path (DOC_FRAME_DELTA_DEFLATE) runs.
        let payload = format!(
            "prewarm-payload-{i:02}: {}",
            "streaming token chunk content repeated for deflate compression ".repeat(120)
        );
        handle
            .doc_ref()
            .push_message(&make_text_entry(
                &format!("m-u-{i}"),
                zeronium_doc::MessageRole::User,
                &format!("prompt {i}"),
                1_700_000_000_000 + (i as i64) * 1000,
            ))
            .unwrap();
        handle
            .doc_ref()
            .push_message(&make_text_entry(
                &format!("m-a-{i}"),
                zeronium_doc::MessageRole::Assistant,
                &payload,
                1_700_000_000_500 + (i as i64) * 1000,
            ))
            .unwrap();
        rt_b.core()
            .workspace
            .set_chat_activity(&cid, Some(1_700_000_000_500 + (i as i64) * 1000), None)
            .expect("set_chat_activity");
        chat_ids.push(cid);
    }

    // 1. Most recent chat (chat-prewarm-09) is proactively prewarmed in the background on Viewer A
    //    WITHOUT Viewer A ever opening or focusing it!
    let newest = &chat_ids[9];
    wait_for("Viewer A proactively prewarms newest remote chat", || async {
        rt_a.core().doc_host.has_local_snapshot(newest)
    })
    .await;

    // Opening WatchDocMessages on the prewarmed chat returns its content immediately in frame 1!
    let mut sub_prewarmed = rpc_a
        .subscribe(methods::WATCH_DOC_MESSAGES, json!({ "chatId": newest }))
        .await
        .expect("WatchDocMessages on prewarmed chat");
    let first_frame = tokio::time::timeout(Duration::from_secs(3), sub_prewarmed.recv())
        .await
        .expect("first frame timeout")
        .expect("first frame some")
        .to_string();
    assert!(
        first_frame.contains("prewarm-payload-09"),
        "expected prewarmed chat to deliver transcript in frame 1, got: {}",
        &first_frame[..first_frame.len().min(300)]
    );
    drop(sub_prewarmed);

    // 2. Oldest chat (chat-prewarm-00, outside top-8 auto-prewarm) can be warmed on hover via
    //    `FocusChat { prefetch: true }`.
    let oldest = &chat_ids[0];
    rpc_a
        .call(
            methods::FOCUS_CHAT,
            json!({ "chatId": oldest, "prefetch": true }),
        )
        .await
        .expect("FocusChat prefetch");

    wait_for("FocusChat prefetch warms oldest remote chat into local snapshot", || async {
        rt_a.core().doc_host.has_local_snapshot(oldest)
            && rt_a.core().doc_host.chat_sync_state(oldest) == zeronium_proto::ChatSyncState::Synced
    })
    .await;

    let mut sub_prefetched = rpc_a
        .subscribe(methods::WATCH_DOC_MESSAGES, json!({ "chatId": oldest }))
        .await
        .expect("WatchDocMessages on prefetched chat");
    let first_prefetched = tokio::time::timeout(Duration::from_secs(3), sub_prefetched.recv())
        .await
        .expect("prefetched first frame timeout")
        .expect("prefetched first frame some")
        .to_string();
    assert!(
        first_prefetched.contains("prewarm-payload-00"),
        "expected hover-prefetched chat to deliver transcript in frame 1, got: {}",
        &first_prefetched[..first_prefetched.len().min(300)]
    );
    drop(sub_prefetched);

    rt_a.shutdown().await;
    rt_b.shutdown().await;
}

/// Helper: pair `controller` -> `worker` with explicit `PeerAccess` on the controller side.
async fn pair_engines_with_access(
    ctrl: &RpcClient,
    worker: &RpcClient,
    access: &str,
) -> (String, String) {
    let info_ctrl = ctrl.call(methods::PEER_INFO, json!({})).await.unwrap();
    let info_work = worker.call(methods::PEER_INFO, json!({})).await.unwrap();
    let id_ctrl = info_ctrl["deviceId"].as_str().unwrap().to_string();
    let id_work = info_work["deviceId"].as_str().unwrap().to_string();

    let bundle = worker
        .call(methods::CREATE_PAIRING, json!({ "ttlSecs": 120 }))
        .await
        .expect("CreatePairing on worker");
    let uri = bundle["uri"].as_str().expect("pairing uri");

    let redeem = ctrl
        .call(
            methods::REDEEM_PAIRING,
            json!({ "uri": uri, "access": access }),
        )
        .await
        .expect("RedeemPairing on controller");
    assert_eq!(redeem["peer"]["access"], access);

    wait_for("controller sees worker online", || async {
        let peers = ctrl.call(methods::LIST_PEERS, json!({})).await.unwrap();
        peers.as_array().is_some_and(|arr| {
            arr.iter()
                .any(|p| p["deviceId"] == id_work && p["status"]["state"] == "online")
        })
    })
    .await;

    wait_for("worker sees controller online", || async {
        let peers = worker.call(methods::LIST_PEERS, json!({})).await.unwrap();
        peers.as_array().is_some_and(|arr| {
            arr.iter()
                .any(|p| p["deviceId"] == id_ctrl && p["status"]["state"] == "online")
        })
    })
    .await;

    (id_ctrl, id_work)
}

/// 12. One-way / asymmetric peer access:
///     Controller pairs with Worker in `outboundOnly` mode.
///     - Controller -> Worker: registry sync, forwarded RPCs (`ListHarnesses`, `DeviceStats`,
///       `RunCommand`, `ReadWorkspaceFile`), `createChat` + `QueueCommand` + `StreamKind::Doc`
///       transcript sync, `StreamKind::Blob`, `StreamKind::Terminal`, and `StreamKind::Preview`
///       all work end to end.
///     - Worker -> Controller: every reverse vector (`Rpc`, `Registry` export & poisoning,
///       `Doc`, `WakeDoc`, `Blob`, `Terminal`, `Preview` catalog & tunnel) is strictly rejected.
///     - Live `SetPeerAccess` toggles seamlessly between `full` and `outboundOnly`.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_one_way_peer_full_control_and_strict_reverse_isolation() {
    let dir_ctrl = tempfile::tempdir().unwrap();
    let dir_work = tempfile::tempdir().unwrap();
    let project_ctrl = tempfile::tempdir().unwrap();
    let project_work = tempfile::tempdir().unwrap();

    std::fs::write(project_ctrl.path().join("SECRET.txt"), "controller-top-secret").unwrap();
    std::fs::write(project_work.path().join("WORKER.txt"), "worker-file-ok").unwrap();

    // Start real HTTP preview servers on BOTH controller and worker.
    let start_http = |body: &'static str| async move {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let _ = sock.read(&mut buf).await;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });
        (addr, task)
    };
    let (ctrl_http_addr, ctrl_http_task) = start_http("CONTROLLER_SECRET_PREVIEW").await;
    let (work_http_addr, work_http_task) = start_http("WORKER_PREVIEW_OK").await;

    let (rt_ctrl, rpc_ctrl) = start_peer_engine(dir_ctrl.path(), "Imperium", 0, false, "CTRL").await;
    let (rt_work, rpc_work) = start_peer_engine(dir_work.path(), "work-1", 0, false, "WORKER").await;

    let ctrl_id = rt_ctrl.core().device_id.clone();
    let work_id = rt_work.core().device_id.clone();

    // Seed Controller with private project, private chat + transcript, blob, terminal, and preview.
    let ctrl_space = "space-ctrl-private";
    let ctrl_chat = "chat-ctrl-secret";
    rpc_ctrl
        .call(
            methods::MUTATE,
            json!({
                "op": "createSpace",
                "spaceId": ctrl_space,
                "deviceId": ctrl_id,
                "path": project_ctrl.path().to_string_lossy(),
                "name": "Private Controller Repo",
                "gitDetected": false,
            }),
        )
        .await
        .unwrap();
    rpc_ctrl
        .call(
            methods::MUTATE,
            json!({
                "op": "createChat",
                "chatId": ctrl_chat,
                "spaceId": ctrl_space,
                "config": { "harness": "mock", "sandbox": "workspace-write" },
            }),
        )
        .await
        .unwrap();
    let ctrl_doc_handle = rt_ctrl.core().doc_host.open(ctrl_chat).unwrap();
    ctrl_doc_handle
        .doc_ref()
        .push_message(&make_text_entry(
            "ctrl-secret-msg",
            zeronium_doc::MessageRole::Assistant,
            "TOP_SECRET_CONTROLLER_TRANSCRIPT",
            1_700_000_000_000,
        ))
        .unwrap();
    let ctrl_blob_ref = format!("{ctrl_chat}/secret-blob");
    rt_ctrl
        .core()
        .doc_host
        .store_local_sidecar(&ctrl_blob_ref, b"SECRET_CONTROLLER_BLOB".to_vec());

    let ctrl_term = rpc_ctrl
        .call(
            methods::OPEN_TERMINAL,
            json!({
                "chatId": ctrl_chat,
                "cols": 80,
                "rows": 24,
                "cwd": project_ctrl.path().to_string_lossy(),
            }),
        )
        .await
        .expect("open local terminal on controller");
    let ctrl_term_id = ctrl_term["id"].as_str().unwrap().to_string();

    let pid = std::process::id();
    let started_at = zeronium_preview::discovery::process_started_at(pid).unwrap();
    let make_listener = |cwd: &Path, addr: std::net::SocketAddr, chat: &str| {
        zeronium_preview::discovery::Listener {
            pid,
            parent: 0,
            cwd: cwd.to_path_buf(),
            args: vec!["vite".into()],
            started_at,
            address: addr,
            zeronium_owned: true,
            origin: Some(format!("chat:{chat}")),
            chat_id: Some(chat.to_string()),
            signing_in: false,
            test_run: false,
        }
    };

    // Seed Worker with its own project and blob.
    let work_space = "space-work-1";
    rpc_work
        .call(
            methods::MUTATE,
            json!({
                "op": "createSpace",
                "spaceId": work_space,
                "deviceId": work_id,
                "path": project_work.path().to_string_lossy(),
                "name": "Worker Sandbox",
                "gitDetected": false,
            }),
        )
        .await
        .unwrap();
    let work_blob_ref = "chat-work-blob/part-1";
    rt_work
        .core()
        .doc_host
        .store_local_sidecar(work_blob_ref, b"WORKER_BLOB_OK".to_vec());

    // Pair Controller -> Worker in ONE-WAY (`outboundOnly`) mode.
    let (id_ctrl, id_work) = pair_engines_with_access(&rpc_ctrl, &rpc_work, "outboundOnly").await;
    assert_eq!(id_ctrl, ctrl_id);
    assert_eq!(id_work, work_id);

    // =========================================================================
    // PART A: Controller -> Worker (ALL ALLOWED)
    // =========================================================================

    // A1. Registry sync: Controller receives Worker's device & space rows.
    wait_for("controller receives worker device and project", || async {
        let has_dev = rt_ctrl
            .core()
            .workspace
            .read_devices()
            .unwrap_or_default()
            .iter()
            .any(|d| d.id == work_id);
        let has_space = rt_ctrl
            .core()
            .workspace
            .read_spaces()
            .unwrap_or_default()
            .iter()
            .any(|s| s.id == work_space && s.device_id == work_id);
        has_dev && has_space
    })
    .await;

    // A2. Forwarded RPCs: ListHarnesses, DeviceStats, RunCommand, ReadWorkspaceFile on Worker.
    let harnesses = rpc_ctrl
        .call(methods::LIST_HARNESSES, with_target(json!({}), &work_id))
        .await
        .expect("controller -> worker ListHarnesses");
    assert!(harnesses.as_array().is_some_and(|a| !a.is_empty()));

    let stats = rpc_ctrl
        .call(methods::DEVICE_STATS, with_target(json!({}), &work_id))
        .await
        .expect("controller -> worker DeviceStats");
    assert!(stats.is_object());

    let cmd_out = rpc_ctrl
        .call(
            methods::RUN_COMMAND,
            with_target(
                json!({
                    "command": "echo WORKER_CMD_OK",
                    "cwd": project_work.path().to_string_lossy(),
                }),
                &work_id,
            ),
        )
        .await
        .expect("controller -> worker RunCommand");
    assert!(
        cmd_out.to_string().contains("WORKER_CMD_OK"),
        "expected WORKER_CMD_OK, got: {cmd_out}"
    );

    let read_req = ReadWorkspaceFileRequest {
        target: WorkspaceTarget {
            chat_id: None,
            space_id: Some(work_space.into()),
            checkout_path: Some(project_work.path().to_string_lossy().into_owned()),
        },
        path: "WORKER.txt".into(),
    };
    let mut read_params = serde_json::to_value(read_req).unwrap();
    read_params["targetDeviceId"] = json!(work_id);
    let file_reply = rpc_ctrl
        .call(methods::READ_WORKSPACE_FILE, read_params)
        .await
        .expect("controller -> worker ReadWorkspaceFile");
    assert!(file_reply.to_string().contains("worker-file-ok"));

    // A3. Create a chat on Worker from Controller (with a controller parentChatId to verify it
    //     is stripped before forwarding!) + send message + receive synced transcript over Doc!
    let work_chat = "chat-managed-on-worker";
    rpc_ctrl
        .call(
            methods::MUTATE,
            json!({
                "op": "createChat",
                "chatId": work_chat,
                "spaceId": work_space,
                "parentChatId": ctrl_chat,
                "childKind": "subagent",
                "config": { "harness": "mock", "sandbox": "workspace-write" },
            }),
        )
        .await
        .expect("controller createChat on one-way worker");

    // Verify Worker received the chat row WITHOUT Controller's parentChatId!
    let worker_chat_row = rt_work
        .core()
        .workspace
        .chat(work_chat)
        .unwrap()
        .expect("worker must have the forwarded chat row");
    assert_eq!(worker_chat_row.device_id, work_id);
    assert_eq!(worker_chat_row.space_id.as_deref(), Some(work_space));
    assert_eq!(
        worker_chat_row.parent_chat_id, None,
        "controller parentChatId must not leak to outbound-only worker"
    );

    // Send a Run command from Controller -> Worker executes MockHarness -> streams reply back.
    let run_req = make_run_request("run task on worker", project_work.path(), vec![]);
    rpc_ctrl
        .call(
            methods::QUEUE_COMMAND,
            json!({
                "chatId": work_chat,
                "command": SessionCommandPayload::Run {
                    request: run_req,
                    message_id: "msg-ctrl-to-work".into(),
                },
            }),
        )
        .await
        .expect("controller QueueCommand on worker chat");

    wait_for("controller receives worker assistant reply over StreamKind::Doc", || async {
        rt_ctrl
            .core()
            .doc_host
            .open(work_chat)
            .ok()
            .and_then(|h| h.doc_ref().read_entries().ok())
            .is_some_and(|entries| {
                entries.iter().any(|e| {
                    e.role == zeronium_doc::MessageRole::Assistant
                        && e.parts.iter().any(|p| match p {
                            zeronium_doc::MessagePart::Text { text, .. } => {
                                text.contains("WORKER: direct-p2p-ok")
                            }
                            _ => false,
                        })
                })
            })
    })
    .await;

    // A4. StreamKind::Blob: Controller fetches Worker's sidecar blob.
    let fetched_work_blob = rt_ctrl
        .core()
        .peer_mesh()
        .unwrap()
        .fetch_blob(&work_id, work_blob_ref)
        .await
        .expect("controller -> worker StreamKind::Blob");
    assert_eq!(fetched_work_blob, b"WORKER_BLOB_OK");

    // A5. StreamKind::Terminal: Controller opens & interacts with Worker's PTY.
    let work_term = rpc_ctrl
        .call(
            methods::OPEN_TERMINAL,
            with_target(
                json!({
                    "chatId": work_chat,
                    "cols": 80,
                    "rows": 24,
                    "cwd": project_work.path().to_string_lossy(),
                }),
                &work_id,
            ),
        )
        .await
        .expect("controller -> worker OpenTerminal");
    let work_term_id = work_term["id"].as_str().unwrap().to_string();
    let mut term_sub = rpc_ctrl
        .subscribe(
            methods::SUBSCRIBE_TERMINAL,
            with_target(json!({ "terminalId": work_term_id }), &work_id),
        )
        .await
        .expect("controller -> worker SubscribeTerminal");
    let term_buf = Arc::new(std::sync::Mutex::new(String::new()));
    let term_buf_bg = term_buf.clone();
    let term_reader = tokio::spawn(async move {
        while let Some(ev) = term_sub.recv().await {
            if ev["type"] == "data"
                && let Some(b64) = ev["data"].as_str()
                && let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64)
            {
                term_buf_bg
                    .lock()
                    .unwrap()
                    .push_str(&String::from_utf8_lossy(&bytes));
            }
        }
    });
    rpc_ctrl
        .call(
            methods::WRITE_TERMINAL,
            with_target(
                json!({ "terminalId": work_term_id, "data": "echo ONE_WAY_TERM_OK\n" }),
                &work_id,
            ),
        )
        .await
        .expect("controller -> worker WriteTerminal");
    wait_for("controller receives worker PTY output", || async {
        term_buf.lock().unwrap().contains("ONE_WAY_TERM_OK")
    })
    .await;
    term_reader.abort();

    // A6. StreamKind::Preview: Register local previews on both engines right before checking
    //     (so background discovery does not sweep synthetic listeners), then verify Controller
    //     receives Worker's PreviewCatalog & proxies HTTP GET, while Worker never receives
    //     Controller's PreviewCatalog.
    rt_ctrl
        .core()
        .previews
        .catalog()
        .replace_local(vec![(
            project_ctrl.path().to_path_buf(),
            make_listener(project_ctrl.path(), ctrl_http_addr, ctrl_chat),
        )])
        .unwrap();
    let ctrl_preview_id = rt_ctrl
        .core()
        .previews
        .catalog()
        .local_services()
        .first()
        .expect("controller local preview")
        .id
        .clone();
    rt_work
        .core()
        .previews
        .catalog()
        .replace_local(vec![(
            project_work.path().to_path_buf(),
            make_listener(project_work.path(), work_http_addr, "chat-work-preview"),
        )])
        .unwrap();

    let mut work_preview_host = String::new();
    let mut ctrl_proxy_port = 0u16;
    wait_for("controller receives worker preview catalog", || {
        let snap = rt_ctrl.core().previews.catalog().snapshot();
        if let Some(svc) = snap.services.iter().find(|s| s.device_id == work_id)
            && snap.proxy_port > 0
            && snap.error.is_none()
        {
            work_preview_host = svc.hostname.clone();
            ctrl_proxy_port = snap.proxy_port;
            return std::future::ready(true);
        }
        std::future::ready(false)
    })
    .await;
    let mut tcp = tokio::net::TcpStream::connect(("127.0.0.1", ctrl_proxy_port))
        .await
        .unwrap();
    tcp.write_all(
        format!(
            "GET / HTTP/1.1\r\nHost: {work_preview_host}:{ctrl_proxy_port}\r\nConnection: close\r\n\r\n"
        )
        .as_bytes(),
    )
    .await
    .unwrap();
    let mut preview_resp = String::new();
    tcp.read_to_string(&mut preview_resp).await.unwrap();
    assert!(
        preview_resp.contains("WORKER_PREVIEW_OK"),
        "expected worker preview body, got: {preview_resp}"
    );

    // =========================================================================
    // PART B: Worker -> Controller (EVERY VECTOR STRICTLY DENIED)
    // =========================================================================

    // B1. StreamKind::Rpc: Worker CANNOT call ANY RPC on Controller.
    assert!(
        rpc_work
            .call(methods::LIST_HARNESSES, with_target(json!({}), &ctrl_id))
            .await
            .is_err(),
        "worker -> controller ListHarnesses RPC must be rejected"
    );
    assert!(
        rpc_work
            .call(methods::DEVICE_STATS, with_target(json!({}), &ctrl_id))
            .await
            .is_err(),
        "worker -> controller DeviceStats RPC must be rejected"
    );
    assert!(
        rpc_work
            .call(
                methods::RUN_COMMAND,
                with_target(
                    json!({
                        "command": "echo PWNED",
                        "cwd": project_ctrl.path().to_string_lossy(),
                    }),
                    &ctrl_id,
                ),
            )
            .await
            .is_err(),
        "worker -> controller RunCommand RPC must be rejected"
    );
    let mut evil_read = serde_json::to_value(ReadWorkspaceFileRequest {
        target: WorkspaceTarget {
            chat_id: None,
            space_id: Some(ctrl_space.into()),
            checkout_path: Some(project_ctrl.path().to_string_lossy().into_owned()),
        },
        path: "SECRET.txt".into(),
    })
    .unwrap();
    evil_read["targetDeviceId"] = json!(ctrl_id);
    assert!(
        rpc_work
            .call(methods::READ_WORKSPACE_FILE, evil_read)
            .await
            .is_err(),
        "worker -> controller ReadWorkspaceFile RPC must be rejected"
    );

    // B2. StreamKind::Registry: Worker NEVER receives Controller's device, space, or chat rows!
    assert!(
        !rt_work
            .core()
            .workspace
            .read_devices()
            .unwrap()
            .iter()
            .any(|d| d.id == ctrl_id),
        "worker must never receive controller device row"
    );
    assert!(
        !rt_work
            .core()
            .workspace
            .read_spaces()
            .unwrap()
            .iter()
            .any(|s| s.id == ctrl_space || s.device_id == ctrl_id),
        "worker must never receive controller project/space rows"
    );
    assert!(
        !rt_work
            .core()
            .workspace
            .read_chats()
            .unwrap()
            .iter()
            .any(|c| c.id == ctrl_chat || c.device_id == ctrl_id),
        "worker must never receive controller chat rows"
    );

    // B3. StreamKind::Doc + CtrlMessage::WakeDoc: Worker CANNOT pull Controller's secret chat!
    let work_node = rt_work.core().peer_node().unwrap().clone();
    if let Ok(mut evil_doc) = work_node
        .open_stream(&ctrl_id, zeronium_peer::StreamKind::Doc, ctrl_chat)
        .await
    {
        let vv = zeronium_peer::encode_doc_vv_frame(&[]);
        let _ = zeronium_peer::write_frame(&mut evil_doc, &vv).await;
        let res = tokio::time::timeout(
            Duration::from_secs(2),
            zeronium_peer::read_frame(&mut evil_doc),
        )
        .await;
        assert!(
            matches!(res, Ok(Err(_))),
            "worker -> controller StreamKind::Doc must be rejected, got: {:?}",
            res
        );
    }
    // Even if Worker sends CtrlMessage::WakeDoc for Controller's secret chat, Controller ignores it!
    work_node.send_wake_doc(&ctrl_id, ctrl_chat);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        !rt_work.core().doc_host.has_local_snapshot(ctrl_chat),
        "worker must never receive controller doc after WakeDoc"
    );

    // B4. StreamKind::Blob: Worker CANNOT fetch Controller's blob!
    assert!(
        rt_work
            .core()
            .peer_mesh()
            .unwrap()
            .fetch_blob(&ctrl_id, &ctrl_blob_ref)
            .await
            .is_err(),
        "worker -> controller StreamKind::Blob must be rejected"
    );

    // B5. StreamKind::Terminal: Worker CANNOT attach to Controller's live PTY!
    if let Ok(mut evil_term) = work_node
        .open_stream(&ctrl_id, zeronium_peer::StreamKind::Terminal, &ctrl_term_id)
        .await
    {
        let _ = evil_term.write_all(b"{\"type\":\"attach\"}\n").await;
        let mut buf = [0u8; 64];
        let res = tokio::time::timeout(Duration::from_secs(2), evil_term.read(&mut buf)).await;
        assert!(
            matches!(res, Ok(Ok(0)) | Ok(Err(_))),
            "worker -> controller StreamKind::Terminal must close with 0 bytes or error, got: {:?}",
            res
        );
    }

    // B6. StreamKind::Preview: Worker NEVER received Controller's PreviewCatalog AND cannot tunnel!
    assert!(
        !rt_work
            .core()
            .previews
            .catalog()
            .snapshot()
            .services
            .iter()
            .any(|s| s.device_id == ctrl_id),
        "worker must never receive controller PreviewCatalog"
    );
    if let Ok(mut evil_prev) = work_node
        .open_stream(&ctrl_id, zeronium_peer::StreamKind::Preview, &ctrl_preview_id)
        .await
    {
        let _ = evil_prev
            .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await;
        let mut resp = String::new();
        let _ = tokio::time::timeout(Duration::from_secs(2), evil_prev.read_to_string(&mut resp)).await;
        assert!(
            !resp.contains("CONTROLLER_SECRET_PREVIEW"),
            "worker -> controller StreamKind::Preview must not return preview body, got: {resp}"
        );
    }

    // =========================================================================
    // PART C: Live SetPeerAccess toggle (outboundOnly -> full -> outboundOnly)
    // =========================================================================
    let upgraded = rpc_ctrl
        .call(
            methods::SET_PEER_ACCESS,
            json!({ "deviceId": work_id, "access": "full" }),
        )
        .await
        .expect("SetPeerAccess full");
    assert_eq!(upgraded["peer"]["access"], "full");

    wait_for("worker can call ListHarnesses after upgrade to full", || async {
        rpc_work
            .call(methods::LIST_HARNESSES, with_target(json!({}), &ctrl_id))
            .await
            .is_ok()
    })
    .await;

    let downgraded = rpc_ctrl
        .call(
            methods::SET_PEER_ACCESS,
            json!({ "deviceId": work_id, "access": "outboundOnly" }),
        )
        .await
        .expect("SetPeerAccess outboundOnly");
    assert_eq!(downgraded["peer"]["access"], "outboundOnly");

    wait_for("controller reconnects in outboundOnly mode", || async {
        let peers = rpc_ctrl.call(methods::LIST_PEERS, json!({})).await.unwrap();
        peers.as_array().is_some_and(|arr| {
            arr.iter().any(|p| {
                p["deviceId"] == work_id
                    && p["access"] == "outboundOnly"
                    && p["status"]["state"] == "online"
            })
        })
    })
    .await;

    assert!(
        rpc_work
            .call(methods::LIST_HARNESSES, with_target(json!({}), &ctrl_id))
            .await
            .is_err(),
        "worker -> controller RPC must be rejected again after downgrade"
    );

    ctrl_http_task.abort();
    work_http_task.abort();
    rt_ctrl.shutdown().await;
    rt_work.shutdown().await;
}

/// 13. Mobile / thin `zeronium-client` paired with a Worker in `OutboundOnly` mode:
///     Client sees Worker's project, creates a session, runs a chat turn, and fetches blobs,
///     while Worker never receives Client's local registry rows or inbound streams.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_mobile_client_one_way_peer_controls_worker_without_leaking_registry() {
    struct NoopListener;
    impl zeronium_client::ClientListener for NoopListener {
        fn on_event(&self, _event: zeronium_client::ClientEvent) {}
    }

    let dir_work = tempfile::tempdir().unwrap();
    let work_dir = tempfile::tempdir().unwrap();
    let dir_client = tempfile::tempdir().unwrap();

    let (rt_work, rpc_work) = start_peer_engine(dir_work.path(), "Worker-Box", 0, false, "WORK").await;
    let work_id = rt_work.core().device_id.clone();

    let work_space = "space-client-one-way";
    rpc_work
        .call(
            methods::MUTATE,
            json!({
                "op": "createSpace",
                "spaceId": work_space,
                "deviceId": work_id,
                "path": work_dir.path().to_string_lossy(),
                "name": "Client One-Way Repo",
                "gitDetected": false,
            }),
        )
        .await
        .unwrap();

    let mut cfg = zeronium_client::ClientConfig::peer(dir_client.path());
    cfg.device_name = "iPhone-Controller".into();
    let client = zeronium_client::Client::new(
        cfg,
        zeronium_client::Credentials::Peer,
        Arc::new(NoopListener),
    )
    .expect("create mobile client");
    let client_device_id = client.peer_info().await.expect("peer_info").device_id;

    let bundle = rpc_work
        .call(methods::CREATE_PAIRING, json!({ "ttlSecs": 120 }))
        .await
        .unwrap();
    let uri = bundle["uri"].as_str().unwrap();

    let paired = client
        .redeem_pairing_with_access(uri, zeronium_peer::PeerAccess::OutboundOnly)
        .await
        .expect("client redeem_pairing_with_access");
    assert_eq!(paired.access, zeronium_peer::PeerAccess::OutboundOnly);

    wait_for("mobile client receives worker project", || {
        let ws = client.workspace();
        let ok = ws.projects.iter().any(|p| p.id == work_space);
        std::future::ready(ok)
    })
    .await;

    // Create a session on Worker via Client (forwarded over StreamKind::Rpc) and run a turn!
    let chat_id = client
        .create_session(zeronium_client::NewSession {
            target: zeronium_client::SessionTarget::Project {
                space_id: work_space.into(),
            },
            config: Some(ChatConfig {
                harness: HarnessId::Mock,
                model: None,
                reasoning: None,
                model_options: Default::default(),
                sandbox: SandboxLevel::WorkspaceWrite,
                access: AccessMode::FullAccess,
                plan: false,
            }),
            branch: None,
            cwd: None,
            title: Some("Client One-Way Chat".into()),
        })
        .expect("client create_session");
    let handle = client.open_session(&chat_id).expect("client open_session");

    wait_for("worker receives client-created chat via forwarded Mutate", || async {
        rt_work.core().workspace.chat(&chat_id).ok().flatten().is_some()
    })
    .await;

    handle
        .send(zeronium_client::SendRequest::text("hello worker from one-way client"))
        .expect("client handle.send");

    wait_for("client receives worker reply", || {
        let snap = handle.snapshot();
        let has_reply = snap.entries.iter().any(|e| {
            e.role() == zeronium_doc::MessageRole::Assistant
                && e.parts().iter().any(|p| match p {
                    zeronium_doc::MessagePart::Text { text, .. } => {
                        text.contains("WORK: direct-p2p-ok")
                    }
                    _ => false,
                })
        });
        std::future::ready(has_reply)
    })
    .await;

    // Worker must NEVER receive Client's device row in its registry.
    assert!(
        !rt_work
            .core()
            .workspace
            .read_devices()
            .unwrap_or_default()
            .iter()
            .any(|d| d.id == client_device_id),
        "worker must never receive outbound-only client's device row"
    );

    // Worker cannot open any inbound stream to Client.
    let work_node = rt_work.core().peer_node().unwrap().clone();
    if let Ok(mut rev) = work_node
        .open_stream(&client_device_id, zeronium_peer::StreamKind::Doc, &chat_id)
        .await
    {
        let _ = zeronium_peer::write_frame(&mut rev, &zeronium_peer::encode_doc_vv_frame(&[])).await;
        let res = tokio::time::timeout(
            Duration::from_secs(2),
            zeronium_peer::read_frame(&mut rev),
        )
        .await;
        assert!(matches!(res, Ok(Err(_))), "worker -> client inbound Doc must be rejected");
    }
    if let Ok(mut rev_rpc) = work_node
        .open_stream(&client_device_id, zeronium_peer::StreamKind::Rpc, "ListHarnesses")
        .await
    {
        let _ = zeronium_peer::write_frame(&mut rev_rpc, b"{}").await;
        let res = tokio::time::timeout(
            Duration::from_secs(2),
            zeronium_peer::read_frame(&mut rev_rpc),
        )
        .await;
        assert!(matches!(res, Ok(Err(_))), "worker -> client inbound Rpc must be rejected");
    }

    drop(handle);
    drop(client);
    rt_work.shutdown().await;
}

use zeronium_engine::{Engine, EngineConfig, EngineInfo, EngineProfile, HarnessId, WorkspaceScope};
use zeronium_rpc::{connect_ipc, connect_ws, memory_client, methods};

fn config(data_dir: &std::path::Path) -> EngineConfig {
    EngineConfig {
        data_dir: data_dir.to_path_buf(),
        ipc_port: 0,
        peer_port: 0,
        default_harness: HarnessId::Mock,
    }
}

#[tokio::test]
async fn local_boot_serves_local_data_without_cloud_state() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(dir.path());
    let profile = EngineProfile::local(dir.path()).unwrap();
    let runtime = Engine::assemble_runtime(&cfg, profile).await.unwrap();
    let client = memory_client(runtime.core().rpc_service());

    let info: EngineInfo = serde_json::from_value(
        client
            .call(methods::ENGINE_INFO, serde_json::json!({}))
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(info.workspace_scope, WorkspaceScope::Local);
    assert!(dir.path().join("profiles/local").is_dir());
    assert!(!dir.path().join("orgs/dev-org/dev-user").exists());
    runtime.shutdown().await;
}

#[tokio::test]
async fn headless_stop_rpc_drains_the_daemon_and_releases_ipc() {
    let dir = tempfile::tempdir().unwrap();
    let port = {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        listener.local_addr().unwrap().port()
    };
    let mut engine_config = config(dir.path());
    engine_config.ipc_port = port;
    let daemon = tokio::spawn(Engine::new(engine_config).run());

    let client = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let Ok(client) = connect_ipc(port, Some(dir.path())).await {
                break client;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("headless IPC did not start");

    let token_file = zeronium_rpc::ipc_auth::token_path(dir.path());
    assert!(
        token_file.is_file(),
        "headless start must publish its IPC token"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&token_file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "IPC token must be owner-only");
    }
    let url = format!("ws://127.0.0.1:{port}");
    assert!(
        connect_ws(&url, None).await.is_err(),
        "a dial without the token must be refused"
    );
    assert!(
        connect_ws(&url, Some("0000")).await.is_err(),
        "a dial with a wrong token must be refused"
    );

    assert_eq!(
        client
            .call(methods::STOP_ENGINE, serde_json::json!({}))
            .await
            .unwrap(),
        serde_json::json!({ "ok": true })
    );
    tokio::time::timeout(std::time::Duration::from_secs(5), daemon)
        .await
        .expect("headless engine did not stop")
        .expect("headless task panicked")
        .expect("headless shutdown failed");

    tokio::net::TcpListener::bind(("127.0.0.1", port))
        .await
        .expect("headless IPC port remained occupied after shutdown");
}

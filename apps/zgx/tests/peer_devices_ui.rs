use std::cell::RefCell;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::rc::Rc;

use zgx_script::{ScriptHost, Value, testing::TestApp};

fn ui_dir() -> PathBuf {
    std::env::var_os("ZERONIUM_ZGX_TEST_UI")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui"))
}

fn all_actions() -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let mut dirs = vec![ui_dir()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                dirs.push(path);
                continue;
            }
            if path.extension().is_none_or(|e| e != "luau") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else { continue };
            for needle in ["call(\"", "invoke(\""] {
                for (at, _) in text.match_indices(needle) {
                    let rest = &text[at + needle.len()..];
                    let Some(end) = rest.find('"') else { continue };
                    let name = &rest[..end];
                    if !name.is_empty()
                        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
                    {
                        names.insert(name.to_owned());
                    }
                }
            }
        }
    }
    names
}

fn initial_peers_json() -> &'static str {
    r#"{
        "state": "ready",
        "info": {
            "deviceId": "dev-local",
            "name": "MacBook-Pro",
            "platform": "macos",
            "fingerprint": "aa11bb22cc33dd44",
            "port": 27656,
            "routes": [
                { "id": "lan-1", "kind": "lanIp", "addr": "192.168.1.10", "port": 27656, "learned": false },
                { "id": "ts-1", "kind": "tailscaleMagicDns", "addr": "macbook.tail.ts.net", "port": 27656, "learned": false }
            ],
            "nearbyPeers": [
                { "deviceId": "dev-mini", "name": "Mac-Mini-LAN", "platform": "macos", "fingerprint": "1234567890abcdef", "addr": "192.168.1.77", "port": 27656, "seenAtMs": 1700000000000 }
            ]
        },
        "list": []
    }"#
}

fn paired_online_json(extra_route: bool) -> String {
    let extra = if extra_route {
        r#", { "id": "studio.ts.net:27656", "kind": "tailscaleMagicDns", "addr": "studio.ts.net", "port": 27656, "learned": false }"#
    } else {
        ""
    };
    format!(
        r#"{{
            "state": "ready",
            "info": {{
                "deviceId": "dev-local",
                "name": "MacBook-Pro",
                "platform": "macos",
                "fingerprint": "aa11bb22cc33dd44",
                "port": 27656,
                "routes": [
                    {{ "id": "lan-1", "kind": "lanIp", "addr": "192.168.1.10", "port": 27656, "learned": false }}
                ]
            }},
            "list": [
                {{
                    "deviceId": "dev-studio",
                    "name": "Linux-Workstation",
                    "platform": "linux",
                    "fingerprint": "9988776655443322",
                    "routes": [
                        {{ "id": "192.168.1.42:27656", "kind": "lanIp", "addr": "192.168.1.42", "port": 27656, "learned": false }}{extra}
                    ],
                    "pairedAtMs": 1700000000000,
                    "lastSeenMs": 1700000005000,
                    "enabled": true,
                    "status": {{
                        "state": "online",
                        "routeId": "192.168.1.42:27656",
                        "routeKind": "lanIp",
                        "transport": "quic",
                        "addr": "192.168.1.42:27656",
                        "rttMs": 4
                    }}
                }}
            ]
        }}"#
    )
}

fn paired_reconnecting_json() -> &'static str {
    r#"{
        "state": "ready",
        "info": {
            "deviceId": "dev-local",
            "name": "MacBook-Pro",
            "platform": "macos",
            "fingerprint": "aa11bb22cc33dd44",
            "port": 27656,
            "routes": []
        },
        "list": [
            {
                "deviceId": "dev-studio",
                "name": "Linux-Workstation",
                "platform": "linux",
                "fingerprint": "9988776655443322",
                "routes": [
                    { "id": "192.168.1.42:27656", "kind": "lanIp", "addr": "192.168.1.42", "port": 27656, "learned": false },
                    { "id": "studio.ts.net:27656", "kind": "tailscaleMagicDns", "addr": "studio.ts.net", "port": 27656, "learned": false }
                ],
                "pairedAtMs": 1700000000000,
                "lastSeenMs": 1700000005000,
                "enabled": true,
                "status": {
                    "state": "reconnecting",
                    "attempt": 2,
                    "lastError": "network changed"
                }
            }
        ]
    }"#
}

#[test]
fn settings_devices_direct_peer_pairing_and_route_management_flow() {
    let calls: Rc<RefCell<Vec<(String, String)>>> = Rc::new(RefCell::new(Vec::new()));
    let calls_ref = Rc::clone(&calls);

    let mut app = TestApp::new(move |runtime| {
        let host = ScriptHost::new(runtime, ui_dir().join("app.luau"));
        host.window_size(runtime.signal((1280., 1400.)));
        host.shared("window", "main");
        host.shared("cloud", Value::from_json(r#"{"phase":"disabled"}"#).unwrap());

        for name in all_actions() {
            if name.starts_with("peers.") {
                continue;
            }
            host.action(name.clone(), |_| {});
            host.async_action(name, |_| async { Ok(Value::Nil) });
        }

        let peers_shared = host.shared("peers", Value::from_json(initial_peers_json()).unwrap());

        {
            let log = Rc::clone(&calls_ref);
            host.async_action("peers.refresh_info", move |arg| {
                log.borrow_mut().push(("peers.refresh_info".into(), arg.to_json()));
                async { Ok(Value::Nil) }
            });
        }
        {
            let log = Rc::clone(&calls_ref);
            host.async_action("peers.create_pairing", move |arg| {
                log.borrow_mut().push(("peers.create_pairing".into(), arg.to_json()));
                async {
                    Ok(Value::from_json(
                        r##"{"uri":"zeronium://pair?v=1&fp=aa11bb22cc33dd44&tok=secret123&r=192.168.1.10:27656","qrSvg":"<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 10 10\"><rect width=\"10\" height=\"10\" fill=\"#ffffff\"/><rect x=\"2\" y=\"2\" width=\"6\" height=\"6\" fill=\"#111111\"/></svg>","expiresAtMs":1800000000000}"##,
                    )
                    .unwrap())
                }
            });
        }
        {
            let log = Rc::clone(&calls_ref);
            let shared = peers_shared.clone();
            host.async_action("peers.redeem_pairing", move |arg| {
                log.borrow_mut().push(("peers.redeem_pairing".into(), arg.to_json()));
                shared.set(Value::from_json(&paired_online_json(false)).unwrap());
                async {
                    Ok(Value::from_json(
                        r#"{"peer":{"deviceId":"dev-studio","name":"Linux-Workstation"}}"#,
                    )
                    .unwrap())
                }
            });
        }
        {
            let log = Rc::clone(&calls_ref);
            let shared = peers_shared.clone();
            host.async_action("peers.add_route", move |arg| {
                log.borrow_mut().push(("peers.add_route".into(), arg.to_json()));
                shared.set(Value::from_json(&paired_online_json(true)).unwrap());
                async { Ok(Value::from_json(r#"{"ok":true}"#).unwrap()) }
            });
        }
        {
            let log = Rc::clone(&calls_ref);
            host.async_action("peers.retry", move |arg| {
                log.borrow_mut().push(("peers.retry".into(), arg.to_json()));
                async { Ok(Value::from_json(r#"{"ok":true}"#).unwrap()) }
            });
        }
        {
            let log = Rc::clone(&calls_ref);
            let shared = peers_shared.clone();
            host.async_action("peers.remove", move |arg| {
                log.borrow_mut().push(("peers.remove".into(), arg.to_json()));
                shared.set(Value::from_json(initial_peers_json()).unwrap());
                async { Ok(Value::from_json(r#"{"ok":true}"#).unwrap()) }
            });
        }
        {
            let log = Rc::clone(&calls_ref);
            let shared = peers_shared.clone();
            host.async_action("peers.remove_route", move |arg| {
                log.borrow_mut().push(("peers.remove_route".into(), arg.to_json()));
                shared.set(Value::from_json(&paired_online_json(false)).unwrap());
                async { Ok(Value::from_json(r#"{"ok":true}"#).unwrap()) }
            });
        }

        host
    });

    app.ui.scene.borrow_mut().resize(1280., 1400.);
    app.frames(40);
    assert_eq!(app.error(), None, "main app failed to mount");

    // Open Settings and verify removed cloud/SaaS tabs are absent from navigation.
    assert!(app.host.run_command("shell.settings"));
    app.frames(20);
    assert_eq!(app.error(), None, "opening settings errored");

    let nav_tree = app.tree();
    assert!(!nav_tree.contains("\"Cloud\""), "Cloud tab should be removed:\n{nav_tree}");
    assert!(!nav_tree.contains("\"Billing\""), "Billing tab should be removed:\n{nav_tree}");
    assert!(!nav_tree.contains("\"Members\""), "Members tab should be removed:\n{nav_tree}");
    assert!(!nav_tree.contains("\"Profile\""), "Profile tab should be removed:\n{nav_tree}");

    // Navigate to Settings -> Devices.
    app.click(r#"#settings-nav >> role:tab "Devices""#);
    app.frames(30);
    assert_eq!(app.error(), None, "Settings -> Devices errored on mount");

    let tree = app.tree();
    assert!(tree.contains("Direct Peer Pairing"), "missing Direct Peer Pairing section:\n{tree}");
    assert!(tree.contains("aa11bb22cc33dd44"), "missing local fingerprint:\n{tree}");
    assert!(tree.contains("Nearby on LAN"), "missing mDNS Nearby on LAN row:\n{tree}");
    assert!(tree.contains("Mac-Mini-LAN"), "missing mDNS nearby peer name:\n{tree}");
    assert!(tree.contains("No paired devices yet"), "missing empty paired state:\n{tree}");

    // 1. Click "Generate Pairing URI" and verify the URI + QR code render cleanly.
    app.click(r#"role:button "Generate Pairing URI""#);
    app.frames(30);
    assert_eq!(app.error(), None, "creating pairing URI errored");
    let tree = app.tree();
    assert!(
        tree.contains("zeronium://pair?v=1&fp=aa11bb22cc33dd44&tok=secret123"),
        "generated pairing URI not displayed:\n{tree}"
    );
    assert!(
        tree.contains("Pairing QR code"),
        "generated QR SVG not displayed:\n{tree}"
    );
    assert!(
        calls.borrow().iter().any(|(name, _)| name == "peers.create_pairing"),
        "expected peers.create_pairing action call"
    );

    // 2. Enter a remote pairing URI and click "Pair & Connect".
    app.type_text(
        r#"role:textbox "Pairing URI""#,
        "zeronium://pair?v=1&fp=9988776655443322&tok=remote99&r=192.168.1.42:27656",
    );
    app.frames(10);
    app.click(r#"role:button "Pair & Connect""#);
    app.frames(30);
    assert_eq!(app.error(), None, "redeeming pairing URI errored");
    let tree = app.tree();
    assert!(tree.contains("Linux-Workstation"), "paired device row missing:\n{tree}");
    assert!(tree.contains("Online"), "online status badge missing:\n{tree}");
    assert!(tree.contains("LAN QUIC · 4ms (192.168.1.42:27656)"), "route/RTT summary missing:\n{tree}");
    assert!(tree.contains("fp 9988776655"), "paired fingerprint missing:\n{tree}");
    assert!(
        calls.borrow().iter().any(|(name, arg)| {
            name == "peers.redeem_pairing" && arg.contains("zeronium://pair?v=1&fp=9988776655443322")
        }),
        "expected peers.redeem_pairing call with typed URI: {:?}",
        calls.borrow()
    );

    // 3. Add a backup Tailscale route directly from the peer row.
    app.type_text(
        r#"role:textbox "Add route (IP, Tailscale host, or host:port)""#,
        "studio.ts.net",
    );
    app.frames(10);
    app.click(r#"role:button "Add route""#);
    app.frames(30);
    assert_eq!(app.error(), None, "adding peer route errored");
    let tree = app.tree();
    assert!(tree.contains("studio.ts.net:27656 (Tailscale)"), "added route missing:\n{tree}");
    assert!(
        calls.borrow().iter().any(|(name, arg)| {
            name == "peers.add_route" && arg.contains("dev-studio") && arg.contains("studio.ts.net")
        }),
        "expected peers.add_route call: {:?}",
        calls.borrow()
    );

    // 3b. Remove the saved route inline from the peer row.
    app.click(r#"role:button "Remove studio.ts.net:27656""#);
    app.frames(30);
    assert_eq!(app.error(), None, "removing peer route errored");
    assert!(
        calls.borrow().iter().any(|(name, arg)| {
            name == "peers.remove_route" && arg.contains("dev-studio") && arg.contains("studio.ts.net:27656")
        }),
        "expected peers.remove_route call: {:?}",
        calls.borrow()
    );

    // 4. Transition live status to reconnecting and click Retry.
    app.host
        .shared("peers", Value::Nil)
        .set(Value::from_json(paired_reconnecting_json()).unwrap());
    app.frames(20);
    assert_eq!(app.error(), None, "reconnecting status update errored");
    let tree = app.tree();
    assert!(tree.contains("Reconnecting"), "Reconnecting badge missing:\n{tree}");
    app.click(r#"role:button "Retry""#);
    app.frames(20);
    assert_eq!(app.error(), None, "Retry button errored");
    assert!(
        calls.borrow().iter().any(|(name, arg)| name == "peers.retry" && arg.contains("dev-studio")),
        "expected peers.retry call: {:?}",
        calls.borrow()
    );

    // 5. Unpair the remote device and confirm the empty state returns.
    app.click(r#"role:button "Unpair""#);
    app.frames(30);
    assert_eq!(app.error(), None, "Unpair button errored");
    let tree = app.tree();
    assert!(tree.contains("No paired devices yet"), "empty state missing after unpair:\n{tree}");
    assert!(
        calls.borrow().iter().any(|(name, arg)| name == "peers.remove" && arg.contains("dev-studio")),
        "expected peers.remove call: {:?}",
        calls.borrow()
    );

    // Ensure no design lint warnings were triggered across the entire Devices flow.
    let lint: Vec<String> = app
        .host
        .warnings()
        .into_iter()
        .filter(|w| w.contains("design lint"))
        .collect();
    assert!(lint.is_empty(), "design lint findings in Settings -> Devices:\n{}", lint.join("\n"));
}

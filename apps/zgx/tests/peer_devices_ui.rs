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
                { "id": "192.168.1.10:27656", "kind": "lanIp", "addr": "192.168.1.10", "port": 27656, "learned": false },
                { "id": "macbook.tail.ts.net:27656", "kind": "tailscaleMagicDns", "addr": "macbook.tail.ts.net", "port": 27656, "learned": false }
            ]
        },
        "nearby": [
            { "deviceId": "dev-mini", "name": "Mac-Mini-LAN", "platform": "macos", "fingerprint": "1234567890abcdef", "addr": "192.168.1.77", "port": 27656, "seenAtMs": 1700000000000, "lanPair": true },
            { "deviceId": "dev-iphone", "name": "My-iPhone", "platform": "ios", "fingerprint": "fedcba0987654321", "addr": "192.168.1.88", "port": 27656, "seenAtMs": 1700000000000, "lanPair": false }
        ],
        "incoming": [],
        "outgoing": null,
        "list": []
    }"#
}

fn paired_online_json(extra_route: bool, suppressed: bool) -> String {
    let extra = if extra_route {
        r#", { "id": "studio.ts.net:27656", "kind": "tailscaleMagicDns", "addr": "studio.ts.net", "port": 27656, "learned": false }"#
    } else {
        ""
    };
    let sup = if suppressed {
        r#"["192.168.1.42:27656"]"#
    } else {
        "[]"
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
                "routes": []
            }},
            "nearby": [],
            "incoming": [],
            "outgoing": null,
            "list": [
                {{
                    "deviceId": "dev-studio",
                    "name": "Linux-Workstation",
                    "platform": "linux",
                    "fingerprint": "9988776655443322",
                    "routes": [
                        {{ "id": "192.168.1.42:27656", "kind": "lanIp", "addr": "192.168.1.42", "port": 27656, "learned": true }}{extra}
                    ],
                    "suppressedRoutes": {sup},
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

fn incoming_request_json() -> &'static str {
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
        "nearby": [],
        "incoming": [
            {
                "sessionId": "inc-sess-1",
                "deviceId": "dev-mini",
                "name": "Mac-Mini-LAN",
                "platform": "macos",
                "code": "482917",
                "createdAtMs": 1700000000000,
                "expiresAtMs": 1999999999000
            }
        ],
        "outgoing": null,
        "list": []
    }"#
}

#[test]
fn settings_devices_lan_pairing_routes_menu_and_clean_ui() {
    let calls: Rc<RefCell<Vec<(String, String)>>> = Rc::new(RefCell::new(Vec::new()));
    let calls_ref = Rc::clone(&calls);

    let mut app = TestApp::new(move |runtime| {
        let host = ScriptHost::new(runtime, ui_dir().join("app.luau"));
        host.window_size(runtime.signal((1280., 1400.)));
        host.shared("window", "main");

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
            host.async_action("peers.scan_nearby", move |arg| {
                log.borrow_mut().push(("peers.scan_nearby".into(), arg.to_json()));
                async { Ok(Value::from_json(r#"{"ok":true}"#).unwrap()) }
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
                shared.set(Value::from_json(&paired_online_json(false, false)).unwrap());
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
            host.async_action("peers.start_lan_pairing", move |arg| {
                log.borrow_mut().push(("peers.start_lan_pairing".into(), arg.to_json()));
                async {
                    Ok(Value::from_json(
                        r#"{"sessionId":"lan-sess-99","deviceId":"dev-mini","name":"Mac-Mini-LAN","platform":"macos","expiresAtMs":1999999999000,"attemptsRemaining":3,"status":"waitingForCode"}"#,
                    )
                    .unwrap())
                }
            });
        }
        {
            let log = Rc::clone(&calls_ref);
            let shared = peers_shared.clone();
            host.async_action("peers.submit_lan_code", move |arg| {
                let raw = arg.to_json();
                log.borrow_mut().push(("peers.submit_lan_code".into(), raw.clone()));
                if raw.contains("000000") {
                    return std::future::ready(Ok(Value::from_json(
                        r#"{"outcome":"wrongCode","attemptsRemaining":2}"#,
                    )
                    .unwrap()));
                }
                shared.set(Value::from_json(&paired_online_json(false, false)).unwrap());
                std::future::ready(Ok(Value::from_json(
                    r#"{"outcome":"paired","peer":{"deviceId":"dev-studio","name":"Linux-Workstation"}}"#,
                )
                .unwrap()))
            });
        }
        {
            let log = Rc::clone(&calls_ref);
            host.async_action("peers.cancel_lan_pairing", move |arg| {
                log.borrow_mut().push(("peers.cancel_lan_pairing".into(), arg.to_json()));
                async { Ok(Value::from_json(r#"{"cancelled":true}"#).unwrap()) }
            });
        }
        {
            let log = Rc::clone(&calls_ref);
            let shared = peers_shared.clone();
            host.async_action("peers.decline_incoming_pairing", move |arg| {
                log.borrow_mut().push(("peers.decline_incoming_pairing".into(), arg.to_json()));
                shared.set(Value::from_json(initial_peers_json()).unwrap());
                async { Ok(Value::from_json(r#"{"declined":true}"#).unwrap()) }
            });
        }
        {
            let log = Rc::clone(&calls_ref);
            let shared = peers_shared.clone();
            host.async_action("peers.add_route", move |arg| {
                log.borrow_mut().push(("peers.add_route".into(), arg.to_json()));
                shared.set(Value::from_json(&paired_online_json(true, false)).unwrap());
                async { Ok(Value::from_json(r#"{"ok":true}"#).unwrap()) }
            });
        }
        {
            let log = Rc::clone(&calls_ref);
            let shared = peers_shared.clone();
            host.async_action("peers.remove_route", move |arg| {
                log.borrow_mut().push(("peers.remove_route".into(), arg.to_json()));
                shared.set(Value::from_json(&paired_online_json(false, true)).unwrap());
                async { Ok(Value::from_json(r#"{"ok":true}"#).unwrap()) }
            });
        }
        {
            let log = Rc::clone(&calls_ref);
            let shared = peers_shared.clone();
            host.async_action("peers.reset_routes", move |arg| {
                log.borrow_mut().push(("peers.reset_routes".into(), arg.to_json()));
                shared.set(Value::from_json(&paired_online_json(false, false)).unwrap());
                async { Ok(Value::from_json(r#"{"ok":true}"#).unwrap()) }
            });
        }
        {
            let log = Rc::clone(&calls_ref);
            let shared = peers_shared.clone();
            host.async_action("peers.set_access", move |arg| {
                let raw = arg.to_json();
                log.borrow_mut().push(("peers.set_access".into(), raw));
                shared.set(Value::from_json(&paired_online_json(false, false)).unwrap());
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

        host
    });

    app.ui.scene.borrow_mut().resize(1280., 1400.);
    app.frames(40);
    assert_eq!(app.error(), None, "main app failed to mount");

    // 0. Global incoming LAN pairing prompt appears even before opening Settings!
    app.host
        .shared("peers", Value::Nil)
        .set(Value::from_json(incoming_request_json()).unwrap());
    app.frames(25);
    assert_eq!(app.error(), None, "incoming LAN pairing modal errored");
    let tree = app.tree();
    assert!(tree.contains("Pairing Request"), "missing global Pairing Request modal:\n{tree}");
    assert!(tree.contains("482 917"), "missing formatted 6-digit code:\n{tree}");
    app.click(r#"role:button "Decline""#);
    app.frames(25);
    assert!(
        calls.borrow().iter().any(|(n, a)| n == "peers.decline_incoming_pairing" && a.contains("inc-sess-1")),
        "expected peers.decline_incoming_pairing call: {:?}",
        calls.borrow()
    );

    // Open Settings -> Devices.
    assert!(app.host.run_command("shell.settings"));
    app.frames(20);
    app.click(r#"#settings-nav >> role:tab "Devices""#);
    app.frames(30);
    assert_eq!(app.error(), None, "Settings -> Devices errored on mount");

    let tree = app.tree();
    // Advanced details (local fingerprint, port, IP addresses) must NOT clutter the main view!
    assert!(!tree.contains("aa11bb22cc33dd44"), "local fingerprint should be hidden:\n{tree}");
    assert!(!tree.contains("192.168.1.10"), "local IP should be hidden:\n{tree}");
    assert!(!tree.contains("Port 27656"), "local port should be hidden:\n{tree}");
    // Nearby LAN macOS peer shows up cleanly (without IP/fingerprint), while iOS peer is excluded.
    assert!(tree.contains("Mac-Mini-LAN"), "missing nearby LAN peer:\n{tree}");
    assert!(!tree.contains("My-iPhone"), "iOS peer must not appear in LAN code pairing:\n{tree}");
    assert!(!tree.contains("192.168.1.77"), "nearby peer IP should be hidden:\n{tree}");
    assert!(tree.contains("No paired devices yet"), "missing empty paired state:\n{tree}");

    // 1. Show QR & Link modal for mobile / remote fallback.
    app.click(r#"role:button "Show QR & Link""#);
    app.frames(30);
    assert_eq!(app.error(), None, "Show QR & Link dialog errored");
    let qr_dialog = app.find(r#"role:dialog"#);
    let (qr_lines, qr_hidden) = zgx_script::driver::tree_lines(
        &app.ui,
        &app.handle,
        qr_dialog,
        &zgx_script::driver::TreeOptions { budget: 100_000, ..Default::default() },
    );
    let tree = zgx_script::driver::tree_lines_text(&qr_lines, qr_hidden);
    assert!(tree.contains("Pairing QR code"), "missing QR SVG in modal:\n{tree}");
    assert!(tree.contains("One-way access"), "missing One-way access toggle in modal:\n{tree}");
    assert!(tree.contains("Copy Link"), "missing Copy Link action:\n{tree}");
    app.click(r#"role:button "Done""#);
    app.frames(20);

    // 2. Pair nearby LAN device via 6-digit code dialog (wrong code -> inline error -> valid code -> paired!).
    app.click(r#"role:button "Pair""#);
    app.frames(30);
    assert_eq!(app.error(), None, "starting LAN pairing errored");
    let tree = app.tree();
    assert!(tree.contains("Pair with Mac-Mini-LAN"), "missing code entry dialog:\n{tree}");
    app.type_text(r#"role:textbox "6-digit pairing code""#, "000000");
    app.frames(10);
    app.click(r#"role:dialog >> role:button "Pair""#);
    app.frames(25);
    let lan_dialog = app.find(r#"role:dialog"#);
    let (lan_lines, lan_hidden) = zgx_script::driver::tree_lines(
        &app.ui,
        &app.handle,
        lan_dialog,
        &zgx_script::driver::TreeOptions { budget: 100_000, ..Default::default() },
    );
    let tree = zgx_script::driver::tree_lines_text(&lan_lines, lan_hidden);
    assert!(tree.contains("Incorrect code"), "missing inline wrong-code message:\n{tree}");
    assert!(tree.contains("One-way access"), "missing One-way access toggle in LAN dialog:\n{tree}");
    app.type_text(r#"role:textbox "6-digit pairing code""#, "482 917");
    app.frames(10);
    app.click(r#"role:dialog >> role:button "Pair""#);
    app.frames(30);
    assert_eq!(app.error(), None, "submitting valid LAN code errored");

    // 3. Verify Paired Remote Devices row is clean (NO fingerprint, NO IP:port, NO QUIC, NO inline Routes block).
    let tree = app.tree();
    assert!(tree.contains("Linux-Workstation"), "paired device row missing:\n{tree}");
    assert!(tree.contains("Online"), "online badge missing:\n{tree}");
    assert!(tree.contains("Linux · LAN · 4ms"), "clean status subtitle missing:\n{tree}");
    assert!(!tree.contains("9988776655443322"), "paired fingerprint must be hidden:\n{tree}");
    assert!(!tree.contains("QUIC"), "transport protocol must be hidden:\n{tree}");
    assert!(!tree.contains("192.168.1.42:27656"), "routes must be hidden until opened from menu:\n{tree}");

    // 4. Open three-dot menu -> Routes… dialog: add route, remove with cross (×), restore auto-discovered.
    app.click(r#"role:button "More actions for Linux-Workstation""#);
    app.frames(20);
    let tree = app.tree();
    assert!(tree.contains("Retry"), "three-dot menu missing Retry:\n{tree}");
    assert!(tree.contains("Switch to one-way"), "three-dot menu missing Switch to one-way:\n{tree}");
    assert!(tree.contains("Routes…"), "three-dot menu missing Routes…:\n{tree}");
    assert!(tree.contains("Unpair"), "three-dot menu missing Unpair:\n{tree}");

    app.click(r#"role:menuitem "Routes…""#);
    app.frames(25);
    let dialog_root = app.find(r#"role:dialog"#);
    let (lines, hidden) = zgx_script::driver::tree_lines(
        &app.ui,
        &app.handle,
        dialog_root,
        &zgx_script::driver::TreeOptions { budget: 100_000, ..Default::default() },
    );
    let tree = zgx_script::driver::tree_lines_text(&lines, hidden);
    assert!(tree.contains("Routes for Linux-Workstation"), "Routes dialog title missing:\n{tree}");
    assert!(tree.contains("192.168.1.42:27656"), "learned route missing in Routes dialog:\n{tree}");
    assert!(tree.contains("Active"), "Active badge missing for active route:\n{tree}");

    // Add a Tailscale route inside the Routes dialog.
    app.type_text(
        r#"role:textbox "Add route (IP, Tailscale host, or host:port)""#,
        "studio.ts.net",
    );
    app.frames(10);
    app.click(r#"role:button "Add route""#);
    app.frames(25);
    assert!(
        calls.borrow().iter().any(|(n, a)| n == "peers.add_route" && a.contains("studio.ts.net")),
        "expected peers.add_route call: {:?}",
        calls.borrow()
    );

    // Click the cross (×) button beside the route to remove it.
    app.click(r#"role:button "Remove route studio.ts.net:27656""#);
    app.frames(25);
    assert!(
        calls.borrow().iter().any(|(n, a)| n == "peers.remove_route" && a.contains("studio.ts.net:27656")),
        "expected peers.remove_route call: {:?}",
        calls.borrow()
    );

    // Restore auto-discovered routes button appears when suppressedRoutes is non-empty.
    app.click(r#"role:button "Restore auto-discovered routes""#);
    app.frames(20);
    assert!(
        calls.borrow().iter().any(|(n, a)| n == "peers.reset_routes" && a.contains("dev-studio")),
        "expected peers.reset_routes call: {:?}",
        calls.borrow()
    );
    app.click(r#"role:button "Done""#);
    app.frames(20);

    // 5. Three-dot menu -> Retry.
    app.click(r#"role:button "More actions for Linux-Workstation""#);
    app.frames(20);
    app.click(r#"role:menuitem "Retry""#);
    app.frames(20);
    assert!(
        calls.borrow().iter().any(|(n, a)| n == "peers.retry" && a.contains("dev-studio")),
        "expected peers.retry call: {:?}",
        calls.borrow()
    );

    // 5b. Three-dot menu -> Switch to one-way.
    app.click(r#"role:button "More actions for Linux-Workstation""#);
    app.frames(20);
    app.click(r#"role:menuitem "Switch to one-way""#);
    app.frames(25);
    assert!(
        calls.borrow().iter().any(|(n, a)| n == "peers.set_access" && a.contains("outboundOnly")),
        "expected peers.set_access(outboundOnly) call: {:?}",
        calls.borrow()
    );

    // 6. Three-dot menu -> red Unpair -> Confirmation dialog -> Confirm Unpair.
    app.click(r#"role:button "More actions for Linux-Workstation""#);
    app.frames(20);
    app.click(r#"role:menuitem "Unpair""#);
    app.frames(25);
    let unpair_dialog = app.find(r#"role:dialog"#);
    let (unpair_lines, unpair_hidden) = zgx_script::driver::tree_lines(
        &app.ui,
        &app.handle,
        unpair_dialog,
        &zgx_script::driver::TreeOptions { budget: 100_000, ..Default::default() },
    );
    let tree = zgx_script::driver::tree_lines_text(&unpair_lines, unpair_hidden);
    assert!(tree.contains("Unpair Linux-Workstation?"), "Unpair confirmation dialog missing:\n{tree}");
    app.click(r#"role:dialog >> role:button "Unpair""#);
    app.frames(30);
    let tree = app.tree();
    assert!(tree.contains("No paired devices yet"), "empty state missing after confirmed unpair:\n{tree}");
    assert!(
        calls.borrow().iter().any(|(n, a)| n == "peers.remove" && a.contains("dev-studio")),
        "expected peers.remove call: {:?}",
        calls.borrow()
    );

    // Ensure zero design lint warnings across all screens, menus, and dialogs.
    let lint: Vec<String> = app
        .host
        .warnings()
        .into_iter()
        .filter(|w| w.contains("design lint"))
        .collect();
    assert!(lint.is_empty(), "design lint findings in Settings -> Devices:\n{}", lint.join("\n"));
}

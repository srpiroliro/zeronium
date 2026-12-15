use std::path::PathBuf;
use std::time::Duration;

use zgx_script::{ScriptHost, Value, testing::TestApp};

fn ui_dir() -> PathBuf {
    std::env::var_os("ZERONIUM_ZGX_TEST_UI")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui"))
}

fn settle(app: &TestApp) {
    for _ in 0..4 {
        std::thread::sleep(Duration::from_millis(12));
        app.frames(5);
    }
}

fn state_str(app: &TestApp, name: &str) -> String {
    app.host
        .shared(name, Value::Nil)
        .signal()
        .with_untracked(|v| match v {
            Value::Str(s) => s.to_string(),
            other => other.to_json(),
        })
}

fn state_num(app: &TestApp, name: &str) -> f64 {
    app.host
        .shared(name, Value::Nil)
        .signal()
        .with_untracked(|v| v.as_f64().unwrap_or(-1.0))
}

#[test]
fn syntax_streaming_and_math_source_distant_and_find_edge_cases() {
    let app = TestApp::new(|runtime| ScriptHost::new(runtime, ui_dir().join("desktop_perf_fixture.luau")));
    app.ui.scene.borrow_mut().resize(900., 700.);
    app.frames(5);
    assert_eq!(app.error(), None);

    for cmd in ["check_syntax_streaming", "check_math_source_distant", "check_find_cases"] {
        assert!(app.host.run_command(cmd), "missing command {cmd}");
        app.frames(3);
        assert_eq!(app.error(), None, "{cmd} errored");
        let got = state_str(&app, "perf.result");
        assert_eq!(got, "ok", "{cmd} failed: {got}");
    }
}

#[test]
fn markdown_streaming_incremental_fuzz_and_settled_blocks_hold() {
    let app = TestApp::new(|runtime| ScriptHost::new(runtime, ui_dir().join("markdown_stream_fixture.luau")));
    app.frames(2);
    let seeds = app.host.shared("check.seeds", Value::Nil);

    // 1. Streaming math_source matches single-shot prepare across 200 seeds.
    for from in (1..=200).step_by(25) {
        seeds.set(Value::List(vec![Value::Num(from as f64), Value::Num((from + 24) as f64)].into()));
        assert!(app.host.run_command("check_math"));
        let res = state_str(&app, "check.result");
        assert_eq!(res, "ok", "check_math failed in {from}..: {res}");
    }

    // 2. Streaming markdown parse matches single-shot parse across 40 seeds.
    for from in (1..=40).step_by(5) {
        seeds.set(Value::List(vec![Value::Num(from as f64), Value::Num((from + 4) as f64)].into()));
        assert!(app.host.run_command("check_parse"));
        let res = state_str(&app, "check.result");
        assert_eq!(res, "ok", "check_parse failed in {from}..: {res}");
    }

    // 3. Settled blocks keep their table identity while reply grows.
    assert!(app.host.run_command("check_kept"));
    assert_eq!(state_str(&app, "check.result"), "ok");
    assert_eq!(app.error(), None);
}

#[test]
fn math_mount_calls_layout_once_and_recomputes_on_face_change() {
    let app = TestApp::new(|runtime| ScriptHost::new(runtime, ui_dir().join("desktop_perf_fixture.luau")));
    app.ui.scene.borrow_mut().resize(800., 600.);
    app.frames(5);

    assert!(app.host.run_command("mode_math"));
    app.frames(20);
    assert_eq!(app.error(), None);
    assert_eq!(
        state_num(&app, "perf.math_calls"),
        1.0,
        "Math.Math must call M.lay_out exactly once on initial mount"
    );

    assert!(app.host.run_command("math_face_stix"));
    app.frames(10);
    assert_eq!(app.error(), None);
    assert_eq!(
        state_num(&app, "perf.math_calls"),
        2.0,
        "Math.Math must recompute layout when M.face changes"
    );
}

#[test]
fn activity_per_key_toggle_does_not_fan_out_to_sibling_rows() {
    let mut app = TestApp::new(|runtime| ScriptHost::new(runtime, ui_dir().join("desktop_perf_fixture.luau")));
    app.ui.scene.borrow_mut().resize(900., 1600.);
    app.frames(5);

    // Measure script calls when toggling 1 tool inside a 4-tool group.
    assert!(app.host.run_command("mode_activity_small"));
    app.frames(25);
    assert_eq!(app.error(), None);
    let before_small = app.calls();
    app.click(r#"role:button "Ran cmd_1""#);
    app.frames(5);
    let delta_small = app.calls() - before_small;
    assert!(app.tree().contains("out_1"), "clicked tool must expand");
    assert!(!app.tree().contains("out_2"), "sibling tool must stay collapsed");

    // Measure script calls when toggling 1 tool inside a 40-tool group.
    assert!(app.host.run_command("mode_activity_large"));
    app.frames(25);
    assert_eq!(app.error(), None);
    let before_large = app.calls();
    app.click(r#"role:button "Ran cmd_1""#);
    app.frames(5);
    let delta_large = app.calls() - before_large;
    assert!(app.tree().contains("out_1"), "clicked tool must expand in 40-tool group");
    assert!(!app.tree().contains("out_2"), "sibling tool must stay collapsed in 40-tool group");
    assert_eq!(app.error(), None);

    // Per-key reactive signals keep toggling O(1) instead of O(N) across sibling rows.
    assert!(
        delta_large <= delta_small + 10,
        "toggling 1 tool fanned out across 40 siblings: small={delta_small} calls, large={delta_large} calls"
    );
}

#[test]
fn streaming_code_block_preserves_shell_and_updates_text_in_place() {
    let mut app = TestApp::new(|runtime| ScriptHost::new(runtime, ui_dir().join("chat_fixture.luau")));
    app.ui.scene.borrow_mut().resize(900., 700.);
    app.frames(2);
    assert!(app.host.run_command("go_s2"));
    app.frames(20);
    std::thread::sleep(Duration::from_millis(320));
    assert!(app.host.run_command("start_block_reply"));
    app.frames(5);

    let draft = app.host.shared("chat.draft", Value::Nil);
    let push = |app: &mut TestApp, text: &str| {
        let words = Value::from(text);
        draft.set(Value::record([
            ("id", Value::from("live")),
            ("text", words.clone()),
            ("part", Value::from("t")),
            ("part_text", words),
        ]));
        app.frames(3);
        assert_eq!(app.error(), None);
    };

    push(&mut app, "Intro paragraph.\n\n```rust\nfn alpha() -> u32 {\n");
    let copy_id_1 = app
        .find(r#"role:button "Copy code""#)
        .expect("Copy code button mounted on first code chunk");

    push(
        &mut app,
        "Intro paragraph.\n\n```rust\nfn alpha() -> u32 {\n    let x = 41;\n    x + 1\n}\n```",
    );
    let copy_id_2 = app
        .find(r#"role:button "Copy code""#)
        .expect("Copy code button still mounted after code grew");
    assert_eq!(
        copy_id_1, copy_id_2,
        "streaming a syntax-highlighted CodeBlock must not tear down and recreate its outer shell"
    );
    let tree = app.tree();
    assert!(tree.contains("let x = 41;"), "updated code line missing:\n{tree}");
    assert!(tree.contains("x + 1"), "final code line missing:\n{tree}");
}

#[test]
fn chat_find_matches_long_reply_and_folded_long_thread() {
    let mut app = TestApp::new(|runtime| ScriptHost::new(runtime, ui_dir().join("chat_fixture.luau")));
    app.ui.scene.borrow_mut().resize(960., 700.);
    assert!(app.host.run_command("go_s6"));
    app.frames(20);
    assert!(app.host.run_command("long_reply"));
    app.frames(40);
    settle(&app);

    assert!(app.host.run_command("find_open"));
    settle(&app);
    assert!(app.find("#chat-find").is_some());

    let query = app.host.shared("chat.find.query", Value::from(""));
    query.set(Value::from("section 3,"));
    settle(&app);
    assert!(app.tree().contains("1 of 1"), "expected 1 of 1:\n{}", app.tree());

    query.set(Value::from("fn part_9"));
    settle(&app);
    assert!(app.tree().contains("11 of 11"), "expected 11 of 11:\n{}", app.tree());

    for prefix in ["f", "fr", "fra", "fram", "frame"] {
        query.set(Value::from(prefix));
        settle(&app);
    }
    assert!(app.tree().contains("602 of 602"), "expected 602 of 602:\n{}", app.tree());

    query.set(Value::from("zzz_absent"));
    settle(&app);
    assert!(app.tree().contains("No results"), "expected No results:\n{}", app.tree());
    assert_eq!(app.error(), None);

    // Folded 1000-step long thread search.
    let mut app = TestApp::new(|runtime| ScriptHost::new(runtime, ui_dir().join("chat_fixture.luau")));
    app.ui.scene.borrow_mut().resize(960., 700.);
    app.frames(20);
    assert!(app.host.run_command("long_thread"));
    assert!(app.host.run_command("go_s7"));
    app.frames(40);
    settle(&app);
    assert!(app.host.run_command("find_open"));
    settle(&app);
    app.host.shared("chat.find.query", Value::from("")).set(Value::from("step 3 needs"));
    settle(&app);
    assert!(app.tree().contains("1 of 1"), "folded long thread search failed:\n{}", app.tree());
    assert_eq!(app.error(), None);
}

#[test]
fn div009_sidebar_repository_defaults_and_motion_preserved() {
    let mut app = TestApp::new(|runtime| ScriptHost::new(runtime, ui_dir().join("shell_fixture.luau")));
    app.ui.scene.borrow_mut().resize(1400., 800.);
    app.frames(30);
    assert_eq!(app.error(), None);

    // 1. Default organize is { "project" } (DIV-009).
    let organize = app
        .host
        .states()
        .into_iter()
        .find(|(k, _)| k.ends_with("::shell_sidebar_organize"))
        .map(|(_, v)| v.to_json());
    assert_eq!(organize.as_deref(), Some(r#"["project"]"#), "DIV-009 default organize changed");

    // 2. Same-repo clone on another device stays its own project named with that device.
    assert!(app.host.run_command("atlas_cloned_on_box"));
    app.frames(40);
    assert!(app.find(r#"#shell-sidebar >> role:button "Atlas""#).is_some());
    assert!(app.find(r#"#shell-sidebar >> role:button "atlas-clone""#).is_some());
    assert!(app.find(r#"#shell-sidebar >> role:button "On the clone""#).is_some());
    assert!(app.find(r#"#shell-sidebar >> role:button "Fix the build""#).is_some());

    // Hover and click "+" on atlas-clone targets box, "+" on Atlas targets mac.
    app.hover(r#"#shell-sidebar >> role:button "atlas-clone""#);
    app.frames(20);
    app.click(r#"#shell-sidebar >> role:button "New chat in atlas-clone on devbox""#);
    app.frames(30);
    let state = |app: &TestApp, key: &str| {
        app.host
            .states()
            .into_iter()
            .find(|(k, _)| k == key || k.ends_with(&format!("::{key}")))
            .map(|(_, v)| match v {
                Value::Str(s) => s.to_string(),
                other => other.to_json(),
            })
            .unwrap_or_default()
    };
    assert_eq!(state(&app, "chat_project"), "atlas-clone");
    assert_eq!(state(&app, "chat_device"), "box");

    // 3. Sidebar glide & row-collapse motion still animate smoothly after heights caching.
    let mut app = TestApp::new(|runtime| ScriptHost::new(runtime, ui_dir().join("shell_fixture.luau")));
    app.ui.scene.borrow_mut().resize(1200., 900.);
    app.frames(30);
    let from = app.bounds(r#"#shell-sidebar >> role:button "Borealis""#).y;
    assert!(app.host.run_command("borealis_moves"));
    app.frames(3);
    let early = app.bounds(r#"#shell-sidebar >> role:button "Borealis""#).y;
    app.frames(30);
    let to = app.bounds(r#"#shell-sidebar >> role:button "Borealis""#).y;
    assert!(to < from, "Borealis must move above Atlas: from={from}, to={to}");
    assert!(early > to && early < from, "Borealis must glide mid-flight: early={early}, from={from}, to={to}");

    assert!(app.host.run_command("crowd_atlas"));
    assert!(app.host.run_command("atlas_asks"));
    app.frames(40);
    let pager_was = app.bounds(r#"#shell-sidebar >> role:button "Show 3 more""#).y;
    assert!(app.host.run_command("atlas_answered"));
    app.frames(2);
    assert!(app.find(r#"#shell-sidebar >> role:button "Atlas 6""#).is_some());
    let mid = app.bounds(r#"#shell-sidebar >> role:button "Show 4 more""#).y;
    assert!(mid < pager_was, "pager must start closing up: mid={mid}, was={pager_was}");
    app.frames(30);
    assert!(app.find(r#"#shell-sidebar >> role:button "Atlas 6""#).is_none());
    let pager_now = app.bounds(r#"#shell-sidebar >> role:button "Show 4 more""#).y;
    assert!(mid > pager_now, "pager must finish closing up: mid={mid}, now={pager_now}");
    assert_eq!(app.error(), None);
}

#[test]
fn luau_suites_div009_find_math_and_markdown_pass() {
    let ui = ui_dir();
    let filters = [
        // sidebar_repository.test.luau (3)
        "a repository's clone on another device is a project of its own, named with that device",
        "a new chat in the clone starts there, on its device; one in Atlas on this one",
        "removing the clone removes it alone, from its device",
        // sidebar_device_new_chat.test.luau (6)
        "a project on another device carries its name, and no device groups under it",
        "a project's + starts a new chat in it, on the one device it lives on",
        "the same folder on two devices is two projects, each one's + its own",
        "a project named like one in use on another device shows with no chats of its own, Empty projects off",
        "the palette's New chat in… names the device of a project on another one",
        "chats outside any project are grouped by device: this one's Chats, then each other device's",
        // sidebar_tree.test.luau (9 non-Truchet-stale tests; the other 2 assert pre-Truchet
        // `text "A"` / `img`-only project monograms from before commit 9a55ac40)
        "folding at each level: an outer group's inner groups and sessions go, an inner group's sessions; working ones stay while kept",
        "Show N more is per innermost group",
        "projects never split by device: the old project-then-device reads as projects alone",
        "the view menu: both levels on put each device's projects under it, never a project's devices; None turns both off",
        "Organize kept as one choice before reads as its one level",
        "with both levels on, pinning a session takes it out of its group",
        "with both levels on, the rail's tiles are the outer groups and a flyout holds all of its sessions",
        "an outer group pages its inner groups as sessions are paged: its first five, then Show N more, Show less, remembered",
        "an inner group with a session in a state, or the session open, shows past the first five",
        // sidebar_motion.test.luau (6)
        "a group going first glides there, its rows the same nodes, focus kept",
        "a row leaving closes where it was, those under it closing up",
        "with motion reduced, a group going first is there at once",
        "folded away, a group going first is there at once: opened, it's where it ends, ⌘1–9 following meanwhile",
        "a group folds and opens in one motion: the rows under it never pass their place and don't move once there",
        "the panel home's parts fold in one motion too",
        // sidebar_defaults.test.luau (1)
        "the sidebar opens with Activity, and with Activity off a compact list by project",
        // sidebar_panel_parity.test.luau (3)
        "every sidebar view option draws a side chat's row and group header as the sidebar's",
        "side chats follow the sidebar's sort: last updated, or created",
        "a side chat's row archives from its corner under the pointer, as a sidebar row does",
        // chat_find.test.luau (4)
        "a match far up a long reply is found, built and scrolled into view",
        "Enter and the arrows step through the matches; Escape closes",
        "the newest match shows where it is, not at its reply's start",
        "a match far up a long thread's one reply is found, built and scrolled into view",
        // math_in_place.test.luau (5)
        "display math becomes a math block, inline math inline code, prices stay text",
        "skills invoked in a prompt stay links, never a formula between their dollars",
        "a reply's display math is drawn, labelled with its TeX; what can't be set shows as code",
        "a formula's TeX is text in the reply, unseen, over the formula",
        "with math off, display math is its code block",
        // markdown_window.test.luau (1)
        "a run judged away before it hears its own size keeps the height it was laid out at, not a guess",
        // streaming_veil.test.luau (3)
        "a streaming reply's links and inline code fade in and settle without an error",
        "streaming markdown with multi-byte UTF-8 and shifting syntax never splits a character",
        "fenced code with backslash before multi-byte UTF-8 keeps every character intact",
    ];
    let mut ran = 0usize;
    let mut failures = Vec::new();
    for filter in filters {
        let report = zgx_script::test_runner::run(&ui, Some(filter), |outcome| {
            if let Some(failure) = &outcome.failure {
                eprintln!("FAIL {}: {failure}", outcome.name);
            }
        })
        .expect("luau tests load");
        assert!(
            !report.outcomes.is_empty(),
            "no Luau tests matched filter `{filter}`"
        );
        for outcome in &report.outcomes {
            if let Some(failure) = &outcome.failure {
                failures.push(format!("{}: {failure}", outcome.name));
            }
        }
        ran += report.outcomes.len();
    }
    assert!(failures.is_empty(), "Luau test failures ({}/{}):\n{}", failures.len(), ran, failures.join("\n"));
    assert_eq!(ran, filters.len());
}

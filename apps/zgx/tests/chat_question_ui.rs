use std::path::PathBuf;

use zgx_script::{ScriptHost, Value, testing::TestApp};

fn ui_dir() -> PathBuf {
    std::env::var_os("ZERONIUM_ZGX_TEST_UI")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui"))
}

fn mount_chat_fixture() -> TestApp {
    let app = TestApp::new(|runtime| ScriptHost::new(runtime, ui_dir().join("chat_fixture.luau")));
    app.ui.scene.borrow_mut().resize(960., 700.);
    app.frames(2);
    assert!(app.host.run_command("go_s2"), "the fixture opens s2");
    app.frames(30);
    app
}

fn calls(app: &TestApp) -> String {
    app.host
        .states()
        .into_iter()
        .find_map(|(key, value)| match value {
            Value::Str(s) if key == "calls" => Some(s.to_string()),
            _ => None,
        })
        .unwrap_or_default()
}

fn type_into_message(app: &mut TestApp, text: &str) {
    app.click(r#"role:textbox "Message""#);
    app.frames(5);
    let editor = app.ui.focused_editor().expect("message box has focus");
    app.ui.paste_into(&editor, Some(text));
    app.frames(10);
}

fn step_ms(app: &TestApp, total_ms: u64) {
    let steps = (total_ms / 20).max(1);
    for _ in 0..steps {
        std::thread::sleep(std::time::Duration::from_millis(20));
        app.frames(2);
    }
}

#[test]
fn single_select_question_auto_submits_on_click() {
    let mut app = mount_chat_fixture();
    assert!(app.host.run_command("ask_question"));
    app.frames(20);
    let tree = app.tree();
    assert!(tree.contains(r#"radio "main""#), "{tree}");
    assert!(
        tree.contains("Straight onto the default branch."),
        "option description should render: {tree}"
    );
    app.click(r#"role:radio "main""#);
    step_ms(&app, 280);
    let log = calls(&app);
    assert!(log.contains("answer:s2:q1:main:"), "{log}");
    assert_eq!(app.error(), None);
}

#[test]
fn custom_text_clears_single_select_pick_and_submits_custom_answer() {
    let mut app = mount_chat_fixture();
    assert!(app.host.run_command("ask_question_page2"));
    app.frames(20);
    app.click(r#"role:button "Back""#);
    app.frames(10);
    let before = app.tree();
    assert!(
        before
            .lines()
            .any(|l| l.contains(r#"radio "A new branch""#) && l.contains(" checked")),
        "Back should restore checked radio:\n{before}"
    );
    type_into_message(&mut app, "cherry-pick only");
    let after = app.tree();
    assert!(
        !after
            .lines()
            .any(|l| l.contains(r#"radio "A new branch""#) && l.contains(" checked")),
        "typing custom text should visually clear single-select radio:\n{after}"
    );
    app.click(r#"role:button "Next""#);
    app.frames(10);
    let log = calls(&app);
    assert!(log.contains("answer:s2:q2::cherry-pick only"), "{log}");
    assert_eq!(app.error(), None);
}

#[test]
fn multi_select_toggles_without_auto_submitting_and_combines_custom_text() {
    let mut app = mount_chat_fixture();
    assert!(app.host.run_command("ask_question_multi"));
    app.frames(20);
    app.click(r#"role:checkbox "Unit tests""#);
    step_ms(&app, 280);
    let mid_log = calls(&app);
    assert!(
        !mid_log.contains("answer:s2:qm1"),
        "multi-select must not auto-submit on click: {mid_log}"
    );
    app.click(r#"role:checkbox "End-to-end""#);
    app.frames(5);
    type_into_message(&mut app, "also clippy");
    app.click(r#"role:button "Submit""#);
    app.frames(10);
    let log = calls(&app);
    assert!(
        log.contains("answer:s2:qm1:unit,e2e:also clippy"),
        "{log}"
    );
    assert_eq!(app.error(), None);
}

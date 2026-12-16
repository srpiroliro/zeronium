use std::path::PathBuf;

use zgx::input::InputEvent;
use zgx_script::{ScriptHost, Value, testing::TestApp};

fn ui_dir() -> PathBuf {
    std::env::var_os("ZERONIUM_ZGX_TEST_UI")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui"))
}

fn session() -> TestApp {
    let mut app = TestApp::new(|runtime| ScriptHost::new(runtime, ui_dir().join("chat_fixture.luau")));
    app.ui.scene.borrow_mut().resize(960., 700.);
    app.frames(2);
    assert!(app.host.run_command("go_s2"), "the fixture opens s2");
    app.frames(30);
    app.click(r#"role:textbox "Message""#);
    app.frames(5);
    app
}

fn paste(app: &mut TestApp, text: Option<&str>) {
    let editor = app.ui.focused_editor().expect("the message box has the keyboard");
    app.ui.paste_into(&editor, text);
    app.frames(10);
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

fn draft(app: &mut TestApp) -> String {
    app.host
        .states()
        .into_iter()
        .find_map(|(key, value)| match value {
            Value::Str(s) if key == "chat.composer.text" => Some(s.to_string()),
            _ => None,
        })
        .unwrap_or_default()
}

fn typed(app: &mut TestApp, text: &str) {
    app.ui.dispatch(InputEvent::Text(text.into()));
    app.frames(3);
}

#[test]
fn a_pasted_picture_is_a_numbered_chip_where_the_caret_is() {
    let mut app = session();
    paste(&mut app, None);
    assert!(calls(&app).contains("paste_image"), "the host was asked for the picture: {}", calls(&app));
    assert_eq!(draft(&mut app), "Image 1 ", "the picture is a chip in the words");
    assert!(!app.tree().contains("Clipboard "), "pasted pictures are numbered, not named after the clipboard");
    paste(&mut app, None);
    assert_eq!(draft(&mut app), "Image 1 Image 2 ", "a second picture, numbered after the first");
    assert_eq!(app.error(), None);
}

#[test]
fn screenshots_pasted_into_a_list_stay_on_their_own_items() {
    let mut app = session();
    typed(&mut app, "- the header is cut off");
    paste(&mut app, None);
    app.keys("shift+Enter");
    typed(&mut app, "the footer is fine");
    app.keys("shift+Enter");
    typed(&mut app, "this button is misaligned");
    paste(&mut app, None);
    assert_eq!(
        draft(&mut app),
        "- the header is cut off Image 1 \n- the footer is fine\n- this button is misaligned Image 2 ",
        "each screenshot stays on the item it was pasted into, and the list carries on"
    );
    app.keys("Enter");
    app.frames(10);
    let said = calls(&app);
    let one = said.find("[Image 1](zeronium-image:1)").unwrap_or_else(|| panic!("item 1 refers to its picture: {said}"));
    let footer = said.find("- the footer is fine").expect("item 2 went out");
    let two = said.find("[Image 2](zeronium-image:2)").unwrap_or_else(|| panic!("item 3 refers to its picture: {said}"));
    assert!(one < footer && footer < two, "the references keep their places: {said}");
    assert!(said.contains("attname:Image 1.png") && said.contains("attname:Image 2.png"), "{said}");
    assert_eq!(app.error(), None);
}

#[test]
fn a_picture_pasted_back_on_an_earlier_line_lands_there() {
    let mut app = session();
    typed(&mut app, "- first");
    app.keys("shift+Enter");
    typed(&mut app, "second");
    for _ in 0.."- second".len() + 1 {
        app.key(zgx::input::Key::ArrowLeft);
    }
    paste(&mut app, None);
    assert_eq!(draft(&mut app), "- first Image 1\n- second");
    assert_eq!(app.error(), None);
}

#[test]
fn pasted_text_goes_in_and_an_empty_clipboard_adds_nothing() {
    let mut app = session();
    paste(&mut app, Some("words"));
    assert!(app.tree().contains(r#"textbox "Message" ="words""#), "the words went in");
    assert!(!calls(&app).contains("paste_image"), "text never asks for a picture");
    assert!(app.host.run_command("clipboard_empty"));
    paste(&mut app, None);
    assert!(calls(&app).contains("paste_image"));
    assert!(!app.tree().contains("Image 1"), "no picture, no chip");
    assert_eq!(app.error(), None);
}

use std::path::PathBuf;

use serde_json::{Value as Json, json};
use zgx_script::{ScriptHost, Value, testing::TestApp};

use crate::transcript_scroll_tests::shown;

fn ui() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui")
}

type Held = Vec<std::rc::Rc<dyn std::any::Any>>;

fn pasted(bytes: usize) -> String {
    let line = "The parser drops the trailing comma when a record spans two pages, so totals come out short.\n";
    let mut text = String::from("FIRST-LINE of a pasted log, please read all of it.\n");
    while text.len() < bytes {
        text.push_str(line);
    }
    text
}

fn rows(text: &str) -> (Value, Held) {
    let at = 1_794_000_000_000_i64;
    let prompt = json!({ "id": "fm-u", "role": "user", "parts": [{ "id": "t0", "kind": "text", "text": text }], "createdAt": at });
    let reply = json!({
        "id": "fm-a",
        "role": "assistant",
        "status": "complete",
        "parts": [{ "id": "e0", "kind": "error", "message": "REPLY-ERROR: this doesn't fit the model's context window." }],
        "createdAt": at + 400,
    });
    let mut held: Held = Vec::new();
    let rows: Vec<Value> = [prompt, reply]
        .iter()
        .filter_map(|entry: &Json| {
            let (row, aside) = crate::chat::built_as_shown(entry, Some("Opus"));
            held.extend(aside);
            row
        })
        .collect();
    (Value::List(rows.into()), held)
}

fn opened(text: &str) -> (TestApp, Held, std::time::Duration) {
    let fixture = ui().join("chat_fixture.luau");
    let app = TestApp::with_spare_time(move |runtime| {
        let host = ScriptHost::new(runtime, fixture);
        crate::chat::reply_functions(&host);
        host
    });
    app.ui.scene.borrow_mut().resize(960., 700.);
    app.frames(20);
    assert!(app.host.run_command("go_s7"));
    for _ in 0..30 {
        app.spend_spare_time();
        app.frame();
    }
    let messages = app.host.shared("chat.messages", Value::Nil);
    let (rows, held) = rows(text);
    let start = std::time::Instant::now();
    messages.set(rows);
    for _ in 0..30 {
        app.spend_spare_time();
        app.frame();
    }
    (app, held, start.elapsed())
}

/// A first message too long for the model's context comes back with an error reply; the message
/// itself must still show above it (folded), however large it is.
#[test]
fn a_huge_first_message_shows_above_its_error_reply() {
    let text = pasted(2 * 1024 * 1024);
    let (mut app, _held, took) = opened(&text);
    assert_eq!(app.error(), None);
    let shown = shown(&mut app);
    eprintln!("a 2 MB first message opened in {took:?}");
    let at = |needle: &str| shown.iter().find(|(words, _)| words.contains(needle)).map(|(_, y)| *y);
    let (Some(message), Some(reply)) = (at("FIRST-LINE"), at("REPLY-ERROR")) else {
        panic!("both the message and its reply show: {shown:?}");
    };
    assert!(message < reply, "the message shows above its reply");
}

/// A first message that went out with nothing in it (it happened: the agent answered "your
/// message came through empty") still shows, so the reply under it reads right.
#[test]
fn an_empty_first_message_still_shows_above_its_reply() {
    let (mut app, _held, _) = opened("");
    assert_eq!(app.error(), None);
    let shown = shown(&mut app);
    let at = |needle: &str| shown.iter().find(|(words, _)| words.contains(needle)).map(|(_, y)| *y);
    let (Some(message), Some(reply)) = (at("Empty message"), at("REPLY-ERROR")) else {
        panic!("both the empty message and its reply show: {shown:?}");
    };
    assert!(message < reply, "the message shows above its reply");
}

/// The composer never sends a new chat's first message empty, and gives back a draft it couldn't send.
#[test]
fn a_new_chats_first_message_is_never_sent_empty_or_lost() {
    let filter = "a new chat's first message";
    let report = zgx_script::test_runner::run(&ui(), Some(filter), |outcome| {
        if let Some(failure) = &outcome.failure {
            eprintln!("{}: {failure}", outcome.name);
        }
    })
    .expect("luau tests load");
    assert_eq!(report.outcomes.len(), 3, "the tests matching {filter}");
    assert_eq!(report.failed(), 0, "{filter}: {report:?}");
}

/// A first message the engine refused before it reached the chat shows as not delivered, with the
/// engine's reason, and sends again from its row.
#[test]
fn an_undelivered_first_message_shows_why_and_sends_again() {
    let filter = "a first message that wasn't delivered still shows, with why, and sends again";
    let report = zgx_script::test_runner::run(&ui(), Some(filter), |outcome| {
        if let Some(failure) = &outcome.failure {
            eprintln!("{}: {failure}", outcome.name);
        }
    })
    .expect("luau tests load");
    assert_eq!(report.outcomes.len(), 1, "no test matched {filter}");
    assert_eq!(report.failed(), 0, "{filter}: {report:?}");
}

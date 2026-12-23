#![allow(clippy::result_large_err)]

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use futures::StreamExt;
use futures::stream::BoxStream;
use serde_json::{Value, json};

use zeronium_doc::{MessagePart, MessageRole, MessageStatus, SessionMessageEntry};
use zeronium_engine::{EngineCore, HarnessRegistry};
use zeronium_harness::{Harness, HarnessError, RunControls};
use zeronium_mcp::{Origin, Tools, Zeronium};
use zeronium_proto::{
    AgentEvent, DoneStatus, HarnessId, Model, ReasoningLevel, RunRequest, Session, SessionStatus,
    SteeringMode,
};
use zeronium_rpc::{LinkCache, RpcError, RpcReply, RpcService};

#[derive(Default)]
struct Counters {
    largest_host_message: AtomicUsize,
}

struct MeasuringService {
    inner: Arc<dyn RpcService>,
    counters: Arc<Counters>,
}

#[async_trait::async_trait]
impl RpcService for MeasuringService {
    async fn handle(&self, method: &str, params: Value) -> Result<RpcReply, RpcError> {
        let reply = self.inner.handle(method, params).await?;
        match reply {
            RpcReply::Value(value) => {
                let len = serde_json::to_vec(&value).map(|b| b.len()).unwrap_or(0);
                self.counters
                    .largest_host_message
                    .fetch_max(len, Ordering::SeqCst);
                Ok(RpcReply::Value(value))
            }
            RpcReply::Stream(stream) => {
                let counters = self.counters.clone();
                let measured = stream.map(move |item| {
                    let len = serde_json::to_vec(&item).map(|b| b.len()).unwrap_or(0);
                    counters
                        .largest_host_message
                        .fetch_max(len, Ordering::SeqCst);
                    item
                });
                Ok(RpcReply::Stream(Box::pin(measured)))
            }
        }
    }
}

struct Replies;

#[async_trait::async_trait]
impl Harness for Replies {
    fn id(&self) -> HarnessId {
        HarnessId::Mock
    }
    fn display_name(&self) -> &str {
        "Replies"
    }
    fn supports_steering(&self) -> bool {
        false
    }
    fn steering_mode(&self) -> SteeringMode {
        SteeringMode::TurnBoundary
    }
    fn reasoning_levels(&self) -> &[ReasoningLevel] {
        &[]
    }
    async fn models(&self) -> Result<Vec<Model>, HarnessError> {
        Ok(vec![])
    }
    async fn run(
        &self,
        _request: RunRequest,
        _controls: RunControls,
    ) -> Result<BoxStream<'static, Result<AgentEvent, HarnessError>>, HarnessError> {
        Ok(futures::stream::iter([
            Ok(AgentEvent::SessionStarted {
                harness: HarnessId::Mock,
                model: "m".into(),
                tools: vec![],
                cwd: "/tmp".into(),
                session_id: "hs".into(),
                assistant_message_id: "reply".into(),
            }),
            Ok(AgentEvent::TextDelta {
                text: "the whale answers".into(),
            }),
            Ok(AgentEvent::Done {
                status: DoneStatus::Completed,
                result: None,
                error: None,
                session_id: Some("hs".into()),
            }),
        ])
        .boxed())
    }
}

fn assemble(dir: &std::path::Path, device: &str) -> EngineCore {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("device-id"), device).unwrap();
    let registry = HarnessRegistry::new();
    registry.register(Arc::new(Replies));
    EngineCore::assemble(dir, Arc::new(registry), HarnessId::Mock).expect("engine")
}

const CHAT: &str = "whale";
const MESSAGES: usize = 20_000;
const MESSAGE_BYTES: usize = 2 * 1024;

fn config() -> zeronium_proto::ChatConfig {
    serde_json::from_value(
        json!({"harness": "mock", "model": null, "reasoning": null, "sandbox": "workspace-write"}),
    )
    .unwrap()
}

fn seed(core: &EngineCore) {
    let handle = core.doc_host.open(CHAT).expect("open chat");
    let text = "x".repeat(MESSAGE_BYTES);
    for i in 0..MESSAGES {
        handle
            .doc()
            .push_message(&SessionMessageEntry {
                id: format!("m-{i}"),
                role: if i % 2 == 0 {
                    MessageRole::User
                } else {
                    MessageRole::Assistant
                },
                parts: vec![MessagePart::Text {
                    id: "t".into(),
                    text: text.clone(),
                }],
                created_at: i as i64,
                device_id: "device-b".into(),
                status: Some(MessageStatus::Complete),
                continuation_of: None,
                duration_ms: None,
                citations: Vec::new(),
            })
            .expect("seed message");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn agents_reach_a_huge_chat_on_another_device() {
    let counters = Arc::new(Counters::default());
    let dirs = tempfile::tempdir().unwrap();

    let host = assemble(&dirs.path().join("b"), "device-b");
    host.workspace
        .create_chat(CHAT, None, Some("device-b"), Some(config()), None)
        .unwrap();
    host.workspace.rename_chat(CHAT, "Whale").unwrap();
    seed(&host);

    let reader = assemble(&dirs.path().join("a"), "device-a");
    reader
        .workspace
        .create_chat(CHAT, None, Some("device-b"), Some(config()), None)
        .unwrap();
    reader.workspace.rename_chat(CHAT, "Whale").unwrap();
    let measured: Arc<dyn RpcService> = Arc::new(MeasuringService {
        inner: host.rpc_service(),
        counters: counters.clone(),
    });
    reader.set_links(LinkCache::from_services_as(
        "device-a",
        HashMap::from([("device-b".into(), measured)]),
    ));

    let zeronium = Arc::new(Zeronium::with_client(
        zeronium_rpc::memory_client(reader.rpc_service()),
        Origin::default(),
    ));
    let tools = Tools::new(zeronium.clone());

    let read_one = || tools.call("read_chat", json!({"chat": CHAT, "limit": 1}));
    let started = Instant::now();
    let first = loop {
        match read_one().await {
            Ok(read) => break read,
            Err(error) => {
                assert!(
                    started.elapsed() < Duration::from_secs(60),
                    "relay never came up: {error}"
                );
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }
    };
    let cold = started.elapsed();
    assert_eq!(first["total"], MESSAGES);
    assert_eq!(first["returned"], 1);
    assert_eq!(first["olderRemaining"], MESSAGES - 1);
    assert_eq!(first["messages"][0]["id"], format!("m-{}", MESSAGES - 1));
    let started = Instant::now();
    read_one().await.expect("a second read");
    let warm = started.elapsed();
    eprintln!("read_chat limit 1 of {MESSAGES} messages: cold {cold:?}, warm {warm:?}");
    assert!(warm < Duration::from_secs(2), "took {warm:?}");
    let window_message = counters.largest_host_message.load(Ordering::SeqCst);
    assert!(
        window_message < 64 << 10,
        "{window_message} bytes for one message"
    );

    let summary = tools.call("get_chat", json!({"chat": CHAT})).await.unwrap();
    assert_eq!(summary["messageCount"], MESSAGES);

    let started = Instant::now();
    let sent = tools
        .call(
            "send_message",
            json!({"chat": CHAT, "text": "are you there?"}),
        )
        .await
        .expect("delivered");
    eprintln!("send_message to the whale: {:?}", started.elapsed());
    assert_eq!(sent["sent"]["delivery"], "run");
    let commands = reader
        .doc_host
        .open(CHAT)
        .unwrap()
        .doc()
        .read_commands()
        .unwrap();
    let command = commands
        .last()
        .expect("a command in the doc")
        .payload
        .clone();

    let baseline: Session = serde_json::from_value(json!({
        "chatId": CHAT, "deviceId": "device-b", "status": "working",
        "updatedAt": chrono::Utc::now(),
    }))
    .unwrap();
    reader.workspace.record_session(&baseline);
    host.doc_host.queue_command(CHAT, command).unwrap();

    let row_reader = reader.workspace.clone();
    let host_sessions = host.workspace.clone();
    tokio::spawn(async move {
        let deadline = Instant::now() + Duration::from_secs(60);
        while Instant::now() < deadline {
            if let Some(row) = host_sessions
                .read_sessions()
                .unwrap()
                .into_iter()
                .find(|s| s.chat_id == CHAT)
                && row.status == SessionStatus::Idle
                && row.last_completed_turn.is_some()
            {
                row_reader.record_session(&row);
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    });

    let started = Instant::now();
    let waited = tools
        .call("wait_for_turn", json!({"chat": CHAT, "timeout_secs": 60}))
        .await
        .expect("wait");
    eprintln!("wait_for_turn on the whale: {:?}", started.elapsed());
    assert_eq!(waited["turn"]["outcome"], "completed", "{waited}");
    let replies = waited["turn"]["replies"].as_array().unwrap();
    assert_eq!(replies.len(), 1, "only this turn's reply: {waited}");
    assert_eq!(replies[0]["text"], "the whale answers");
    assert_eq!(waited["turn"].get("transcriptError"), None);

    let largest = counters.largest_host_message.load(Ordering::SeqCst);
    assert!(largest < 64 << 10, "{largest} bytes for a bounded read");

    let started = Instant::now();
    let everything = zeronium
        .transcript_on(CHAT, Some("device-b"))
        .await
        .expect("a full read");
    eprintln!(
        "full read of {} messages: {:?}",
        everything.len(),
        started.elapsed()
    );
    assert!(everything.len() >= MESSAGES + 2, "{}", everything.len());
    let largest = counters.largest_host_message.load(Ordering::SeqCst);
    assert!(
        largest <= 1 << 20,
        "a {largest}-byte message reached the link"
    );
}

pub use zeronium_term_link::remote::*;

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use base64::Engine as _;
    use std::sync::atomic::AtomicBool;

    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use async_trait::async_trait;
    use futures::StreamExt;
    use futures::stream::BoxStream;
    use zeronium_preview::mux::BoxIo;
    use zeronium_proto::TerminalEvent;
    use zeronium_rpc::{RpcError, methods};

    use crate::terminals::Terminals;
    use crate::terminals::link;

    fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
        mutex
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    struct Host {
        terminals: Terminals,
        direct_up: AtomicBool,
        changed: tokio::sync::Notify,
        links: Mutex<Vec<tokio::task::JoinHandle<()>>>,
        relay_writes: AtomicUsize,
        black_hole: AtomicBool,
    }

    impl Host {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                terminals: Terminals::new(),
                direct_up: AtomicBool::new(false),
                changed: tokio::sync::Notify::new(),
                links: Mutex::new(Vec::new()),
                relay_writes: AtomicUsize::new(0),
                black_hole: AtomicBool::new(false),
            })
        }
        fn set_direct(&self, up: bool) {
            self.direct_up.store(up, Ordering::SeqCst);
            self.changed.notify_waiters();
        }
        fn cut_links(&self) {
            for link in lock(&self.links).drain(..) {
                link.abort();
            }
        }
    }

    #[async_trait]
    impl Direct for Host {
        async fn ready(&self, _device: &str) -> bool {
            self.direct_up.load(Ordering::SeqCst)
        }
        async fn open(&self, _device: &str, service: &str) -> anyhow::Result<BoxIo> {
            loop {
                let changed = self.changed.notified();
                if self.direct_up.load(Ordering::SeqCst) {
                    break;
                }
                changed.await;
            }
            let id = service
                .strip_prefix(link::SERVICE_PREFIX)
                .unwrap()
                .to_owned();
            let (viewer, host) = tokio::io::duplex(64 * 1024);
            if self.black_hole.swap(false, Ordering::SeqCst) {
                lock(&self.links).push(tokio::spawn(async move {
                    use tokio::io::{AsyncReadExt, AsyncWriteExt};
                    let (mut read, mut write) = tokio::io::split(host);
                    let _ = write
                        .write_all(&[19, 0, 0, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0])
                        .await;
                    let mut sink = vec![0; 4096];
                    while matches!(read.read(&mut sink).await, Ok(n) if n > 0) {}
                }));
                return Ok(Box::new(viewer));
            }
            lock(&self.links).push(tokio::spawn(link::serve(self.terminals.clone(), id, host)));
            Ok(Box::new(viewer))
        }
    }

    #[async_trait]
    impl Relay for Host {
        async fn call(
            &self,
            _target: &str,
            method: &str,
            params: serde_json::Value,
        ) -> Result<serde_json::Value, RpcError> {
            let id = params["terminalId"].as_str().unwrap();
            let failed = |e: crate::EngineError| RpcError::Failed(e.to_string());
            match method {
                methods::WRITE_TERMINAL => {
                    self.relay_writes.fetch_add(1, Ordering::SeqCst);
                    self.terminals
                        .write(id, params["data"].as_str().unwrap())
                        .map_err(failed)?
                }
                methods::RESIZE_TERMINAL => self
                    .terminals
                    .resize(
                        id,
                        params["cols"].as_u64().unwrap() as u16,
                        params["rows"].as_u64().unwrap() as u16,
                    )
                    .map_err(failed)?,
                _ => unreachable!("{method}"),
            }
            Ok(serde_json::json!({ "ok": true }))
        }
        async fn subscribe(
            &self,
            _target: &str,
            _method: &str,
            params: serde_json::Value,
        ) -> Result<BoxStream<'static, serde_json::Value>, RpcError> {
            let rx = self
                .terminals
                .subscribe(
                    params["terminalId"].as_str().unwrap(),
                    params["afterSeq"].as_u64(),
                )
                .map_err(|e| RpcError::Failed(e.to_string()))?;
            Ok(futures::stream::unfold(rx, |mut rx| async move {
                let event = rx.recv().await?;
                Some((serde_json::to_value(event).unwrap(), rx))
            })
            .boxed())
        }
    }

    struct Viewer {
        hub: RemoteTerminals,
        host: Arc<Host>,
        id: String,
        stream: BoxStream<'static, serde_json::Value>,
        seqs: Vec<u64>,
        text: String,
    }

    impl Viewer {
        async fn open(host: &Arc<Host>) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let session = host
                .terminals
                .open_with_shell(dir.path().to_str().unwrap(), 80, 24, Some("/bin/sh"))
                .unwrap();
            let hub = RemoteTerminals::default();
            let stream = hub
                .subscribe(
                    host.clone(),
                    Some(host.clone() as Arc<dyn Direct>),
                    "host",
                    &session.id,
                    0,
                    true,
                )
                .await
                .unwrap();
            Self {
                hub,
                host: host.clone(),
                id: session.id,
                stream,
                seqs: Vec::new(),
                text: String::new(),
            }
        }
        fn type_line(&self, line: &str) {
            let relay: Arc<dyn Relay> = self.host.clone();
            self.hub
                .send(
                    &relay,
                    "host",
                    &self.id,
                    Write::Input(line.as_bytes().to_vec()),
                )
                .unwrap();
        }
        async fn until(&mut self, needle: &str) {
            tokio::time::timeout(Duration::from_secs(15), async {
                while !self.text.contains(needle) {
                    let value = self.stream.next().await.expect("stream ended");
                    match serde_json::from_value::<TerminalEvent>(value).unwrap() {
                        TerminalEvent::Data { seq, data } => {
                            self.seqs.push(seq);
                            self.text.push_str(&String::from_utf8_lossy(
                                &base64::engine::general_purpose::STANDARD
                                    .decode(data)
                                    .unwrap(),
                            ));
                        }
                        TerminalEvent::Exit { seq, .. } => self.seqs.push(seq),
                    }
                }
            })
            .await
            .unwrap_or_else(|_| panic!("never saw {needle:?}; saw {:?}", self.text));
        }
        fn assert_contiguous(&self) {
            for pair in self.seqs.windows(2) {
                assert_eq!(pair[1], pair[0] + 1, "gap or repeat in {:?}", self.seqs);
            }
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_open_direct_path_carries_everything() {
        let host = Host::new();
        host.set_direct(true);
        let mut viewer = Viewer::open(&host).await;
        viewer.type_line("echo d''irect-$((1+1))\n");
        viewer.until("direct-2").await;
        assert_eq!(host.relay_writes.load(Ordering::SeqCst), 0);
        viewer.assert_contiguous();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_relayed_terminal_moves_to_the_direct_path_without_a_gap() {
        let host = Host::new();
        let mut viewer = Viewer::open(&host).await;
        viewer.type_line("echo re''lay-$((2+2))\n");
        viewer.until("relay-4").await;
        assert!(host.relay_writes.load(Ordering::SeqCst) > 0);

        host.set_direct(true);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while !viewer.hub.direct_attached("host", &viewer.id) {
            assert!(tokio::time::Instant::now() < deadline, "never upgraded");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let relayed = host.relay_writes.load(Ordering::SeqCst);
        viewer.type_line("echo up''graded-$((3+3))\n");
        viewer.until("upgraded-6").await;
        assert_eq!(
            host.relay_writes.load(Ordering::SeqCst),
            relayed,
            "writes after the upgrade must take the direct path"
        );
        viewer.assert_contiguous();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_lost_direct_path_falls_back_to_the_relay_mid_stream() {
        let host = Host::new();
        host.set_direct(true);
        let mut viewer = Viewer::open(&host).await;
        viewer.type_line("echo be''fore\n");
        viewer.until("before").await;

        host.set_direct(false);
        host.cut_links();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while viewer.hub.direct_attached("host", &viewer.id) {
            assert!(tokio::time::Instant::now() < deadline, "loss not noticed");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        viewer.type_line("echo af''ter-$((4+4))\n");
        viewer.until("after-8").await;
        assert!(host.relay_writes.load(Ordering::SeqCst) > 0);
        viewer.assert_contiguous();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn keys_typed_into_a_dying_link_arrive_once_over_the_relay() {
        let host = Host::new();
        host.set_direct(true);
        host.black_hole.store(true, Ordering::SeqCst);
        let mut viewer = Viewer::open(&host).await;
        host.set_direct(false);
        viewer.type_line("echo sw''allowed-$((5+5))\n");
        viewer.until("swallowed-10").await;
        viewer.type_line("echo ne''xt\n");
        viewer.until("next").await;
        assert_eq!(
            viewer.text.matches("swallowed-10").count(),
            1,
            "replayed input must run exactly once: {:?}",
            viewer.text
        );
        viewer.assert_contiguous();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn writes_to_an_ended_terminal_fail() {
        let host = Host::new();
        host.set_direct(true);
        let mut viewer = Viewer::open(&host).await;
        viewer.type_line("exit 0\n");
        tokio::time::timeout(Duration::from_secs(10), async {
            while viewer.stream.next().await.is_some() {}
        })
        .await
        .expect("stream ends after exit");
        let relay: Arc<dyn Relay> = host.clone();
        assert!(
            viewer
                .hub
                .send(&relay, "host", &viewer.id, Write::Input(b"x".to_vec()))
                .is_err()
        );
    }
}

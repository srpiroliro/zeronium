use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;
use zeronium_proto::TerminalEvent;

pub trait HostTerminals: Clone + Send + Sync + 'static {
    fn subscribe(
        &self,
        terminal_id: &str,
        after_seq: u64,
    ) -> Result<mpsc::UnboundedReceiver<TerminalEvent>, String>;
    fn write_sequenced(
        &self,
        terminal_id: &str,
        client: &str,
        seq: u64,
        bytes: &[u8],
    ) -> Result<bool, String>;
    fn resize(&self, terminal_id: &str, cols: u16, rows: u16) -> Result<(), String>;
}

pub const SERVICE_PREFIX: &str = "terminal/";

const ATTACH: u8 = 1;
const INPUT: u8 = 2;
const RESIZE: u8 = 3;
const PING: u8 = 4;
const DATA: u8 = 16;
const EXIT: u8 = 17;
const ERROR: u8 = 18;
const PONG: u8 = 19;
const ACK: u8 = 20;

const MAX_FRAME: usize = 16 * 1024 * 1024;
const READER_BUF_CAPACITY: usize = 64 * 1024;
const PING_INTERVAL: Duration = Duration::from_secs(1);
const SILENCE_LIMIT: Duration = Duration::from_millis(3500);
const HOST_SILENCE_LIMIT: Duration = Duration::from_secs(8);
const ATTACH_TIMEOUT: Duration = Duration::from_secs(10);

pub fn service_id(terminal_id: &str) -> String {
    format!("{SERVICE_PREFIX}{terminal_id}")
}

/// Zero-overhead decoded terminal stream event carrying raw PTY bytes without base64/JSON round-trips.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RawTerminalEvent {
    Data {
        seq: u64,
        bytes: Vec<u8>,
    },
    Exit {
        seq: u64,
        exit_code: i32,
        signal: Option<String>,
    },
}

impl RawTerminalEvent {
    pub fn seq(&self) -> u64 {
        match self {
            Self::Data { seq, .. } | Self::Exit { seq, .. } => *seq,
        }
    }

    pub fn is_exit(&self) -> bool {
        matches!(self, Self::Exit { .. })
    }

    pub fn into_terminal_event(self) -> TerminalEvent {
        match self {
            Self::Data { seq, bytes } => TerminalEvent::Data {
                seq,
                data: BASE64.encode(&bytes),
            },
            Self::Exit {
                seq,
                exit_code,
                signal,
            } => TerminalEvent::Exit {
                seq,
                exit_code,
                signal,
            },
        }
    }

    pub fn from_terminal_event(event: TerminalEvent) -> Option<Self> {
        match event {
            TerminalEvent::Data { seq, data } => Some(Self::Data {
                seq,
                bytes: BASE64.decode(data.as_bytes()).ok()?,
            }),
            TerminalEvent::Exit {
                seq,
                exit_code,
                signal,
            } => Some(Self::Exit {
                seq,
                exit_code,
                signal,
            }),
        }
    }
}

async fn write_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    kind: u8,
    payload: &[u8],
) -> std::io::Result<()> {
    const STACK_MAX: usize = 128;
    let total = 5 + payload.len();
    if total <= STACK_MAX {
        let mut frame = [0u8; STACK_MAX];
        frame[0] = kind;
        frame[1..5].copy_from_slice(&(payload.len() as u32).to_be_bytes());
        frame[5..total].copy_from_slice(payload);
        writer.write_all(&frame[..total]).await?;
    } else {
        let mut frame = Vec::with_capacity(total);
        frame.push(kind);
        frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        frame.extend_from_slice(payload);
        writer.write_all(&frame).await?;
    }
    writer.flush().await
}

async fn read_frame<R: AsyncRead + Unpin>(reader: &mut R) -> std::io::Result<(u8, Vec<u8>)> {
    let mut hdr = [0u8; 5];
    reader.read_exact(&mut hdr).await?;
    let kind = hdr[0];
    let len = u32::from_be_bytes([hdr[1], hdr[2], hdr[3], hdr[4]]) as usize;
    if len > MAX_FRAME {
        return Err(std::io::Error::other("oversized terminal frame"));
    }
    let mut payload = vec![0; len];
    if len > 0 {
        reader.read_exact(&mut payload).await?;
    }
    Ok((kind, payload))
}

fn spawn_reader<R>(mut reader: R) -> (mpsc::Receiver<(u8, Vec<u8>)>, tokio::task::JoinHandle<()>)
where
    R: AsyncRead + Unpin + Send + 'static,
{
    let (tx, rx) = mpsc::channel(64);
    let task = tokio::spawn(async move {
        while let Ok(frame) = read_frame(&mut reader).await {
            if tx.send(frame).await.is_err() {
                break;
            }
        }
    });
    (rx, task)
}

fn u64_at(payload: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_be_bytes(
        payload.get(at..at + 8)?.try_into().ok()?,
    ))
}

fn encode_event(event: &TerminalEvent) -> (u8, Vec<u8>) {
    match event {
        TerminalEvent::Data { seq, data } => {
            let bytes = BASE64.decode(data).unwrap_or_default();
            let mut payload = Vec::with_capacity(8 + bytes.len());
            payload.extend_from_slice(&seq.to_be_bytes());
            payload.extend_from_slice(&bytes);
            (DATA, payload)
        }
        TerminalEvent::Exit { seq, exit_code, .. } => {
            let mut payload = seq.to_be_bytes().to_vec();
            payload.extend_from_slice(&exit_code.to_be_bytes());
            (EXIT, payload)
        }
    }
}

fn decode_raw_event(kind: u8, mut payload: Vec<u8>) -> Option<RawTerminalEvent> {
    let seq = u64_at(&payload, 0)?;
    match kind {
        DATA => {
            payload.drain(..8);
            Some(RawTerminalEvent::Data {
                seq,
                bytes: payload,
            })
        }
        EXIT => Some(RawTerminalEvent::Exit {
            seq,
            exit_code: i32::from_be_bytes(payload.get(8..12)?.try_into().ok()?),
            signal: None,
        }),
        _ => None,
    }
}

async fn send_bounded<W: AsyncWrite + Unpin>(writer: &mut W, kind: u8, payload: &[u8]) -> bool {
    matches!(
        tokio::time::timeout(HOST_SILENCE_LIMIT, write_frame(writer, kind, payload)).await,
        Ok(Ok(()))
    )
}

pub async fn serve<T, S>(terminals: T, terminal_id: String, io: S)
where
    T: HostTerminals,
    S: AsyncRead + AsyncWrite + Send + 'static,
{
    let (reader, mut writer) = tokio::io::split(io);
    let mut reader = BufReader::with_capacity(READER_BUF_CAPACITY, reader);
    let attach = match tokio::time::timeout(ATTACH_TIMEOUT, read_frame(&mut reader)).await {
        Ok(Ok((ATTACH, payload))) => u64_at(&payload, 0).map(|after| {
            (
                after,
                String::from_utf8_lossy(payload.get(8..).unwrap_or_default()).into_owned(),
            )
        }),
        _ => None,
    };
    let Some((after_seq, client)) = attach.filter(|(_, client)| !client.is_empty()) else {
        let _ = write_frame(&mut writer, ERROR, b"expected attach").await;
        return;
    };
    let mut events = match terminals.subscribe(&terminal_id, after_seq) {
        Ok(events) => events,
        Err(err) => {
            let _ = write_frame(&mut writer, ERROR, err.as_bytes()).await;
            return;
        }
    };
    let (mut frames, reader_task) = spawn_reader(reader);
    let mut heard = tokio::time::Instant::now();
    let mut check = tokio::time::interval(PING_INTERVAL);
    check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            event = events.recv() => {
                let Some(event) = event else { break };
                let exit = matches!(event, TerminalEvent::Exit { .. });
                let (kind, payload) = encode_event(&event);
                if !send_bounded(&mut writer, kind, &payload).await || exit {
                    break;
                }
            }
            frame = frames.recv() => {
                let Some((kind, payload)) = frame else { break };
                heard = tokio::time::Instant::now();
                match kind {
                    INPUT if payload.len() >= 8 => {
                        let seq = u64_at(&payload, 0).unwrap_or(0);
                        if let Err(err) =
                            terminals.write_sequenced(&terminal_id, &client, seq, &payload[8..])
                        {
                            tracing::debug!(error = %err, "terminal link input failed");
                        }
                        if !send_bounded(&mut writer, ACK, &seq.to_be_bytes()).await {
                            break;
                        }
                    }
                    RESIZE if payload.len() == 4 => {
                        if let Err(err) = terminals.resize(
                            &terminal_id,
                            u16::from_be_bytes([payload[0], payload[1]]),
                            u16::from_be_bytes([payload[2], payload[3]]),
                        ) {
                            tracing::debug!(error = %err, "terminal link resize failed");
                        }
                    }
                    PING if payload.len() == 8 => {
                        if !send_bounded(&mut writer, PONG, &payload).await {
                            break;
                        }
                    }
                    _ => break,
                }
            }
            _ = check.tick() => {
                if heard.elapsed() > HOST_SILENCE_LIMIT {
                    tracing::debug!("terminal link viewer went silent");
                    break;
                }
            }
        }
    }
    reader_task.abort();
    let _ = writer.shutdown().await;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outgoing {
    Input {
        seq: u64,
        bytes: Vec<u8>,
    },
    Resize {
        cols: u16,
        rows: u16,
    },
}

pub struct RawLink {
    pub outgoing: mpsc::UnboundedSender<Outgoing>,
    pub events: mpsc::UnboundedReceiver<RawTerminalEvent>,
    pub acks: mpsc::UnboundedReceiver<u64>,
}

pub struct Link {
    pub outgoing: mpsc::UnboundedSender<Outgoing>,
    pub events: mpsc::UnboundedReceiver<TerminalEvent>,
    pub acks: mpsc::UnboundedReceiver<u64>,
}

pub async fn attach_raw<S>(io: S, after_seq: u64, client: &str) -> anyhow::Result<RawLink>
where
    S: AsyncRead + AsyncWrite + Send + 'static,
{
    let (reader, mut writer) = tokio::io::split(io);
    let mut reader = BufReader::with_capacity(READER_BUF_CAPACITY, reader);
    let mut attach = after_seq.to_be_bytes().to_vec();
    attach.extend_from_slice(client.as_bytes());
    write_frame(&mut writer, ATTACH, &attach).await?;
    write_frame(&mut writer, PING, &0u64.to_be_bytes()).await?;
    let first = tokio::time::timeout(ATTACH_TIMEOUT, read_frame(&mut reader))
        .await
        .map_err(|_| anyhow::anyhow!("terminal link timed out"))??;
    if first.0 == ERROR {
        anyhow::bail!("{}", String::from_utf8_lossy(&first.1));
    }

    let (outgoing, mut to_host) = mpsc::unbounded_channel::<Outgoing>();
    let (to_viewer, events) = mpsc::unbounded_channel();
    let (ack_tx, acks) = mpsc::unbounded_channel();
    let first_event = decode_raw_event(first.0, first.1);
    let (mut frames, reader_task) = spawn_reader(reader);
    tokio::spawn(async move {
        let mut ping = tokio::time::interval(PING_INTERVAL);
        ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        ping.tick().await;
        let mut heard = tokio::time::Instant::now();
        let mut nonce = 0u64;
        let done = first_event.is_some_and(|event| {
            let exit = event.is_exit();
            to_viewer.send(event).is_err() || exit
        });
        if !done {
            loop {
                tokio::select! {
                    frame = frames.recv() => {
                        let Some((kind, payload)) = frame else { break };
                        heard = tokio::time::Instant::now();
                        match kind {
                            PONG => {}
                            ACK => {
                                if let Some(seq) = u64_at(&payload, 0) {
                                    let _ = ack_tx.send(seq);
                                }
                            }
                            ERROR => {
                                tracing::debug!(error = %String::from_utf8_lossy(&payload), "terminal link ended by host");
                                break;
                            }
                            _ => {
                                let Some(event) = decode_raw_event(kind, payload) else { break };
                                let exit = event.is_exit();
                                if to_viewer.send(event).is_err() || exit {
                                    break;
                                }
                            }
                        }
                    }
                    out = to_host.recv() => {
                        let sent = match out {
                            Some(Outgoing::Input { seq, bytes }) => {
                                let mut payload = Vec::with_capacity(8 + bytes.len());
                                payload.extend_from_slice(&seq.to_be_bytes());
                                payload.extend_from_slice(&bytes);
                                write_frame(&mut writer, INPUT, &payload).await
                            }
                            Some(Outgoing::Resize { cols, rows }) => {
                                let mut payload = cols.to_be_bytes().to_vec();
                                payload.extend_from_slice(&rows.to_be_bytes());
                                write_frame(&mut writer, RESIZE, &payload).await
                            }
                            None => break,
                        };
                        if sent.is_err() {
                            break;
                        }
                    }
                    _ = ping.tick() => {
                        if heard.elapsed() > SILENCE_LIMIT {
                            tracing::debug!("terminal link went silent");
                            break;
                        }
                        nonce += 1;
                        if write_frame(&mut writer, PING, &nonce.to_be_bytes()).await.is_err() {
                            break;
                        }
                    }
                    _ = to_viewer.closed() => break,
                }
            }
        }
        reader_task.abort();
        let _ = writer.shutdown().await;
    });
    Ok(RawLink {
        outgoing,
        events,
        acks,
    })
}

pub async fn attach<S>(io: S, after_seq: u64, client: &str) -> anyhow::Result<Link>
where
    S: AsyncRead + AsyncWrite + Send + 'static,
{
    let RawLink {
        outgoing,
        mut events,
        acks,
    } = attach_raw(io, after_seq, client).await?;
    let (tx, encoded_events) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Some(event) = events.recv().await {
            if tx.send(event.into_terminal_event()).is_err() {
                break;
            }
        }
    });
    Ok(Link {
        outgoing,
        events: encoded_events,
        acks,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::pin::Pin;
    use std::sync::{Arc, Mutex};
    use std::task::{Context, Poll};
    use tokio::io::ReadBuf;

    /// Custom AsyncRead/AsyncWrite wrapper that holds written bytes in an internal buffer
    /// until `poll_flush` is explicitly invoked — verifying `write_frame` never leaves a frame
    /// stranded unflushed (as happens on `TcpMuxStream` when `out_tx` is full).
    struct FlushGatedIo<S> {
        inner: S,
        buffered: Vec<u8>,
        flushed_pos: usize,
        flushing: bool,
    }

    impl<S> FlushGatedIo<S> {
        fn new(inner: S) -> Self {
            Self {
                inner,
                buffered: Vec::new(),
                flushed_pos: 0,
                flushing: false,
            }
        }
    }

    impl<S: AsyncRead + Unpin> AsyncRead for FlushGatedIo<S> {
        fn poll_read(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<std::io::Result<()>> {
            Pin::new(&mut self.inner).poll_read(cx, buf)
        }
    }

    impl<S: AsyncWrite + Unpin> AsyncWrite for FlushGatedIo<S> {
        fn poll_write(
            mut self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<std::io::Result<usize>> {
            self.buffered.extend_from_slice(buf);
            Poll::Ready(Ok(buf.len()))
        }

        fn poll_flush(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
        ) -> Poll<std::io::Result<()>> {
            let this = &mut *self;
            this.flushing = true;
            while this.flushed_pos < this.buffered.len() {
                match Pin::new(&mut this.inner).poll_write(cx, &this.buffered[this.flushed_pos..]) {
                    Poll::Pending => return Poll::Pending,
                    Poll::Ready(Ok(0)) => {
                        return Poll::Ready(Err(std::io::Error::new(
                            std::io::ErrorKind::WriteZero,
                            "write zero",
                        )));
                    }
                    Poll::Ready(Ok(n)) => this.flushed_pos += n,
                    Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                }
            }
            this.buffered.clear();
            this.flushed_pos = 0;
            this.flushing = false;
            Pin::new(&mut this.inner).poll_flush(cx)
        }

        fn poll_shutdown(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
        ) -> Poll<std::io::Result<()>> {
            match self.as_mut().poll_flush(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Ready(Ok(())) => {}
            }
            Pin::new(&mut self.inner).poll_shutdown(cx)
        }
    }

    #[derive(Clone)]
    struct MockHost {
        events_tx: Arc<Mutex<Option<mpsc::UnboundedSender<TerminalEvent>>>>,
        inputs: Arc<Mutex<Vec<(u64, Vec<u8>)>>>,
        resizes: Arc<Mutex<Vec<(u16, u16)>>>,
    }

    impl HostTerminals for MockHost {
        fn subscribe(
            &self,
            _terminal_id: &str,
            _after_seq: u64,
        ) -> Result<mpsc::UnboundedReceiver<TerminalEvent>, String> {
            let (tx, rx) = mpsc::unbounded_channel();
            *self.events_tx.lock().unwrap() = Some(tx);
            Ok(rx)
        }

        fn write_sequenced(
            &self,
            _terminal_id: &str,
            _client: &str,
            seq: u64,
            bytes: &[u8],
        ) -> Result<bool, String> {
            self.inputs.lock().unwrap().push((seq, bytes.to_vec()));
            Ok(true)
        }

        fn resize(&self, _terminal_id: &str, cols: u16, rows: u16) -> Result<(), String> {
            self.resizes.lock().unwrap().push((cols, rows));
            Ok(())
        }
    }

    #[tokio::test]
    async fn raw_attach_round_trips_binary_output_and_flushes_last_frame() {
        let host = MockHost {
            events_tx: Arc::new(Mutex::new(None)),
            inputs: Arc::new(Mutex::new(Vec::new())),
            resizes: Arc::new(Mutex::new(Vec::new())),
        };
        let (viewer_raw, host_raw) = tokio::io::duplex(64 * 1024);
        let viewer_io = FlushGatedIo::new(viewer_raw);
        let host_io = FlushGatedIo::new(host_raw);

        tokio::spawn(serve(host.clone(), "term-1".into(), host_io));
        let mut link = tokio::time::timeout(
            Duration::from_secs(5),
            attach_raw(viewer_io, 0, "viewer-1"),
        )
        .await
        .expect("attach_raw timed out — flush missing?")
        .unwrap();

        // Send arbitrary binary bytes (0x00..=0xFF) directly through the raw path.
        let raw_bytes: Vec<u8> = (0u8..=255).collect();
        let tx = host.events_tx.lock().unwrap().clone().unwrap();
        tx.send(TerminalEvent::Data {
            seq: 1,
            data: BASE64.encode(&raw_bytes),
        })
        .unwrap();

        let ev = tokio::time::timeout(Duration::from_secs(2), link.events.recv())
            .await
            .expect("raw output frame timed out — flush missing?")
            .unwrap();
        assert_eq!(
            ev,
            RawTerminalEvent::Data {
                seq: 1,
                bytes: raw_bytes
            }
        );

        // Send input & resize and verify ACK arrives promptly (flushed on both sides).
        link.outgoing
            .send(Outgoing::Resize { cols: 120, rows: 40 })
            .unwrap();
        link.outgoing
            .send(Outgoing::Input {
                seq: 7,
                bytes: b"ls\n".to_vec(),
            })
            .unwrap();
        let ack = tokio::time::timeout(Duration::from_secs(2), link.acks.recv())
            .await
            .expect("input ack timed out — flush missing?")
            .unwrap();
        assert_eq!(ack, 7);
        assert_eq!(*host.inputs.lock().unwrap(), vec![(7, b"ls\n".to_vec())]);
        assert_eq!(*host.resizes.lock().unwrap(), vec![(120, 40)]);

        // Send Exit and verify raw Exit event arrives cleanly.
        tx.send(TerminalEvent::Exit {
            seq: 2,
            exit_code: 42,
            signal: None,
        })
        .unwrap();
        let exit_ev = tokio::time::timeout(Duration::from_secs(2), link.events.recv())
            .await
            .expect("exit frame timed out")
            .unwrap();
        assert_eq!(
            exit_ev,
            RawTerminalEvent::Exit {
                seq: 2,
                exit_code: 42,
                signal: None
            }
        );
    }
}

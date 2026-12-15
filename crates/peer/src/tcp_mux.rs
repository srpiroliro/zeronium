use std::collections::HashMap;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader, BufWriter, ReadBuf};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, TryAcquireError, mpsc};

const FRAME_OPEN: u8 = 1;
const FRAME_DATA: u8 = 2;
const FRAME_FIN: u8 = 3;
const FRAME_RST: u8 = 4;
const FRAME_CREDIT: u8 = 5;

const MAX_CHUNK: usize = 32 * 1024;
const INITIAL_WINDOW: u32 = 256 * 1024;
const CREDIT_THRESHOLD: u32 = INITIAL_WINDOW / 2;
const IO_BUF_CAPACITY: usize = 64 * 1024;

struct RawFrame {
    kind: u8,
    id: u32,
    payload: Vec<u8>,
}

struct StreamSlot {
    rx_tx: mpsc::UnboundedSender<Vec<u8>>,
    send_credit: Arc<Semaphore>,
    closed: AtomicBool,
}

struct MuxInner {
    next_id: AtomicU32,
    closed: AtomicBool,
    closed_notify: Notify,
    ctrl_tx: mpsc::UnboundedSender<RawFrame>,
    out_tx: mpsc::Sender<RawFrame>,
    slots: Mutex<HashMap<u32, Arc<StreamSlot>>>,
    incoming_rx: tokio::sync::Mutex<mpsc::UnboundedReceiver<TcpMuxStream>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Clone)]
pub struct TcpMux {
    inner: Arc<MuxInner>,
}

async fn write_raw_frame<W: AsyncWrite + Unpin>(writer: &mut W, frame: &RawFrame) -> io::Result<()> {
    let mut hdr = [0u8; 9];
    hdr[0] = frame.kind;
    hdr[1..5].copy_from_slice(&frame.id.to_be_bytes());
    hdr[5..9].copy_from_slice(&(frame.payload.len() as u32).to_be_bytes());
    writer.write_all(&hdr).await?;
    if !frame.payload.is_empty() {
        writer.write_all(&frame.payload).await?;
    }
    Ok(())
}

impl TcpMux {
    pub fn new<S>(io: S, is_client: bool) -> Self
    where
        S: AsyncRead + AsyncWrite + Send + 'static,
    {
        let (reader, writer) = tokio::io::split(io);
        let mut reader = BufReader::with_capacity(IO_BUF_CAPACITY, reader);
        let mut writer = BufWriter::with_capacity(IO_BUF_CAPACITY, writer);
        let (ctrl_tx, mut ctrl_rx) = mpsc::unbounded_channel::<RawFrame>();
        let (out_tx, mut out_rx) = mpsc::channel::<RawFrame>(256);
        let (incoming_tx, incoming_rx) = mpsc::unbounded_channel::<TcpMuxStream>();

        let inner = Arc::new(MuxInner {
            next_id: AtomicU32::new(if is_client { 1 } else { 2 }),
            closed: AtomicBool::new(false),
            closed_notify: Notify::new(),
            ctrl_tx: ctrl_tx.clone(),
            out_tx: out_tx.clone(),
            slots: Mutex::new(HashMap::new()),
            incoming_rx: tokio::sync::Mutex::new(incoming_rx),
        });

        // Writer pump: prioritizes control frames (OPEN / CREDIT / RST) over data frames
        // and buffers writes through a 64 KiB BufWriter to coalesce TLS records / syscalls.
        let writer_inner = inner.clone();
        tokio::spawn(async move {
            loop {
                let frame = tokio::select! {
                    biased;
                    _ = writer_inner.closed() => break,
                    f = ctrl_rx.recv() => match f {
                        Some(f) => f,
                        None => break,
                    },
                    f = out_rx.recv() => match f {
                        Some(f) => f,
                        None => break,
                    },
                };
                if write_raw_frame(&mut writer, &frame).await.is_err() {
                    break;
                }
                let mut drained = 0usize;
                while drained < 32 {
                    let next = ctrl_rx.try_recv().ok().or_else(|| out_rx.try_recv().ok());
                    let Some(next) = next else { break };
                    if write_raw_frame(&mut writer, &next).await.is_err() {
                        writer_inner.shutdown_all();
                        return;
                    }
                    drained += 1;
                }
                if ctrl_rx.is_empty() && out_rx.is_empty() && writer.flush().await.is_err() {
                    break;
                }
            }
            writer_inner.shutdown_all();
        });

        // Reader pump: buffered reads + non-blocking per-stream delivery bounded by flow-control credit.
        let reader_inner = inner.clone();
        tokio::spawn(async move {
            let mut hdr = [0u8; 9];
            loop {
                let read_hdr = tokio::select! {
                    biased;
                    _ = reader_inner.closed() => break,
                    res = reader.read_exact(&mut hdr) => res,
                };
                if read_hdr.is_err() {
                    break;
                }
                let kind = hdr[0];
                let id = u32::from_be_bytes([hdr[1], hdr[2], hdr[3], hdr[4]]);
                let len = u32::from_be_bytes([hdr[5], hdr[6], hdr[7], hdr[8]]) as usize;
                if len > MAX_CHUNK + 16 {
                    break;
                }
                let mut payload = vec![0u8; len];
                if len > 0 {
                    let read_body = tokio::select! {
                        biased;
                        _ = reader_inner.closed() => break,
                        res = reader.read_exact(&mut payload) => res,
                    };
                    if read_body.is_err() {
                        break;
                    }
                }
                match kind {
                    FRAME_OPEN => {
                        let (rx_tx, rx_rx) = mpsc::unbounded_channel();
                        let send_credit = Arc::new(Semaphore::new(INITIAL_WINDOW as usize));
                        let slot = Arc::new(StreamSlot {
                            rx_tx,
                            send_credit: send_credit.clone(),
                            closed: AtomicBool::new(false),
                        });
                        {
                            let mut slots = lock(&reader_inner.slots);
                            if reader_inner.closed.load(Ordering::Acquire) {
                                break;
                            }
                            slots.insert(id, slot);
                        }
                        let stream = TcpMuxStream::new(id, reader_inner.clone(), rx_rx, send_credit);
                        if incoming_tx.send(stream).is_err() {
                            break;
                        }
                    }
                    FRAME_DATA => {
                        if payload.is_empty() {
                            continue;
                        }
                        let slot = lock(&reader_inner.slots).get(&id).cloned();
                        if let Some(slot) = slot
                            && slot.rx_tx.send(payload).is_err()
                        {
                            let _ = reader_inner.ctrl_tx.send(RawFrame {
                                kind: FRAME_RST,
                                id,
                                payload: Vec::new(),
                            });
                            lock(&reader_inner.slots).remove(&id);
                        }
                    }
                    FRAME_FIN | FRAME_RST => {
                        if let Some(slot) = lock(&reader_inner.slots).remove(&id) {
                            slot.closed.store(true, Ordering::Release);
                            slot.send_credit.close();
                        }
                    }
                    FRAME_CREDIT if payload.len() == 4 => {
                        let add = u32::from_be_bytes([
                            payload[0], payload[1], payload[2], payload[3],
                        ]) as usize;
                        if add > 0
                            && let Some(slot) = lock(&reader_inner.slots).get(&id).cloned()
                        {
                            slot.send_credit.add_permits(add);
                        }
                    }
                    _ => break,
                }
            }
            reader_inner.shutdown_all();
        });

        Self { inner }
    }

    pub async fn open_bi(&self) -> io::Result<TcpMuxStream> {
        if self.inner.closed.load(Ordering::Acquire) {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "tcp mux closed"));
        }
        let id = self.inner.next_id.fetch_add(2, Ordering::Relaxed);
        let (rx_tx, rx_rx) = mpsc::unbounded_channel();
        let send_credit = Arc::new(Semaphore::new(INITIAL_WINDOW as usize));
        let slot = Arc::new(StreamSlot {
            rx_tx,
            send_credit: send_credit.clone(),
            closed: AtomicBool::new(false),
        });
        {
            let mut slots = lock(&self.inner.slots);
            if self.inner.closed.load(Ordering::Acquire) {
                return Err(io::Error::new(io::ErrorKind::BrokenPipe, "tcp mux closed"));
            }
            slots.insert(id, slot);
        }
        self.inner
            .ctrl_tx
            .send(RawFrame {
                kind: FRAME_OPEN,
                id,
                payload: Vec::new(),
            })
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "tcp mux closed"))?;
        Ok(TcpMuxStream::new(id, self.inner.clone(), rx_rx, send_credit))
    }

    pub async fn accept_bi(&self) -> io::Result<TcpMuxStream> {
        let mut rx = self.inner.incoming_rx.lock().await;
        if let Ok(stream) = rx.try_recv() {
            return Ok(stream);
        }
        tokio::select! {
            biased;
            res = rx.recv() => res.ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "tcp mux closed")),
            _ = self.inner.closed() => rx
                .try_recv()
                .map_err(|_| io::Error::new(io::ErrorKind::UnexpectedEof, "tcp mux closed")),
        }
    }

    pub fn is_closed(&self) -> bool {
        self.inner.closed.load(Ordering::Acquire)
    }

    pub async fn closed(&self) {
        self.inner.closed().await;
    }

    pub fn close(&self) {
        self.inner.shutdown_all();
    }
}

impl MuxInner {
    async fn closed(&self) {
        if self.closed.load(Ordering::Acquire) {
            return;
        }
        let notified = self.closed_notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if self.closed.load(Ordering::Acquire) {
            return;
        }
        notified.await;
    }

    fn shutdown_all(&self) {
        if self.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        let drained: Vec<_> = lock(&self.slots).drain().collect();
        for (_, slot) in drained {
            slot.closed.store(true, Ordering::Release);
            slot.send_credit.close();
        }
        self.closed_notify.notify_waiters();
    }
}

type PermitFut = Pin<
    Box<dyn std::future::Future<Output = Result<OwnedSemaphorePermit, tokio::sync::AcquireError>> + Send>,
>;
type WriteFut = Pin<
    Box<dyn std::future::Future<Output = Result<(), mpsc::error::SendError<RawFrame>>> + Send>,
>;

pub struct TcpMuxStream {
    id: u32,
    mux: Arc<MuxInner>,
    rx: mpsc::UnboundedReceiver<Vec<u8>>,
    read_buf: Vec<u8>,
    read_pos: usize,
    uncredited: u32,
    send_credit: Arc<Semaphore>,
    pending_permit: Option<(u32, PermitFut)>,
    write_fut: Option<WriteFut>,
    fin_sent: bool,
}

impl TcpMuxStream {
    fn new(
        id: u32,
        mux: Arc<MuxInner>,
        rx: mpsc::UnboundedReceiver<Vec<u8>>,
        send_credit: Arc<Semaphore>,
    ) -> Self {
        Self {
            id,
            mux,
            rx,
            read_buf: Vec::new(),
            read_pos: 0,
            uncredited: 0,
            send_credit,
            pending_permit: None,
            write_fut: None,
            fin_sent: false,
        }
    }

    fn record_read(&mut self, n: usize) {
        self.uncredited = self.uncredited.saturating_add(n as u32);
        if self.uncredited >= CREDIT_THRESHOLD {
            let grant = self.uncredited;
            if self
                .mux
                .ctrl_tx
                .send(RawFrame {
                    kind: FRAME_CREDIT,
                    id: self.id,
                    payload: grant.to_be_bytes().to_vec(),
                })
                .is_ok()
            {
                self.uncredited = 0;
            }
        }
    }
}

impl AsyncRead for TcpMuxStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if self.read_pos < self.read_buf.len() {
            let avail = &self.read_buf[self.read_pos..];
            let n = avail.len().min(buf.remaining());
            buf.put_slice(&avail[..n]);
            self.read_pos += n;
            if self.read_pos == self.read_buf.len() {
                self.read_buf.clear();
                self.read_pos = 0;
            }
            self.record_read(n);
            return Poll::Ready(Ok(()));
        }
        match Pin::new(&mut self.rx).poll_recv(cx) {
            Poll::Ready(Some(chunk)) => {
                let n = chunk.len().min(buf.remaining());
                buf.put_slice(&chunk[..n]);
                if n < chunk.len() {
                    self.read_buf = chunk;
                    self.read_pos = n;
                }
                self.record_read(n);
                Poll::Ready(Ok(()))
            }
            Poll::Ready(None) => Poll::Ready(Ok(())),
            Poll::Pending => Poll::Pending,
        }
    }
}

impl AsyncWrite for TcpMuxStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        if self.mux.closed.load(Ordering::Acquire) {
            return Poll::Ready(Err(io::Error::new(io::ErrorKind::BrokenPipe, "tcp mux closed")));
        }
        if let Some(fut) = &mut self.write_fut {
            match fut.as_mut().poll(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Ok(())) => self.write_fut = None,
                Poll::Ready(Err(_)) => {
                    self.write_fut = None;
                    return Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::BrokenPipe,
                        "tcp mux closed",
                    )));
                }
            }
        }
        if buf.is_empty() {
            return Poll::Ready(Ok(0));
        }
        let mut n = buf.len().min(MAX_CHUNK);
        let permits = (n as u32).max(1);

        if let Some((requested, fut)) = &mut self.pending_permit {
            match fut.as_mut().poll(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Ok(permit)) => {
                    let granted = *requested;
                    permit.forget();
                    self.pending_permit = None;
                    if granted > permits {
                        self.send_credit.add_permits((granted - permits) as usize);
                    } else if granted < permits {
                        n = granted as usize;
                    }
                }
                Poll::Ready(Err(_)) => {
                    self.pending_permit = None;
                    return Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::BrokenPipe,
                        "tcp mux stream closed",
                    )));
                }
            }
        } else {
            let acquired = match self.send_credit.try_acquire_many(permits) {
                Ok(permit) => {
                    permit.forget();
                    Ok(())
                }
                Err(err) => Err(err),
            };
            match acquired {
                Ok(()) => {}
                Err(TryAcquireError::Closed) => {
                    return Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::BrokenPipe,
                        "tcp mux stream closed",
                    )));
                }
                Err(TryAcquireError::NoPermits) => {
                    let sem = self.send_credit.clone();
                    let mut fut: PermitFut =
                        Box::pin(async move { sem.acquire_many_owned(permits).await });
                    match fut.as_mut().poll(cx) {
                        Poll::Pending => {
                            self.pending_permit = Some((permits, fut));
                            return Poll::Pending;
                        }
                        Poll::Ready(Ok(permit)) => {
                            permit.forget();
                        }
                        Poll::Ready(Err(_)) => {
                            return Poll::Ready(Err(io::Error::new(
                                io::ErrorKind::BrokenPipe,
                                "tcp mux stream closed",
                            )));
                        }
                    }
                }
            }
        }

        let frame = RawFrame {
            kind: FRAME_DATA,
            id: self.id,
            payload: buf[..n].to_vec(),
        };
        match self.mux.out_tx.try_send(frame) {
            Ok(()) => Poll::Ready(Ok(n)),
            Err(mpsc::error::TrySendError::Closed(_)) => Poll::Ready(Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "tcp mux closed",
            ))),
            Err(mpsc::error::TrySendError::Full(frame)) => {
                let tx = self.mux.out_tx.clone();
                let mut fut: WriteFut = Box::pin(async move { tx.send(frame).await });
                match fut.as_mut().poll(cx) {
                    Poll::Pending => {
                        self.write_fut = Some(fut);
                        Poll::Ready(Ok(n))
                    }
                    Poll::Ready(Ok(())) => Poll::Ready(Ok(n)),
                    Poll::Ready(Err(_)) => Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::BrokenPipe,
                        "tcp mux closed",
                    ))),
                }
            }
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if let Some(fut) = &mut self.write_fut {
            match fut.as_mut().poll(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Ok(())) => self.write_fut = None,
                Poll::Ready(Err(_)) => {
                    self.write_fut = None;
                    return Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::BrokenPipe,
                        "tcp mux closed",
                    )));
                }
            }
        }
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.as_mut().poll_flush(cx) {
            Poll::Pending => return Poll::Pending,
            Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
            Poll::Ready(Ok(())) => {}
        }
        if !self.fin_sent {
            let frame = RawFrame {
                kind: FRAME_FIN,
                id: self.id,
                payload: Vec::new(),
            };
            match self.mux.out_tx.try_send(frame) {
                Ok(()) => {
                    self.fin_sent = true;
                }
                Err(mpsc::error::TrySendError::Closed(_)) => {
                    self.fin_sent = true;
                    return Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::BrokenPipe,
                        "tcp mux closed",
                    )));
                }
                Err(mpsc::error::TrySendError::Full(frame)) => {
                    let tx = self.mux.out_tx.clone();
                    let mut fut: WriteFut = Box::pin(async move { tx.send(frame).await });
                    match fut.as_mut().poll(cx) {
                        Poll::Pending => {
                            self.fin_sent = true;
                            self.write_fut = Some(fut);
                            return Poll::Pending;
                        }
                        Poll::Ready(Ok(())) => {
                            self.fin_sent = true;
                        }
                        Poll::Ready(Err(_)) => {
                            self.fin_sent = true;
                            return Poll::Ready(Err(io::Error::new(
                                io::ErrorKind::BrokenPipe,
                                "tcp mux closed",
                            )));
                        }
                    }
                }
            }
        }
        Poll::Ready(Ok(()))
    }
}

impl Drop for TcpMuxStream {
    fn drop(&mut self) {
        if !self.fin_sent {
            let fin = RawFrame {
                kind: FRAME_FIN,
                id: self.id,
                payload: Vec::new(),
            };
            if let Err(mpsc::error::TrySendError::Full(fin)) = self.mux.out_tx.try_send(fin)
                && let Ok(handle) = tokio::runtime::Handle::try_current()
            {
                let tx = self.mux.out_tx.clone();
                handle.spawn(async move {
                    let _ = tx.send(fin).await;
                });
            }
        }
        lock(&self.mux.slots).remove(&self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    use crate::stream::PeerConnection;

    #[tokio::test]
    async fn high_throughput_transfer_with_concurrent_slow_and_fast_streams_never_deadlocks() {
        // Tight duplex wire buffer forces out_tx saturation and rapid back-to-back credit flow.
        let (client_io, server_io) = tokio::io::duplex(8 * 1024);
        let client_mux = TcpMux::new(client_io, true);
        let server_mux = TcpMux::new(server_io, false);

        // Open a slow stream and blast > 64 small chunks (200 * 512 B = 100 KiB, within
        // INITIAL_WINDOW) while the server deliberately refuses to read it yet.
        let mut client_slow = client_mux.open_bi().await.unwrap();
        let mut server_slow = server_mux.accept_bi().await.unwrap();
        let slow_chunks = 200usize;
        let slow_chunk = vec![0x5Au8; 512];
        let slow_total = slow_chunks * slow_chunk.len();
        for _ in 0..slow_chunks {
            client_slow.write_all(&slow_chunk).await.unwrap();
        }
        client_slow.flush().await.unwrap();

        // Concurrently transfer INITIAL_WINDOW * 6 bidirectionally on a fast stream while
        // `server_slow` remains completely unread — proving zero reader HOL blocking and zero
        // lost flow-control credits under saturated `out_tx`.
        let client_fast = client_mux.open_bi().await.unwrap();
        let server_fast = server_mux.accept_bi().await.unwrap();

        let payload_len = (INITIAL_WINDOW as usize) * 6;
        let client_payload: Vec<u8> = (0..payload_len).map(|i| (i % 251) as u8).collect();
        let server_payload: Vec<u8> = (0..payload_len).map(|i| ((i * 7) % 251) as u8).collect();

        let expected_from_client = client_payload.clone();
        let expected_from_server = server_payload.clone();

        let (mut c_rd, mut c_wr) = tokio::io::split(client_fast);
        let (mut s_rd, mut s_wr) = tokio::io::split(server_fast);

        let transfer = async {
            let c_send = async {
                c_wr.write_all(&client_payload).await.unwrap();
                c_wr.flush().await.unwrap();
            };
            let s_send = async {
                s_wr.write_all(&server_payload).await.unwrap();
                s_wr.flush().await.unwrap();
            };
            let c_recv = async {
                let mut got = vec![0u8; payload_len];
                c_rd.read_exact(&mut got).await.unwrap();
                assert_eq!(got, expected_from_server);
            };
            let s_recv = async {
                let mut got = vec![0u8; payload_len];
                s_rd.read_exact(&mut got).await.unwrap();
                assert_eq!(got, expected_from_client);
            };
            tokio::join!(c_send, s_send, c_recv, s_recv);
        };

        tokio::time::timeout(Duration::from_secs(10), transfer)
            .await
            .expect("bidirectional high-throughput transfer must complete without deadlocking");

        // Now drain the unread slow stream and verify all bytes arrived intact.
        let mut slow_got = vec![0u8; slow_total];
        tokio::time::timeout(Duration::from_secs(5), server_slow.read_exact(&mut slow_got))
            .await
            .expect("slow stream drain timed out")
            .unwrap();
        assert!(slow_got.iter().all(|&b| b == 0x5A));

        client_mux.close();
        server_mux.close();
    }

    #[tokio::test]
    async fn peer_connection_closed_wakes_immediately_on_tcp_close() {
        let (client_io, server_io) = tokio::io::duplex(16 * 1024);
        let client_mux = TcpMux::new(client_io, true);
        let server_mux = TcpMux::new(server_io, false);
        let server_conn = PeerConnection::Tcp {
            mux: server_mux.clone(),
            remote: "127.0.0.1:27655".parse().unwrap(),
        };

        let waiter = tokio::spawn({
            let conn = server_conn.clone();
            async move {
                conn.closed().await;
                Instant::now()
            }
        });

        // Give waiter a tick to register on Notify before closing.
        tokio::task::yield_now().await;
        let closed_at = Instant::now();
        client_mux.close();

        let woke_at = tokio::time::timeout(Duration::from_millis(200), waiter)
            .await
            .expect("PeerConnection::closed() timed out")
            .unwrap();
        let latency = woke_at.saturating_duration_since(closed_at);
        assert!(
            latency < Duration::from_millis(25),
            "expected immediate Notify wakeup, took {latency:?}"
        );
        assert!(server_conn.is_closed());
    }
}

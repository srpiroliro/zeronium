use std::collections::HashMap;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};

const FRAME_OPEN: u8 = 1;
const FRAME_DATA: u8 = 2;
const FRAME_FIN: u8 = 3;
const FRAME_RST: u8 = 4;
const FRAME_CREDIT: u8 = 5;

const MAX_CHUNK: usize = 32 * 1024;
const INITIAL_WINDOW: u32 = 256 * 1024;
const CREDIT_THRESHOLD: u32 = INITIAL_WINDOW / 2;

struct RawFrame {
    kind: u8,
    id: u32,
    payload: Vec<u8>,
}

struct StreamSlot {
    rx_tx: mpsc::Sender<Vec<u8>>,
    send_credit: Arc<Semaphore>,
    closed: AtomicBool,
}

struct MuxInner {
    next_id: AtomicU32,
    closed: AtomicBool,
    out_tx: mpsc::Sender<RawFrame>,
    slots: Mutex<HashMap<u32, Arc<StreamSlot>>>,
    incoming_rx: tokio::sync::Mutex<mpsc::Receiver<TcpMuxStream>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Clone)]
pub struct TcpMux {
    inner: Arc<MuxInner>,
}

impl TcpMux {
    pub fn new<S>(io: S, is_client: bool) -> Self
    where
        S: AsyncRead + AsyncWrite + Send + 'static,
    {
        let (mut reader, mut writer) = tokio::io::split(io);
        let (out_tx, mut out_rx) = mpsc::channel::<RawFrame>(256);
        let (incoming_tx, incoming_rx) = mpsc::channel::<TcpMuxStream>(64);

        let inner = Arc::new(MuxInner {
            next_id: AtomicU32::new(if is_client { 1 } else { 2 }),
            closed: AtomicBool::new(false),
            out_tx: out_tx.clone(),
            slots: Mutex::new(HashMap::new()),
            incoming_rx: tokio::sync::Mutex::new(incoming_rx),
        });

        // Writer pump
        let writer_inner = inner.clone();
        tokio::spawn(async move {
            let mut hdr = [0u8; 9];
            while let Some(frame) = out_rx.recv().await {
                hdr[0] = frame.kind;
                hdr[1..5].copy_from_slice(&frame.id.to_be_bytes());
                hdr[5..9].copy_from_slice(&(frame.payload.len() as u32).to_be_bytes());
                if writer.write_all(&hdr).await.is_err() {
                    break;
                }
                if !frame.payload.is_empty() && writer.write_all(&frame.payload).await.is_err() {
                    break;
                }
                if out_rx.is_empty() && writer.flush().await.is_err() {
                    break;
                }
            }
            writer_inner.shutdown_all();
        });

        // Reader pump
        let reader_inner = inner.clone();
        tokio::spawn(async move {
            let mut hdr = [0u8; 9];
            loop {
                if reader.read_exact(&mut hdr).await.is_err() {
                    break;
                }
                let kind = hdr[0];
                let id = u32::from_be_bytes([hdr[1], hdr[2], hdr[3], hdr[4]]);
                let len = u32::from_be_bytes([hdr[5], hdr[6], hdr[7], hdr[8]]) as usize;
                if len > MAX_CHUNK + 16 {
                    break;
                }
                let mut payload = vec![0u8; len];
                if len > 0 && reader.read_exact(&mut payload).await.is_err() {
                    break;
                }
                match kind {
                    FRAME_OPEN => {
                        let (rx_tx, rx_rx) = mpsc::channel(64);
                        let send_credit = Arc::new(Semaphore::new(INITIAL_WINDOW as usize));
                        let slot = Arc::new(StreamSlot {
                            rx_tx,
                            send_credit: send_credit.clone(),
                            closed: AtomicBool::new(false),
                        });
                        lock(&reader_inner.slots).insert(id, slot);
                        let stream = TcpMuxStream::new(id, reader_inner.clone(), rx_rx, send_credit);
                        if incoming_tx.send(stream).await.is_err() {
                            break;
                        }
                    }
                    FRAME_DATA => {
                        let slot = lock(&reader_inner.slots).get(&id).cloned();
                        if let Some(slot) = slot
                            && slot.rx_tx.send(payload).await.is_err()
                        {
                            let _ = reader_inner.out_tx.try_send(RawFrame {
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
                        if let Some(slot) = lock(&reader_inner.slots).get(&id).cloned() {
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
        let (rx_tx, rx_rx) = mpsc::channel(64);
        let send_credit = Arc::new(Semaphore::new(INITIAL_WINDOW as usize));
        let slot = Arc::new(StreamSlot {
            rx_tx,
            send_credit: send_credit.clone(),
            closed: AtomicBool::new(false),
        });
        lock(&self.inner.slots).insert(id, slot);
        self.inner
            .out_tx
            .send(RawFrame {
                kind: FRAME_OPEN,
                id,
                payload: Vec::new(),
            })
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "tcp mux closed"))?;
        Ok(TcpMuxStream::new(id, self.inner.clone(), rx_rx, send_credit))
    }

    pub async fn accept_bi(&self) -> io::Result<TcpMuxStream> {
        let mut rx = self.inner.incoming_rx.lock().await;
        rx.recv()
            .await
            .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "tcp mux closed"))
    }

    pub fn is_closed(&self) -> bool {
        self.inner.closed.load(Ordering::Acquire)
    }

    pub fn close(&self) {
        self.inner.shutdown_all();
    }
}

impl MuxInner {
    fn shutdown_all(&self) {
        if self.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        let drained: Vec<_> = lock(&self.slots).drain().collect();
        for (_, slot) in drained {
            slot.closed.store(true, Ordering::Release);
            slot.send_credit.close();
        }
    }
}

pub struct TcpMuxStream {
    id: u32,
    mux: Arc<MuxInner>,
    rx: mpsc::Receiver<Vec<u8>>,
    read_buf: Vec<u8>,
    read_pos: usize,
    uncredited: u32,
    send_credit: Arc<Semaphore>,
    pending_permit: Option<Pin<Box<dyn std::future::Future<Output = Result<OwnedSemaphorePermit, tokio::sync::AcquireError>> + Send>>>,
    write_fut: Option<Pin<Box<dyn std::future::Future<Output = Result<(), mpsc::error::SendError<RawFrame>>> + Send>>>,
    fin_sent: bool,
}

impl TcpMuxStream {
    fn new(
        id: u32,
        mux: Arc<MuxInner>,
        rx: mpsc::Receiver<Vec<u8>>,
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
            self.uncredited = self.uncredited.saturating_add(n as u32);
            if self.uncredited >= CREDIT_THRESHOLD {
                let grant = std::mem::take(&mut self.uncredited);
                let _ = self.mux.out_tx.try_send(RawFrame {
                    kind: FRAME_CREDIT,
                    id: self.id,
                    payload: grant.to_be_bytes().to_vec(),
                });
            }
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
                self.uncredited = self.uncredited.saturating_add(n as u32);
                if self.uncredited >= CREDIT_THRESHOLD {
                    let grant = std::mem::take(&mut self.uncredited);
                    let _ = self.mux.out_tx.try_send(RawFrame {
                        kind: FRAME_CREDIT,
                        id: self.id,
                        payload: grant.to_be_bytes().to_vec(),
                    });
                }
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
        let n = buf.len().min(MAX_CHUNK);
        let permits = (n as u32).max(1);
        let sem = self.send_credit.clone();
        let permit_fut = self
            .pending_permit
            .get_or_insert_with(|| Box::pin(async move { sem.acquire_many_owned(permits).await }));
        match permit_fut.as_mut().poll(cx) {
            Poll::Pending => return Poll::Pending,
            Poll::Ready(Ok(permit)) => {
                permit.forget();
                self.pending_permit = None;
            }
            Poll::Ready(Err(_)) => {
                self.pending_permit = None;
                return Poll::Ready(Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "tcp mux stream closed",
                )));
            }
        }
        let frame = RawFrame {
            kind: FRAME_DATA,
            id: self.id,
            payload: buf[..n].to_vec(),
        };
        if self.mux.out_tx.try_send(frame).is_ok() {
            return Poll::Ready(Ok(n));
        }
        let tx = self.mux.out_tx.clone();
        let frame = RawFrame {
            kind: FRAME_DATA,
            id: self.id,
            payload: buf[..n].to_vec(),
        };
        let mut fut = Box::pin(async move { tx.send(frame).await });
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
            self.fin_sent = true;
            let _ = self.mux.out_tx.try_send(RawFrame {
                kind: FRAME_FIN,
                id: self.id,
                payload: Vec::new(),
            });
        }
        Poll::Ready(Ok(()))
    }
}

impl Drop for TcpMuxStream {
    fn drop(&mut self) {
        if !self.fin_sent {
            let _ = self.mux.out_tx.try_send(RawFrame {
                kind: FRAME_FIN,
                id: self.id,
                payload: Vec::new(),
            });
        }
        lock(&self.mux.slots).remove(&self.id);
    }
}

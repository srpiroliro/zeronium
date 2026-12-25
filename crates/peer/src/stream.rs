use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::task::{Context, Poll};

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};

use crate::tcp_mux::{TcpMux, TcpMuxStream};

pub const MAX_FRAME_BYTES: usize = 512 << 20;
const MAX_TAG_BYTES: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PeerTransport {
    Quic,
    TcpTls,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum StreamKind {
    Ctrl = 1,
    Rpc = 2,
    Registry = 3,
    Doc = 4,
    Terminal = 5,
    Preview = 6,
    Blob = 7,
    Pair = 8,
}

impl StreamKind {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(Self::Ctrl),
            2 => Some(Self::Rpc),
            3 => Some(Self::Registry),
            4 => Some(Self::Doc),
            5 => Some(Self::Terminal),
            6 => Some(Self::Preview),
            7 => Some(Self::Blob),
            8 => Some(Self::Pair),
            _ => None,
        }
    }
}

pub enum PeerStream {
    Quic {
        send: quinn::SendStream,
        recv: quinn::RecvStream,
    },
    Tcp(TcpMuxStream),
}

impl AsyncRead for PeerStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match &mut *self {
            Self::Quic { recv, .. } => Pin::new(recv).poll_read(cx, buf),
            Self::Tcp(s) => Pin::new(s).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for PeerStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match &mut *self {
            Self::Quic { send, .. } => Pin::new(send)
                .poll_write(cx, buf)
                .map_err(|e| io::Error::new(io::ErrorKind::BrokenPipe, e)),
            Self::Tcp(s) => Pin::new(s).poll_write(cx, buf),
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match &mut *self {
            Self::Quic { send, .. } => Pin::new(send).poll_flush(cx),
            Self::Tcp(s) => Pin::new(s).poll_flush(cx),
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match &mut *self {
            Self::Quic { send, .. } => Pin::new(send).poll_shutdown(cx),
            Self::Tcp(s) => Pin::new(s).poll_shutdown(cx),
        }
    }
}

pub async fn write_stream_header(
    stream: &mut PeerStream,
    kind: StreamKind,
    tag: &str,
) -> io::Result<()> {
    let tag_bytes = tag.as_bytes();
    if tag_bytes.len() > MAX_TAG_BYTES {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "stream tag too long"));
    }
    let mut hdr = Vec::with_capacity(3 + tag_bytes.len());
    hdr.push(kind as u8);
    hdr.extend_from_slice(&(tag_bytes.len() as u16).to_be_bytes());
    hdr.extend_from_slice(tag_bytes);
    stream.write_all(&hdr).await?;
    stream.flush().await
}

pub async fn read_stream_header(stream: &mut PeerStream) -> io::Result<(StreamKind, String)> {
    let mut fixed = [0u8; 3];
    stream.read_exact(&mut fixed).await?;
    let kind = StreamKind::from_u8(fixed[0])
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "unknown peer stream kind"))?;
    let len = u16::from_be_bytes([fixed[1], fixed[2]]) as usize;
    if len > MAX_TAG_BYTES {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "stream tag too long"));
    }
    let mut buf = vec![0u8; len];
    if len > 0 {
        stream.read_exact(&mut buf).await?;
    }
    let tag = String::from_utf8(buf)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid utf-8 stream tag"))?;
    Ok((kind, tag))
}

pub async fn write_frame<W: AsyncWrite + Unpin>(writer: &mut W, payload: &[u8]) -> io::Result<()> {
    if payload.len() > MAX_FRAME_BYTES {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "frame too large"));
    }
    const STACK_COALESCE_MAX: usize = 4096;
    const HEAP_COALESCE_MAX: usize = 64 * 1024;

    let len_bytes = (payload.len() as u32).to_be_bytes();
    let total = 4 + payload.len();
    if total <= STACK_COALESCE_MAX {
        let mut buf = [0u8; STACK_COALESCE_MAX];
        buf[..4].copy_from_slice(&len_bytes);
        buf[4..total].copy_from_slice(payload);
        writer.write_all(&buf[..total]).await?;
    } else if total <= HEAP_COALESCE_MAX {
        let mut buf = Vec::with_capacity(total);
        buf.extend_from_slice(&len_bytes);
        buf.extend_from_slice(payload);
        writer.write_all(&buf).await?;
    } else {
        // Coalesce the 4-byte length prefix with the first chunk so the prefix is never
        // emitted as a tiny standalone packet/frame on QUIC or TcpMux.
        let first_len = HEAP_COALESCE_MAX - 4;
        let mut first = Vec::with_capacity(HEAP_COALESCE_MAX);
        first.extend_from_slice(&len_bytes);
        first.extend_from_slice(&payload[..first_len]);
        writer.write_all(&first).await?;
        writer.write_all(&payload[first_len..]).await?;
    }
    writer.flush().await
}

/// Cancel-safe length-prefixed frame reader for use inside `tokio::select!`.
///
/// Unlike bare `read_frame` (which drops partially read length prefixes / payloads
/// when cancelled mid-read by another `select!` arm), `FrameReader` stores all
/// in-progress bytes in its own buffer so cancellation never desynchronizes the stream.
#[derive(Default)]
pub struct FrameReader {
    len_buf: [u8; 4],
    len_read: usize,
    payload: Vec<u8>,
    payload_read: usize,
    has_len: bool,
}

impl FrameReader {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn read_frame<R: AsyncRead + Unpin>(&mut self, reader: &mut R) -> io::Result<Vec<u8>> {
        self.read_frame_with_idle_timeout(reader, None).await
    }

    /// Reads one length-prefixed frame while enforcing a per-read idle timeout.
    ///
    /// Any forward byte progress resets the timer, so large snapshots over slow links
    /// complete cleanly while black-holed or half-open streams fail promptly with
    /// `io::ErrorKind::TimedOut`.
    pub async fn read_frame_idle_timeout<R: AsyncRead + Unpin>(
        &mut self,
        reader: &mut R,
        idle: std::time::Duration,
    ) -> io::Result<Vec<u8>> {
        self.read_frame_with_idle_timeout(reader, Some(idle)).await
    }

    async fn read_frame_with_idle_timeout<R: AsyncRead + Unpin>(
        &mut self,
        reader: &mut R,
        idle: Option<std::time::Duration>,
    ) -> io::Result<Vec<u8>> {
        async fn read_some<R: AsyncRead + Unpin>(
            reader: &mut R,
            buf: &mut [u8],
            idle: Option<std::time::Duration>,
        ) -> io::Result<usize> {
            match idle {
                Some(limit) => tokio::time::timeout(limit, reader.read(buf))
                    .await
                    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "frame read idle timeout"))?,
                None => reader.read(buf).await,
            }
        }
        while !self.has_len {
            let n = read_some(reader, &mut self.len_buf[self.len_read..], idle).await?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "eof while reading frame length",
                ));
            }
            self.len_read += n;
            if self.len_read == 4 {
                let len = u32::from_be_bytes(self.len_buf) as usize;
                if len > MAX_FRAME_BYTES {
                    self.reset();
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "oversized frame"));
                }
                self.payload = vec![0u8; len];
                self.payload_read = 0;
                self.has_len = true;
            }
        }
        while self.payload_read < self.payload.len() {
            let n = read_some(reader, &mut self.payload[self.payload_read..], idle).await?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "eof while reading frame payload",
                ));
            }
            self.payload_read += n;
        }
        let out = std::mem::take(&mut self.payload);
        self.reset();
        Ok(out)
    }

    fn reset(&mut self) {
        self.len_read = 0;
        self.payload_read = 0;
        self.has_len = false;
    }
}

pub async fn read_frame<R: AsyncRead + Unpin>(reader: &mut R) -> io::Result<Vec<u8>> {
    FrameReader::new().read_frame(reader).await
}

#[derive(Clone)]
pub enum PeerConnection {
    Quic {
        conn: quinn::Connection,
        remote: SocketAddr,
    },
    Tcp {
        mux: TcpMux,
        remote: SocketAddr,
    },
}

impl PeerConnection {
    pub fn transport(&self) -> PeerTransport {
        match self {
            Self::Quic { .. } => PeerTransport::Quic,
            Self::Tcp { .. } => PeerTransport::TcpTls,
        }
    }

    pub fn remote_addr(&self) -> SocketAddr {
        match self {
            Self::Quic { remote, .. } | Self::Tcp { remote, .. } => *remote,
        }
    }

    pub fn quic_rtt_ms(&self) -> Option<u32> {
        match self {
            Self::Quic { conn, .. } => Some(conn.rtt().as_millis().min(u32::MAX as u128) as u32),
            Self::Tcp { .. } => None,
        }
    }

    pub fn is_closed(&self) -> bool {
        match self {
            Self::Quic { conn, .. } => conn.close_reason().is_some(),
            Self::Tcp { mux, .. } => mux.is_closed(),
        }
    }

    pub fn close(&self, reason: &str) {
        match self {
            Self::Quic { conn, .. } => conn.close(0u32.into(), reason.as_bytes()),
            Self::Tcp { mux, .. } => mux.close(),
        }
    }

    pub async fn closed(&self) {
        match self {
            Self::Quic { conn, .. } => {
                let _ = conn.closed().await;
            }
            Self::Tcp { mux, .. } => {
                mux.closed().await;
            }
        }
    }

    pub async fn open_raw_bi(&self) -> io::Result<PeerStream> {
        match self {
            Self::Quic { conn, .. } => {
                let (send, recv) = conn
                    .open_bi()
                    .await
                    .map_err(|e| io::Error::new(io::ErrorKind::BrokenPipe, e))?;
                Ok(PeerStream::Quic { send, recv })
            }
            Self::Tcp { mux, .. } => Ok(PeerStream::Tcp(mux.open_bi().await?)),
        }
    }

    pub async fn accept_raw_bi(&self) -> io::Result<PeerStream> {
        match self {
            Self::Quic { conn, .. } => {
                let (send, recv) = conn
                    .accept_bi()
                    .await
                    .map_err(|e| io::Error::new(io::ErrorKind::BrokenPipe, e))?;
                Ok(PeerStream::Quic { send, recv })
            }
            Self::Tcp { mux, .. } => Ok(PeerStream::Tcp(mux.accept_bi().await?)),
        }
    }

    pub async fn open_stream(&self, kind: StreamKind, tag: &str) -> io::Result<PeerStream> {
        let mut stream = self.open_raw_bi().await?;
        write_stream_header(&mut stream, kind, tag).await?;
        Ok(stream)
    }

    pub async fn accept_stream(&self) -> io::Result<(StreamKind, String, PeerStream)> {
        let mut stream = self.accept_raw_bi().await?;
        let (kind, tag) = read_stream_header(&mut stream).await?;
        Ok((kind, tag, stream))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt;

    #[tokio::test]
    async fn frame_reader_is_cancel_safe_across_partial_header_and_payload() {
        let (mut tx, mut rx) = tokio::io::duplex(64);
        let (tick_tx, mut tick_rx) = tokio::sync::mpsc::channel::<()>(8);

        let writer = tokio::spawn(async move {
            // Frame 1: trickle 2 bytes of the 4-byte length prefix, trigger a cancel,
            // then send the rest of the header + half the payload, trigger another cancel,
            // then finish frame 1 and immediately follow with frame 2.
            let p1 = b"cancel-safe-frame-one";
            let len1 = (p1.len() as u32).to_be_bytes();
            tx.write_all(&len1[..2]).await.unwrap();
            tx.flush().await.unwrap();
            tick_tx.send(()).await.unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(15)).await;

            tx.write_all(&len1[2..]).await.unwrap();
            tx.write_all(&p1[..7]).await.unwrap();
            tx.flush().await.unwrap();
            tick_tx.send(()).await.unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(15)).await;

            tx.write_all(&p1[7..]).await.unwrap();
            write_frame(&mut tx, b"frame-two").await.unwrap();
        });

        let mut reader = FrameReader::new();
        let mut got = Vec::new();
        let mut cancellations = 0usize;
        while got.len() < 2 {
            tokio::select! {
                Some(()) = tick_rx.recv() => {
                    cancellations += 1;
                }
                frame = reader.read_frame(&mut rx) => {
                    got.push(frame.expect("frame should decode cleanly after cancellation"));
                }
            }
        }
        writer.await.unwrap();
        assert!(cancellations >= 1, "expected select! to interrupt read_frame");
        assert_eq!(got[0], b"cancel-safe-frame-one");
        assert_eq!(got[1], b"frame-two");
    }

    #[tokio::test]
    async fn frame_reader_idle_timeout_fails_on_stall_and_succeeds_with_progress() {
        // 1) A stalled stream with zero bytes must time out cleanly.
        let (_tx_stall, mut rx_stall) = tokio::io::duplex(64);
        let mut reader = FrameReader::new();
        let err = reader
            .read_frame_idle_timeout(&mut rx_stall, std::time::Duration::from_millis(60))
            .await
            .expect_err("stalled stream must time out");
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);

        // 2) A large/slow frame whose total time exceeds the idle timeout MUST still succeed
        //    as long as chunks keep making forward progress faster than the idle limit.
        let (mut tx, mut rx) = tokio::io::duplex(64);
        let payload = b"trickled-snapshot-payload-data".to_vec();
        let expected = payload.clone();
        let writer = tokio::spawn(async move {
            let len = (payload.len() as u32).to_be_bytes();
            tx.write_all(&len).await.unwrap();
            tx.flush().await.unwrap();
            for chunk in payload.chunks(5) {
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                tx.write_all(chunk).await.unwrap();
                tx.flush().await.unwrap();
            }
        });
        let mut reader = FrameReader::new();
        let got = reader
            .read_frame_idle_timeout(&mut rx, std::time::Duration::from_millis(80))
            .await
            .expect("trickled progress must reset idle timeout");
        writer.await.unwrap();
        assert_eq!(got, expected);
    }
}

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use futures::StreamExt as _;
use tokio::io::AsyncReadExt as _;
use zeronium_rpc::{RpcClient, RpcError, methods};

pub struct PushPlan {
    pub chunk_raw: usize,
    pub pipeline: usize,
    pub chunk_timeout: Duration,
    pub commit_timeout: Duration,
}

pub const DIRECT: PushPlan = PushPlan {
    chunk_raw: 768 * 1024,
    pipeline: 6,
    chunk_timeout: Duration::from_secs(60),
    commit_timeout: Duration::from_secs(15 * 60),
};

#[derive(Debug)]
pub struct PushError {
    pub permanent: bool,
    pub link_suspect: bool,
    pub message: String,
}

impl PushError {
    fn permanent(message: String) -> Self {
        Self {
            permanent: true,
            link_suspect: false,
            message,
        }
    }

    fn transient(message: String) -> Self {
        Self {
            permanent: false,
            link_suspect: true,
            message,
        }
    }
}

impl std::fmt::Display for PushError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

async fn read_up_to(file: &mut tokio::fs::File, want: usize) -> std::io::Result<Vec<u8>> {
    let mut buf = vec![0u8; want];
    let mut filled = 0;
    while filled < want {
        let n = file.read(&mut buf[filled..]).await?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    buf.truncate(filled);
    Ok(buf)
}

pub async fn push_file(
    client: &Arc<RpcClient>,
    upload_id: &str,
    source: &Path,
    file_name: &str,
    plan: &PushPlan,
    mut progress: impl FnMut(u64, u64),
) -> Result<String, PushError> {
    let chunk_raw = plan.chunk_raw / 3 * 3;
    let mut file = tokio::fs::File::open(source)
        .await
        .map_err(|e| PushError::permanent(format!("staged attachment missing: {e}")))?;
    let total = file
        .metadata()
        .await
        .map_err(|e| PushError::permanent(format!("staged attachment unreadable: {e}")))?
        .len();
    progress(0, total);
    let mut seq = 0u64;
    let mut read = 0u64;
    let mut sent = 0u64;
    let mut in_flight = futures::stream::FuturesUnordered::new();
    loop {
        while in_flight.len() < plan.pipeline.max(1) && (read < total || seq == 0) {
            let bytes = read_up_to(&mut file, chunk_raw)
                .await
                .map_err(|e| PushError::permanent(format!("staged attachment unreadable: {e}")))?;
            if bytes.is_empty() && seq > 0 {
                read = total;
                break;
            }
            read += bytes.len() as u64;
            let raw_len = bytes.len() as u64;
            let params = serde_json::json!({
                "uploadId": upload_id,
                "seq": seq,
                "data": base64::engine::general_purpose::STANDARD.encode(&bytes),
            });
            seq += 1;
            let client = client.clone();
            let timeout = plan.chunk_timeout;
            in_flight.push(async move {
                match tokio::time::timeout(timeout, client.call(methods::UPLOAD_CHUNK, params))
                    .await
                {
                    Err(_) => Err(PushError::transient(
                        "chunk push timed out; peer link suspect".into(),
                    )),
                    Ok(Err(RpcError::Failed(err))) => {
                        Err(PushError::permanent(format!("host refused chunk: {err}")))
                    }
                    Ok(Err(err)) => Err(PushError::transient(format!("chunk push failed: {err}"))),
                    Ok(Ok(_)) => Ok(raw_len),
                }
            });
            if read >= total {
                break;
            }
        }
        match in_flight.next().await {
            Some(Ok(chunk)) => {
                sent = sent.saturating_add(chunk).min(total);
                progress(sent, total);
            }
            Some(Err(err)) => return Err(err),
            None => break,
        }
    }
    let params = serde_json::json!({ "uploadId": upload_id, "fileName": file_name });
    let committed = match tokio::time::timeout(
        plan.commit_timeout,
        client.call(methods::UPLOAD_COMMIT, params),
    )
    .await
    {
        Err(_) => {
            return Err(PushError::transient(
                "commit timed out; peer link suspect".into(),
            ));
        }
        Ok(Err(RpcError::Failed(err))) => {
            return Err(PushError::permanent(format!("host refused commit: {err}")));
        }
        Ok(Err(err)) => return Err(PushError::transient(format!("commit failed: {err}"))),
        Ok(Ok(value)) => value,
    };
    committed["path"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| PushError::permanent("host's commit returned no path".into()))
}

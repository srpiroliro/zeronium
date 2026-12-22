use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use zeronium_proto::CheckoutChangeRequestStatus;
use zeronium_rpc::{LinkCache, RpcError, methods};

use super::b64;
use crate::client::ClientInner;
use crate::error::{ClientError, Result};
use crate::rpc::ProgressFn;
use crate::lock;

const CALL_TIMEOUT: Duration = Duration::from_secs(30);
const UPLOAD_SLICE_BYTES: usize = 510_000;
const UPLOAD_PARALLEL: usize = 3;
const READ_ATTACHMENT_PIPELINE: usize = 8;
const READ_ATTACHMENT_MAX_CHUNKS: usize = 1000;
const WATCH_RETRY_MIN: Duration = Duration::from_millis(500);

pub(crate) fn deadline(method: &str) -> Duration {
    match method {
        methods::CREATE_WORKTREE => Duration::from_secs(120),
        methods::LIST_MODELS => Duration::from_secs(100),
        methods::UPLOAD_COMMIT => Duration::from_secs(150),
        _ => CALL_TIMEOUT,
    }
}

fn map_rpc(device_id: &str, method: &str, err: RpcError) -> ClientError {
    match err {
        RpcError::UnknownMethod(m) => ClientError::Unsupported(format!("{m} on {device_id}")),
        RpcError::BadParams(m) | RpcError::Failed(m) | RpcError::Capability(m) => {
            ClientError::HostError(format!("{method}: {m}"))
        }
        RpcError::Transport(m) => ClientError::HostUnavailable(format!("{device_id}: {m}")),
        RpcError::Closed => ClientError::HostUnavailable(format!("{device_id}: connection closed")),
    }
}

pub(crate) struct Relay {
    links: Arc<LinkCache>,
    watches: Mutex<HashMap<WatchKey, CancellationToken>>,
    alive: tokio::sync::watch::Sender<u64>,
    unsupported: Mutex<HashSet<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct WatchKey {
    pub device_id: String,
    pub cwd: String,
    pub branch: String,
}

impl Relay {
    pub(crate) async fn voice_transport(
        &self,
        device_id: &str,
    ) -> Result<Arc<zeronium_voice_session::RpcTransport>> {
        let client = self
            .links
            .client(device_id)
            .await
            .map_err(|e| map_rpc(device_id, methods::VOICE_CAPABILITIES_V2, e))?;
        Ok(Arc::new(zeronium_voice_session::RpcTransport {
            client,
            host: device_id.into(),
        }))
    }

    pub(crate) fn from_peer_node(node: zeronium_peer::PeerNode) -> Self {
        let links = {
            let _runtime = crate::runtime::handle().enter();
            LinkCache::from_peer_node(node)
        };
        Self {
            links,
            watches: Mutex::new(HashMap::new()),
            alive: tokio::sync::watch::Sender::new(0),
            unsupported: Mutex::new(HashSet::new()),
        }
    }

    pub(crate) fn release(&self) {
        self.stop_watches();
        self.links.close_all();
    }

    pub(crate) fn shutdown(&self) {
        self.links.disconnect_all();
        for (_, token) in lock(&self.watches).drain() {
            token.cancel();
        }
    }

    pub(crate) fn peer_alive(&self, device_id: &str) {
        self.links.reset_cooldown(device_id);
        self.alive.send_modify(|beats| *beats = beats.wrapping_add(1));
    }

    pub(crate) async fn call(&self, device_id: &str, method: &str, params: Value) -> Result<Value> {
        let timeout = deadline(method);
        for attempt in 0..2 {
            let client = self
                .links
                .client(device_id)
                .await
                .map_err(|e| map_rpc(device_id, method, e))?;
            match tokio::time::timeout(timeout, client.call(method, params.clone())).await {
                Ok(Ok(value)) => return Ok(value),
                Ok(Err(err @ (RpcError::Closed | RpcError::Transport(_)))) => {
                    self.links.invalidate(device_id);
                    if attempt == 1 {
                        return Err(map_rpc(device_id, method, err));
                    }
                }
                Ok(Err(err)) => return Err(map_rpc(device_id, method, err)),
                Err(_) => {
                    self.links.invalidate(device_id);
                    return Err(ClientError::HostUnavailable(format!(
                        "{method} on {device_id} timed out"
                    )));
                }
            }
        }
        unreachable!("the second attempt always returns")
    }

    pub(crate) async fn subscribe(
        &self,
        device_id: &str,
        method: &str,
        params: Value,
    ) -> Result<zeronium_rpc::RpcSubscription> {
        let client = self
            .links
            .client(device_id)
            .await
            .map_err(|e| map_rpc(device_id, method, e))?;
        match tokio::time::timeout(CALL_TIMEOUT, client.subscribe_checked(method, params)).await {
            Ok(Ok(subscription)) => Ok(subscription),
            Ok(Err(err)) => {
                if matches!(err, RpcError::Closed | RpcError::Transport(_)) {
                    self.links.invalidate(device_id);
                }
                Err(map_rpc(device_id, method, err))
            }
            Err(_) => {
                self.links.invalidate(device_id);
                Err(ClientError::HostUnavailable(format!(
                    "{method} on {device_id} timed out"
                )))
            }
        }
    }

    pub(crate) async fn upload(
        &self,
        device_id: &str,
        upload_id: &str,
        file_name: &str,
        data: &[u8],
        progress: Option<ProgressFn>,
    ) -> Result<String> {
        let slices: Vec<&[u8]> = if data.is_empty() {
            vec![&[][..]]
        } else {
            data.chunks(UPLOAD_SLICE_BYTES).collect()
        };
        let total = slices.len();
        let done = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let report = |done: usize| {
            if let Some(progress) = &progress {
                progress((done as f64 / total as f64).min(0.99));
            }
        };
        report(0);
        let mut next = 0usize;
        while next < total {
            let batch: Vec<(usize, &[u8])> = slices
                .iter()
                .enumerate()
                .skip(next)
                .take(UPLOAD_PARALLEL)
                .map(|(i, s)| (i, *s))
                .collect();
            next += batch.len();
            let calls = batch.into_iter().map(|(seq, slice)| {
                let done = done.clone();
                let report = &report;
                async move {
                    let params =
                        json!({ "uploadId": upload_id, "seq": seq, "data": b64::encode(slice) });
                    let mut last = None;
                    for attempt in 0..3u64 {
                        if attempt > 0 {
                            tokio::time::sleep(Duration::from_millis(
                                50 * attempt * (seq as u64 + 1),
                            ))
                            .await;
                        }
                        match self
                            .call(device_id, methods::UPLOAD_CHUNK, params.clone())
                            .await
                        {
                            Ok(_) => {
                                let now =
                                    done.fetch_add(1, std::sync::atomic::Ordering::AcqRel) + 1;
                                report(now);
                                return Ok(());
                            }
                            Err(
                                err @ (ClientError::Unsupported(_) | ClientError::HostError(_)),
                            ) => return Err(err),
                            Err(err) => last = Some(err),
                        }
                    }
                    Err(last.unwrap_or(ClientError::HostUnavailable(device_id.to_owned())))
                }
            });
            for result in futures::future::join_all(calls).await {
                result?;
            }
        }
        let reply = self
            .call(
                device_id,
                methods::UPLOAD_COMMIT,
                json!({ "uploadId": upload_id, "fileName": file_name }),
            )
            .await?;
        if let Some(progress) = &progress {
            progress(1.0);
        }
        reply
            .get("path")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| ClientError::HostError("UploadCommit returned no path".into()))
    }

    pub(crate) async fn read_attachment(&self, device_id: &str, path: &str) -> Result<Vec<u8>> {
        use futures::StreamExt as _;
        use futures::stream::FuturesOrdered;

        let mut out = Vec::new();
        // Fetch chunk 0 first: small attachments finish in 1 RTT, and larger ones reveal
        // the server's exact chunk stride (`nextOffset`) for speculative pipelining.
        let first = self
            .call(
                device_id,
                methods::READ_ATTACHMENT_CHUNK,
                json!({ "path": path, "offset": 0u64 }),
            )
            .await?;
        let first_data = first.get("data").and_then(Value::as_str).unwrap_or_default();
        out.extend(
            b64::decode(first_data)
                .ok_or_else(|| ClientError::HostError("bad attachment chunk".into()))?,
        );
        if first.get("done").and_then(Value::as_bool).unwrap_or(true) {
            return Ok(out);
        }
        let step = first
            .get("nextOffset")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        if step == 0 {
            return Err(ClientError::HostError(
                "attachment read made no progress".into(),
            ));
        }

        let mut expected_offset = step;
        let mut next_request_offset = step;
        let mut chunks_received: usize = 1;
        let mut in_flight = FuturesOrdered::new();

        while chunks_received < READ_ATTACHMENT_MAX_CHUNKS {
            while in_flight.len() < READ_ATTACHMENT_PIPELINE
                && chunks_received + in_flight.len() < READ_ATTACHMENT_MAX_CHUNKS
            {
                let req_offset = next_request_offset;
                next_request_offset = next_request_offset.saturating_add(step);
                in_flight.push_back(async move {
                    let reply = self
                        .call(
                            device_id,
                            methods::READ_ATTACHMENT_CHUNK,
                            json!({ "path": path, "offset": req_offset }),
                        )
                        .await;
                    (req_offset, reply)
                });
            }

            let Some((req_offset, reply_res)) = in_flight.next().await else {
                break;
            };
            let reply = reply_res?;
            chunks_received += 1;
            let data = reply.get("data").and_then(Value::as_str).unwrap_or_default();
            out.extend(
                b64::decode(data)
                    .ok_or_else(|| ClientError::HostError("bad attachment chunk".into()))?,
            );
            if reply.get("done").and_then(Value::as_bool).unwrap_or(true) {
                return Ok(out);
            }
            let next = reply
                .get("nextOffset")
                .and_then(Value::as_u64)
                .unwrap_or(expected_offset);
            if next <= expected_offset {
                return Err(ClientError::HostError(
                    "attachment read made no progress".into(),
                ));
            }
            expected_offset = next;
            if next != req_offset.saturating_add(step) {
                // Server returned a non-uniform stride; discard misaligned speculative reads
                // and continue cleanly from the exact offset it reported.
                in_flight.clear();
                next_request_offset = next;
            }
        }
        Err(ClientError::HostError("attachment too large".into()))
    }

    /// A project's picture from its own folder on its device: the first of
    /// [`zeronium_proto::PROJECT_ARTWORK_PATHS`] there, as desktop finds it. `None`
    /// when the folder has none of them; an error when the device can't be asked.
    pub(crate) async fn project_artwork(&self, device_id: &str, space_id: &str) -> Result<Option<Vec<u8>>> {
        for path in zeronium_proto::PROJECT_ARTWORK_PATHS {
            let params = json!({ "spaceId": space_id, "path": path });
            let file = match self.call(device_id, methods::READ_WORKSPACE_FILE, params).await {
                Ok(file) => file,
                Err(ClientError::HostError(_)) => continue,
                Err(ClientError::Unsupported(_)) => return Ok(None),
                Err(error) => return Err(error),
            };
            let size = file.get("size").and_then(Value::as_u64).unwrap_or(0);
            let checkout = file.get("checkoutId").and_then(Value::as_str).unwrap_or_default();
            if size == 0 || size > zeronium_proto::PROJECT_ARTWORK_MAX_BYTES || checkout.is_empty() {
                continue;
            }
            match self.read_workspace_image(device_id, space_id, path, checkout).await {
                Ok(bytes) => return Ok(Some(bytes)),
                Err(ClientError::HostError(_)) => continue,
                Err(error) => return Err(error),
            }
        }
        Ok(None)
    }

    async fn read_workspace_image(
        &self,
        device_id: &str,
        space_id: &str,
        path: &str,
        checkout: &str,
    ) -> Result<Vec<u8>> {
        let max = zeronium_proto::PROJECT_ARTWORK_MAX_BYTES as usize;
        let mut out = Vec::new();
        let mut offset = 0usize;
        let mut hash: Option<String> = None;
        for _ in 0..=max / zeronium_proto::WORKSPACE_IMAGE_CHUNK_BYTES + 1 {
            let params = json!({
                "spaceId": space_id,
                "path": path,
                "expectedCheckoutId": checkout,
                "offset": offset,
                "expectedContentHash": hash,
            });
            let reply = self.call(device_id, methods::READ_WORKSPACE_IMAGE, params).await?;
            let chunk: zeronium_proto::WorkspaceImageChunk = serde_json::from_value(reply)
                .map_err(|e| ClientError::HostError(format!("bad image chunk: {e}")))?;
            if chunk.size > max || hash.as_ref().is_some_and(|h| *h != chunk.content_hash) {
                return Err(ClientError::HostError("the picture changed or is too big".into()));
            }
            hash = Some(chunk.content_hash);
            out.extend(
                b64::decode(&chunk.data)
                    .ok_or_else(|| ClientError::HostError("bad image chunk".into()))?,
            );
            if chunk.done {
                return Ok(out);
            }
            if chunk.next_offset <= offset {
                return Err(ClientError::HostError("image read made no progress".into()));
            }
            offset = chunk.next_offset;
        }
        Err(ClientError::HostError("picture too large".into()))
    }

    pub(crate) fn clear_unsupported(&self) {
        lock(&self.unsupported).clear();
    }

    pub(crate) fn reconcile_watches(&self, inner: &Arc<ClientInner>, targets: HashSet<WatchKey>) {
        let unsupported = lock(&self.unsupported).clone();
        let mut watches = lock(&self.watches);
        watches.retain(|key, token| {
            let keep = targets.contains(key) && !unsupported.contains(&key.device_id);
            if !keep {
                token.cancel();
            }
            keep
        });
        for key in targets {
            if watches.contains_key(&key) || unsupported.contains(&key.device_id) {
                continue;
            }
            let token = CancellationToken::new();
            watches.insert(key.clone(), token.clone());
            spawn_watch(Arc::downgrade(inner), key, token);
        }
    }

    pub(crate) fn stop_watches(&self) {
        for (_, token) in lock(&self.watches).drain() {
            token.cancel();
        }
    }
}

const WATCH_RETRY_MAX: Duration = Duration::from_secs(120);

fn next_watch_retry(wait: Duration) -> Duration {
    (wait * 2).min(WATCH_RETRY_MAX)
}

fn spawn_watch(weak: Weak<ClientInner>, key: WatchKey, cancel: CancellationToken) {
    crate::runtime::shared().spawn(async move {
        let mut backoff = WATCH_RETRY_MIN;
        loop {
            if cancel.is_cancelled() {
                return;
            }
            let Some(inner) = weak.upgrade() else { return };
            let Some(live) = inner.live() else { return };
            let links = live.relay.links.clone();
            let mut alive = live.relay.alive.subscribe();
            let fresh = inner.presence_fresh(&key.device_id);
            drop(inner);
            if !fresh {
                tokio::select! {
                    _ = cancel.cancelled() => return,
                    _ = alive.changed() => backoff = WATCH_RETRY_MIN,
                }
                continue;
            }
            let result = async {
                let client = links.client(&key.device_id).await?;
                client
                    .subscribe_checked(
                        methods::WATCH_CHECKOUT_CHANGE_REQUEST,
                        json!({ "cwd": key.cwd, "branch": key.branch }),
                    )
                    .await
            };
            let subscription = tokio::select! {
                _ = cancel.cancelled() => return,
                result = result => result,
            };
            match subscription {
                Ok(mut stream) => loop {
                    let item = tokio::select! {
                        _ = cancel.cancelled() => return,
                        item = stream.recv() => item,
                    };
                    let Some(item) = item else { break };
                    let Ok(status) = serde_json::from_value::<CheckoutChangeRequestStatus>(item)
                    else {
                        continue;
                    };
                    if status.device_id != key.device_id || status.cwd != key.cwd {
                        continue;
                    }
                    backoff = WATCH_RETRY_MIN;
                    let Some(inner) = weak.upgrade() else { return };
                    inner.workspace.put_change_request(status);
                    inner.recompute_workspace();
                },
                Err(RpcError::UnknownMethod(_)) => {
                    if let Some(inner) = weak.upgrade()
                        && let Some(live) = inner.live()
                    {
                        lock(&live.relay.unsupported).insert(key.device_id.clone());
                    }
                    return;
                }
                Err(RpcError::Closed | RpcError::Transport(_)) => links.invalidate(&key.device_id),
                Err(_) => {}
            }
            tokio::select! {
                _ = cancel.cancelled() => return,
                _ = tokio::time::sleep(backoff) => {}
                _ = alive.changed() => backoff = WATCH_RETRY_MIN / 2,
            }
            backoff = next_watch_retry(backoff);
        }
    });
}

#[cfg(test)]
mod watch_retry_tests {
    use super::*;

    #[test]
    fn a_host_thats_away_is_retried_ever_more_slowly() {
        let mut wait = Duration::from_millis(500);
        let mut waits = Vec::new();
        for _ in 0..10 {
            wait = next_watch_retry(wait);
            waits.push(wait);
        }
        assert_eq!(waits[0], Duration::from_secs(1));
        assert_eq!(*waits.last().unwrap(), WATCH_RETRY_MAX);
        assert!(waits.windows(2).all(|pair| pair[0] <= pair[1]));
    }
}

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use zeronium_doc::SessionDoc;
use zeronium_sync::DocsStore;

use crate::lock;

pub(crate) const CHAT2_DOC_EPOCH: u32 = 2;
const SAVE_INTERVAL: Duration = Duration::from_secs(1);
const DELTA_ROW_LIMIT: usize = 64;
const DELTA_BYTE_LIMIT: usize = 2 * 1024 * 1024;

pub(crate) struct LocalDoc {
    pub doc: SessionDoc,
    pub had_content: bool,
}

pub(crate) fn load_local(store: &DocsStore, chat_id: &str) -> LocalDoc {
    let mut had_content = false;
    let raw = match store.load_loro_doc_with_cursor(chat_id) {
        Ok(Some((doc, _stored_cursor, epoch, _bytes))) if epoch >= CHAT2_DOC_EPOCH => {
            had_content = true;
            doc
        }
        Ok(_) => loro::LoroDoc::new(),
        Err(err) => {
            tracing::warn!(chat = %chat_id, error = %err, "chat snapshot load failed; starting fresh");
            loro::LoroDoc::new()
        }
    };
    LocalDoc {
        doc: SessionDoc::from_doc(raw),
        had_content,
    }
}

struct DeltaState {
    base: u64,
    saved_vv: loro::VersionVector,
    bytes: usize,
    rows: usize,
}

pub(crate) struct Persister {
    doc: Mutex<Weak<SessionDoc>>,
    store: Arc<DocsStore>,
    chat_id: String,
    generation: AtomicU64,
    saved: AtomicU64,
    snapshot_bytes: AtomicUsize,
    urgent: AtomicBool,
    delta: Mutex<Option<DeltaState>>,
    write: Mutex<()>,
    wake: Arc<Notify>,
    #[cfg(test)]
    delta_writes: AtomicUsize,
    #[cfg(test)]
    base_writes: AtomicUsize,
}

impl Persister {
    pub(crate) fn new(doc: &Arc<SessionDoc>, store: Arc<DocsStore>, chat_id: &str) -> Arc<Self> {
        let adopted = store.adopt_loaded_base(chat_id).filter(|loaded| {
            loaded.epoch == CHAT2_DOC_EPOCH && doc.doc().oplog_vv().includes_vv(&loaded.version)
        });
        Arc::new(Self {
            doc: Mutex::new(Arc::downgrade(doc)),
            store,
            chat_id: chat_id.to_owned(),
            generation: AtomicU64::new(0),
            saved: AtomicU64::new(0),
            snapshot_bytes: AtomicUsize::new(adopted.as_ref().map_or(0, |l| l.base_bytes)),
            urgent: AtomicBool::new(false),
            delta: Mutex::new(adopted.map(|loaded| DeltaState {
                base: loaded.token,
                saved_vv: loaded.version,
                bytes: loaded.delta_bytes,
                rows: loaded.delta_rows,
            })),
            write: Mutex::new(()),
            wake: Arc::new(Notify::new()),
            #[cfg(test)]
            delta_writes: AtomicUsize::new(0),
            #[cfg(test)]
            base_writes: AtomicUsize::new(0),
        })
    }

    pub(crate) fn replace_doc(&self, doc: &Arc<SessionDoc>) {
        let _serial = lock(&self.write);
        *lock(&self.doc) = Arc::downgrade(doc);
        *lock(&self.delta) = None;
    }

    pub(crate) fn start(self: &Arc<Self>, cancel: CancellationToken) {
        let weak = Arc::downgrade(self);
        let wake = self.wake.clone();
        crate::runtime::shared().spawn(async move {
            loop {
                let notified = wake.notified();
                tokio::select! {
                    _ = cancel.cancelled() => {
                        if let Some(this) = weak.upgrade() {
                            let _ = tokio::task::spawn_blocking(move || this.flush()).await;
                        }
                        return;
                    }
                    _ = notified => {}
                }
                let Some(this) = weak.upgrade() else { return };
                if !this.urgent.swap(false, Ordering::AcqRel) {
                    drop(this);
                    tokio::time::sleep(SAVE_INTERVAL).await;
                    let Some(again) = weak.upgrade() else { return };
                    let _ = tokio::task::spawn_blocking(move || again.flush()).await;
                } else {
                    let _ = tokio::task::spawn_blocking(move || this.flush()).await;
                }
            }
        });
    }

    pub(crate) fn dirty(&self, urgent: bool) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        if urgent {
            self.urgent.store(true, Ordering::Release);
        }
        self.wake.notify_one();
    }

    pub(crate) fn flush(&self) {
        self.flush_with(false);
    }

    fn flush_with(&self, compact: bool) {
        let _serial = lock(&self.write);
        let mut delta = lock(&self.delta);
        let generation = self.generation.load(Ordering::Acquire);
        let folds_deltas = compact && delta.as_ref().is_some_and(|s| s.rows > 0);
        if generation == self.saved.load(Ordering::Acquire) && !folds_deltas {
            return;
        }
        let Some(doc) = lock(&self.doc).upgrade() else {
            return;
        };
        let (version, frontiers) = doc.version_and_frontiers();
        if !compact
            && let Some(state) = delta.as_mut()
            && state.rows < DELTA_ROW_LIMIT
            && state.bytes < DELTA_BYTE_LIMIT
        {
            match doc.export(loro::ExportMode::updates(&state.saved_vv)) {
                Ok(bytes) => {
                    match self
                        .store
                        .append_snapshot_delta(&self.chat_id, state.base, &bytes, 0)
                    {
                        Ok(true) => {
                            #[cfg(test)]
                            self.delta_writes.fetch_add(1, Ordering::Relaxed);
                            state.saved_vv = version;
                            state.bytes += bytes.len();
                            state.rows += 1;
                            self.saved.store(generation, Ordering::Release);
                            return;
                        }
                        Ok(false) => {}
                        Err(err) => {
                            tracing::warn!(chat = %self.chat_id, error = %err, "chat snapshot delta save failed");
                            return;
                        }
                    }
                }
                Err(err) => {
                    tracing::debug!(chat = %self.chat_id, error = %err, "chat delta export failed; folding to base snapshot");
                }
            }
        }

        let prev_snapshot_bytes = self.snapshot_bytes.load(Ordering::Relaxed);
        let exported = if prev_snapshot_bytes >= zeronium_doc::COMPACT_LOG_BYTES {
            doc.export_compacted_snapshot_at(&frontiers)
        } else {
            doc.export_snapshot().map(|bytes| {
                if bytes.len() >= zeronium_doc::COMPACT_LOG_BYTES {
                    match doc.export_compacted_snapshot_at(&frontiers) {
                        Ok(compacted) if compacted.len() < bytes.len() => compacted,
                        _ => bytes,
                    }
                } else {
                    bytes
                }
            })
        };
        let bytes = match exported {
            Ok(bytes) => bytes,
            Err(err) => {
                tracing::warn!(chat = %self.chat_id, error = %err, "chat snapshot export failed");
                return;
            }
        };
        match self
            .store
            .save_base_snapshot(&self.chat_id, &bytes, 0, CHAT2_DOC_EPOCH)
        {
            Ok(base) => {
                #[cfg(test)]
                self.base_writes.fetch_add(1, Ordering::Relaxed);
                self.snapshot_bytes.store(bytes.len(), Ordering::Relaxed);
                *delta = Some(DeltaState {
                    base,
                    saved_vv: version,
                    bytes: 0,
                    rows: 0,
                });
                self.saved.store(generation, Ordering::Release);
            }
            Err(err) => {
                tracing::warn!(chat = %self.chat_id, error = %err, "chat snapshot save failed")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeronium_doc::{MessagePart, MessageRole, MessageStatus, SessionMessageEntry};

    fn entry(id: &str, text: &str) -> SessionMessageEntry {
        SessionMessageEntry {
            id: id.into(),
            role: MessageRole::User,
            parts: vec![MessagePart::Text {
                id: format!("{id}-t"),
                text: text.into(),
            }],
            created_at: 1,
            device_id: "phone".into(),
            status: Some(MessageStatus::Complete),
            continuation_of: None,
            duration_ms: None,
        }
    }

    #[test]
    fn incremental_deltas_persist_reload_adopt_and_fold_to_base() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(DocsStore::open(dir.path()).unwrap());
        let doc = Arc::new(SessionDoc::init("c1").unwrap());
        let persister = Persister::new(&doc, store.clone(), "c1");

        // Initial flush writes a base snapshot.
        doc.push_message(&entry("m0", "hello")).unwrap();
        persister.dirty(true);
        persister.flush();
        assert_eq!(persister.base_writes.load(Ordering::Relaxed), 1);
        assert_eq!(persister.delta_writes.load(Ordering::Relaxed), 0);

        // Next 10 flushes append incremental deltas without rewriting base.
        for i in 1..=10 {
            doc.push_message(&entry(&format!("m{i}"), &format!("msg {i}")))
                .unwrap();
            persister.dirty(false);
            persister.flush();
        }
        assert_eq!(persister.base_writes.load(Ordering::Relaxed), 1);
        assert_eq!(persister.delta_writes.load(Ordering::Relaxed), 10);
        assert_eq!(store.snapshot_delta_stats("c1").unwrap().0, 10);

        // Reload via load_local (zero double-decode) sees all 11 messages.
        let loaded = load_local(&store, "c1");
        assert!(loaded.had_content);
        assert_eq!(loaded.doc.read_entries().unwrap().len(), 11);

        // New Persister adopts loaded base and continues appending deltas until folding at DELTA_ROW_LIMIT.
        let reloaded_doc = Arc::new(loaded.doc);
        let persister2 = Persister::new(&reloaded_doc, store.clone(), "c1");
        for i in 11..=70 {
            reloaded_doc
                .push_message(&entry(&format!("m{i}"), &format!("msg {i}")))
                .unwrap();
            persister2.dirty(false);
            persister2.flush();
        }
        assert!(
            persister2.base_writes.load(Ordering::Relaxed) >= 1,
            "crossing DELTA_ROW_LIMIT must fold back into a base snapshot"
        );
        assert!(
            store.snapshot_delta_stats("c1").unwrap().0 < DELTA_ROW_LIMIT as u64,
            "delta table should stay bounded after fold"
        );

        let final_loaded = load_local(&store, "c1");
        assert!(final_loaded.had_content);
        let entries = final_loaded.doc.read_entries().unwrap();
        assert_eq!(entries.len(), 71);
        assert_eq!(entries[0].id, "m0");
        assert_eq!(entries[70].id, "m70");
    }
}

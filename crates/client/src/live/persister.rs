use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use zeronium_doc::SessionDoc;
use zeronium_sync::DocsStore;

use crate::lock;

pub(crate) const CHAT2_DOC_EPOCH: u32 = 2;

/// How long remote changes (a streaming reply) wait before the chat's
/// snapshot is written. Each save exports and rewrites the whole doc, so a
/// streaming chat saved every second burned disk and CPU for nothing: what
/// isn't saved yet comes back from the host as a delta on the next open.
/// Local writes (sends, answers) are urgent and save at once; turn end,
/// backgrounding and closing the room flush too.
fn save_interval() -> Duration {
    if cfg!(test) {
        return Duration::from_millis(400);
    }
    crate::energy::pick(Duration::from_secs(5), Duration::from_secs(10))
}

pub(crate) struct LocalDoc {
    pub doc: SessionDoc,
    pub had_content: bool,
}

pub(crate) fn load_local(store: &DocsStore, chat_id: &str) -> LocalDoc {
    let raw = loro::LoroDoc::new();
    let mut had_content = false;
    match store.load_snapshot_with_cursor(chat_id) {
        Ok(Some((bytes, _stored_cursor, epoch))) if epoch >= CHAT2_DOC_EPOCH => {
            match raw.import(&bytes) {
                Ok(_) => {
                    had_content = true;
                }
                Err(err) => {
                    tracing::warn!(chat = %chat_id, error = %err, "chat snapshot unreadable; starting fresh")
                }
            }
        }
        Ok(_) => {}
        Err(err) => tracing::warn!(chat = %chat_id, error = %err, "chat snapshot load failed"),
    }
    LocalDoc {
        doc: SessionDoc::from_doc(raw),
        had_content,
    }
}

pub(crate) struct Persister {
    doc: Weak<SessionDoc>,
    store: Arc<DocsStore>,
    chat_id: String,
    generation: AtomicU64,
    saved: AtomicU64,
    urgent: AtomicBool,
    write: Mutex<()>,
    wake: Arc<Notify>,
    urgent_wake: Arc<Notify>,
}

impl Persister {
    pub(crate) fn new(doc: &Arc<SessionDoc>, store: Arc<DocsStore>, chat_id: &str) -> Arc<Self> {
        Arc::new(Self {
            doc: Arc::downgrade(doc),
            store,
            chat_id: chat_id.to_owned(),
            generation: AtomicU64::new(0),
            saved: AtomicU64::new(0),
            urgent: AtomicBool::new(false),
            write: Mutex::new(()),
            wake: Arc::new(Notify::new()),
            urgent_wake: Arc::new(Notify::new()),
        })
    }

    pub(crate) fn start(self: &Arc<Self>, cancel: CancellationToken) {
        let weak = Arc::downgrade(self);
        let wake = self.wake.clone();
        let urgent_wake = self.urgent_wake.clone();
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
                    // Remote changes batch up; a local write or a flush
                    // request cuts the wait short.
                    tokio::select! {
                        _ = cancel.cancelled() => {}
                        _ = tokio::time::sleep(save_interval()) => {}
                        _ = urgent_wake.notified() => {}
                    }
                    let Some(again) = weak.upgrade() else { return };
                    again.urgent.store(false, Ordering::Release);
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
            self.urgent_wake.notify_one();
        }
        self.wake.notify_one();
    }

    /// Save what's pending now instead of at the end of the batching window
    /// (a turn ended, the app is leaving): no-op when everything is saved.
    pub(crate) fn request_flush(&self) {
        if self.generation.load(Ordering::Acquire) == self.saved.load(Ordering::Acquire) {
            return;
        }
        self.urgent.store(true, Ordering::Release);
        self.urgent_wake.notify_one();
        self.wake.notify_one();
    }

    #[cfg(test)]
    fn unsaved(&self) -> bool {
        self.generation.load(Ordering::Acquire) != self.saved.load(Ordering::Acquire)
    }

    pub(crate) fn flush(&self) {
        let _serial = lock(&self.write);
        let generation = self.generation.load(Ordering::Acquire);
        if generation == self.saved.load(Ordering::Acquire) {
            return;
        }
        let Some(doc) = self.doc.upgrade() else {
            return;
        };
        let bytes = match doc.export_snapshot() {
            Ok(bytes) => bytes,
            Err(err) => {
                tracing::warn!(chat = %self.chat_id, error = %err, "chat snapshot export failed");
                return;
            }
        };
        match self.store.save_verified_snapshot_with_cursor(
            &self.chat_id,
            &bytes,
            0,
            CHAT2_DOC_EPOCH,
        ) {
            Ok(()) => {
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
    use std::time::Instant;

    use super::*;

    fn wait_for(what: &str, timeout: Duration, mut f: impl FnMut() -> bool) {
        let start = Instant::now();
        while !f() {
            assert!(start.elapsed() < timeout, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn rig() -> (Arc<SessionDoc>, Arc<Persister>, CancellationToken, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(DocsStore::open(dir.path()).unwrap());
        let doc = Arc::new(SessionDoc::init("c1").unwrap());
        let persister = Persister::new(&doc, store, "c1");
        let cancel = CancellationToken::new();
        persister.start(cancel.clone());
        (doc, persister, cancel, dir)
    }

    fn change(doc: &SessionDoc, n: usize) {
        doc.doc().get_text("probe").insert(0, &n.to_string()).unwrap();
        doc.doc().commit();
    }

    #[test]
    fn remote_changes_batch_up_and_local_writes_save_at_once() {
        let (doc, persister, _cancel, _dir) = rig();
        // A streaming reply: many remote changes, one save at the window's end.
        for n in 0..20 {
            change(&doc, n);
            persister.dirty(false);
        }
        std::thread::sleep(save_interval() / 4);
        assert!(persister.unsaved(), "remote changes wait for the window");
        wait_for("batched save", save_interval() * 3, || !persister.unsaved());

        // A send can't wait: it saves straight away, even mid-window.
        change(&doc, 100);
        persister.dirty(false);
        std::thread::sleep(Duration::from_millis(20));
        change(&doc, 101);
        persister.dirty(true);
        wait_for("urgent save", save_interval() / 2, || !persister.unsaved());
    }

    #[test]
    fn a_flush_request_cuts_the_window_short_and_cancel_flushes() {
        let (doc, persister, cancel, _dir) = rig();
        change(&doc, 1);
        persister.dirty(false);
        std::thread::sleep(Duration::from_millis(20));
        persister.request_flush();
        wait_for("requested flush", save_interval() / 2, || !persister.unsaved());

        change(&doc, 2);
        persister.dirty(false);
        cancel.cancel();
        wait_for("flush on close", save_interval() / 2, || !persister.unsaved());
    }
}

//! What the host has confirmed of a chat doc.
//!
//! A chat's doc stream only runs while someone needs it (see
//! `SessionCore::wants_room`). Local writes (sends, answers, queue edits) must
//! reach the host before the stream may stop, and a write on a QUIC stream
//! only means "buffered", not "delivered". So the client tracks the version
//! the *host* reports — its handshake version vector and the version it
//! stamps on every delta it sends — and treats a write as delivered only once
//! that version includes it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use loro::VersionVector;
use tokio::sync::Notify;

use crate::lock;

pub(crate) struct DocSync {
    confirmed: Mutex<Option<VersionVector>>,
    waiting: AtomicBool,
    wake: Arc<Notify>,
}

impl DocSync {
    /// `wake` is notified when the host confirms more while someone waits
    /// for delivery (`set_waiting(true)`).
    pub(crate) fn new(wake: Arc<Notify>) -> Arc<Self> {
        Arc::new(Self {
            confirmed: Mutex::new(None),
            waiting: AtomicBool::new(false),
            wake,
        })
    }

    /// The host reported it holds `vv`.
    pub(crate) fn confirm(&self, vv: &VersionVector) {
        {
            let mut confirmed = lock(&self.confirmed);
            match confirmed.as_mut() {
                Some(known) if known.includes_vv(vv) => return,
                Some(known) => known.merge(vv),
                None => *confirmed = Some(vv.clone()),
            }
        }
        if self.waiting.load(Ordering::Acquire) {
            self.wake.notify_one();
        }
    }

    /// Whether the host has confirmed everything in `vv`.
    pub(crate) fn includes(&self, vv: &VersionVector) -> bool {
        lock(&self.confirmed)
            .as_ref()
            .is_some_and(|known| known.includes_vv(vv))
    }

    pub(crate) fn set_waiting(&self, waiting: bool) {
        self.waiting.store(waiting, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirms_merge_and_wake_only_while_waiting() {
        let a = loro::LoroDoc::new();
        a.set_peer_id(1).unwrap();
        a.get_text("t").insert(0, "hi").unwrap();
        a.commit();
        let wake = Arc::new(Notify::new());
        let sync = DocSync::new(wake.clone());
        let local = a.oplog_vv();
        assert!(!sync.includes(&local));
        sync.confirm(&VersionVector::new());
        assert!(!sync.includes(&local));
        sync.set_waiting(true);
        sync.confirm(&local);
        assert!(sync.includes(&local));
        let woke = futures_lite_poll(wake.notified());
        assert!(woke, "a confirmation while waiting wakes the keeper");
        a.get_text("t").insert(2, "!").unwrap();
        a.commit();
        assert!(!sync.includes(&a.oplog_vv()));
    }

    fn futures_lite_poll(fut: tokio::sync::futures::Notified<'_>) -> bool {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        rt.block_on(async {
            tokio::time::timeout(std::time::Duration::from_millis(50), fut)
                .await
                .is_ok()
        })
    }
}

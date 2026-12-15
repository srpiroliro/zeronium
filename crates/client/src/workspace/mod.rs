mod view;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use zeronium_doc::{RegistryDoc, WorkspaceState};
use zeronium_proto::{CheckoutChangeRequestStatus, SidebarPreferences};

pub(crate) use view::{DeriveContext, device_online};
pub use view::{
    DeviceView, FrontPage, PROJECT_COLOR_COUNT, ProjectRef, ProjectView, PullRequestGroups,
    SearchField, SearchHit, SectionView, SessionRow, WorkspaceSnapshot, project_color_index,
    relative_time_label,
};

use crate::{lock, read, write};

struct StateCache {
    generation: u64,
    state: Arc<WorkspaceState>,
    prefs: Option<SidebarPreferences>,
}

pub(crate) struct WorkspaceStore {
    doc: Arc<Mutex<RegistryDoc>>,
    presence: Mutex<HashMap<String, i64>>,
    change_requests: Mutex<Vec<CheckoutChangeRequestStatus>>,
    cache: Mutex<Option<StateCache>>,
    snapshot: RwLock<Arc<WorkspaceSnapshot>>,
    recompute: Mutex<()>,
    revision: AtomicU64,
    inputs_dirty: AtomicBool,
    last_doc_gen: AtomicU64,
    last_synced: AtomicBool,
    next_time_change_ms: AtomicI64,
}

impl WorkspaceStore {
    pub(crate) fn new(doc: RegistryDoc) -> Self {
        Self {
            doc: Arc::new(Mutex::new(doc)),
            presence: Mutex::new(HashMap::new()),
            change_requests: Mutex::new(Vec::new()),
            cache: Mutex::new(None),
            snapshot: RwLock::new(Arc::new(WorkspaceSnapshot::default())),
            recompute: Mutex::new(()),
            revision: AtomicU64::new(0),
            inputs_dirty: AtomicBool::new(true),
            last_doc_gen: AtomicU64::new(u64::MAX),
            last_synced: AtomicBool::new(false),
            next_time_change_ms: AtomicI64::new(0),
        }
    }

    #[allow(dead_code)]
    pub(crate) fn doc(&self) -> &Arc<Mutex<RegistryDoc>> {
        &self.doc
    }

    pub(crate) fn mutate<R>(&self, f: impl FnOnce(&mut RegistryDoc) -> R) -> R {
        f(&mut lock(&self.doc))
    }

    pub(crate) fn state(&self) -> (Arc<WorkspaceState>, Option<SidebarPreferences>) {
        let (state, prefs, _) = self.state_with_gen();
        (state, prefs)
    }

    fn state_with_gen(&self) -> (Arc<WorkspaceState>, Option<SidebarPreferences>, u64) {
        let doc = lock(&self.doc);
        let generation = doc.generation();
        let mut cache = lock(&self.cache);
        if let Some(cached) = cache.as_ref()
            && cached.generation == generation
        {
            return (cached.state.clone(), cached.prefs.clone(), generation);
        }
        let state = Arc::new(doc.read_all().unwrap_or_else(|err| {
            tracing::warn!(error = %err, "registry read failed");
            WorkspaceState {
                devices: vec![],
                spaces: vec![],
                chats: vec![],
                sessions: vec![],
            }
        }));
        let prefs = doc.sidebar_preferences();
        *cache = Some(StateCache {
            generation,
            state: state.clone(),
            prefs: prefs.clone(),
        });
        (state, prefs, generation)
    }

    pub(crate) fn chat(&self, chat_id: &str) -> Option<zeronium_proto::Chat> {
        self.state()
            .0
            .chats
            .iter()
            .find(|c| c.id == chat_id)
            .cloned()
    }

    pub(crate) fn set_presence(&self, device_id: &str, at_ms: i64) {
        lock(&self.presence).insert(device_id.to_owned(), at_ms);
        self.inputs_dirty.store(true, Ordering::Release);
    }

    #[allow(dead_code)]
    pub(crate) fn replace_presence(&self, presence: HashMap<String, i64>) {
        let mut guard = lock(&self.presence);
        if *guard != presence {
            *guard = presence;
            self.inputs_dirty.store(true, Ordering::Release);
        }
    }

    pub(crate) fn adopt_presence(
        &self,
        presence: HashMap<String, i64>,
        now_ms: i64,
    ) -> (bool, Vec<String>) {
        let mut current = lock(&self.presence);
        if *current == presence {
            return (false, Vec::new());
        }
        let fresh = |at: i64| now_ms - at < crate::connectivity::PRESENCE_FRESH_MS;
        let back: Vec<String> = presence
            .iter()
            .filter(|(device, at)| fresh(**at) && !current.get(*device).is_some_and(|b| fresh(*b)))
            .map(|(device, _)| device.clone())
            .collect();
        *current = presence;
        self.inputs_dirty.store(true, Ordering::Release);
        (true, back)
    }

    pub(crate) fn presence(&self) -> HashMap<String, i64> {
        lock(&self.presence).clone()
    }

    pub(crate) fn put_change_request(&self, status: CheckoutChangeRequestStatus) {
        let mut all = lock(&self.change_requests);
        all.retain(|s| {
            !(s.device_id == status.device_id
                && s.cwd == status.cwd
                && s.branch == status.branch
                && s.checkout_id == status.checkout_id)
        });
        all.push(status);
        self.inputs_dirty.store(true, Ordering::Release);
    }

    pub(crate) fn mark_dirty(&self) {
        self.inputs_dirty.store(true, Ordering::Release);
    }

    pub(crate) fn needs_recompute(&self, now_ms: i64, synced: bool) -> bool {
        if self.inputs_dirty.load(Ordering::Acquire)
            || self.revision.load(Ordering::Acquire) == 0
            || self.last_synced.load(Ordering::Acquire) != synced
            || now_ms >= self.next_time_change_ms.load(Ordering::Acquire)
        {
            return true;
        }
        lock(&self.doc).generation() != self.last_doc_gen.load(Ordering::Acquire)
    }

    pub(crate) fn snapshot(&self) -> Arc<WorkspaceSnapshot> {
        read(&self.snapshot).clone()
    }

    pub(crate) fn recompute(
        &self,
        self_device_id: &str,
        send_states: &HashMap<String, crate::SendState>,
        synced: bool,
    ) -> Option<u64> {
        let _serial = lock(&self.recompute);
        self.inputs_dirty.store(false, Ordering::Release);
        let (state, prefs, doc_gen) = self.state_with_gen();
        let presence = self.presence();
        let change_requests = lock(&self.change_requests).clone();
        let previous = self.snapshot();
        let mut next = view::derive(
            &state,
            prefs.as_ref(),
            &DeriveContext {
                self_device_id,
                now: chrono::Utc::now(),
                presence: &presence,
                change_requests: &change_requests,
                send_states,
                synced,
                previous: Some(&previous),
            },
        );
        self.last_doc_gen.store(doc_gen, Ordering::Release);
        self.last_synced.store(synced, Ordering::Release);
        self.next_time_change_ms
            .store(next.next_time_change_ms(), Ordering::Release);
        if previous.revision > 0 && next.content_hash() == previous.content_hash() {
            return None;
        }
        let revision = self.revision.fetch_add(1, Ordering::AcqRel) + 1;
        next.revision = revision;
        *write(&self.snapshot) = Arc::new(next);
        Some(revision)
    }
}

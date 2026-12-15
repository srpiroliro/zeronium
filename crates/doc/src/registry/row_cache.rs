use std::any::{Any, TypeId};
use std::collections::{HashMap, HashSet};

use zeronium_proto::Space;

struct Entry {
    kind: String,
    rows: Box<dyn Any + Send>,
    dirty: HashSet<String>,
    all: bool,
}

#[derive(Default)]
pub(super) struct RowCache {
    entries: HashMap<(String, TypeId), Entry>,
    versions: HashMap<String, u64>,
    epoch: u64,
    spaces_with_looks: Option<(u64, u64, Vec<Space>)>,
    pub(super) spaces_rebuilds: u64,
}

impl RowCache {
    pub(super) fn touch(&mut self, kind: &str, id: &str) {
        for entry in self.entries.values_mut() {
            if entry.kind == kind && !entry.all {
                entry.dirty.insert(id.to_owned());
            }
        }
        *self.versions.entry(kind.to_owned()).or_default() += 1;
    }

    pub(super) fn touch_all(&mut self) {
        for entry in self.entries.values_mut() {
            entry.all = true;
            entry.dirty.clear();
        }
        self.spaces_with_looks = None;
        self.epoch += 1;
    }

    pub(super) fn version(&self, kind: &str) -> u64 {
        self.epoch + self.versions.get(kind).copied().unwrap_or(0)
    }

    pub(super) fn read_spaces_with_looks(
        &mut self,
        spaces_kind: &str,
        looks_kind: &str,
        rebuild: impl FnOnce() -> Vec<Space>,
    ) -> Vec<Space> {
        let ver = (self.version(spaces_kind), self.version(looks_kind));
        if let Some((sv, lv, cached)) = &self.spaces_with_looks
            && (*sv, *lv) == ver
        {
            return cached.clone();
        }
        self.spaces_rebuilds += 1;
        let fresh = rebuild();
        self.spaces_with_looks = Some((ver.0, ver.1, fresh.clone()));
        fresh
    }

    pub(super) fn read_space_with_look(
        &mut self,
        spaces_kind: &str,
        looks_kind: &str,
        space_id: &str,
        rebuild: impl FnOnce() -> Vec<Space>,
    ) -> Option<Space> {
        let ver = (self.version(spaces_kind), self.version(looks_kind));
        let cached = match &self.spaces_with_looks {
            Some((sv, lv, cached)) if (*sv, *lv) == ver => cached,
            _ => {
                self.spaces_rebuilds += 1;
                let fresh = rebuild();
                self.spaces_with_looks = Some((ver.0, ver.1, fresh));
                &self.spaces_with_looks.as_ref().expect("just inserted").2
            }
        };
        cached.iter().find(|s| s.id == space_id).cloned()
    }

    pub(super) fn read<T: Clone + Send + 'static>(
        &mut self,
        kind: &str,
        list: TypeId,
        rebuild: impl FnOnce() -> Vec<(String, T)>,
        mut refresh: impl FnMut(&str) -> Option<T>,
    ) -> Vec<T> {
        let key = (kind.to_owned(), list);
        let entry = self.entries.entry(key).or_insert_with(|| Entry {
            kind: kind.to_owned(),
            rows: Box::new(HashMap::<String, T>::new()),
            dirty: HashSet::new(),
            all: true,
        });
        let rows = entry
            .rows
            .downcast_mut::<HashMap<String, T>>()
            .expect("one entry per (kind, type)");
        if entry.all {
            *rows = rebuild().into_iter().collect();
            entry.all = false;
            entry.dirty.clear();
        } else {
            for id in entry.dirty.drain() {
                match refresh(&id) {
                    Some(value) => {
                        rows.insert(id, value);
                    }
                    None => {
                        rows.remove(&id);
                    }
                }
            }
        }
        rows.values().cloned().collect()
    }
}

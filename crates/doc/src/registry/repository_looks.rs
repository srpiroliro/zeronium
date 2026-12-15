use super::*;
use sha2::{Digest, Sha256};
use zeronium_proto::SpaceIcon;

const NAME: &str = "name";
const ICON: &str = "icon";
const CREATED_AT: &str = "createdAt";

fn shared_identity(repository_id: Option<&str>) -> Option<&str> {
    repository_id.filter(|id| !id.is_empty() && !id.starts_with("local:"))
}

fn look_row_id(repository_id: &str) -> String {
    format!("{:x}", Sha256::digest(repository_id.as_bytes()))
}

struct Latest<T> {
    clock: String,
    value: Option<T>,
}

fn offer<T>(latest: &mut Option<Latest<T>>, clock: &str, value: Option<T>) {
    if latest.as_ref().is_none_or(|l| clock > l.clock.as_str()) {
        *latest = Some(Latest {
            clock: clock.to_owned(),
            value,
        });
    }
}

#[derive(Default)]
struct RepositoryLook {
    name: Option<Latest<String>>,
    icon: Option<Latest<SpaceIcon>>,
}

fn parse_name(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

fn parse_icon(value: &Value) -> Option<SpaceIcon> {
    serde_json::from_value::<SpaceIcon>(value.clone())
        .ok()
        .and_then(|icon| icon.normalized().ok().flatten())
}

impl RepositoryLook {
    fn of_row(row: Option<&RegistryRow>) -> Self {
        let mut look = Self::default();
        let Some(row) = row else {
            return look;
        };
        if let Some(clock) = row.clocks.get(NAME) {
            match row.fields.get(NAME) {
                None => offer(&mut look.name, clock, None),
                Some(value) => {
                    if let Some(name) = parse_name(value) {
                        offer(&mut look.name, clock, Some(name));
                    }
                }
            }
        }
        if let Some(clock) = row.clocks.get(ICON) {
            match row.fields.get(ICON) {
                None => offer(&mut look.icon, clock, None),
                Some(value) => {
                    if let Some(icon) = parse_icon(value) {
                        offer(&mut look.icon, clock, Some(icon));
                    }
                }
            }
        }
        look
    }

    fn consider(&mut self, space: &Space, row: &RegistryRow) {
        let created = row.clocks.get(CREATED_AT);
        if let Some(clock) = row.clocks.get(NAME) {
            let chosen = created != Some(clock)
                || space.name.as_deref().is_some_and(|name| {
                    name != Space {
                        name: None,
                        ..space.clone()
                    }
                    .display_name()
                });
            if chosen {
                offer(&mut self.name, clock, space.name.clone());
            }
        }
        if let Some(clock) = row.clocks.get(ICON) {
            let malformed = row.fields.contains_key(ICON) && space.icon.is_none();
            if !malformed && (created != Some(clock) || space.icon.is_some()) {
                offer(&mut self.icon, clock, space.icon.clone());
            }
        }
    }

    fn apply(&self, space: &mut Space) {
        if let Some(latest) = &self.name {
            space.name.clone_from(&latest.value);
        }
        if let Some(latest) = &self.icon {
            space.icon.clone_from(&latest.value);
        }
    }
}

impl RegistryDoc {
    fn compute_spaces_with_looks(&self) -> Vec<Space> {
        let rows = self.overlay_rows(KIND_SPACES);
        let mut spaces: Vec<(Space, &RegistryRow)> = rows
            .iter()
            .filter_map(|row| {
                let raw = row_to::<crate::workspace::RawSpace>(row)?;
                Some((Space::from(raw), row))
            })
            .collect();
        spaces.sort_by(|a, b| a.0.id.cmp(&b.0.id));

        let mut looks: HashMap<String, RepositoryLook> = HashMap::new();
        for (space, row) in &spaces {
            if let Some(identity) = shared_identity(space.repository_id.as_deref()) {
                looks
                    .entry(identity.to_owned())
                    .or_insert_with(|| {
                        let row = self.overlay_row(KIND_REPOSITORY_LOOKS, &look_row_id(identity));
                        RepositoryLook::of_row(row.as_ref())
                    })
                    .consider(space, row);
            }
        }
        spaces
            .into_iter()
            .map(|(mut space, _)| {
                if let Some(look) = shared_identity(space.repository_id.as_deref())
                    .and_then(|identity| looks.get(identity))
                {
                    look.apply(&mut space);
                }
                space
            })
            .collect()
    }

    pub(super) fn spaces_with_looks(&self) -> Vec<Space> {
        let values = self
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .read_spaces_with_looks(KIND_SPACES, KIND_REPOSITORY_LOOKS, || {
                self.compute_spaces_with_looks()
            });
        #[cfg(test)]
        {
            let fresh = self.compute_spaces_with_looks();
            assert_eq!(
                fresh, values,
                "registry spaces_with_looks cache is stale: a mutation didn't invalidate spaces/looks"
            );
        }
        values
    }

    pub(super) fn space_with_look(&self, space_id: &str) -> Option<Space> {
        let row = self.overlay_row(KIND_SPACES, space_id)?;
        let space = Space::from(row_to::<crate::workspace::RawSpace>(&row)?);
        if shared_identity(space.repository_id.as_deref()).is_none() {
            return Some(space);
        }
        self.cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .read_space_with_look(KIND_SPACES, KIND_REPOSITORY_LOOKS, space_id, || {
                self.compute_spaces_with_looks()
            })
    }

    pub(super) fn write_look_field(&mut self, space_id: &str, field: &str, value: Value) -> bool {
        let Some(row) = self.overlay_row(KIND_SPACES, space_id) else {
            return false;
        };
        let hlc = self.next_hlc();
        let op = |kind: &str, id: &str, op: OpKind| RowOp {
            kind: kind.to_owned(),
            id: id.to_owned(),
            op,
            set: Some(fields([(field, value.clone())])),
            hlc: hlc.clone(),
            clocks: None,
        };
        let mut ops = vec![op(KIND_SPACES, space_id, OpKind::Update)];
        let identity = row.fields.get("repositoryId").and_then(Value::as_str);
        if let Some(identity) = shared_identity(identity) {
            ops.push(op(
                KIND_REPOSITORY_LOOKS,
                &look_row_id(identity),
                OpKind::Upsert,
            ));
        }
        self.enqueue_ops(ops);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_look_row_id_is_always_one_the_room_accepts() {
        let id = look_row_id("commit:abc:apps/my web/é");
        assert!(id.len() <= 256);
        assert!(
            id.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.:@/-".contains(&b))
        );
        assert_eq!(id, look_row_id("commit:abc:apps/my web/é"));
        assert_ne!(id, look_row_id("commit:abc"));
    }

    #[test]
    fn only_a_device_scoped_or_missing_identity_keeps_to_itself() {
        assert_eq!(shared_identity(Some("commit:abc")), Some("commit:abc"));
        assert_eq!(
            shared_identity(Some("commit:abc:apps/web")),
            Some("commit:abc:apps/web")
        );
        assert_eq!(
            shared_identity(Some("github.com/o/r")),
            Some("github.com/o/r")
        );
        assert_eq!(shared_identity(Some("local:abc")), None);
        assert_eq!(shared_identity(Some("")), None);
        assert_eq!(shared_identity(None), None);
    }

    #[test]
    fn read_spaces_caches_until_spaces_or_looks_change() {
        let mut doc = RegistryDoc::new("dev-a");
        doc.set_local_only(true);
        let now = chrono::Utc::now();
        let make_space = |id: &str, repo: &str| Space {
            id: id.into(),
            device_id: "dev-a".into(),
            path: format!("/repo/{id}"),
            name: Some(format!("Space {id}")),
            icon: None,
            git_detected: true,
            git_checked_at: Some(now),
            checkout_id: Some(format!("co-{id}")),
            repository_id: Some(repo.into()),
            github_repo: None,
            created_at: now,
            kind: Default::default(),
        };
        doc.upsert_space(&make_space("s1", "github.com/o/r")).unwrap();
        doc.upsert_space(&make_space("s2", "github.com/o/r")).unwrap();

        let first = doc.read_spaces().unwrap();
        assert_eq!(first.len(), 2);
        let rebuilds_after_first = doc.cache.lock().unwrap().spaces_rebuilds;
        assert_eq!(rebuilds_after_first, 1);

        // Repeated reads hit cache without rebuilding.
        assert_eq!(doc.read_spaces().unwrap(), first);
        assert_eq!(doc.space("s1").unwrap(), Some(first[0].clone()));
        assert_eq!(doc.cache.lock().unwrap().spaces_rebuilds, 1);

        // Unrelated kind mutation (chats) must NOT invalidate spaces cache.
        doc.claim_chat("c1", Some("/repo/s1"), Some("s1"), now);
        assert_eq!(doc.read_spaces().unwrap(), first);
        assert_eq!(doc.cache.lock().unwrap().spaces_rebuilds, 1);

        // Mutating a shared look invalidates and reflects new name across both spaces.
        assert!(doc.rename_space("s1", Some("Renamed")).unwrap());
        let renamed = doc.read_spaces().unwrap();
        assert_eq!(doc.cache.lock().unwrap().spaces_rebuilds, 2);
        assert!(renamed.iter().all(|s| s.name.as_deref() == Some("Renamed")));

        // Subsequent read hits cache again.
        assert_eq!(doc.read_spaces().unwrap(), renamed);
        assert_eq!(doc.cache.lock().unwrap().spaces_rebuilds, 2);
    }
}

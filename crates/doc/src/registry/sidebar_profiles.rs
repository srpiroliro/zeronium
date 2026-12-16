//! Sidebar profiles: named groups of projects (spaces) the desktop sidebar can
//! be filtered to.
//!
//! A profile is one `sidebarProfiles` row (`name`, `createdAt`). Membership is
//! one `sidebarProfileMembers` row per (profile, project), id
//! `{profileId}/{spaceId}`, so a profile can hold thousands of projects without
//! one op outgrowing [`MAX_OP_BYTES`], and two devices adding different
//! projects to the same profile both land. Removing a project or deleting a
//! profile tombstones its rows; adding again revives the row with a newer clock.

use super::*;
use zeronium_proto::{SidebarProfile, SidebarProfileChange};

const PROFILES: &str = KIND_SIDEBAR_PROFILES;
const MEMBERS: &str = KIND_SIDEBAR_PROFILE_MEMBERS;
const MAX_ROW_ID_BYTES: usize = 256;
const MAX_NAME_CHARS: usize = 120;

/// A profile or project ID. No `/`, so a member row ID splits one way.
fn valid_part(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ROW_ID_BYTES
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.:@-".contains(&b))
}

fn valid_name(name: &str) -> bool {
    !name.trim().is_empty() && name.chars().count() <= MAX_NAME_CHARS
}

fn member_row_id(profile: &str, space: &str) -> String {
    format!("{profile}/{space}")
}

#[derive(serde::Deserialize)]
struct RawMember {
    profile: String,
    space: String,
}

fn member_of(raw: RawMember) -> (String, String) {
    (raw.profile, raw.space)
}

impl RegistryDoc {
    /// Moves the local clock past every write this row has seen, its
    /// tombstone included, so the next local write to it wins.
    fn observe_row_clock(&mut self, kind: &str, id: &str) {
        let Some(clock) = self
            .overlay_row_or_tombstone(kind, id)
            .and_then(|r| r.max_clock().map(str::to_owned))
        else {
            return;
        };
        let mut parts = clock.splitn(3, '-');
        if let (Some(ms), Some(counter)) = (
            parts.next().and_then(|v| v.parse::<i64>().ok()),
            parts.next().and_then(|v| v.parse::<u32>().ok()),
        ) && (ms, counter) > (self.clock.last_ms, self.clock.counter)
        {
            self.clock.last_ms = ms;
            self.clock.counter = counter;
        }
    }

    fn live_sidebar_profile(&self, id: &str) -> bool {
        self.overlay_row(PROFILES, id).is_some()
    }

    /// Live profiles by `createdAt`, then ID, each with its projects by ID.
    /// Members of a missing or deleted profile are ignored; projects are not
    /// checked against the spaces (the UI does that).
    pub(super) fn sidebar_profiles(&self) -> Vec<SidebarProfile> {
        let mut profiles: Vec<(i64, SidebarProfile)> = self
            .overlay_rows(PROFILES)
            .into_iter()
            .filter_map(|row| {
                let name = row.fields.get("name")?.as_str()?.to_owned();
                let created = row
                    .fields
                    .get("createdAt")
                    .and_then(Value::as_i64)
                    .unwrap_or(i64::MAX);
                Some((
                    created,
                    SidebarProfile {
                        id: row.id,
                        name,
                        space_ids: Vec::new(),
                    },
                ))
            })
            .collect();
        if profiles.is_empty() {
            return Vec::new();
        }
        profiles.sort_by(|(a, x), (b, y)| a.cmp(b).then_with(|| x.id.cmp(&y.id)));
        let at: HashMap<String, usize> = profiles
            .iter()
            .enumerate()
            .map(|(i, (_, p))| (p.id.clone(), i))
            .collect();
        let mut members = self.read_cached::<RawMember, (String, String)>(MEMBERS, member_of);
        members.sort_unstable();
        members.dedup();
        for (profile, space) in members {
            if let Some(&i) = at.get(&profile) {
                profiles[i].1.space_ids.push(space);
            }
        }
        profiles.into_iter().map(|(_, p)| p).collect()
    }

    pub(super) fn change_sidebar_profile(
        &mut self,
        change: &SidebarProfileChange,
    ) -> Result<(), DocError> {
        use SidebarProfileChange::*;
        match change {
            Create { id, name } | Rename { id, name } if !valid_part(id) || !valid_name(name) => {
                return Err(DocError::Schema("Invalid profile name or ID".into()));
            }
            Delete { id } if !valid_part(id) => {
                return Err(DocError::Schema("Invalid profile ID".into()));
            }
            Add { id, space_id } | Remove { id, space_id }
                if !valid_part(id)
                    || !valid_part(space_id)
                    || member_row_id(id, space_id).len() > MAX_ROW_ID_BYTES =>
            {
                return Err(DocError::Schema("Invalid profile membership".into()));
            }
            _ => {}
        }
        self.initialize_sidebar_pins();
        match change {
            Create { id, name } => {
                if !self.live_sidebar_profile(id) {
                    self.observe_row_clock(PROFILES, id);
                    let hlc = self.next_hlc();
                    let created = self.clock.last_ms;
                    self.enqueue_ops(vec![RowOp {
                        kind: PROFILES.into(),
                        id: id.clone(),
                        op: OpKind::Upsert,
                        set: Some(fields([
                            ("name", json!(name)),
                            ("createdAt", json!(created)),
                        ])),
                        hlc,
                        clocks: None,
                    }]);
                }
            }
            Rename { id, name } => {
                if self.live_sidebar_profile(id) {
                    self.observe_row_clock(PROFILES, id);
                    self.write(
                        PROFILES,
                        id,
                        OpKind::Update,
                        fields([("name", json!(name))]),
                    );
                }
            }
            Delete { id } => {
                let prefix = format!("{id}/");
                let mut keys: Vec<(&str, String)> = Vec::new();
                if self.live_sidebar_profile(id) {
                    keys.push((PROFILES, id.clone()));
                }
                keys.extend(
                    self.overlay_rows(MEMBERS)
                        .into_iter()
                        .filter(|row| row.id.starts_with(&prefix))
                        .map(|row| (MEMBERS, row.id)),
                );
                for (kind, row) in &keys {
                    self.observe_row_clock(kind, row);
                }
                let keys: Vec<(&str, &str)> = keys
                    .iter()
                    .map(|(kind, row)| (*kind, row.as_str()))
                    .collect();
                self.delete_row_ops(&keys);
            }
            Add { id, space_id } => {
                if !self.live_sidebar_profile(id) {
                    return Err(DocError::Schema("Profile no longer exists".into()));
                }
                let member = member_row_id(id, space_id);
                if self.overlay_row(MEMBERS, &member).is_none() {
                    self.observe_row_clock(MEMBERS, &member);
                    self.write(
                        MEMBERS,
                        &member,
                        OpKind::Upsert,
                        fields([("profile", json!(id)), ("space", json!(space_id))]),
                    );
                }
            }
            Remove { id, space_id } => {
                let member = member_row_id(id, space_id);
                if self.overlay_row(MEMBERS, &member).is_some() {
                    self.observe_row_clock(MEMBERS, &member);
                    self.delete_row_ops(&[(MEMBERS, &member)]);
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeronium_proto::SidebarPinChange;

    fn change(doc: &mut RegistryDoc, change: SidebarProfileChange) -> Result<(), DocError> {
        doc.change_sidebar_pin(&SidebarPinChange::Profile { change })
    }

    fn create(doc: &mut RegistryDoc, id: &str, name: &str) {
        change(
            doc,
            SidebarProfileChange::Create {
                id: id.into(),
                name: name.into(),
            },
        )
        .unwrap();
    }

    fn add(doc: &mut RegistryDoc, id: &str, space: &str) {
        change(
            doc,
            SidebarProfileChange::Add {
                id: id.into(),
                space_id: space.into(),
            },
        )
        .unwrap();
    }

    fn remove(doc: &mut RegistryDoc, id: &str, space: &str) {
        change(
            doc,
            SidebarProfileChange::Remove {
                id: id.into(),
                space_id: space.into(),
            },
        )
        .unwrap();
    }

    fn shown(doc: &RegistryDoc) -> Vec<(String, String, Vec<String>)> {
        doc.sidebar_preferences()
            .unwrap()
            .profiles
            .into_iter()
            .map(|p| (p.id, p.name, p.space_ids))
            .collect()
    }

    fn profile(id: &str, name: &str, spaces: &[&str]) -> (String, String, Vec<String>) {
        (
            id.into(),
            name.into(),
            spaces.iter().map(|s| s.to_string()).collect(),
        )
    }

    /// Two engines in peer mode: each sends the other the rows it is missing.
    fn exchange(a: &mut RegistryDoc, b: &mut RegistryDoc) {
        let to_b = a.export_rows_newer_than(&b.peer_clock_digest());
        let to_a = b.export_rows_newer_than(&a.peer_clock_digest());
        b.apply_peer_ops(&to_b);
        a.apply_peer_ops(&to_a);
    }

    fn peer(device: &str) -> RegistryDoc {
        let mut doc = RegistryDoc::new(device);
        doc.set_local_only(true);
        doc
    }

    #[test]
    fn profiles_are_created_renamed_filled_emptied_and_deleted() {
        for local_only in [false, true] {
            let mut doc = RegistryDoc::new("dev-a");
            doc.set_local_only(local_only);
            assert!(doc.sidebar_preferences().is_none());
            create(&mut doc, "p1", "Work");
            std::thread::sleep(std::time::Duration::from_millis(2));
            create(&mut doc, "p0", "Home");
            assert_eq!(
                shown(&doc),
                [profile("p1", "Work", &[]), profile("p0", "Home", &[])],
                "ordered by creation, not ID"
            );
            create(&mut doc, "p1", "Ignored");
            assert_eq!(shown(&doc)[0].1, "Work", "creating twice keeps the first");
            change(
                &mut doc,
                SidebarProfileChange::Rename {
                    id: "p1".into(),
                    name: "Job".into(),
                },
            )
            .unwrap();
            for space in ["s2", "s1", "s3", "s1"] {
                add(&mut doc, "p1", space);
            }
            add(&mut doc, "p0", "s1");
            remove(&mut doc, "p1", "s3");
            remove(&mut doc, "p1", "never");
            assert_eq!(
                shown(&doc),
                [
                    profile("p1", "Job", &["s1", "s2"]),
                    profile("p0", "Home", &["s1"])
                ]
            );
            add(&mut doc, "p1", "s3");
            assert_eq!(
                shown(&doc)[0].2,
                ["s1", "s2", "s3"],
                "re-added after removal"
            );
            change(&mut doc, SidebarProfileChange::Delete { id: "p1".into() }).unwrap();
            assert_eq!(shown(&doc), [profile("p0", "Home", &["s1"])]);
            for space in ["s1", "s2", "s3"] {
                assert!(
                    doc.overlay_row(MEMBERS, &member_row_id("p1", space))
                        .is_none(),
                    "the members are tombstoned with the profile"
                );
                assert!(
                    doc.overlay_row_or_tombstone(MEMBERS, &member_row_id("p1", space))
                        .is_some_and(|r| r.deleted)
                );
            }
            assert!(
                change(
                    &mut doc,
                    SidebarProfileChange::Add {
                        id: "p1".into(),
                        space_id: "s1".into(),
                    },
                )
                .is_err(),
                "a deleted profile takes no projects"
            );
            create(&mut doc, "p1", "Again");
            assert_eq!(
                shown(&doc),
                [profile("p0", "Home", &["s1"]), profile("p1", "Again", &[])],
                "a profile made again starts empty"
            );
        }
    }

    #[test]
    fn invalid_ids_and_names_are_refused_before_writing() {
        let mut doc = RegistryDoc::new("dev-a");
        create(&mut doc, "p", "Work");
        let pending = doc.pending_ops_len();
        let long = "x".repeat(200);
        for bad in [
            SidebarProfileChange::Create {
                id: "".into(),
                name: "Work".into(),
            },
            SidebarProfileChange::Create {
                id: "a/b".into(),
                name: "Work".into(),
            },
            SidebarProfileChange::Create {
                id: "a b".into(),
                name: "Work".into(),
            },
            SidebarProfileChange::Create {
                id: "q".into(),
                name: "   ".into(),
            },
            SidebarProfileChange::Rename {
                id: "p".into(),
                name: "n".repeat(121),
            },
            SidebarProfileChange::Delete { id: "p/".into() },
            SidebarProfileChange::Add {
                id: "p".into(),
                space_id: "s/1".into(),
            },
            SidebarProfileChange::Add {
                id: "p".into(),
                space_id: "".into(),
            },
            SidebarProfileChange::Add {
                id: long.clone(),
                space_id: long.clone(),
            },
            SidebarProfileChange::Remove {
                id: "p".into(),
                space_id: "é".into(),
            },
        ] {
            assert!(
                matches!(change(&mut doc, bad.clone()), Err(DocError::Schema(_))),
                "{bad:?} is refused"
            );
        }
        assert_eq!(doc.pending_ops_len(), pending);
        change(
            &mut doc,
            SidebarProfileChange::Rename {
                id: "p".into(),
                name: "n".repeat(120),
            },
        )
        .unwrap();
        add(&mut doc, "p", "a1_.:@-B");
        assert_eq!(shown(&doc)[0].2, ["a1_.:@-B"]);
    }

    #[test]
    fn two_devices_adding_different_projects_to_one_profile_keep_both() {
        let mut a = peer("dev-a");
        let mut b = peer("dev-b");
        create(&mut a, "p", "Work");
        add(&mut a, "p", "s0");
        exchange(&mut a, &mut b);
        assert_eq!(shown(&b), [profile("p", "Work", &["s0"])]);
        add(&mut a, "p", "s1");
        add(&mut b, "p", "s2");
        remove(&mut b, "p", "s0");
        exchange(&mut a, &mut b);
        assert_eq!(shown(&a), [profile("p", "Work", &["s1", "s2"])]);
        assert_eq!(shown(&a), shown(&b));

        remove(&mut a, "p", "s1");
        exchange(&mut a, &mut b);
        std::thread::sleep(std::time::Duration::from_millis(2));
        add(&mut b, "p", "s1");
        exchange(&mut a, &mut b);
        assert_eq!(
            shown(&a),
            [profile("p", "Work", &["s1", "s2"])],
            "re-added on another device"
        );
        assert_eq!(shown(&a), shown(&b));

        change(&mut b, SidebarProfileChange::Delete { id: "p".into() }).unwrap();
        exchange(&mut a, &mut b);
        assert!(shown(&a).is_empty());
        assert!(shown(&b).is_empty());
    }

    #[test]
    fn a_tombstone_from_a_clock_ahead_still_yields_to_the_next_local_add() {
        let mut a = peer("dev-a");
        let mut b = peer("dev-b");
        create(&mut a, "p", "Work");
        add(&mut a, "p", "s");
        exchange(&mut a, &mut b);
        // b's clock runs an hour ahead when it removes the project.
        b.clock.last_ms += 3_600_000;
        remove(&mut b, "p", "s");
        exchange(&mut a, &mut b);
        assert!(shown(&a)[0].2.is_empty());
        add(&mut a, "p", "s");
        exchange(&mut a, &mut b);
        assert_eq!(shown(&a)[0].2, ["s"]);
        assert_eq!(shown(&a), shown(&b));
    }

    #[test]
    fn profiles_sync_through_the_room_and_survive_a_restart() {
        let mut a = RegistryDoc::new("dev-a");
        let mut b = RegistryDoc::new("dev-b");
        let mut server = HashMap::new();
        let mut seq = 0;
        create(&mut a, "p", "Work");
        add(&mut a, "p", "s1");
        super::super::tests::server_round(&mut server, &mut seq, &mut [&mut a, &mut b]);
        add(&mut a, "p", "s2");
        add(&mut b, "p", "s3");
        super::super::tests::server_round(&mut server, &mut seq, &mut [&mut a, &mut b]);
        assert_eq!(shown(&a), [profile("p", "Work", &["s1", "s2", "s3"])]);
        assert_eq!(shown(&a), shown(&b));
        remove(&mut b, "p", "s1");
        let restored = RegistryDoc::from_bytes(&b.to_bytes().unwrap(), "dev-b").unwrap();
        assert_eq!(shown(&restored), [profile("p", "Work", &["s2", "s3"])]);
        assert!(
            a.sidebar_preferences().unwrap().sections.is_empty()
                && a.sidebar_preferences()
                    .unwrap()
                    .pinned_session_ids
                    .is_empty(),
            "profiles leave pins and sections alone"
        );
    }
}

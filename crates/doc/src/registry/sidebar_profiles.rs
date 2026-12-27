//! Sidebar project sections (`sidebarProfiles` / `sidebarProfileMembers`):
//! named, collapsible, reorderable groups of projects (spaces) with customizable
//! round icons, displayed above unsectioned Projects in the desktop sidebar.
//!
//! A section is one `sidebarProfiles` row (`name`, `createdAt`, optional
//! `orderKey`, `collapsed`, `icon`). Membership is one `sidebarProfileMembers`
//! row per (section, project), id `{profileId}/{spaceId}` (with optional
//! `orderKey`), so a section can hold thousands of projects without one op
//! outgrowing [`MAX_OP_BYTES`], and concurrent edits on two devices merge.
//! Reusing the `sidebarProfiles` kinds migrates existing saved profiles into
//! sidebar project sections with zero data loss.

use super::*;
use zeronium_proto::{
    SidebarProfile, SidebarProfileChange, SidebarProfileIcon, pin_order_key_between,
    section_insert_index, valid_pin_order_key,
};

const PROFILES: &str = KIND_SIDEBAR_PROFILES;
const MEMBERS: &str = KIND_SIDEBAR_PROFILE_MEMBERS;
const MAX_ROW_ID_BYTES: usize = 256;
const MAX_NAME_CHARS: usize = 120;

/// A section or project ID. No `/`, so a member row ID splits one way.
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

fn valid_order_key(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .filter(|key| valid_pin_order_key(key))
        .map(str::to_owned)
}

fn parse_icon(value: Option<&Value>) -> Option<SidebarProfileIcon> {
    let v = value.filter(|v| !v.is_null())?;
    let icon: SidebarProfileIcon = serde_json::from_value(v.clone()).ok()?;
    icon.normalized().ok().flatten()
}

fn normalize_icon(icon: &Option<SidebarProfileIcon>) -> Result<Option<SidebarProfileIcon>, DocError> {
    match icon {
        None => Ok(None),
        Some(icon) => icon
            .clone()
            .normalized()
            .map_err(|reason| DocError::Schema(format!("Invalid section icon: {reason}"))),
    }
}

#[derive(serde::Deserialize)]
struct RawMember {
    profile: String,
    space: String,
    #[serde(rename = "orderKey", default)]
    order_key: Option<String>,
}

fn member_of(raw: RawMember) -> (String, String, Option<String>) {
    let key = raw.order_key.filter(|k| valid_pin_order_key(k));
    (raw.profile, raw.space, key)
}

fn sort_members(members: &mut [(String, Option<String>)]) {
    members.sort_by(|a, b| match (&a.1, &b.1) {
        (Some(x), Some(y)) => x.cmp(y).then_with(|| a.0.cmp(&b.0)),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => a.0.cmp(&b.0),
    });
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

    fn ordered_sidebar_profiles(&self) -> Vec<(RegistryRow, Option<String>)> {
        let mut rows: Vec<(RegistryRow, Option<String>, i64)> = self
            .overlay_rows(PROFILES)
            .into_iter()
            .filter_map(|row| {
                let _ = row.fields.get("name")?.as_str()?;
                let key = valid_order_key(row.fields.get("orderKey"));
                let created = row
                    .fields
                    .get("createdAt")
                    .and_then(Value::as_i64)
                    .unwrap_or(i64::MAX);
                Some((row, key, created))
            })
            .collect();
        rows.sort_by(|(a, x, ca), (b, y, cb)| match (x, y) {
            (Some(x), Some(y)) => x.cmp(y).then_with(|| a.id.cmp(&b.id)),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => ca.cmp(cb).then_with(|| a.id.cmp(&b.id)),
        });
        rows.into_iter().map(|(row, key, _)| (row, key)).collect()
    }

    /// Places `moving_key` among `items` (each `(row_id, logical_key, order_key)`),
    /// backfilling `orderKey` on unordered siblings so `after`/`before` bounds
    /// stay dense and total-ordered across concurrent peers.
    fn place_profile_rows(
        &mut self,
        kind: &str,
        mut items: Vec<(String, String, Option<String>)>,
        moving_key: &str,
        after: &Option<String>,
        before: &Option<String>,
    ) -> Result<(String, String), DocError> {
        items.retain(|(_, logical, _)| logical != moving_key);
        if items.iter().any(|(_, _, key)| key.is_none()) {
            let last = items.iter().rev().find_map(|(_, _, key)| key.clone());
            let fits = pin_order_key_between(last.as_deref(), None, "probe").is_ok();
            let mut lower = if fits { last } else { None };
            for (row_id, _, key) in &mut items {
                if fits && key.is_some() {
                    continue;
                }
                self.observe_row_clock(kind, row_id);
                let hlc = self.next_hlc();
                let next = pin_order_key_between(lower.as_deref(), None, &hlc)
                    .map_err(|e| DocError::Schema(e.into()))?;
                self.enqueue_ops(vec![RowOp {
                    kind: kind.into(),
                    id: row_id.clone(),
                    op: OpKind::Update,
                    set: Some(fields([("orderKey", json!(next))])),
                    hlc,
                    clocks: None,
                }]);
                *key = Some(next.clone());
                lower = Some(next);
            }
        }
        let ids: Vec<String> = items.iter().map(|(_, logical, _)| logical.clone()).collect();
        let index = section_insert_index(&ids, after, before);
        let lower = index
            .checked_sub(1)
            .and_then(|i| items.get(i))
            .and_then(|(_, _, key)| key.as_deref());
        let upper = items.get(index).and_then(|(_, _, key)| key.as_deref());
        let hlc = self.next_hlc();
        let key =
            pin_order_key_between(lower, upper, &hlc).map_err(|e| DocError::Schema(e.into()))?;
        Ok((key, hlc))
    }

    fn profile_members_ordered(&self, profile_id: &str) -> Vec<(String, String, Option<String>)> {
        let mut list: Vec<(String, Option<String>)> = self
            .overlay_rows(MEMBERS)
            .into_iter()
            .filter_map(|row| {
                let p = row.fields.get("profile")?.as_str()?;
                if p != profile_id {
                    return None;
                }
                let space = row.fields.get("space")?.as_str()?.to_owned();
                let key = valid_order_key(row.fields.get("orderKey"));
                Some((space, key))
            })
            .collect();
        sort_members(&mut list);
        list.into_iter()
            .map(|(space, key)| (member_row_id(profile_id, &space), space, key))
            .collect()
    }

    /// Live project sections ordered by `orderKey` (then `createdAt`, then ID),
    /// each with its projects ordered by member `orderKey` (then ID).
    /// Members of a missing or deleted section are ignored; projects are not
    /// checked against spaces (the UI does that).
    pub(super) fn sidebar_profiles(&self) -> Vec<SidebarProfile> {
        let ordered = self.ordered_sidebar_profiles();
        if ordered.is_empty() {
            return Vec::new();
        }
        let mut profiles: Vec<SidebarProfile> = ordered
            .into_iter()
            .filter_map(|(row, _)| {
                let name = row.fields.get("name")?.as_str()?.to_owned();
                let collapsed = row
                    .fields
                    .get("collapsed")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let icon = parse_icon(row.fields.get("icon"));
                Some(SidebarProfile {
                    id: row.id,
                    name,
                    space_ids: Vec::new(),
                    collapsed,
                    icon,
                })
            })
            .collect();
        let at: HashMap<String, usize> = profiles
            .iter()
            .enumerate()
            .map(|(i, p)| (p.id.clone(), i))
            .collect();
        let mut by_profile: Vec<Vec<(String, Option<String>)>> = vec![Vec::new(); profiles.len()];
        for (profile, space, key) in
            self.read_cached::<RawMember, (String, String, Option<String>)>(MEMBERS, member_of)
        {
            if let Some(&i) = at.get(&profile) {
                by_profile[i].push((space, key));
            }
        }
        for (profile, mut members) in profiles.iter_mut().zip(by_profile) {
            sort_members(&mut members);
            let mut seen = HashSet::new();
            for (space, _) in members {
                if seen.insert(space.clone()) {
                    profile.space_ids.push(space);
                }
            }
        }
        profiles
    }

    pub(super) fn change_sidebar_profile(
        &mut self,
        change: &SidebarProfileChange,
    ) -> Result<(), DocError> {
        use SidebarProfileChange::*;
        match change {
            Create { id, name, icon } => {
                if !valid_part(id) || !valid_name(name) {
                    return Err(DocError::Schema("Invalid profile name or ID".into()));
                }
                let _ = normalize_icon(icon)?;
            }
            Rename { id, name } if !valid_part(id) || !valid_name(name) => {
                return Err(DocError::Schema("Invalid profile name or ID".into()));
            }
            SetIcon { id, icon } => {
                if !valid_part(id) {
                    return Err(DocError::Schema("Invalid profile ID".into()));
                }
                let _ = normalize_icon(icon)?;
            }
            Collapse { id, .. } | Delete { id } if !valid_part(id) => {
                return Err(DocError::Schema("Invalid profile ID".into()));
            }
            Add { id, space_id } | Remove { id, space_id }
                if !valid_part(id)
                    || !valid_part(space_id)
                    || member_row_id(id, space_id).len() > MAX_ROW_ID_BYTES =>
            {
                return Err(DocError::Schema("Invalid profile membership".into()));
            }
            Move { id, after, before }
                if !valid_part(id)
                    || [after, before]
                        .into_iter()
                        .flatten()
                        .any(|anchor| !valid_part(anchor)) =>
            {
                return Err(DocError::Schema("Invalid profile move".into()));
            }
            Assign {
                space_id,
                profile_id,
                after,
                before,
            } if !valid_part(space_id)
                || profile_id.as_ref().is_some_and(|id| {
                    !valid_part(id) || member_row_id(id, space_id).len() > MAX_ROW_ID_BYTES
                })
                || [after, before]
                    .into_iter()
                    .flatten()
                    .any(|anchor| !valid_part(anchor)) =>
            {
                return Err(DocError::Schema("Invalid profile assignment".into()));
            }
            _ => {}
        }
        self.initialize_sidebar_pins();
        match change {
            Create { id, name, icon } => {
                if !self.live_sidebar_profile(id) {
                    let icon = normalize_icon(icon)?;
                    self.observe_row_clock(PROFILES, id);
                    let hlc = self.next_hlc();
                    let created = self.clock.last_ms;
                    let mut set = fields([
                        ("name", json!(name)),
                        ("createdAt", json!(created)),
                        ("collapsed", json!(false)),
                    ]);
                    if let Some(icon) = icon {
                        set.insert("icon".into(), json!(icon));
                    }
                    self.enqueue_ops(vec![RowOp {
                        kind: PROFILES.into(),
                        id: id.clone(),
                        op: OpKind::Upsert,
                        set: Some(set),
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
            SetIcon { id, icon } => {
                if self.live_sidebar_profile(id) {
                    let icon = normalize_icon(icon)?;
                    self.observe_row_clock(PROFILES, id);
                    // Store `{}` rather than `null` so `row_to_seed_op` exports the
                    // cleared field with its newer HLC clock during peer sync.
                    let value = match icon {
                        Some(icon) => json!(icon),
                        None => json!({}),
                    };
                    self.write(PROFILES, id, OpKind::Update, fields([("icon", value)]));
                }
            }
            Collapse { id, collapsed } => {
                if self.live_sidebar_profile(id) {
                    self.observe_row_clock(PROFILES, id);
                    self.write(
                        PROFILES,
                        id,
                        OpKind::Update,
                        fields([("collapsed", json!(collapsed))]),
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
            Move { id, after, before } => {
                if self.live_sidebar_profile(id) {
                    self.observe_row_clock(PROFILES, id);
                    let rows = self
                        .ordered_sidebar_profiles()
                        .into_iter()
                        .map(|(row, key)| (row.id.clone(), row.id, key))
                        .collect();
                    let (key, hlc) = self.place_profile_rows(PROFILES, rows, id, after, before)?;
                    self.enqueue_ops(vec![RowOp {
                        kind: PROFILES.into(),
                        id: id.clone(),
                        op: OpKind::Update,
                        set: Some(fields([("orderKey", json!(key))])),
                        hlc,
                        clocks: None,
                    }]);
                }
            }
            Assign {
                space_id,
                profile_id,
                after,
                before,
            } => {
                if let Some(pid) = profile_id
                    && !self.live_sidebar_profile(pid)
                {
                    return Err(DocError::Schema("Profile no longer exists".into()));
                }
                let remove_ids: Vec<String> = self
                    .overlay_rows(MEMBERS)
                    .into_iter()
                    .filter(|row| {
                        row.fields.get("space").and_then(Value::as_str) == Some(space_id.as_str())
                            && row.fields.get("profile").and_then(Value::as_str)
                                != profile_id.as_deref()
                    })
                    .map(|row| row.id)
                    .collect();
                for row_id in &remove_ids {
                    self.observe_row_clock(MEMBERS, row_id);
                }
                if !remove_ids.is_empty() {
                    let keys: Vec<(&str, &str)> =
                        remove_ids.iter().map(|id| (MEMBERS, id.as_str())).collect();
                    self.delete_row_ops(&keys);
                }
                if let Some(pid) = profile_id {
                    let member = member_row_id(pid, space_id);
                    self.observe_row_clock(MEMBERS, &member);
                    let members = self.profile_members_ordered(pid);
                    let (key, hlc) =
                        self.place_profile_rows(MEMBERS, members, space_id, after, before)?;
                    self.enqueue_ops(vec![RowOp {
                        kind: MEMBERS.into(),
                        id: member,
                        op: OpKind::Upsert,
                        set: Some(fields([
                            ("profile", json!(pid)),
                            ("space", json!(space_id)),
                            ("orderKey", json!(key)),
                        ])),
                        hlc,
                        clocks: None,
                    }]);
                    let is_collapsed = self
                        .overlay_row(PROFILES, pid)
                        .and_then(|r| r.fields.get("collapsed").and_then(Value::as_bool))
                        .unwrap_or(false);
                    if is_collapsed {
                        self.observe_row_clock(PROFILES, pid);
                        self.write(
                            PROFILES,
                            pid,
                            OpKind::Update,
                            fields([("collapsed", json!(false))]),
                        );
                    }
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
                icon: None,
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
    fn sections_customize_icons_collapse_reorder_and_assign_projects_across_peers() {
        let mut a = peer("dev-a");
        let mut b = peer("dev-b");
        let rocket = SidebarProfileIcon {
            emoji: Some("🚀".into()),
            icon: None,
            hue: Some("blue".into()),
        };
        change(
            &mut a,
            SidebarProfileChange::Create {
                id: "sec-1".into(),
                name: "DevStudios".into(),
                icon: Some(rocket.clone()),
            },
        )
        .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(2));
        create(&mut a, "sec-2", "Infopros");
        // Assign s1, s2 to sec-1 and reorder s2 before s1.
        change(
            &mut a,
            SidebarProfileChange::Assign {
                space_id: "s1".into(),
                profile_id: Some("sec-1".into()),
                after: None,
                before: None,
            },
        )
        .unwrap();
        change(
            &mut a,
            SidebarProfileChange::Assign {
                space_id: "s2".into(),
                profile_id: Some("sec-1".into()),
                after: None,
                before: Some("s1".into()),
            },
        )
        .unwrap();
        // Collapse sec-2, then move sec-2 before sec-1.
        change(
            &mut a,
            SidebarProfileChange::Collapse {
                id: "sec-2".into(),
                collapsed: true,
            },
        )
        .unwrap();
        change(
            &mut a,
            SidebarProfileChange::Move {
                id: "sec-2".into(),
                after: None,
                before: Some("sec-1".into()),
            },
        )
        .unwrap();
        exchange(&mut a, &mut b);
        let prefs_b = b.sidebar_preferences().unwrap();
        assert_eq!(prefs_b.profiles.len(), 2);
        assert_eq!(prefs_b.profiles[0].id, "sec-2");
        assert!(prefs_b.profiles[0].collapsed);
        assert_eq!(prefs_b.profiles[1].id, "sec-1");
        assert_eq!(prefs_b.profiles[1].icon, Some(rocket));
        assert_eq!(prefs_b.profiles[1].space_ids, ["s2", "s1"]);

        // Dragging s2 from sec-1 into collapsed sec-2 moves it exclusively and opens sec-2.
        change(
            &mut b,
            SidebarProfileChange::Assign {
                space_id: "s2".into(),
                profile_id: Some("sec-2".into()),
                after: None,
                before: None,
            },
        )
        .unwrap();
        // Set icon to built-in icon on sec-2 and clear icon on sec-1.
        change(
            &mut b,
            SidebarProfileChange::SetIcon {
                id: "sec-2".into(),
                icon: Some(SidebarProfileIcon {
                    emoji: None,
                    icon: Some("folder".into()),
                    hue: Some("emerald".into()),
                }),
            },
        )
        .unwrap();
        change(
            &mut b,
            SidebarProfileChange::SetIcon {
                id: "sec-1".into(),
                icon: None,
            },
        )
        .unwrap();
        exchange(&mut a, &mut b);
        let prefs_a = a.sidebar_preferences().unwrap();
        assert_eq!(prefs_a.profiles[0].id, "sec-2");
        assert!(!prefs_a.profiles[0].collapsed);
        assert_eq!(prefs_a.profiles[0].space_ids, ["s2"]);
        assert_eq!(
            prefs_a.profiles[0].icon,
            Some(SidebarProfileIcon {
                emoji: None,
                icon: Some("folder".into()),
                hue: Some("emerald".into()),
            })
        );
        assert_eq!(prefs_a.profiles[1].id, "sec-1");
        assert_eq!(prefs_a.profiles[1].icon, None);
        assert_eq!(prefs_a.profiles[1].space_ids, ["s1"]);

        // Assigning to None moves s2 back to unsectioned Projects.
        change(
            &mut a,
            SidebarProfileChange::Assign {
                space_id: "s2".into(),
                profile_id: None,
                after: None,
                before: None,
            },
        )
        .unwrap();
        exchange(&mut a, &mut b);
        assert!(b.sidebar_preferences().unwrap().profiles[0].space_ids.is_empty());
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
                icon: None,
            },
            SidebarProfileChange::Create {
                id: "a/b".into(),
                name: "Work".into(),
                icon: None,
            },
            SidebarProfileChange::Create {
                id: "a b".into(),
                name: "Work".into(),
                icon: None,
            },
            SidebarProfileChange::Create {
                id: "q".into(),
                name: "   ".into(),
                icon: None,
            },
            SidebarProfileChange::Create {
                id: "q2".into(),
                name: "BadIcon".into(),
                icon: Some(SidebarProfileIcon {
                    emoji: Some("🚀".into()),
                    icon: Some("folder".into()),
                    hue: None,
                }),
            },
            SidebarProfileChange::SetIcon {
                id: "p".into(),
                icon: Some(SidebarProfileIcon {
                    emoji: None,
                    icon: Some("BAD ICON!".into()),
                    hue: None,
                }),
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

use super::*;
use zeronium_proto::{
    SidebarSection, SidebarSectionChange, pin_order_key_between, section_insert_index,
    valid_pin_order_key,
};

const SECTIONS: &str = "sidebarSections";
const LOCATIONS: &str = "sidebarLocations";

pub(super) fn resolve_sidebar_location(
    location: Option<&RegistryRow>,
    pin: Option<&RegistryRow>,
) -> String {
    let location_clock = location.and_then(|r| r.clocks.get("location"));
    let pin_clock = pin.and_then(|r| r.clocks.get("pinned"));
    if location_clock.is_some() && location_clock >= pin_clock {
        return location
            .and_then(|r| {
                r.fields
                    .get("location")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .unwrap_or_default();
    }
    if pin
        .and_then(|r| r.fields.get("pinned"))
        .and_then(Value::as_bool)
        == Some(true)
    {
        "pinned".into()
    } else {
        String::new()
    }
}

fn location_order_key(row: &RegistryRow) -> Option<String> {
    row.fields
        .get("orderKey")
        .and_then(Value::as_str)
        .filter(|key| valid_pin_order_key(key))
        .filter(|_| row.clocks.get("orderKey") >= row.clocks.get("location"))
        .map(str::to_owned)
}

fn sort_section_members(members: &mut [(String, Option<String>)]) {
    members.sort_by(|a, b| match (&a.1, &b.1) {
        (Some(x), Some(y)) => x.cmp(y).then(a.0.cmp(&b.0)),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => a.0.cmp(&b.0),
    });
}

impl RegistryDoc {
    pub(super) fn observe_sidebar_row(&mut self, kind: &str, id: &str) {
        if let Some(clock) = self
            .overlay_row(kind, id)
            .and_then(|r| r.max_clock().map(str::to_owned))
        {
            let mut parts = clock.splitn(3, '-');
            if let (Some(ms), Some(counter)) = (
                parts.next().and_then(|v| v.parse::<i64>().ok()),
                parts.next().and_then(|v| v.parse::<u32>().ok()),
            ) {
                if (ms, counter) > (self.clock.last_ms, self.clock.counter) {
                    self.clock.last_ms = ms;
                    self.clock.counter = counter;
                }
            }
        }
    }

    pub(super) fn sidebar_location_is_pinned_with(
        location: Option<&RegistryRow>,
        pin: &RegistryRow,
    ) -> bool {
        resolve_sidebar_location(location, Some(pin)) == "pinned"
    }

    pub(super) fn write_sidebar_location(&mut self, id: &str, location: &str) {
        self.observe_sidebar_row(LOCATIONS, id);
        self.observe_sidebar_row(KIND_SIDEBAR_PINS, id);
        self.write(
            LOCATIONS,
            id,
            OpKind::Upsert,
            fields([("location", json!(location))]),
        );
    }

    fn ordered_sidebar_sections(&self) -> Vec<(RegistryRow, Option<String>)> {
        let mut rows: Vec<_> = self
            .overlay_rows(SECTIONS)
            .into_iter()
            .filter(|row| row.fields.get("deleted").and_then(Value::as_bool) != Some(true))
            .map(|row| {
                let key = row
                    .fields
                    .get("orderKey")
                    .and_then(Value::as_str)
                    .filter(|key| valid_pin_order_key(key))
                    .map(str::to_owned);
                (row, key)
            })
            .collect();
        fn created(row: &RegistryRow) -> Option<&str> {
            row.fields.get("createdAt").and_then(Value::as_str)
        }
        rows.sort_by(|(a, x), (b, y)| match (x, y) {
            (Some(x), Some(y)) => x.cmp(y).then(a.id.cmp(&b.id)),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => created(a).cmp(&created(b)).then(a.id.cmp(&b.id)),
        });
        rows
    }

    pub(super) fn sidebar_sections(&self) -> Vec<SidebarSection> {
        let sections = self.ordered_sidebar_sections();
        if sections.is_empty() {
            return Vec::new();
        }
        let pins: HashMap<String, RegistryRow> = self
            .overlay_rows(KIND_SIDEBAR_PINS)
            .into_iter()
            .map(|r| (r.id.clone(), r))
            .collect();
        let mut by_section: HashMap<String, Vec<(String, Option<String>)>> = HashMap::new();
        for row in self.overlay_rows(LOCATIONS) {
            let location = resolve_sidebar_location(Some(&row), pins.get(&row.id));
            if location.is_empty() {
                continue;
            }
            let key = location_order_key(&row);
            by_section.entry(location).or_default().push((row.id, key));
        }
        sections
            .into_iter()
            .filter_map(|(row, _)| {
                let name = row.fields.get("name")?.as_str()?.into();
                let collapsed = row
                    .fields
                    .get("collapsed")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let mut members = by_section.remove(&row.id).unwrap_or_default();
                sort_section_members(&mut members);
                let session_ids = members.into_iter().map(|(id, _)| id).collect();
                Some(SidebarSection {
                    name,
                    collapsed,
                    id: row.id,
                    session_ids,
                })
            })
            .collect()
    }

    fn sidebar_section_members(&self, section: &str) -> Vec<(String, Option<String>)> {
        let pins: HashMap<String, RegistryRow> = self
            .overlay_rows(KIND_SIDEBAR_PINS)
            .into_iter()
            .map(|r| (r.id.clone(), r))
            .collect();
        let mut members: Vec<_> = self
            .overlay_rows(LOCATIONS)
            .into_iter()
            .filter(|r| resolve_sidebar_location(Some(r), pins.get(&r.id)) == section)
            .map(|r| {
                let key = location_order_key(&r);
                (r.id, key)
            })
            .collect();
        sort_section_members(&mut members);
        members
    }

    fn place_in_sidebar_section(
        &mut self,
        section: &str,
        session: &str,
        after: &Option<String>,
        before: &Option<String>,
    ) -> Result<(String, String), DocError> {
        let members = self.sidebar_section_members(section);
        self.place_among(LOCATIONS, members, session, after, before)
    }

    fn place_among(
        &mut self,
        kind: &str,
        mut members: Vec<(String, Option<String>)>,
        moving: &str,
        after: &Option<String>,
        before: &Option<String>,
    ) -> Result<(String, String), DocError> {
        members.retain(|(id, _)| id != moving);
        if members.iter().any(|(_, key)| key.is_none()) {
            let last = members.iter().rev().find_map(|(_, key)| key.clone());
            let fits = pin_order_key_between(last.as_deref(), None, "probe").is_ok();
            let mut lower = if fits { last } else { None };
            for (id, key) in &mut members {
                if fits && key.is_some() {
                    continue;
                }
                self.observe_sidebar_row(kind, id);
                let hlc = self.next_hlc();
                let next = pin_order_key_between(lower.as_deref(), None, &hlc)
                    .map_err(|e| DocError::Schema(e.into()))?;
                self.enqueue_ops(vec![RowOp {
                    kind: kind.into(),
                    id: id.clone(),
                    op: OpKind::Upsert,
                    set: Some(fields([("orderKey", json!(next))])),
                    hlc,
                    clocks: None,
                }]);
                *key = Some(next.clone());
                lower = Some(next);
            }
        }
        let ids: Vec<String> = members.iter().map(|(id, _)| id.clone()).collect();
        let index = section_insert_index(&ids, after, before);
        let lower = index
            .checked_sub(1)
            .and_then(|i| members.get(i))
            .and_then(|(_, key)| key.as_deref());
        let upper = members.get(index).and_then(|(_, key)| key.as_deref());
        let hlc = self.next_hlc();
        let key =
            pin_order_key_between(lower, upper, &hlc).map_err(|e| DocError::Schema(e.into()))?;
        Ok((key, hlc))
    }

    fn write_sidebar_placement(
        &mut self,
        session: &str,
        section: &str,
        after: &Option<String>,
        before: &Option<String>,
    ) -> Result<(), DocError> {
        self.observe_sidebar_row(LOCATIONS, session);
        self.observe_sidebar_row(KIND_SIDEBAR_PINS, session);
        let (key, hlc) = self.place_in_sidebar_section(section, session, after, before)?;
        self.enqueue_ops(vec![RowOp {
            kind: LOCATIONS.into(),
            id: session.into(),
            op: OpKind::Upsert,
            set: Some(fields([
                ("location", json!(section)),
                ("orderKey", json!(key)),
            ])),
            hlc,
            clocks: None,
        }]);
        Ok(())
    }

    fn live_sidebar_section(&self, id: &str) -> bool {
        self.overlay_row(SECTIONS, id)
            .is_some_and(|r| r.fields.get("deleted").and_then(Value::as_bool) != Some(true))
    }

    pub(super) fn change_sidebar_section(
        &mut self,
        change: &SidebarSectionChange,
    ) -> Result<(), DocError> {
        use SidebarSectionChange::*;
        let valid_id = |id: &str| {
            !id.is_empty()
                && id.len() <= 256
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.:@/-".contains(&b))
        };
        let valid_section_id = |id: &str| valid_id(id) && id != "pinned";
        let valid_name = |name: &str| !name.trim().is_empty() && name.chars().count() <= 120;
        match change {
            Create { id, name } | Rename { id, name }
                if !valid_section_id(id) || !valid_name(name) =>
            {
                return Err(DocError::Schema("Invalid section name or ID".into()));
            }
            Collapse { id, .. } | Delete { id } if !valid_section_id(id) => {
                return Err(DocError::Schema("Invalid section ID".into()));
            }
            Assign {
                session_id,
                section_id,
                after,
                before,
            } if !valid_id(session_id)
                || section_id.as_ref().is_some_and(|id| !valid_section_id(id))
                || [after, before]
                    .into_iter()
                    .flatten()
                    .any(|anchor| !valid_id(anchor)) =>
            {
                return Err(DocError::Schema("Invalid section membership".into()));
            }
            Move { id, after, before }
                if !valid_section_id(id)
                    || [after, before]
                        .into_iter()
                        .flatten()
                        .any(|anchor| !valid_section_id(anchor)) =>
            {
                return Err(DocError::Schema("Invalid section move".into()));
            }
            Import { sections }
                if sections.iter().any(|s| {
                    !valid_section_id(&s.id)
                        || !valid_name(&s.name)
                        || s.session_ids.iter().any(|id| !valid_id(id))
                }) =>
            {
                return Err(DocError::Schema("Invalid section import".into()));
            }
            _ => {}
        }
        self.initialize_sidebar_pins();
        match change {
            Create { id, name } => {
                if self.overlay_row(SECTIONS, id).is_none() {
                    let created = self.next_hlc();
                    self.write(
                        SECTIONS,
                        id,
                        OpKind::Upsert,
                        fields([
                            ("name", json!(name)),
                            ("collapsed", json!(false)),
                            ("deleted", json!(false)),
                            ("createdAt", json!(created)),
                        ]),
                    );
                }
            }
            Rename { id, name } => {
                if self.live_sidebar_section(id) {
                    self.observe_sidebar_row(SECTIONS, id);
                    self.write(
                        SECTIONS,
                        id,
                        OpKind::Upsert,
                        fields([("name", json!(name))]),
                    );
                }
            }
            Collapse { id, collapsed } => {
                if self.live_sidebar_section(id) {
                    self.observe_sidebar_row(SECTIONS, id);
                    self.write(
                        SECTIONS,
                        id,
                        OpKind::Upsert,
                        fields([("collapsed", json!(collapsed))]),
                    );
                }
            }
            Delete { id } => {
                self.observe_sidebar_row(SECTIONS, id);
                self.write(
                    SECTIONS,
                    id,
                    OpKind::Upsert,
                    fields([("deleted", json!(true))]),
                );
            }
            Assign {
                session_id,
                section_id,
                after,
                before,
            } => {
                if section_id
                    .as_ref()
                    .is_some_and(|id| !self.live_sidebar_section(id))
                {
                    return Err(DocError::Schema("Section no longer exists".into()));
                }
                if self.overlay_row(KIND_CHATS, session_id).is_none() {
                    return Err(DocError::Schema("Session no longer exists".into()));
                }
                self.observe_sidebar_row(KIND_SIDEBAR_PINS, session_id);
                self.write(
                    KIND_SIDEBAR_PINS,
                    session_id,
                    OpKind::Upsert,
                    fields([("pinned", json!(false))]),
                );
                match section_id {
                    Some(id) => self.write_sidebar_placement(session_id, id, after, before)?,
                    None => self.write_sidebar_location(session_id, ""),
                }
                if let Some(id) = section_id {
                    self.change_sidebar_section(&Collapse {
                        id: id.clone(),
                        collapsed: false,
                    })?;
                }
            }
            Import { sections } => {
                for section in sections {
                    if self.overlay_row(SECTIONS, &section.id).is_some() {
                        continue;
                    }
                    self.change_sidebar_section(&Create {
                        id: section.id.clone(),
                        name: section.name.clone(),
                    })?;
                    for id in &section.session_ids {
                        if self.overlay_row(LOCATIONS, id).is_none()
                            && !self.ordered_sidebar_pins().iter().any(|(pin, _)| pin == id)
                            && self.overlay_row(KIND_CHATS, id).is_some()
                        {
                            self.write_sidebar_placement(id, &section.id, &None, &None)?;
                        }
                    }
                    self.change_sidebar_section(&Collapse {
                        id: section.id.clone(),
                        collapsed: section.collapsed,
                    })?;
                }
            }
            Move { id, after, before } => {
                if self.live_sidebar_section(id) {
                    self.observe_sidebar_row(SECTIONS, id);
                    let sections = self
                        .ordered_sidebar_sections()
                        .into_iter()
                        .map(|(row, key)| (row.id, key))
                        .collect();
                    let (key, hlc) = self.place_among(SECTIONS, sections, id, after, before)?;
                    self.enqueue_ops(vec![RowOp {
                        kind: SECTIONS.into(),
                        id: id.clone(),
                        op: OpKind::Upsert,
                        set: Some(fields([("orderKey", json!(key))])),
                        hlc,
                        clocks: None,
                    }]);
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeronium_proto::{SidebarPinChange, SidebarSectionChange};

    #[test]
    fn single_pass_sidebar_sections_matches_membership_ordering_and_pins() {
        let mut doc = RegistryDoc::new("dev-a");
        let now = chrono::Utc::now();
        for i in 0..8 {
            doc.claim_chat(&format!("c{i}"), None, None, now);
        }
        doc.change_sidebar_pin(&SidebarPinChange::Section {
            change: SidebarSectionChange::Create {
                id: "sec-1".into(),
                name: "Work".into(),
            },
        })
        .unwrap();
        doc.change_sidebar_pin(&SidebarPinChange::Section {
            change: SidebarSectionChange::Create {
                id: "sec-2".into(),
                name: "Personal".into(),
            },
        })
        .unwrap();
        for (chat, sec) in [("c0", "sec-1"), ("c1", "sec-1"), ("c2", "sec-2"), ("c3", "sec-1")] {
            doc.change_sidebar_pin(&SidebarPinChange::Section {
                change: SidebarSectionChange::Assign {
                    session_id: chat.into(),
                    section_id: Some(sec.into()),
                    after: None,
                    before: None,
                },
            })
            .unwrap();
        }
        // Pin c1 after assigning it to sec-1 -> c1 moves to pinned, out of sec-1.
        doc.change_sidebar_pin(&SidebarPinChange::Pin {
            session_id: "c1".into(),
            after: None,
            before: None,
        })
        .unwrap();
        // Move c3 before c0 inside sec-1.
        doc.change_sidebar_pin(&SidebarPinChange::Section {
            change: SidebarSectionChange::Assign {
                session_id: "c3".into(),
                section_id: Some("sec-1".into()),
                after: None,
                before: Some("c0".into()),
            },
        })
        .unwrap();

        let prefs = doc.sidebar_preferences().unwrap();
        assert_eq!(prefs.pinned_session_ids, vec!["c1"]);
        assert_eq!(prefs.sections.len(), 2);
        assert_eq!(prefs.sections[0].id, "sec-1");
        assert_eq!(prefs.sections[0].session_ids, vec!["c3", "c0"]);
        assert_eq!(prefs.sections[1].id, "sec-2");
        assert_eq!(prefs.sections[1].session_ids, vec!["c2"]);
    }
}

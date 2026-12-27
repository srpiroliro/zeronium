use serde::{Deserialize, Serialize};

pub const MAX_PIN_ORDER_KEY_BYTES: usize = 8192;
const NONCE_BYTES: usize = 149;

pub fn valid_pin_order_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= MAX_PIN_ORDER_KEY_BYTES
        && key
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        && !key.ends_with('0')
}

pub fn pin_order_key_between(
    lower: Option<&str>,
    upper: Option<&str>,
    nonce: &str,
) -> Result<String, &'static str> {
    if lower.is_some_and(|k| !valid_pin_order_key(k))
        || upper.is_some_and(|k| !valid_pin_order_key(k))
        || lower.zip(upper).is_some_and(|(a, b)| a >= b)
        || nonce.is_empty()
        || nonce.len() > NONCE_BYTES
        || !nonce.is_ascii()
        || nonce.as_bytes().contains(&0)
    {
        return Err("Invalid pin ordering bounds");
    }
    let lower = lower.unwrap_or("").as_bytes();
    let mut upper = upper.map(str::as_bytes);
    let mut key = String::new();
    let digit = |b: u8| if b <= b'9' { b - b'0' } else { b - b'a' + 10 };
    let hex = b"0123456789abcdef";
    for i in 0..MAX_PIN_ORDER_KEY_BYTES {
        let lo = lower.get(i).copied().map(digit).unwrap_or(0);
        let hi = upper
            .and_then(|u| u.get(i))
            .copied()
            .map(digit)
            .unwrap_or(16);
        if hi > lo + 1 {
            key.push(hex[((lo + hi) / 2) as usize] as char);
            for i in 0..NONCE_BYTES {
                let byte = nonce.as_bytes().get(i).copied().unwrap_or(0);
                key.push(hex[(byte >> 4) as usize] as char);
                key.push(hex[(byte & 15) as usize] as char);
            }
            key.push('8');
            return if key.len() <= MAX_PIN_ORDER_KEY_BYTES {
                Ok(key)
            } else {
                Err("Pin ordering key is too long")
            };
        }
        key.push(hex[lo as usize] as char);
        if lo != hi {
            upper = None;
        }
    }
    Err("Pin ordering key is too long")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "camelCase")]
pub enum SidebarPinChange {
    #[serde(rename_all = "camelCase")]
    Pin {
        session_id: String,
        after: Option<String>,
        before: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    Move {
        session_id: String,
        after: Option<String>,
        before: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    Unpin {
        session_id: String,
    },
    Section {
        change: SidebarSectionChange,
    },
    Profile {
        change: SidebarProfileChange,
    },
}

impl SidebarPinChange {
    pub fn session_id(&self) -> &str {
        match self {
            Self::Section { .. } | Self::Profile { .. } => "",
            Self::Pin { session_id, .. }
            | Self::Move { session_id, .. }
            | Self::Unpin { session_id } => session_id,
        }
    }
    pub fn project(&self, ids: &mut Vec<String>) {
        match self {
            Self::Section { change } => {
                if let SidebarSectionChange::Assign { session_id, .. } = change {
                    ids.retain(|id| id != session_id);
                }
                return;
            }
            Self::Profile { .. } => return,
            _ => {}
        }
        let id = self.session_id();
        if matches!(self, Self::Move { .. }) && !ids.iter().any(|v| v == id) {
            return;
        }
        ids.retain(|v| v != id);
        let (after, before) = match self {
            Self::Unpin { .. } | Self::Section { .. } | Self::Profile { .. } => return,
            Self::Pin { after, before, .. } | Self::Move { after, before, .. } => (after, before),
        };
        let index = before
            .as_ref()
            .and_then(|v| ids.iter().position(|i| i == v))
            .or_else(|| {
                after
                    .as_ref()
                    .and_then(|v| ids.iter().position(|i| i == v).map(|i| i + 1))
            })
            .unwrap_or(ids.len());
        ids.insert(index, id.to_owned());
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "camelCase")]
pub enum SidebarSectionChange {
    Create {
        id: String,
        name: String,
    },
    Rename {
        id: String,
        name: String,
    },
    Collapse {
        id: String,
        collapsed: bool,
    },
    Delete {
        id: String,
    },
    #[serde(rename_all = "camelCase")]
    Assign {
        session_id: String,
        section_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<String>,
    },
    Import {
        sections: Vec<crate::SidebarSection>,
    },
    Move {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<String>,
    },
}

impl SidebarPinChange {
    pub fn project_sections(&self, sections: &mut Vec<crate::SidebarSection>) {
        match self {
            Self::Pin { session_id, .. } => {
                for section in sections {
                    section.session_ids.retain(|id| id != session_id);
                }
            }
            Self::Section { change } => change.project(sections),
            _ => {}
        }
    }
}

impl SidebarSectionChange {
    pub fn project(&self, sections: &mut Vec<crate::SidebarSection>) {
        match self {
            Self::Create { id, name } => {
                if !sections.iter().any(|s| &s.id == id) {
                    sections.push(crate::SidebarSection {
                        id: id.clone(),
                        name: name.clone(),
                        session_ids: vec![],
                        collapsed: false,
                    });
                }
            }
            Self::Rename { id, name } => {
                if let Some(s) = sections.iter_mut().find(|s| &s.id == id) {
                    s.name = name.clone();
                }
            }
            Self::Collapse { id, collapsed } => {
                if let Some(s) = sections.iter_mut().find(|s| &s.id == id) {
                    s.collapsed = *collapsed;
                }
            }
            Self::Delete { id } => sections.retain(|s| &s.id != id),
            Self::Assign {
                session_id,
                section_id,
                after,
                before,
            } => {
                for s in sections {
                    s.session_ids.retain(|id| id != session_id);
                    if section_id.as_ref() == Some(&s.id) {
                        let index = section_insert_index(&s.session_ids, after, before);
                        s.session_ids.insert(index, session_id.clone());
                        s.collapsed = false;
                    }
                }
            }
            Self::Import { .. } => {}
            Self::Move { id, after, before } => {
                let Some(from) = sections.iter().position(|s| &s.id == id) else {
                    return;
                };
                let section = sections.remove(from);
                let ids: Vec<String> = sections.iter().map(|s| s.id.clone()).collect();
                sections.insert(section_insert_index(&ids, after, before), section);
            }
        }
    }
}

/// An edit to sidebar project sections ([`crate::SidebarProfile`]): named,
/// collapsible, reorderable groups of projects with customizable round icons.
/// Membership is one row per project so concurrent edits on two devices merge
/// instead of overwriting one list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "camelCase")]
pub enum SidebarProfileChange {
    Create {
        id: String,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        icon: Option<crate::SidebarProfileIcon>,
    },
    Rename {
        id: String,
        name: String,
    },
    #[serde(rename_all = "camelCase")]
    SetIcon {
        id: String,
        #[serde(default)]
        icon: Option<crate::SidebarProfileIcon>,
    },
    Collapse {
        id: String,
        collapsed: bool,
    },
    Delete {
        id: String,
    },
    #[serde(rename_all = "camelCase")]
    Add {
        id: String,
        space_id: String,
    },
    #[serde(rename_all = "camelCase")]
    Remove {
        id: String,
        space_id: String,
    },
    #[serde(rename_all = "camelCase")]
    Move {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    Assign {
        space_id: String,
        #[serde(default)]
        profile_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<String>,
    },
}

impl SidebarProfileChange {
    pub fn id(&self) -> &str {
        match self {
            Self::Create { id, .. }
            | Self::Rename { id, .. }
            | Self::SetIcon { id, .. }
            | Self::Collapse { id, .. }
            | Self::Delete { id }
            | Self::Add { id, .. }
            | Self::Remove { id, .. }
            | Self::Move { id, .. } => id,
            Self::Assign { profile_id, .. } => profile_id.as_deref().unwrap_or(""),
        }
    }

    pub fn project(&self, profiles: &mut Vec<crate::SidebarProfile>) {
        match self {
            Self::Create { id, name, icon } => {
                if !profiles.iter().any(|p| &p.id == id) {
                    let icon = icon.clone().and_then(|i| i.normalized().ok().flatten());
                    profiles.push(crate::SidebarProfile {
                        id: id.clone(),
                        name: name.clone(),
                        space_ids: vec![],
                        collapsed: false,
                        icon,
                    });
                }
            }
            Self::Rename { id, name } => {
                if let Some(p) = profiles.iter_mut().find(|p| &p.id == id) {
                    p.name = name.clone();
                }
            }
            Self::SetIcon { id, icon } => {
                if let Some(p) = profiles.iter_mut().find(|p| &p.id == id) {
                    p.icon = icon.clone().and_then(|i| i.normalized().ok().flatten());
                }
            }
            Self::Collapse { id, collapsed } => {
                if let Some(p) = profiles.iter_mut().find(|p| &p.id == id) {
                    p.collapsed = *collapsed;
                }
            }
            Self::Delete { id } => profiles.retain(|p| &p.id != id),
            Self::Add { id, space_id } => {
                if let Some(p) = profiles.iter_mut().find(|p| &p.id == id)
                    && !p.space_ids.contains(space_id)
                {
                    p.space_ids.push(space_id.clone());
                }
            }
            Self::Remove { id, space_id } => {
                if let Some(p) = profiles.iter_mut().find(|p| &p.id == id) {
                    p.space_ids.retain(|s| s != space_id);
                }
            }
            Self::Move { id, after, before } => {
                let Some(from) = profiles.iter().position(|p| &p.id == id) else {
                    return;
                };
                let profile = profiles.remove(from);
                let ids: Vec<String> = profiles.iter().map(|p| p.id.clone()).collect();
                profiles.insert(section_insert_index(&ids, after, before), profile);
            }
            Self::Assign {
                space_id,
                profile_id,
                after,
                before,
            } => {
                if let Some(target) = profile_id
                    && !profiles.iter().any(|p| &p.id == target)
                {
                    return;
                }
                for p in profiles {
                    p.space_ids.retain(|s| s != space_id);
                    if profile_id.as_ref() == Some(&p.id) {
                        let index = section_insert_index(&p.space_ids, after, before);
                        p.space_ids.insert(index, space_id.clone());
                        p.collapsed = false;
                    }
                }
            }
        }
    }
}

pub fn section_insert_index(
    ids: &[String],
    after: &Option<String>,
    before: &Option<String>,
) -> usize {
    before
        .as_ref()
        .and_then(|v| ids.iter().position(|i| i == v))
        .or_else(|| {
            after
                .as_ref()
                .and_then(|v| ids.iter().position(|i| i == v).map(|i| i + 1))
        })
        .unwrap_or(ids.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn concurrent_keys_are_distinct_and_dense() {
        let a = pin_order_key_between(None, None, "0000000000001-000000-device-a").unwrap();
        let nonce = "0000000000001-000000-device-a";
        let encoded: String = nonce.bytes().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            a,
            format!("8{encoded}{}8", "0".repeat((149 - nonce.len()) * 2))
        );
        let b = pin_order_key_between(None, None, "0000000000001-000000-device-b").unwrap();
        assert!(a < b);
        let mid =
            pin_order_key_between(Some(&a), Some(&b), "0000000000002-000000-device-c").unwrap();
        assert!(a < mid && mid < b);
        let mut upper = a.clone();
        for i in 0..1000 {
            let key = pin_order_key_between(None, Some(&upper), &format!("{i:013}-000000-device"))
                .unwrap();
            assert!(key < upper && valid_pin_order_key(&key));
            upper = key;
        }
    }
    #[test]
    fn rejects_invalid_keys_and_bounds() {
        assert!(pin_order_key_between(Some("80"), None, "x").is_err());
        assert!(pin_order_key_between(Some("8"), Some("8"), "x").is_err());
    }
    #[test]
    fn section_assign_places_members_and_legacy_payloads_append() {
        let mut sections = vec![crate::SidebarSection {
            id: "s".into(),
            name: "S".into(),
            session_ids: vec!["a".into(), "b".into(), "c".into()],
            collapsed: true,
        }];
        SidebarSectionChange::Assign {
            session_id: "c".into(),
            section_id: Some("s".into()),
            after: Some("a".into()),
            before: Some("b".into()),
        }
        .project(&mut sections);
        assert_eq!(sections[0].session_ids, ["a", "c", "b"]);
        assert!(!sections[0].collapsed);
        let legacy: SidebarPinChange = serde_json::from_value(serde_json::json!({
            "action": "section",
            "change": {"action": "assign", "sessionId": "a", "sectionId": "s"}
        }))
        .unwrap();
        legacy.project_sections(&mut sections);
        assert_eq!(sections[0].session_ids, ["c", "b", "a"]);
        let json = serde_json::to_value(SidebarSectionChange::Assign {
            session_id: "a".into(),
            section_id: None,
            after: None,
            before: None,
        })
        .unwrap();
        assert_eq!(
            json,
            serde_json::json!({"action": "assign", "sessionId": "a", "sectionId": null})
        );
    }
    #[test]
    fn section_move_reorders_sections_by_anchor() {
        let section = |id: &str| crate::SidebarSection {
            id: id.into(),
            name: id.into(),
            session_ids: vec![],
            collapsed: false,
        };
        let mut sections = vec![section("a"), section("b"), section("c")];
        let order = |sections: &[crate::SidebarSection]| {
            sections.iter().map(|s| s.id.clone()).collect::<Vec<_>>()
        };
        let moved =
            |id: &str, after: Option<&str>, before: Option<&str>| SidebarSectionChange::Move {
                id: id.into(),
                after: after.map(Into::into),
                before: before.map(Into::into),
            };
        moved("c", None, Some("a")).project(&mut sections);
        assert_eq!(order(&sections), ["c", "a", "b"]);
        moved("c", Some("b"), None).project(&mut sections);
        assert_eq!(order(&sections), ["a", "b", "c"]);
        moved("a", Some("b"), Some("gone")).project(&mut sections);
        assert_eq!(order(&sections), ["b", "a", "c"]);
        moved("gone", None, Some("b")).project(&mut sections);
        assert_eq!(order(&sections), ["b", "a", "c"]);
        let json = serde_json::to_value(moved("a", None, Some("c"))).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"action": "move", "id": "a", "before": "c"})
        );
    }
    #[test]
    fn profile_changes_round_trip_on_the_wire() {
        use serde_json::json;
        let cases = [
            (
                SidebarProfileChange::Create {
                    id: "p1".into(),
                    name: "Work".into(),
                    icon: None,
                },
                json!({"action": "create", "id": "p1", "name": "Work"}),
            ),
            (
                SidebarProfileChange::Create {
                    id: "p2".into(),
                    name: "Clients".into(),
                    icon: Some(crate::SidebarProfileIcon {
                        emoji: Some("🚀".into()),
                        icon: None,
                        hue: Some("blue".into()),
                    }),
                },
                json!({"action": "create", "id": "p2", "name": "Clients", "icon": {"emoji": "🚀", "hue": "blue"}}),
            ),
            (
                SidebarProfileChange::Rename {
                    id: "p1".into(),
                    name: "Play".into(),
                },
                json!({"action": "rename", "id": "p1", "name": "Play"}),
            ),
            (
                SidebarProfileChange::SetIcon {
                    id: "p1".into(),
                    icon: Some(crate::SidebarProfileIcon {
                        emoji: None,
                        icon: Some("folder".into()),
                        hue: Some("emerald".into()),
                    }),
                },
                json!({"action": "setIcon", "id": "p1", "icon": {"icon": "folder", "hue": "emerald"}}),
            ),
            (
                SidebarProfileChange::Collapse {
                    id: "p1".into(),
                    collapsed: true,
                },
                json!({"action": "collapse", "id": "p1", "collapsed": true}),
            ),
            (
                SidebarProfileChange::Delete { id: "p1".into() },
                json!({"action": "delete", "id": "p1"}),
            ),
            (
                SidebarProfileChange::Add {
                    id: "p1".into(),
                    space_id: "s1".into(),
                },
                json!({"action": "add", "id": "p1", "spaceId": "s1"}),
            ),
            (
                SidebarProfileChange::Remove {
                    id: "p1".into(),
                    space_id: "s1".into(),
                },
                json!({"action": "remove", "id": "p1", "spaceId": "s1"}),
            ),
            (
                SidebarProfileChange::Move {
                    id: "p1".into(),
                    after: None,
                    before: Some("p2".into()),
                },
                json!({"action": "move", "id": "p1", "before": "p2"}),
            ),
            (
                SidebarProfileChange::Assign {
                    space_id: "s1".into(),
                    profile_id: Some("p1".into()),
                    after: Some("s0".into()),
                    before: None,
                },
                json!({"action": "assign", "spaceId": "s1", "profileId": "p1", "after": "s0"}),
            ),
            (
                SidebarProfileChange::Assign {
                    space_id: "s1".into(),
                    profile_id: None,
                    after: None,
                    before: None,
                },
                json!({"action": "assign", "spaceId": "s1", "profileId": null}),
            ),
        ];
        for (change, wire) in cases {
            assert_eq!(serde_json::to_value(&change).unwrap(), wire);
            let back: SidebarProfileChange = serde_json::from_value(wire.clone()).unwrap();
            assert_eq!(back, change);
            let wrapped = SidebarPinChange::Profile {
                change: change.clone(),
            };
            let outer = json!({"action": "profile", "change": wire});
            assert_eq!(serde_json::to_value(&wrapped).unwrap(), outer);
            let back: SidebarPinChange = serde_json::from_value(outer).unwrap();
            assert_eq!(back, wrapped);
            assert_eq!(back.session_id(), "");
            let mut pins = vec!["a".to_string()];
            back.project(&mut pins);
            assert_eq!(pins, ["a"]);
            let mut sections = vec![crate::SidebarSection {
                id: "s".into(),
                name: "S".into(),
                session_ids: vec!["a".into()],
                collapsed: false,
            }];
            back.project_sections(&mut sections);
            assert_eq!(sections[0].session_ids, ["a"]);
        }
        let section: SidebarPinChange = serde_json::from_value(json!({
            "action": "section",
            "change": {"action": "create", "id": "s", "name": "S"}
        }))
        .unwrap();
        assert!(matches!(section, SidebarPinChange::Section { .. }));
    }

    #[test]
    fn profile_changes_project_optimistically() {
        let mut profiles = Vec::new();
        let apply = |profiles: &mut Vec<crate::SidebarProfile>, change: SidebarProfileChange| {
            change.project(profiles)
        };
        apply(
            &mut profiles,
            SidebarProfileChange::Create {
                id: "p".into(),
                name: "Work".into(),
                icon: None,
            },
        );
        for space in ["s1", "s2", "s1"] {
            apply(
                &mut profiles,
                SidebarProfileChange::Add {
                    id: "p".into(),
                    space_id: space.into(),
                },
            );
        }
        apply(
            &mut profiles,
            SidebarProfileChange::Add {
                id: "gone".into(),
                space_id: "s3".into(),
            },
        );
        assert_eq!(
            profiles,
            [crate::SidebarProfile {
                id: "p".into(),
                name: "Work".into(),
                space_ids: vec!["s1".into(), "s2".into()],
                collapsed: false,
                icon: None,
            }]
        );
        apply(
            &mut profiles,
            SidebarProfileChange::Create {
                id: "p".into(),
                name: "Again".into(),
                icon: None,
            },
        );
        apply(
            &mut profiles,
            SidebarProfileChange::Rename {
                id: "p".into(),
                name: "Home".into(),
            },
        );
        apply(
            &mut profiles,
            SidebarProfileChange::SetIcon {
                id: "p".into(),
                icon: Some(crate::SidebarProfileIcon {
                    emoji: Some("🏠".into()),
                    icon: None,
                    hue: Some("amber".into()),
                }),
            },
        );
        apply(
            &mut profiles,
            SidebarProfileChange::Collapse {
                id: "p".into(),
                collapsed: true,
            },
        );
        apply(
            &mut profiles,
            SidebarProfileChange::Remove {
                id: "p".into(),
                space_id: "s1".into(),
            },
        );
        assert_eq!(profiles[0].name, "Home");
        assert_eq!(profiles[0].space_ids, ["s2"]);
        assert!(profiles[0].collapsed);
        assert_eq!(
            profiles[0].icon.as_ref().and_then(|i| i.emoji.as_deref()),
            Some("🏠")
        );
        apply(
            &mut profiles,
            SidebarProfileChange::Create {
                id: "p2".into(),
                name: "Clients".into(),
                icon: None,
            },
        );
        apply(
            &mut profiles,
            SidebarProfileChange::Move {
                id: "p2".into(),
                after: None,
                before: Some("p".into()),
            },
        );
        assert_eq!(
            profiles.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
            ["p2", "p"]
        );
        apply(
            &mut profiles,
            SidebarProfileChange::Assign {
                space_id: "s2".into(),
                profile_id: Some("p2".into()),
                after: None,
                before: None,
            },
        );
        assert_eq!(profiles[0].space_ids, ["s2"]);
        assert!(profiles[1].space_ids.is_empty());
        apply(
            &mut profiles,
            SidebarProfileChange::Assign {
                space_id: "s2".into(),
                profile_id: None,
                after: None,
                before: None,
            },
        );
        assert!(profiles[0].space_ids.is_empty());
        apply(
            &mut profiles,
            SidebarProfileChange::Delete { id: "p".into() },
        );
        apply(
            &mut profiles,
            SidebarProfileChange::Delete { id: "p2".into() },
        );
        assert!(profiles.is_empty());
        let state: crate::SidebarPreferencesState =
            serde_json::from_value(serde_json::json!({"synced": true, "initialized": true}))
                .unwrap();
        assert!(state.profiles.is_empty());
        let profile = crate::SidebarProfile {
            id: "p".into(),
            name: "Work".into(),
            space_ids: vec!["s1".into()],
            collapsed: false,
            icon: None,
        };
        assert_eq!(
            serde_json::to_value(&profile).unwrap(),
            serde_json::json!({"id": "p", "name": "Work", "spaceIds": ["s1"]})
        );
    }

    #[test]
    fn pending_move_does_not_revive_unpinned_item() {
        let mut ids = vec!["remote".into()];
        SidebarPinChange::Move {
            session_id: "gone".into(),
            after: None,
            before: None,
        }
        .project(&mut ids);
        assert_eq!(ids, vec!["remote"]);
    }
}

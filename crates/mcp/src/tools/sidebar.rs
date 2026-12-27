//! Tools for how the person's sidebar is organized: profiles (named groups of
//! projects the sidebar can be narrowed to) and sections (named groups of chats).
//! Both live in the workspace registry, so a change made here reaches every device.
//! A profile is shared by every environment: naming a project adds it on each device
//! that has a project by that name or path (narrow it with `device`).

use serde_json::{Value, json};
use zeronium_proto::{
    Chat, Device, SidebarPinChange, SidebarPreferencesState, SidebarProfile, SidebarProfileChange,
    SidebarProfileIcon, SidebarSection, SidebarSectionChange, Space,
};
use zeronium_rpc::methods;

use super::{ToolDef, Tools};

pub(super) const SIDEBAR: &str = "sidebar";

const MAX_NAME_CHARS: usize = 120;

pub(super) fn catalog() -> Vec<ToolDef> {
    vec![ToolDef {
        name: SIDEBAR,
        description: "Sidebar project sections (`profile`) and chat sections (`section`), synced across devices. Omit selectors to list; pass `make`, `profile`, or `section` to edit/delete.",
        input_schema: json!({
            "type": "object",
            "properties": {
                "make": { "enum": ["profile", "section"] },
                "profile": { "type": "string" },
                "section": { "type": "string" },
                "name": { "type": "string" },
                "add": { "type": "array", "items": { "type": "string" }, "description": "Projects (id/name/path) or chats (id/title)." },
                "remove": { "type": "array", "items": { "type": "string" } },
                "device": { "type": "string" },
                "icon": { "type": ["object", "null"], "description": "{emoji?,icon?,hue?} or null." },
                "collapsed": { "type": "boolean" },
                "delete": { "type": "boolean" }
            }
        }),
    }]
}

fn text<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
}

fn strings(args: &Value, key: &str) -> Vec<String> {
    args.get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

/// `add`/`remove` as the profile (`projects`) or section (`chats`) changes name them.
fn normalized(args: &Value, of: &str) -> Value {
    let mut args = args.clone();
    for verb in ["add", "remove"] {
        if let Some(items) = args.get(verb).cloned() {
            args[format!("{verb}_{of}")] = items;
        }
    }
    args
}

fn clean_name(name: &str, what: &str) -> Result<String, String> {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() {
        return Err(format!("a {what} needs a name"));
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(format!("a {what}'s name is {MAX_NAME_CHARS} characters at most"));
    }
    Ok(name)
}

fn icon_arg(args: &Value) -> Result<Option<SidebarProfileIcon>, String> {
    let Some(raw) = args.get("icon") else {
        return Ok(None);
    };
    if raw.is_null() {
        return Ok(None);
    }
    let parsed: SidebarProfileIcon = serde_json::from_value(raw.clone())
        .map_err(|_| "icon must be an object with emoji, icon and/or hue, or null".to_owned())?;
    parsed
        .normalized()
        .map_err(|reason| format!("invalid icon ({reason})"))
}

fn new_id(prefix: &str) -> String {
    format!("{prefix}-{}", uuid::Uuid::new_v4().simple())
}

/// One profile by id, or by name (any case).
pub(crate) fn find_profile<'a>(profiles: &'a [SidebarProfile], key: &str) -> Result<&'a SidebarProfile, String> {
    if let Some(profile) = profiles.iter().find(|p| p.id == key) {
        return Ok(profile);
    }
    let named: Vec<&SidebarProfile> = profiles.iter().filter(|p| p.name.eq_ignore_ascii_case(key)).collect();
    match named.as_slice() {
        [one] => Ok(one),
        [] => Err(format!(
            "no profile matches {key:?}; there are: {}",
            if profiles.is_empty() {
                "none yet".to_owned()
            } else {
                profiles.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(", ")
            }
        )),
        many => Err(format!(
            "{} profiles are named {key:?}; use an id: {}",
            many.len(),
            many.iter().map(|p| p.id.as_str()).collect::<Vec<_>>().join(", ")
        )),
    }
}

fn find_section<'a>(sections: &'a [SidebarSection], key: &str) -> Result<&'a SidebarSection, String> {
    if let Some(section) = sections.iter().find(|s| s.id == key) {
        return Ok(section);
    }
    let named: Vec<&SidebarSection> = sections.iter().filter(|s| s.name.eq_ignore_ascii_case(key)).collect();
    match named.as_slice() {
        [one] => Ok(one),
        [] => Err(format!(
            "no section matches {key:?}; there are: {}",
            if sections.is_empty() {
                "none yet".to_owned()
            } else {
                sections.iter().map(|s| s.name.as_str()).collect::<Vec<_>>().join(", ")
            }
        )),
        many => Err(format!(
            "{} sections are named {key:?}; use an id: {}",
            many.len(),
            many.iter().map(|s| s.id.as_str()).collect::<Vec<_>>().join(", ")
        )),
    }
}

/// Every project `key` names (by id, or its name or path on each device that has it),
/// kept to `device` when given.
pub(crate) fn projects_named(spaces: &[Space], key: &str, device: Option<&str>) -> Result<Vec<Space>, String> {
    let found = crate::zeronium::resolve_spaces_in(spaces, key).map_err(|e| e.to_string())?;
    let Some(device) = device else { return Ok(found) };
    let kept: Vec<Space> = found.into_iter().filter(|s| s.device_id == device).collect();
    if kept.is_empty() {
        return Err(format!("no project matches {key:?} on that device"));
    }
    Ok(kept)
}

fn profile_view(profile: &SidebarProfile, spaces: &[Space], devices: &[Device]) -> Value {
    let device_name = |id: &str| devices.iter().find(|d| d.id == id).map(|d| d.name.clone());
    let projects: Vec<Value> = profile
        .space_ids
        .iter()
        .filter_map(|id| spaces.iter().find(|s| &s.id == id))
        .map(|s| {
            json!({
                "id": s.id,
                "name": s.display_name(),
                "path": s.path,
                "deviceId": s.device_id,
                "deviceName": device_name(&s.device_id),
            })
        })
        .collect();
    let mut out = json!({
        "id": profile.id,
        "name": profile.name,
        "collapsed": profile.collapsed,
        "projects": projects,
    });
    if let Some(icon) = &profile.icon {
        out["icon"] = json!(icon);
    }
    out
}

fn section_view(section: &SidebarSection, chats: &[Chat]) -> Value {
    let chats: Vec<Value> = section
        .session_ids
        .iter()
        .map(|id| {
            let title = chats.iter().find(|c| &c.id == id).and_then(|c| c.title.clone());
            json!({ "id": id, "title": title })
        })
        .collect();
    json!({ "id": section.id, "name": section.name, "collapsed": section.collapsed, "chats": chats })
}

impl Tools {
    async fn sidebar_preferences(&self) -> Result<SidebarPreferencesState, String> {
        let value = self
            .zeronium
            .snapshot(methods::WATCH_SIDEBAR_PREFERENCES, json!({}))
            .await
            .map_err(|e| e.to_string())?;
        serde_json::from_value(value).map_err(|e| format!("the sidebar's settings came back unreadable: {e}"))
    }

    /// Applies each change in order, through the same registry write the desktop
    /// uses; returns the sidebar as it is after the last one.
    async fn change_sidebar(&self, changes: Vec<SidebarPinChange>) -> Result<Option<SidebarPreferencesState>, String> {
        let mut last = None;
        for change in changes {
            let reply = self
                .zeronium
                .mutate(json!({ "op": "changeSidebarPin", "change": change }))
                .await
                .map_err(|e| format!("{e:#}"))?;
            last = reply
                .get("sidebarPreferences")
                .cloned()
                .and_then(|v| serde_json::from_value::<SidebarPreferencesState>(v).ok());
        }
        Ok(last)
    }

    async fn device_filter(&self, args: &Value) -> Result<Option<String>, String> {
        match text(args, "device") {
            Some(key) => self.zeronium.resolve_device_id(Some(key)).await.map(Some).map_err(|e| e.to_string()),
            None => Ok(None),
        }
    }

    async fn profile_reply(&self, id: &str, state: Option<SidebarPreferencesState>) -> Result<Value, String> {
        let state = match state {
            Some(state) => state,
            None => self.sidebar_preferences().await?,
        };
        let (spaces, devices) = tokio::try_join!(self.zeronium.spaces(), self.zeronium.devices()).map_err(|e| e.to_string())?;
        let profile = state
            .profiles
            .iter()
            .find(|p| p.id == id)
            .ok_or("the profile was changed, but it can't be read back")?;
        Ok(profile_view(profile, &spaces, &devices))
    }

    async fn section_reply(&self, id: &str, state: Option<SidebarPreferencesState>) -> Result<Value, String> {
        let state = match state {
            Some(state) => state,
            None => self.sidebar_preferences().await?,
        };
        let chats = self.zeronium.chats().await.map_err(|e| e.to_string())?;
        let section = state
            .sections
            .iter()
            .find(|s| s.id == id)
            .ok_or("the section was changed, but it can't be read back")?;
        Ok(section_view(section, &chats))
    }

    pub(super) async fn sidebar(&self, tool: &str, args: Value) -> Result<Value, String> {
        let args = if args.is_null() { json!({}) } else { args };
        if !args.is_object() {
            return Err("invalid arguments: expected an object".into());
        }
        let profile_change = |change| SidebarPinChange::Profile { change };
        let section_change = |change| SidebarPinChange::Section { change };
        if tool != SIDEBAR {
            return Err(format!("unknown tool: {tool}"));
        }
        let delete = args.get("delete").and_then(Value::as_bool).unwrap_or(false);
        let (op, args) = match (text(&args, "make"), text(&args, "profile"), text(&args, "section")) {
            (None, None, None) => ("list", args),
            (Some(make), None, None) => match make {
                "profile" => ("create_profile", normalized(&args, "projects")),
                "section" => ("create_section", normalized(&args, "chats")),
                other => return Err(format!("make a \"profile\" or a \"section\", not {other:?}")),
            },
            (None, Some(_), None) => (
                if delete { "delete_profile" } else { "update_profile" },
                normalized(&args, "projects"),
            ),
            (None, None, Some(_)) => (
                if delete { "delete_section" } else { "update_section" },
                normalized(&args, "chats"),
            ),
            _ => return Err("name one thing: make, profile or section".into()),
        };
        match op {
            "list" => {
                let state = self.sidebar_preferences().await?;
                let (spaces, devices, chats) =
                    tokio::try_join!(self.zeronium.spaces(), self.zeronium.devices(), self.zeronium.chats())
                        .map_err(|e| e.to_string())?;
                Ok(json!({
                    "profiles": state.profiles.iter().map(|p| profile_view(p, &spaces, &devices)).collect::<Vec<_>>(),
                    "sections": state.sections.iter().map(|s| section_view(s, &chats)).collect::<Vec<_>>(),
                }))
            }
            "create_profile" => {
                let name = clean_name(text(&args, "name").unwrap_or_default(), "profile")?;
                let state = self.sidebar_preferences().await?;
                if let Some(taken) = state.profiles.iter().find(|p| p.name.eq_ignore_ascii_case(&name)) {
                    return Err(format!("there's already a profile named {:?} (id {})", taken.name, taken.id));
                }
                let device = self.device_filter(&args).await?;
                let spaces = self.zeronium.spaces().await.map_err(|e| e.to_string())?;
                let mut members: Vec<String> = Vec::new();
                for key in strings(&args, "add_projects") {
                    for space in projects_named(&spaces, &key, device.as_deref())? {
                        if !members.contains(&space.id) {
                            members.push(space.id);
                        }
                    }
                }
                let id = new_id("profile");
                let icon = icon_arg(&args)?;
                let mut changes = vec![profile_change(SidebarProfileChange::Create { id: id.clone(), name, icon })];
                changes.extend(members.into_iter().map(|space_id| {
                    profile_change(SidebarProfileChange::Add { id: id.clone(), space_id })
                }));
                let state = self.change_sidebar(changes).await?;
                self.profile_reply(&id, state).await
            }
            "update_profile" => {
                let key = text(&args, "profile").ok_or("name the profile (its id or name)")?;
                let state = self.sidebar_preferences().await?;
                let profile = find_profile(&state.profiles, key)?.clone();
                let device = self.device_filter(&args).await?;
                let spaces = self.zeronium.spaces().await.map_err(|e| e.to_string())?;
                let mut changes = Vec::new();
                if let Some(name) = text(&args, "name") {
                    let name = clean_name(name, "profile")?;
                    if let Some(taken) = state
                        .profiles
                        .iter()
                        .find(|p| p.id != profile.id && p.name.eq_ignore_ascii_case(&name))
                    {
                        return Err(format!("there's already a profile named {:?} (id {})", taken.name, taken.id));
                    }
                    changes.push(profile_change(SidebarProfileChange::Rename { id: profile.id.clone(), name }));
                }
                if args.get("icon").is_some() {
                    let icon = icon_arg(&args)?;
                    changes.push(profile_change(SidebarProfileChange::SetIcon { id: profile.id.clone(), icon }));
                }
                if let Some(collapsed) = args.get("collapsed").and_then(Value::as_bool) {
                    changes.push(profile_change(SidebarProfileChange::Collapse { id: profile.id.clone(), collapsed }));
                }
                for key in strings(&args, "add_projects") {
                    for space in projects_named(&spaces, &key, device.as_deref())? {
                        changes.push(profile_change(SidebarProfileChange::Add { id: profile.id.clone(), space_id: space.id }));
                    }
                }
                for key in strings(&args, "remove_projects") {
                    let ids: Vec<String> = if profile.space_ids.contains(&key) {
                        vec![key.clone()]
                    } else {
                        projects_named(&spaces, &key, device.as_deref())?
                            .into_iter()
                            .map(|s| s.id)
                            .filter(|id| profile.space_ids.contains(id))
                            .collect()
                    };
                    if ids.is_empty() {
                        return Err(format!("{key:?} isn't in the profile {:?}", profile.name));
                    }
                    changes.extend(ids.into_iter().map(|space_id| {
                        profile_change(SidebarProfileChange::Remove { id: profile.id.clone(), space_id })
                    }));
                }
                if changes.is_empty() {
                    return Err("nothing to change: give name, add_projects, remove_projects or delete".into());
                }
                let state = self.change_sidebar(changes).await?;
                self.profile_reply(&profile.id, state).await
            }
            "delete_profile" => {
                let key = text(&args, "profile").ok_or("name the profile (its id or name)")?;
                let state = self.sidebar_preferences().await?;
                let profile = find_profile(&state.profiles, key)?.clone();
                self.change_sidebar(vec![profile_change(SidebarProfileChange::Delete { id: profile.id.clone() })])
                    .await?;
                Ok(json!({ "deleted": { "id": profile.id, "name": profile.name } }))
            }
            "create_section" => {
                let name = clean_name(text(&args, "name").unwrap_or_default(), "section")?;
                let chats = self.zeronium.chats().await.map_err(|e| e.to_string())?;
                let mut members = Vec::new();
                for key in strings(&args, "add_chats") {
                    members.push(crate::zeronium::resolve_chat_in(&chats, &key).map_err(|e| e.to_string())?.id);
                }
                let id = new_id("section");
                let mut changes = vec![section_change(SidebarSectionChange::Create { id: id.clone(), name })];
                changes.extend(members.into_iter().map(|session_id| {
                    section_change(SidebarSectionChange::Assign {
                        session_id,
                        section_id: Some(id.clone()),
                        after: None,
                        before: None,
                    })
                }));
                let state = self.change_sidebar(changes).await?;
                self.section_reply(&id, state).await
            }
            "update_section" => {
                let key = text(&args, "section").ok_or("name the section (its id or name)")?;
                let state = self.sidebar_preferences().await?;
                let section = find_section(&state.sections, key)?.clone();
                let chats = self.zeronium.chats().await.map_err(|e| e.to_string())?;
                let mut changes = Vec::new();
                if let Some(name) = text(&args, "name") {
                    let name = clean_name(name, "section")?;
                    changes.push(section_change(SidebarSectionChange::Rename { id: section.id.clone(), name }));
                }
                for key in strings(&args, "add_chats") {
                    let chat = crate::zeronium::resolve_chat_in(&chats, &key).map_err(|e| e.to_string())?;
                    changes.push(section_change(SidebarSectionChange::Assign {
                        session_id: chat.id,
                        section_id: Some(section.id.clone()),
                        after: None,
                        before: None,
                    }));
                }
                for key in strings(&args, "remove_chats") {
                    let id = if section.session_ids.contains(&key) {
                        key.clone()
                    } else {
                        crate::zeronium::resolve_chat_in(&chats, &key).map_err(|e| e.to_string())?.id
                    };
                    if !section.session_ids.contains(&id) {
                        return Err(format!("{key:?} isn't in the section {:?}", section.name));
                    }
                    changes.push(section_change(SidebarSectionChange::Assign {
                        session_id: id,
                        section_id: None,
                        after: None,
                        before: None,
                    }));
                }
                // Last, as moving a chat in opens the section.
                if let Some(collapsed) = args.get("collapsed").and_then(Value::as_bool) {
                    changes.push(section_change(SidebarSectionChange::Collapse { id: section.id.clone(), collapsed }));
                }
                if changes.is_empty() {
                    return Err("nothing to change: give name, collapsed, add_chats, remove_chats or delete".into());
                }
                let state = self.change_sidebar(changes).await?;
                self.section_reply(&section.id, state).await
            }
            "delete_section" => {
                let key = text(&args, "section").ok_or("name the section (its id or name)")?;
                let state = self.sidebar_preferences().await?;
                let section = find_section(&state.sections, key)?.clone();
                self.change_sidebar(vec![section_change(SidebarSectionChange::Delete { id: section.id.clone() })])
                    .await?;
                Ok(json!({ "deleted": { "id": section.id, "name": section.name } }))
            }
            _ => unreachable!("every op is matched above"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    use async_trait::async_trait;
    use futures::StreamExt;
    use zeronium_rpc::{RpcError, RpcReply, RpcService, memory_client};

    use crate::zeronium::{Origin, Zeronium};

    /// A registry with two devices, a project cloned on both and one only on the
    /// second, and sidebar changes applied as the engine projects them.
    #[derive(Default)]
    struct Registry {
        state: Mutex<SidebarPreferencesState>,
        mutations: Mutex<Vec<Value>>,
    }

    fn stream(item: Value) -> RpcReply {
        RpcReply::Stream(futures::stream::iter(vec![item]).boxed())
    }

    #[async_trait]
    impl RpcService for Registry {
        async fn handle(&self, method: &str, params: Value) -> Result<RpcReply, RpcError> {
            Ok(match method {
                methods::LOCAL_DEVICE => RpcReply::Value(json!({ "deviceId": "dev-local" })),
                methods::WATCH_DEVICES => stream(json!([
                    { "id": "dev-local", "name": "Laptop", "platform": "linux", "lastSeenAt": null },
                    { "id": "dev-remote", "name": "Worker", "platform": "linux", "lastSeenAt": null }
                ])),
                methods::WATCH_SPACES => stream(json!([
                    { "id": "space-1", "deviceId": "dev-local", "path": "/repo/comet", "gitDetected": true, "createdAt": "2026-09-01T00:00:00Z" },
                    { "id": "space-remote", "deviceId": "dev-remote", "path": "/repo/comet", "gitDetected": true, "createdAt": "2026-09-01T00:00:00Z" },
                    { "id": "space-unique", "deviceId": "dev-remote", "path": "/repo/unique", "gitDetected": true, "createdAt": "2026-09-01T00:00:00Z" }
                ])),
                methods::WATCH_CHATS => stream(json!([
                    { "id": "chat-alpha-1", "deviceId": "dev-local", "title": "Alpha", "archived": false, "createdAt": "2026-09-01T00:00:00Z" },
                    { "id": "chat-beta-2", "deviceId": "dev-local", "title": "Beta", "archived": false, "createdAt": "2026-09-01T00:00:00Z" }
                ])),
                methods::WATCH_SIDEBAR_PREFERENCES => stream(serde_json::to_value(&*self.state.lock().unwrap()).unwrap()),
                methods::MUTATE => {
                    self.mutations.lock().unwrap().push(params.clone());
                    let change: SidebarPinChange = serde_json::from_value(params["change"].clone())
                        .map_err(|e| RpcError::BadParams(e.to_string()))?;
                    let mut state = self.state.lock().unwrap();
                    match &change {
                        SidebarPinChange::Profile { change } => change.project(&mut state.profiles),
                        other => other.project_sections(&mut state.sections),
                    }
                    RpcReply::Value(json!({ "ok": true, "sidebarPreferences": *state }))
                }
                other => return Err(RpcError::UnknownMethod(other.into())),
            })
        }
    }

    fn tools(registry: Arc<Registry>) -> Tools {
        Tools::new(Arc::new(Zeronium::with_client(memory_client(registry), Origin::default())))
    }

    fn ids(value: &Value, key: &str) -> Vec<String> {
        value[key].as_array().unwrap().iter().map(|p| p["id"].as_str().unwrap().to_owned()).collect()
    }

    #[tokio::test]
    async fn one_thing_at_a_time() {
        let tools = tools(Arc::new(Registry::default()));
        let both = tools.call(SIDEBAR, json!({ "profile": "a", "section": "b" })).await.unwrap_err();
        assert!(both.contains("name one thing"), "{both}");
        let odd = tools.call(SIDEBAR, json!({ "make": "folder", "name": "x" })).await.unwrap_err();
        assert!(odd.contains("not \"folder\""), "{odd}");
        let listed = tools.call(SIDEBAR, json!({})).await.unwrap();
        assert_eq!(listed, json!({ "profiles": [], "sections": [] }));
    }

    #[tokio::test]
    async fn a_profile_holds_a_project_on_every_device_that_has_it() {
        let registry = Arc::new(Registry::default());
        let tools = tools(registry.clone());
        let made = tools
            .call(SIDEBAR, json!({ "make": "profile", "name": "  Work  ", "add": ["comet", "/repo/unique"] }))
            .await
            .unwrap();
        assert_eq!(made["name"], "Work");
        assert_eq!(ids(&made, "projects"), ["space-1", "space-remote", "space-unique"]);
        assert_eq!(made["projects"][1]["deviceName"], "Worker");
        assert!(made["id"].as_str().unwrap().starts_with("profile-"));

        let taken = tools.call(SIDEBAR, json!({ "make": "profile", "name": "work" })).await.unwrap_err();
        assert!(taken.contains("already a profile"), "{taken}");

        let only_here = tools
            .call(SIDEBAR, json!({ "make": "profile", "name": "Here", "add": ["comet"], "device": "Laptop" }))
            .await
            .unwrap();
        assert_eq!(ids(&only_here, "projects"), ["space-1"]);
        let nowhere = tools
            .call(SIDEBAR, json!({ "make": "profile", "name": "Nope", "add": ["unique"], "device": "Laptop" }))
            .await
            .unwrap_err();
        assert!(nowhere.contains("on that device"), "{nowhere}");

        let changed = tools
            .call(
                SIDEBAR,
                json!({ "profile": "work", "name": "Clients", "remove": ["comet"], "device": "dev-remote" }),
            )
            .await
            .unwrap();
        assert_eq!(changed["name"], "Clients");
        assert_eq!(ids(&changed, "projects"), ["space-1", "space-unique"]);
        let missing = tools
            .call(SIDEBAR, json!({ "profile": "Here", "remove": ["unique"] }))
            .await
            .unwrap_err();
        assert!(missing.contains("isn't in the profile"), "{missing}");

        let listed = tools.call(SIDEBAR, json!({})).await.unwrap();
        assert_eq!(
            listed["profiles"].as_array().unwrap().iter().map(|p| p["name"].as_str().unwrap()).collect::<Vec<_>>(),
            ["Clients", "Here"]
        );
        tools.call(SIDEBAR, json!({ "profile": "Clients", "delete": true })).await.unwrap();
        let listed = tools.call(SIDEBAR, json!({})).await.unwrap();
        assert_eq!(listed["profiles"].as_array().unwrap().len(), 1);
        let gone = tools.call(SIDEBAR, json!({ "profile": "Clients", "delete": true })).await.unwrap_err();
        assert!(gone.contains("no profile matches"), "{gone}");
        assert!(
            registry.mutations.lock().unwrap().iter().all(|m| m["op"] == "changeSidebarPin"),
            "every change goes through the registry's sidebar write"
        );
    }

    #[tokio::test]
    async fn a_section_gathers_chats() {
        let registry = Arc::new(Registry::default());
        let tools = tools(registry.clone());
        let made = tools.call(SIDEBAR, json!({ "make": "section", "name": "Today", "add": ["Alpha"] })).await.unwrap();
        assert_eq!(ids(&made, "chats"), ["chat-alpha-1"]);
        assert_eq!(made["chats"][0]["title"], "Alpha");
        let changed = tools
            .call(
                SIDEBAR,
                json!({ "section": "today", "name": "This week", "add": ["chat-beta"], "remove": ["Alpha"], "collapsed": true }),
            )
            .await
            .unwrap();
        assert_eq!((changed["name"].clone(), changed["collapsed"].clone()), (json!("This week"), json!(true)));
        assert_eq!(ids(&changed, "chats"), ["chat-beta-2"]);
        let outside = tools
            .call(SIDEBAR, json!({ "section": "This week", "remove": ["Alpha"] }))
            .await
            .unwrap_err();
        assert!(outside.contains("isn't in the section"), "{outside}");
        let nothing = tools.call(SIDEBAR, json!({ "section": "This week" })).await.unwrap_err();
        assert!(nothing.contains("nothing to change"), "{nothing}");
        tools.call(SIDEBAR, json!({ "section": "This week", "delete": true })).await.unwrap();
        assert!(tools.call(SIDEBAR, json!({})).await.unwrap()["sections"].as_array().unwrap().is_empty());
    }

    #[test]
    fn names_are_tidied_and_bounded() {
        assert_eq!(clean_name("  a   b ", "profile").unwrap(), "a b");
        assert!(clean_name("   ", "profile").is_err());
        assert!(clean_name(&"x".repeat(121), "section").is_err());
    }
}

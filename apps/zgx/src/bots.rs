//! Bot projects for the window: make one, read its setup (instructions, knowledge,
//! memory, skills, MCP servers), change it, and the person's skill library. Each call
//! goes to the engine of the project's device (`targetDeviceId` when it's another).
//! The engine's words (camelCase) reach the script in its own (snake_case).

use serde_json::{Map, Value as Json, json};
use zgx_desktop::WindowContext;
use zgx_script::{ScriptHost, Value};

use crate::{engine, host_util::text};

pub fn install(cx: &mut WindowContext, host: &ScriptHost) {
    host.async_action("bots.create", |arg| { let allowed = crate::plugins::preview::refuse("bots.create"); async move {
        allowed?;
        let name = field(&arg, "name").ok_or("Give it a name")?;
        let mut params = json!({
            "name": name,
            "skills": list(&arg, "skills"),
            "mcpServers": list(&arg, "mcp"),
        });
        if let Some(instructions) = field(&arg, "instructions") {
            params["instructions"] = Json::from(instructions);
        }
        let profile = call("CreateBotProject", params, &arg).await?;
        Ok(value(&profile_for_script(&profile)))
    } });
    host.async_action("bots.profile", |arg| async move {
        let space = field(&arg, "space").ok_or("no project")?;
        let mut params = json!({ "spaceId": space });
        if let Some(skill) = field(&arg, "skill") {
            params["skill"] = Json::from(skill);
        }
        let profile = call("GetProjectProfile", params, &arg).await?;
        Ok(value(&profile_for_script(&profile)))
    });
    host.async_action("bots.update", |arg| { let allowed = crate::plugins::preview::refuse("bots.update"); async move {
        allowed?;
        let space = field(&arg, "space").ok_or("no project")?;
        let params = update_params(&space, &arg)?;
        let profile = call("UpdateProjectProfile", params, &arg).await?;
        Ok(value(&profile_for_script(&profile)))
    } });
    host.async_action("bots.library", |arg| async move {
        let mut params = json!({});
        if let Some(skill) = field(&arg, "skill") {
            params["skill"] = Json::from(skill);
        }
        let found = call("ListSkillLibrary", params, &arg).await?;
        Ok(value(&library_for_script(&found)))
    });
    host.async_action("bots.library_update", |arg| { let allowed = crate::plugins::preview::refuse("bots.library_update"); async move {
        allowed?;
        let op = field(&arg, "op").ok_or("no change")?;
        let params = match op.as_str() {
            "save" => json!({
                "op": "save",
                "name": field(&arg, "name").ok_or("Give the skill a name")?,
                "description": field(&arg, "description").unwrap_or_default(),
                "body": raw(&arg, "body"),
            }),
            "save_from_project" => json!({
                "op": "saveFromProject",
                "spaceId": field(&arg, "space").ok_or("no project")?,
                "name": field(&arg, "name").ok_or("no skill")?,
            }),
            "remove" => json!({ "op": "remove", "name": field(&arg, "name").ok_or("no skill")? }),
            other => return Err(format!("unknown change: {other}")),
        };
        let found = call("UpdateSkillLibrary", params, &arg).await?;
        Ok(value(&library_for_script(&found)))
    } });
    let dialogs = cx.dialogs.clone();
    host.async_action("bots.pick_files", move |arg| {
        let dialogs = dialogs.clone();
        async move {
            let title = field(&arg, "title").unwrap_or_else(|| "Add to Knowledge".into());
            let chosen = dialogs
                .open_files(zgx_desktop::FileDialogOptions::new(title))
                .await
                .map_err(|e| e.to_string())?;
            let paths: Vec<Json> = chosen
                .into_iter()
                .flatten()
                .map(|p| Json::from(p.to_string_lossy().into_owned()))
                .collect();
            Ok(value(&Json::Array(paths)))
        }
    });
}

/// The engine's `UpdateProjectProfile` params for the script's change (`op` and its
/// fields, in the script's words).
fn update_params(space: &str, arg: &Value) -> Result<Json, String> {
    let op = field(arg, "op").ok_or("no change")?;
    let mut params = match op.as_str() {
        "instructions" => json!({ "op": "setInstructions", "instructions": raw(arg, "instructions") }),
        "attach" => json!({ "op": "attachMcpServer", "server": field(arg, "server").ok_or("no server")? }),
        "detach" => json!({ "op": "detachMcpServer", "server": field(arg, "server").ok_or("no server")? }),
        "write_skill" => json!({
            "op": "writeSkill",
            "name": field(arg, "name").ok_or("Give the skill a name")?,
            "description": field(arg, "description").unwrap_or_default(),
            "body": raw(arg, "body"),
        }),
        "remove_skill" => json!({ "op": "removeSkill", "name": field(arg, "name").ok_or("no skill")? }),
        "add_skill" => {
            let mut add = json!({
                "op": "addSkill",
                "name": field(arg, "name").ok_or("no skill")?,
                "replace": arg.field("replace").is_some_and(Value::truthy),
            });
            if let Some(from) = field(arg, "from_space") {
                add["fromSpaceId"] = Json::from(from);
            }
            add
        }
        "write_note" => json!({
            "op": "writeNote",
            "area": field(arg, "area").unwrap_or_else(|| "knowledge".into()),
            "path": field(arg, "path").ok_or("Give the note a name")?,
            "text": raw(arg, "text"),
        }),
        "remove_note" => json!({
            "op": "removeNote",
            "area": field(arg, "area").unwrap_or_else(|| "knowledge".into()),
            "path": field(arg, "path").ok_or("no note")?,
        }),
        "import" => json!({
            "op": "importNotes",
            "area": field(arg, "area").unwrap_or_else(|| "knowledge".into()),
            "paths": list(arg, "paths"),
        }),
        other => return Err(format!("unknown change: {other}")),
    };
    params["spaceId"] = Json::from(space);
    Ok(params)
}

async fn call(method: &str, mut params: Json, arg: &Value) -> Result<Json, String> {
    if let Some(device) = crate::files::route_to(field(arg, "device")).await {
        params["targetDeviceId"] = Json::from(device);
    }
    engine::get().call(method, params).await.map_err(said)
}

fn said(error: String) -> String {
    let lower = error.to_ascii_lowercase();
    if lower.contains("unknown method") || lower.contains("unknownmethod") {
        "unsupported".into()
    } else {
        error
    }
}

fn note(n: &Json) -> Json {
    json!({
        "path": n["path"],
        "bytes": n["bytes"].as_u64().unwrap_or(0),
        "modified_ms": n["modifiedAtMs"],
    })
}

fn notes(list: &Json) -> Vec<Json> {
    list.as_array().into_iter().flatten().map(note).collect()
}

fn skill(s: &Json) -> Json {
    json!({ "name": s["name"], "description": s["description"].as_str().unwrap_or("") })
}

fn profile_for_script(p: &Json) -> Json {
    let servers: Vec<Json> = p["mcpServers"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|s| {
            json!({
                "id": s["id"],
                "name": s["name"],
                "agent_name": s["agentName"],
                "account": s["account"],
                "status": s["status"],
                "enabled": s["enabled"].as_bool().unwrap_or(false),
                "attached": s["attached"].as_bool().unwrap_or(false),
            })
        })
        .collect();
    let mut out = Map::new();
    out.insert("space".into(), p["spaceId"].clone());
    out.insert("device".into(), p["deviceId"].clone());
    out.insert("name".into(), p["name"].clone());
    out.insert("kind".into(), p["kind"].clone());
    out.insert("instructions".into(), Json::from(p["instructions"].as_str().unwrap_or("")));
    out.insert(
        "skills".into(),
        Json::Array(p["skills"].as_array().into_iter().flatten().map(skill).collect()),
    );
    out.insert("knowledge".into(), Json::Array(notes(&p["knowledge"])));
    out.insert("memory".into(), Json::Array(notes(&p["memory"])));
    out.insert("memory_index".into(), Json::from(p["memoryIndex"].as_str().unwrap_or("")));
    out.insert("mcp".into(), Json::Array(servers));
    if p["skill"].is_object() {
        out.insert(
            "skill".into(),
            json!({
                "name": p["skill"]["name"],
                "description": p["skill"]["description"].as_str().unwrap_or(""),
                "body": p["skill"]["body"].as_str().unwrap_or(""),
            }),
        );
    }
    Json::Object(out)
}

fn library_for_script(found: &Json) -> Json {
    let mut out = json!({
        "skills": found["skills"].as_array().into_iter().flatten().map(skill).collect::<Vec<_>>(),
    });
    if found["skill"].is_object() {
        out["skill"] = json!({
            "name": found["skill"]["name"],
            "description": found["skill"]["description"].as_str().unwrap_or(""),
            "body": found["skill"]["body"].as_str().unwrap_or(""),
        });
    }
    out
}

fn field(arg: &Value, key: &str) -> Option<String> {
    arg.field(key).map(text).filter(|s| !s.trim().is_empty())
}

/// A text field as typed, blank or not (instructions, a skill's body, a note).
fn raw(arg: &Value, key: &str) -> String {
    arg.field(key).map(text).unwrap_or_default()
}

/// A list of strings the script passed (`{ "a", "b" }`).
fn list(arg: &Value, key: &str) -> Vec<String> {
    let Some(items) = arg.field(key) else {
        return Vec::new();
    };
    let json: Json = serde_json::from_str(&items.to_json()).unwrap_or(Json::Null);
    json.as_array()
        .into_iter()
        .flatten()
        .filter_map(Json::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn value(json: &Json) -> Value {
    Value::from_json(&json.to_string()).unwrap_or(Value::Nil)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arg(json: &str) -> Value {
        Value::from_json(json).unwrap()
    }

    #[test]
    fn a_profile_reaches_the_script_in_its_words() {
        let out = profile_for_script(&json!({
            "spaceId": "s", "deviceId": "d", "name": "Acme", "kind": "bot",
            "instructions": "Be kind.\n",
            "skills": [{ "name": "triage", "description": "Sorts." }],
            "knowledge": [{ "path": "refunds.md", "bytes": 12, "modifiedAtMs": 5 }],
            "memory": [],
            "memoryIndex": "# Memory\n",
            "mcpServers": [{ "id": "slack", "name": "Slack", "agentName": "slack", "account": "Work", "status": "connected", "enabled": true, "attached": true }],
        }));
        assert_eq!(out["space"], "s");
        assert_eq!(out["kind"], "bot");
        assert_eq!(out["skills"][0]["name"], "triage");
        assert_eq!(out["knowledge"][0]["modified_ms"], 5);
        assert_eq!(out["memory_index"], "# Memory\n");
        assert_eq!(out["mcp"][0]["agent_name"], "slack");
        assert_eq!(out["mcp"][0]["attached"], true);
        assert!(out.get("skill").is_none());
    }

    #[test]
    fn script_changes_become_engine_ops() {
        let p = update_params("s", &arg(r#"{"op":"attach","server":"slack"}"#)).unwrap();
        assert_eq!(p, json!({ "op": "attachMcpServer", "server": "slack", "spaceId": "s" }));
        let p = update_params("s", &arg(r#"{"op":"instructions","instructions":""}"#)).unwrap();
        assert_eq!(p["op"], "setInstructions");
        assert_eq!(p["instructions"], "");
        let p = update_params("s", &arg(r#"{"op":"import","paths":["/a/b.pdf"," "]}"#)).unwrap();
        assert_eq!(p["paths"], json!(["/a/b.pdf"]));
        assert_eq!(p["area"], "knowledge");
        let p = update_params("s", &arg(r#"{"op":"add_skill","name":"triage","from_space":"t"}"#)).unwrap();
        assert_eq!(p["fromSpaceId"], "t");
        assert_eq!(p["replace"], false);
        assert!(update_params("s", &arg(r#"{"op":"drop_everything"}"#)).is_err());
        assert!(update_params("s", &arg(r#"{"op":"attach"}"#)).is_err());
    }

    #[test]
    fn an_engine_from_before_bots_says_unsupported() {
        assert_eq!(said("Unknown method: GetProjectProfile".into()), "unsupported");
    }
}

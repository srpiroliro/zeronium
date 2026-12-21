//! Agent tools for bot projects: make one, read it, and change its instructions,
//! skills, knowledge, memory and MCP servers. Each acts on the project's own device
//! (forwarded there with `targetDeviceId`). The person's skill library is only read:
//! agents copy from it, never change it.

use serde_json::{Value, json};
use zeronium_proto::Space;
use zeronium_rpc::{RpcError, methods};

use super::{ToolDef, Tools};

fn plain(error: RpcError) -> String {
    match error {
        RpcError::Failed(message) => message,
        RpcError::UnknownMethod(_) => {
            "That device's Zeronium doesn't have bot projects yet; update Zeronium there to use them.".into()
        }
        other => other.to_string(),
    }
}

pub(super) const CREATE_PROJECT: &str = "create_project";
pub(super) const GET_PROJECT: &str = "get_project";
pub(super) const UPDATE_PROJECT: &str = "update_project";
pub(super) const LIST_SKILL_LIBRARY: &str = "list_skill_library";
pub(super) const ADD_PROJECT_SKILL: &str = "add_project_skill";
pub(super) const WRITE_PROJECT_SKILL: &str = "write_project_skill";
pub(super) const WRITE_PROJECT_NOTE: &str = "write_project_note";

pub(super) const NAMES: [&str; 7] = [
    CREATE_PROJECT,
    GET_PROJECT,
    UPDATE_PROJECT,
    LIST_SKILL_LIBRARY,
    ADD_PROJECT_SKILL,
    WRITE_PROJECT_SKILL,
    WRITE_PROJECT_NOTE,
];

const PROJECT_ARG: &str = "Id, name or path (list_projects); this chat's if omitted.";

pub(super) fn catalog() -> Vec<ToolDef> {
    let project = || json!({ "type": "string", "description": PROJECT_ARG });
    let names = |what: &str| json!({ "type": "array", "items": { "type": "string" }, "description": what });
    vec![
        ToolDef {
            name: CREATE_PROJECT,
            description: "Make a project (start chats with create_chat, project = its id). With `path`: that folder on `device`, as \"Add project\" does (`existed` if it already was). Without: a bot project Zeronium keeps, set up through instructions, notes, skills and MCP servers.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Default: the folder's." },
                    "path": { "type": "string", "description": "A folder's full path (/… or ~/…)." },
                    "instructions": { "type": "string", "description": "Bot: its AGENTS.md." },
                    "mcp_servers": names("Bot: MCP servers (id or agentName); its chats get only these."),
                    "skills": names("Bot: library skills to copy in."),
                    "device": { "type": "string", "description": "Device (id or name)." }
                }
            }),
        },
        ToolDef {
            name: GET_PROJECT,
            description: "A project's setup: kind (bot or folder), instructions (its AGENTS.md), skills (name, description), knowledge and memory (its notes' paths and sizes) and every MCP server on its device with `attached` (whether its chats may use it). A folder project's chats use every server. Pass `skill` for one skill whole (name, description, body).",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project": project(),
                    "skill": { "type": "string", "description": "A skill's name, to get it whole." }
                }
            }),
        },
        ToolDef {
            name: UPDATE_PROJECT,
            description: "Change a bot project: replace its instructions, attach or detach MCP servers the person added (new ones or sign-ins: request_mcp_change), remove skills or notes. Returns it as get_project does.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project": project(),
                    "instructions": { "type": "string", "description": "Its whole new instructions (AGENTS.md). Read them with get_project first to change part." },
                    "attach_mcp": names("MCP servers to let its chats use (id or agentName)."),
                    "detach_mcp": names("MCP servers to take away from it."),
                    "remove_skills": names("Its skills to delete, by name."),
                    "remove_notes": {
                        "type": "array",
                        "description": "Notes to delete.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "area": { "type": "string", "enum": ["knowledge", "memory"] },
                                "path": { "type": "string" }
                            },
                            "required": ["area", "path"]
                        }
                    }
                }
            }),
        },
        ToolDef {
            name: LIST_SKILL_LIBRARY,
            description: "The person's skill library on a device: their own skills, ready to copy into projects (add_project_skill). Pass `skill` for one whole. Agents can't change the library; the person does, in Zeronium.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "skill": { "type": "string", "description": "A skill's name, to get it whole." },
                    "device": { "type": "string", "description": "Device (id or name). Omit for this one." }
                }
            }),
        },
        ToolDef {
            name: ADD_PROJECT_SKILL,
            description: "Copy a skill into a bot project: from the skill library, or from another project on the same device (`from_project`). The project gets its own copy, to change as it needs.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project": project(),
                    "name": { "type": "string", "description": "The skill's name." },
                    "from_project": { "type": "string", "description": "Copy it from this project (id, name or path) instead of the library." },
                    "replace": { "type": "boolean", "description": "Replace the project's own skill of that name. Default false." }
                },
                "required": ["name"]
            }),
        },
        ToolDef {
            name: WRITE_PROJECT_SKILL,
            description: "Write one of a bot project's skills whole (new, or replacing its own of that name): an Agent Skills SKILL.md its agents pick up by its description. Keep it focused: when to use it is the description; how, step by step, is the body.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project": project(),
                    "name": { "type": "string", "description": "Lowercase letters, digits and hyphens, up to 64 (weekly-report)." },
                    "description": { "type": "string", "description": "What it does and when to use it, in a sentence or two (1024 characters at most)." },
                    "body": { "type": "string", "description": "The skill's instructions, in Markdown (no front matter)." }
                },
                "required": ["name", "description", "body"]
            }),
        },
        ToolDef {
            name: WRITE_PROJECT_NOTE,
            description: "Write a note into a bot project, whole: its knowledge (what the person gives it to know: references, facts, documents as text) or its memory (what its agents learned across chats; keep memory/MEMORY.md's index in step). Replaces a note at the same path. Never write secrets.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project": project(),
                    "area": { "type": "string", "enum": ["knowledge", "memory"] },
                    "path": { "type": "string", "description": "Relative path in that area, like clients/acme.md." },
                    "text": { "type": "string" }
                },
                "required": ["area", "path", "text"]
            }),
        },
    ]
}

fn strings(args: &Value, key: &str) -> Vec<String> {
    args.get(key)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn text<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
}

impl Tools {
    /// The project a tool call names, or the calling chat's own.
    async fn project_of(&self, args: &Value) -> Result<Space, String> {
        let spaces = self.zeronium.spaces().await.map_err(|e| e.to_string())?;
        if let Some(key) = text(args, "project") {
            return crate::zeronium::resolve_space_in(&spaces, key).map_err(|e| e.to_string());
        }
        let chat_id = self
            .zeronium
            .origin()
            .chat_id
            .clone()
            .ok_or("name a project: this isn't a chat in one")?;
        let chats = self.zeronium.chats().await.map_err(|e| e.to_string())?;
        let space_id = chats
            .iter()
            .find(|c| c.id == chat_id)
            .and_then(|c| c.space_id.clone())
            .ok_or("name a project: this chat isn't in one")?;
        spaces
            .into_iter()
            .find(|s| s.id == space_id)
            .ok_or_else(|| "name a project: this chat's project is gone".to_owned())
    }

    /// `params` addressed to `device_id`'s engine (forwarded when it isn't this one).
    async fn on_device(&self, device_id: &str, mut params: Value) -> Result<Value, String> {
        let local = self.zeronium.local_device_id().await.map_err(|e| e.to_string())?;
        if device_id != local {
            params["targetDeviceId"] = json!(device_id);
        }
        Ok(params)
    }

    async fn update_profile(&self, space: &Space, op: Value) -> Result<Value, String> {
        let mut params = op;
        params["spaceId"] = json!(space.id);
        let params = self.on_device(&space.device_id, params).await?;
        self.zeronium
            .call_rpc(methods::UPDATE_PROJECT_PROFILE, params)
            .await
            .map_err(plain)
    }

    /// `create_project` with a `path`: that folder, on its device, as a project.
    async fn add_folder_project(&self, args: &Value) -> Result<Value, String> {
        let path = text(args, "path").ok_or("give the folder's path")?;
        let device = self
            .zeronium
            .resolve_device_id(text(args, "device"))
            .await
            .map_err(|e| e.to_string())?;
        let mut params = json!({ "path": path });
        if let Some(name) = text(args, "name") {
            params["name"] = json!(name);
        }
        let params = self.on_device(&device, params).await?;
        let space = self
            .zeronium
            .call_rpc(methods::CREATE_FOLDER_PROJECT, params)
            .await
            .map_err(|error| match error {
                RpcError::UnknownMethod(_) => {
                    "That device's Zeronium can't add projects this way yet; update Zeronium there, or add it in its window".to_owned()
                }
                RpcError::BadParams(message) => message,
                other => plain(other),
            })?;
        let name = space
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| serde_json::from_value::<Space>(space.clone()).ok().map(|s| s.display_name().to_owned()));
        Ok(json!({
            "id": space["id"],
            "name": name,
            "path": space["path"],
            "deviceId": space["deviceId"],
            "git": space["gitDetected"],
            "kind": space.get("kind").cloned().unwrap_or(json!("folder")),
            "existed": space["existed"],
            "next": "Start chats in it with create_chat (project = id).",
        }))
    }

    pub(super) async fn projects(&self, tool: &str, args: Value) -> Result<Value, String> {
        let args = if args.is_null() { json!({}) } else { args };
        if !args.is_object() {
            return Err("invalid arguments: expected an object".into());
        }
        match tool {
            CREATE_PROJECT if text(&args, "path").is_some() => self.add_folder_project(&args).await,
            CREATE_PROJECT => {
                let name = text(&args, "name").ok_or("a project needs a name (or a folder's `path`)")?;
                let device = self
                    .zeronium
                    .resolve_device_id(text(&args, "device"))
                    .await
                    .map_err(|e| e.to_string())?;
                let mut params = json!({
                    "name": name,
                    "mcpServers": strings(&args, "mcp_servers"),
                    "skills": strings(&args, "skills"),
                });
                if let Some(instructions) = args.get("instructions").and_then(Value::as_str) {
                    params["instructions"] = json!(instructions);
                }
                let params = self.on_device(&device, params).await?;
                let mut reply = self
                    .zeronium
                    .call_rpc(methods::CREATE_BOT_PROJECT, params)
                    .await
                    .map_err(plain)?;
                reply["next"] = json!("Start chats in it with create_chat (project = spaceId).");
                Ok(reply)
            }
            GET_PROJECT => {
                let space = self.project_of(&args).await?;
                let mut params = json!({ "spaceId": space.id });
                if let Some(skill) = text(&args, "skill") {
                    params["skill"] = json!(skill);
                }
                let params = self.on_device(&space.device_id, params).await?;
                self.zeronium
                    .call_rpc(methods::GET_PROJECT_PROFILE, params)
                    .await
                    .map_err(plain)
            }
            UPDATE_PROJECT => {
                let space = self.project_of(&args).await?;
                let mut reply = None;
                if let Some(instructions) = args.get("instructions").and_then(Value::as_str) {
                    reply = Some(
                        self.update_profile(&space, json!({ "op": "setInstructions", "instructions": instructions }))
                            .await?,
                    );
                }
                for server in strings(&args, "attach_mcp") {
                    reply = Some(self.update_profile(&space, json!({ "op": "attachMcpServer", "server": server })).await?);
                }
                for server in strings(&args, "detach_mcp") {
                    reply = Some(self.update_profile(&space, json!({ "op": "detachMcpServer", "server": server })).await?);
                }
                for name in strings(&args, "remove_skills") {
                    reply = Some(self.update_profile(&space, json!({ "op": "removeSkill", "name": name })).await?);
                }
                for note in args.get("remove_notes").and_then(Value::as_array).into_iter().flatten() {
                    let (Some(area), Some(path)) = (text(note, "area"), text(note, "path")) else {
                        return Err("each of remove_notes names its area and path".into());
                    };
                    reply = Some(
                        self.update_profile(&space, json!({ "op": "removeNote", "area": area, "path": path }))
                            .await?,
                    );
                }
                reply.ok_or_else(|| {
                    "nothing to change: give instructions, attach_mcp, detach_mcp, remove_skills or remove_notes".into()
                })
            }
            LIST_SKILL_LIBRARY => {
                let device = self
                    .zeronium
                    .resolve_device_id(text(&args, "device"))
                    .await
                    .map_err(|e| e.to_string())?;
                let mut params = json!({});
                if let Some(skill) = text(&args, "skill") {
                    params["skill"] = json!(skill);
                }
                let params = self.on_device(&device, params).await?;
                self.zeronium
                    .call_rpc(methods::LIST_SKILL_LIBRARY, params)
                    .await
                    .map_err(plain)
            }
            ADD_PROJECT_SKILL => {
                let space = self.project_of(&args).await?;
                let name = text(&args, "name").ok_or("name the skill")?;
                let mut op = json!({
                    "op": "addSkill",
                    "name": name,
                    "replace": args.get("replace").and_then(Value::as_bool).unwrap_or(false),
                });
                if let Some(from) = text(&args, "from_project") {
                    let spaces = self.zeronium.spaces().await.map_err(|e| e.to_string())?;
                    let from = crate::zeronium::resolve_space_in(&spaces, from).map_err(|e| e.to_string())?;
                    if from.device_id != space.device_id {
                        return Err("copy a skill between projects on the same device: these are on different ones".into());
                    }
                    op["fromSpaceId"] = json!(from.id);
                }
                self.update_profile(&space, op).await
            }
            WRITE_PROJECT_SKILL => {
                let space = self.project_of(&args).await?;
                let (Some(name), Some(description)) = (text(&args, "name"), text(&args, "description")) else {
                    return Err("a skill needs a name and a description".into());
                };
                let body = args.get("body").and_then(Value::as_str).unwrap_or_default();
                self.update_profile(
                    &space,
                    json!({ "op": "writeSkill", "name": name, "description": description, "body": body }),
                )
                .await
            }
            WRITE_PROJECT_NOTE => {
                let space = self.project_of(&args).await?;
                let (Some(area), Some(path)) = (text(&args, "area"), text(&args, "path")) else {
                    return Err("a note needs its area (knowledge or memory) and path".into());
                };
                let body = args.get("text").and_then(Value::as_str).unwrap_or_default();
                self.update_profile(&space, json!({ "op": "writeNote", "area": area, "path": path, "text": body }))
                    .await
            }
            other => Err(format!("unknown tool: {other}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tool_is_named_and_described() {
        let defs = catalog();
        assert_eq!(defs.len(), NAMES.len());
        for name in NAMES {
            let def = defs.iter().find(|d| d.name == name).expect(name);
            assert!(!def.description.is_empty());
            assert_eq!(def.input_schema["type"], "object");
        }
    }

    #[tokio::test]
    async fn a_path_adds_that_folder_on_its_device() {
        use std::sync::{Arc, Mutex};
        use zeronium_rpc::{RpcReply, RpcService, memory_client};

        #[derive(Default)]
        struct Engine(Mutex<Vec<(String, Value)>>);
        #[async_trait::async_trait]
        impl RpcService for Engine {
            async fn handle(&self, method: &str, params: Value) -> Result<RpcReply, RpcError> {
                self.0.lock().unwrap().push((method.into(), params.clone()));
                Ok(RpcReply::Value(match method {
                    methods::LOCAL_DEVICE => json!({ "deviceId": "dev-local" }),
                    methods::WATCH_DEVICES => {
                        return Ok(RpcReply::Stream(Box::pin(futures::stream::iter(vec![json!([
                            { "id": "dev-local", "name": "Laptop", "platform": "linux", "lastSeenAt": null },
                            { "id": "dev-remote", "name": "Worker", "platform": "linux", "lastSeenAt": null }
                        ])]))));
                    }
                    methods::CREATE_FOLDER_PROJECT => json!({
                        "id": "space-9", "deviceId": params["targetDeviceId"].as_str().unwrap_or("dev-local"),
                        "path": "/home/sam/app", "gitDetected": true, "createdAt": "2026-09-01T00:00:00Z",
                        "kind": "folder", "existed": false
                    }),
                    other => return Err(RpcError::UnknownMethod(other.into())),
                }))
            }
        }
        let engine = Arc::new(Engine::default());
        let tools = Tools::new(Arc::new(crate::zeronium::Zeronium::with_client(
            memory_client(engine.clone()),
            crate::zeronium::Origin::default(),
        )));
        let made = tools
            .call(CREATE_PROJECT, json!({ "path": "~/app", "device": "Worker", "skills": ["ignored"] }))
            .await
            .unwrap();
        assert_eq!(
            (made["id"].clone(), made["name"].clone(), made["git"].clone(), made["existed"].clone()),
            (json!("space-9"), json!("app"), json!(true), json!(false))
        );
        let sent: Vec<Value> = engine
            .0
            .lock()
            .unwrap()
            .iter()
            .filter(|(m, _)| m == methods::CREATE_FOLDER_PROJECT)
            .map(|(_, p)| p.clone())
            .collect();
        assert_eq!(sent, [json!({ "path": "~/app", "targetDeviceId": "dev-remote" })]);
        let here = tools.call(CREATE_PROJECT, json!({ "path": "/home/sam/app", "name": "App" })).await.unwrap();
        assert_eq!(here["deviceId"], "dev-local");
        let nameless = tools.call(CREATE_PROJECT, json!({})).await.unwrap_err();
        assert!(nameless.contains("needs a name"), "{nameless}");
    }

    #[test]
    fn string_lists_drop_blanks() {
        let args = json!({ "x": [" a ", "", 3, "b"] });
        assert_eq!(strings(&args, "x"), ["a", "b"]);
        assert!(strings(&args, "missing").is_empty());
    }
}

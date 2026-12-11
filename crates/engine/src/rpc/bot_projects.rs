//! RPC for bot projects (`crate::bot_projects`): making one, reading and changing its
//! instructions, skills, knowledge, memory and MCP servers, and the person's skill
//! library. A call about a project on another device is forwarded there
//! (`targetDeviceId`), as project actions are.

use serde::Deserialize;
use serde_json::{Value, json};
use zeronium_proto::projects::ProjectNoteArea;
use zeronium_rpc::{RpcError, RpcReply, methods, parse_params};

use super::EngineRpc;
use crate::bot_projects::{BotProjects, SkillSource};

pub(super) fn handles(method: &str) -> bool {
    matches!(
        method,
        methods::CREATE_BOT_PROJECT
            | methods::GET_PROJECT_PROFILE
            | methods::UPDATE_PROJECT_PROFILE
            | methods::LIST_SKILL_LIBRARY
            | methods::UPDATE_SKILL_LIBRARY
    )
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateParams {
    name: String,
    #[serde(default)]
    instructions: Option<String>,
    /// MCP servers to attach (ids or agent names).
    #[serde(default)]
    mcp_servers: Vec<String>,
    /// Library skills to copy in.
    #[serde(default)]
    skills: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GetParams {
    space_id: String,
    #[serde(default)]
    skill: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateParams {
    space_id: String,
    #[serde(flatten)]
    op: UpdateOp,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
enum UpdateOp {
    #[serde(rename_all = "camelCase")]
    SetInstructions { instructions: String },
    #[serde(rename_all = "camelCase")]
    SetMcpServers { servers: Vec<String> },
    #[serde(rename_all = "camelCase")]
    AttachMcpServer { server: String },
    #[serde(rename_all = "camelCase")]
    DetachMcpServer { server: String },
    #[serde(rename_all = "camelCase")]
    WriteSkill { name: String, description: String, body: String },
    #[serde(rename_all = "camelCase")]
    RemoveSkill { name: String },
    #[serde(rename_all = "camelCase")]
    AddSkill {
        name: String,
        /// From another project on this device; from the skill library without it.
        #[serde(default)]
        from_space_id: Option<String>,
        #[serde(default)]
        replace: bool,
    },
    #[serde(rename_all = "camelCase")]
    WriteNote { area: ProjectNoteArea, path: String, text: String },
    #[serde(rename_all = "camelCase")]
    RemoveNote { area: ProjectNoteArea, path: String },
    /// Files the person chose on the project's device (whole paths), copied in.
    /// Never an agent's (agent_gate refuses it): it reads anywhere on the device.
    #[serde(rename_all = "camelCase")]
    ImportNotes { area: ProjectNoteArea, paths: Vec<String> },
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListLibraryParams {
    #[serde(default)]
    skill: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
enum LibraryOp {
    #[serde(rename_all = "camelCase")]
    Save { name: String, description: String, body: String },
    #[serde(rename_all = "camelCase")]
    SaveFromProject { space_id: String, name: String },
    #[serde(rename_all = "camelCase")]
    Remove { name: String },
}

fn failed(error: crate::EngineError) -> RpcError {
    match error {
        crate::EngineError::Other(message) => RpcError::Failed(message),
        other => RpcError::Failed(other.to_string()),
    }
}

impl EngineRpc {
    fn bots(&self) -> Result<BotProjects, RpcError> {
        self.bot_projects
            .clone()
            .ok_or_else(|| RpcError::Failed("Bot projects aren't available here".into()))
    }

    fn mcp_views(&self) -> Vec<zeronium_proto::McpServerView> {
        self.mcp_servers
            .as_ref()
            .map(|m| m.snapshot().servers)
            .unwrap_or_default()
    }

    /// The id of the MCP server `query` names (an id or an agent name).
    fn mcp_server_id(&self, query: &str) -> Result<String, RpcError> {
        let query = query.trim();
        let views = self.mcp_views();
        views
            .iter()
            .find(|v| v.id == query)
            .or_else(|| views.iter().find(|v| v.agent_name.eq_ignore_ascii_case(query)))
            .map(|v| v.id.clone())
            .ok_or_else(|| {
                let known: Vec<&str> = views.iter().map(|v| v.agent_name.as_str()).collect();
                RpcError::Failed(if known.is_empty() {
                    format!("No MCP server named {query}: the person adds servers in Settings → MCP")
                } else {
                    format!("No MCP server named {query}; there are: {}", known.join(", "))
                })
            })
    }

    async fn profile_reply(
        &self,
        bots: BotProjects,
        space_id: String,
        skill: Option<String>,
    ) -> Result<RpcReply, RpcError> {
        let views = self.mcp_views();
        let profile = blocking(move || bots.profile(&space_id, &views, skill.as_deref())).await?;
        RpcReply::value(&profile)
    }

    pub(super) async fn bot_project_rpc(&self, method: &str, params: Value) -> Result<RpcReply, RpcError> {
        let bots = self.bots()?;
        match method {
            methods::CREATE_BOT_PROJECT => {
                let p: CreateParams = parse_params(params)?;
                let servers = p
                    .mcp_servers
                    .iter()
                    .map(|s| self.mcp_server_id(s))
                    .collect::<Result<Vec<_>, _>>()?;
                let space = {
                    let bots = bots.clone();
                    blocking(move || {
                        let space = bots.create(&p.name, p.instructions.as_deref())?;
                        if !servers.is_empty() {
                            bots.set_mcp_servers(&space.id, servers)?;
                        }
                        for skill in &p.skills {
                            bots.add_skill(&space.id, &SkillSource::Library(skill.clone()), false)?;
                        }
                        Ok(space)
                    })
                    .await?
                };
                self.profile_reply(bots, space.id, None).await
            }
            methods::GET_PROJECT_PROFILE => {
                let p: GetParams = parse_params(params)?;
                self.profile_reply(bots, p.space_id, p.skill).await
            }
            methods::UPDATE_PROJECT_PROFILE => {
                let p: UpdateParams = parse_params(params)?;
                let space_id = p.space_id.clone();
                let mut skill = None;
                match p.op {
                    UpdateOp::AttachMcpServer { server } => {
                        let id = self.mcp_server_id(&server)?;
                        let bots = bots.clone();
                        blocking(move || {
                            let mut servers = bots.attached(&p.space_id);
                            servers.push(id);
                            bots.set_mcp_servers(&p.space_id, servers)
                        })
                        .await?;
                    }
                    UpdateOp::DetachMcpServer { server } => {
                        let id = self.mcp_server_id(&server).unwrap_or_else(|_| server.trim().to_owned());
                        let bots = bots.clone();
                        blocking(move || {
                            let mut servers = bots.attached(&p.space_id);
                            servers.retain(|s| s != &id);
                            bots.set_mcp_servers(&p.space_id, servers)
                        })
                        .await?;
                    }
                    UpdateOp::SetMcpServers { servers } => {
                        let ids = servers
                            .iter()
                            .map(|s| self.mcp_server_id(s))
                            .collect::<Result<Vec<_>, _>>()?;
                        let bots = bots.clone();
                        blocking(move || bots.set_mcp_servers(&p.space_id, ids)).await?;
                    }
                    op => {
                        let bots = bots.clone();
                        skill = match &op {
                            UpdateOp::WriteSkill { name, .. } | UpdateOp::AddSkill { name, .. } => Some(name.clone()),
                            _ => None,
                        };
                        blocking(move || apply(&bots, &p.space_id, op)).await?;
                    }
                }
                self.profile_reply(bots, space_id, skill).await
            }
            methods::LIST_SKILL_LIBRARY => {
                let p: ListLibraryParams = parse_params(if params.is_null() { json!({}) } else { params })?;
                let (skills, skill) = blocking(move || {
                    let skill = p.skill.as_deref().map(|name| bots.read_library_skill(name)).transpose()?;
                    Ok((bots.library(), skill))
                })
                .await?;
                RpcReply::value(&json!({ "skills": skills, "skill": skill }))
            }
            methods::UPDATE_SKILL_LIBRARY => {
                let op: LibraryOp = parse_params(params)?;
                let skills = blocking(move || {
                    match op {
                        LibraryOp::Save { name, description, body } => {
                            bots.save_library_skill(&name, &description, &body)?;
                        }
                        LibraryOp::SaveFromProject { space_id, name } => {
                            bots.save_library_skill_from(&space_id, &name)?;
                        }
                        LibraryOp::Remove { name } => {
                            bots.remove_library_skill(&name)?;
                        }
                    }
                    Ok(bots.library())
                })
                .await?;
                RpcReply::value(&json!({ "skills": skills }))
            }
            _ => Err(RpcError::UnknownMethod(method.to_owned())),
        }
    }
}

fn apply(bots: &BotProjects, space_id: &str, op: UpdateOp) -> Result<(), crate::EngineError> {
    match op {
        UpdateOp::SetInstructions { instructions } => bots.set_instructions(space_id, &instructions),
        UpdateOp::WriteSkill { name, description, body } => {
            bots.write_skill(space_id, &name, &description, &body).map(drop)
        }
        UpdateOp::RemoveSkill { name } => bots.remove_skill(space_id, &name).map(drop),
        UpdateOp::AddSkill { name, from_space_id, replace } => {
            let source = match from_space_id {
                Some(from) => SkillSource::Project { space_id: from, name },
                None => SkillSource::Library(name),
            };
            bots.add_skill(space_id, &source, replace).map(drop)
        }
        UpdateOp::WriteNote { area, path, text } => bots.write_note(space_id, area, &path, &text).map(drop),
        UpdateOp::RemoveNote { area, path } => bots.remove_note(space_id, area, &path).map(drop),
        UpdateOp::ImportNotes { area, paths } => bots.import_notes(space_id, area, &paths).map(drop),
        UpdateOp::SetMcpServers { .. } | UpdateOp::AttachMcpServer { .. } | UpdateOp::DetachMcpServer { .. } => {
            unreachable!("MCP server changes are resolved before")
        }
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, crate::EngineError> + Send + 'static,
) -> Result<T, RpcError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| RpcError::Failed(error.to_string()))?
        .map_err(failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_ops_parse_from_flat_params() {
        let p: UpdateParams = parse_params(json!({
            "spaceId": "s", "op": "writeNote", "area": "memory", "path": "a.md", "text": "x"
        }))
        .unwrap();
        assert_eq!(p.space_id, "s");
        assert!(matches!(p.op, UpdateOp::WriteNote { area: ProjectNoteArea::Memory, .. }));
        let p: UpdateParams = parse_params(json!({
            "spaceId": "s", "op": "addSkill", "name": "triage", "fromSpaceId": "t"
        }))
        .unwrap();
        assert!(matches!(p.op, UpdateOp::AddSkill { from_space_id: Some(_), replace: false, .. }));
        assert!(parse_params::<UpdateParams>(json!({ "spaceId": "s", "op": "deleteEverything" })).is_err());
    }
}

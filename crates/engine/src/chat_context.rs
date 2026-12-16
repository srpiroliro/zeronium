//! `GetChatContext`: the MCP servers and skills a chat's agent carries, as the
//! device that runs the chat sees them. Display only: nothing here changes
//! what a run gets; it reads the same rules the run uses.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path};

use zeronium_proto::{
    ChatContextServer, ChatContextSkill, ChatServerSource, ChatServerState, McpServerStatus,
    McpServerView, SkillScope, ToolDelivery, invocation::Skill,
};

/// The managed servers in Settings order, then the ones plugins bring.
pub(crate) fn servers(
    views: Vec<McpServerView>,
    scope: Option<&HashSet<String>>,
    tool_counts: &HashMap<String, usize>,
    external: ToolDelivery,
    plugin_servers: &[String],
) -> Vec<ChatContextServer> {
    let mut out: Vec<ChatContextServer> = views
        .into_iter()
        .map(|view| {
            let state = if scope.is_some_and(|allowed| !allowed.contains(&view.id)) {
                ChatServerState::NotAttached
            } else if !view.enabled || view.status == McpServerStatus::Disabled {
                ChatServerState::Off
            } else {
                match view.status {
                    McpServerStatus::Connected => ChatServerState::Ready,
                    McpServerStatus::Error => ChatServerState::Error,
                    McpServerStatus::NeedsAuth
                    | McpServerStatus::Authorizing
                    | McpServerStatus::ReauthRequired
                        if view.auth_kind != zeronium_proto::McpAuthKind::None =>
                    {
                        ChatServerState::NeedsSignIn
                    }
                    // A server without sign-in is offered as soon as it's on.
                    _ => ChatServerState::Ready,
                }
            };
            ChatContextServer {
                delivery: if state == ChatServerState::Ready { external } else { ToolDelivery::None },
                tools: tool_counts.get(&view.id).map(|n| *n as u32),
                id: view.id,
                name: view.name,
                account: view.account_label.filter(|a| !a.is_empty()),
                preset: view.preset.filter(|p| !p.is_empty()),
                source: ChatServerSource::Settings,
                state,
            }
        })
        .collect();
    for name in plugin_servers {
        out.push(ChatContextServer {
            id: format!("plugin:{name}"),
            name: name.clone(),
            source: ChatServerSource::Plugin,
            state: ChatServerState::Ready,
            delivery: ToolDelivery::InContext,
            ..Default::default()
        });
    }
    out
}

/// The skills grouped by where they live: the project (the chat's folder up to
/// its repository), the person's home, or an agent plugin.
pub(crate) fn skills(found: Vec<Skill>, cwd: &Path, home: &Path) -> Vec<ChatContextSkill> {
    let project = project_root(cwd, home);
    let mut out: Vec<ChatContextSkill> = found
        .into_iter()
        .map(|skill| {
            let path = Path::new(&skill.path);
            let (scope, source) = if let Some(plugin) = plugin_of(&skill) {
                (SkillScope::Plugin, plugin)
            } else if path.starts_with(&project) && project != home {
                (SkillScope::Project, folder(path.strip_prefix(&project).unwrap_or(path), ""))
            } else if let Ok(rest) = path.strip_prefix(home) {
                (SkillScope::Personal, folder(rest, "~/"))
            } else {
                (SkillScope::Personal, folder(path, ""))
            };
            ChatContextSkill { name: skill.name, description: skill.description, scope, source }
        })
        .collect();
    out.sort_by(|a, b| (a.scope as u8, &a.source, &a.name).cmp(&(b.scope as u8, &b.source, &b.name)));
    out
}

/// The repository the chat's folder is in (where discovery stops walking up),
/// else the folder itself.
fn project_root(cwd: &Path, home: &Path) -> std::path::PathBuf {
    for dir in cwd.ancestors() {
        if dir == home {
            break;
        }
        if dir.join(".git").exists() {
            return dir.to_path_buf();
        }
    }
    cwd.to_path_buf()
}

/// A plugin skill is named `plugin:skill` and lives under a `plugins` folder.
fn plugin_of(skill: &Skill) -> Option<String> {
    let (plugin, _) = skill.name.split_once(':')?;
    let in_plugins = Path::new(&skill.path)
        .components()
        .any(|c| matches!(c, Component::Normal(n) if n == "plugins"));
    in_plugins.then(|| plugin.to_owned())
}

/// The folder holding the skills, up to and including `skills` (or `commands`):
/// `.agents/skills/tidy/SKILL.md` → `.agents/skills`.
fn folder(rel: &Path, prefix: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    for c in rel.components() {
        let Component::Normal(name) = c else { continue };
        let name = name.to_string_lossy();
        let last = name == "skills" || name == "commands";
        parts.push(name.into_owned());
        if last {
            return format!("{prefix}{}", parts.join("/"));
        }
    }
    parts.pop();
    format!("{prefix}{}", parts.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeronium_proto::{McpAuthKind, McpStorage, McpTransport};

    fn view(id: &str, enabled: bool, status: McpServerStatus, auth: McpAuthKind) -> McpServerView {
        McpServerView {
            id: id.into(),
            name: id.to_uppercase(),
            preset: Some(id.into()),
            transport: McpTransport::Http,
            url: None,
            command: None,
            args: vec![],
            env_keys: vec![],
            auth_kind: auth,
            header_keys: vec![],
            enabled,
            storage: McpStorage::default(),
            status,
            account_label: Some(String::new()),
            agent_name: String::new(),
            last_error: None,
            scopes: vec![],
            updated_at: 0,
        }
    }

    #[test]
    fn servers_say_why_each_is_or_isnt_offered() {
        let views = vec![
            view("linear", true, McpServerStatus::Connected, McpAuthKind::OAuth),
            view("sentry", false, McpServerStatus::Connected, McpAuthKind::OAuth),
            view("notion", true, McpServerStatus::NeedsAuth, McpAuthKind::OAuth),
            view("context7", true, McpServerStatus::NeedsAuth, McpAuthKind::None),
            view("slack", true, McpServerStatus::Error, McpAuthKind::OAuth),
            view("stripe", true, McpServerStatus::Connected, McpAuthKind::OAuth),
        ];
        let scope: HashSet<String> =
            ["linear", "sentry", "notion", "context7", "slack"].map(String::from).into();
        let counts = HashMap::from([("linear".to_owned(), 23usize)]);
        let out = servers(views, Some(&scope), &counts, ToolDelivery::OnDemand, &["files".into()]);
        let got: Vec<_> = out.iter().map(|s| (s.id.as_str(), s.state, s.delivery)).collect();
        assert_eq!(
            got,
            [
                ("linear", ChatServerState::Ready, ToolDelivery::OnDemand),
                ("sentry", ChatServerState::Off, ToolDelivery::None),
                ("notion", ChatServerState::NeedsSignIn, ToolDelivery::None),
                ("context7", ChatServerState::Ready, ToolDelivery::OnDemand),
                ("slack", ChatServerState::Error, ToolDelivery::None),
                ("stripe", ChatServerState::NotAttached, ToolDelivery::None),
                ("plugin:files", ChatServerState::Ready, ToolDelivery::InContext),
            ]
        );
        assert_eq!(out[0].tools, Some(23));
        assert_eq!(out[0].account, None, "an empty account label is no account");
        assert_eq!(out[6].source, ChatServerSource::Plugin);
    }

    fn skill(name: &str, path: &str) -> Skill {
        Skill { name: name.into(), path: path.into(), description: format!("{name} does things"), enabled: true, command: None }
    }

    #[test]
    fn skills_are_grouped_by_where_they_live() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let repo = home.join("code/app");
        let cwd = repo.join("crates/core");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let at = |p: &Path| p.to_string_lossy().into_owned();
        let found = vec![
            skill("tidy", &at(&home.join(".claude/skills/tidy/SKILL.md"))),
            skill("upstream-sync", &at(&repo.join(".agents/skills/upstream-sync/SKILL.md"))),
            skill("review", &at(&cwd.join(".claude/skills/review/SKILL.md"))),
            skill("pstack:poteto", &at(&home.join(".claude/plugins/cache/m/pstack/1/skills/poteto/SKILL.md"))),
            skill("git:commit", &at(&home.join(".claude/commands/git/commit.md"))),
        ];
        let got: Vec<_> = skills(found, &cwd, &home)
            .into_iter()
            .map(|s| (s.scope, s.source, s.name))
            .collect();
        let s = |a: &str| a.to_owned();
        assert_eq!(
            got,
            [
                (SkillScope::Project, s(".agents/skills"), s("upstream-sync")),
                (SkillScope::Project, s("crates/core/.claude/skills"), s("review")),
                (SkillScope::Personal, s("~/.claude/commands"), s("git:commit")),
                (SkillScope::Personal, s("~/.claude/skills"), s("tidy")),
                (SkillScope::Plugin, s("pstack"), s("pstack:poteto")),
            ]
        );
    }

    #[test]
    fn a_chat_in_the_home_folder_has_no_project_skills() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().to_path_buf();
        let found = vec![skill("tidy", &home.join(".claude/skills/tidy/SKILL.md").to_string_lossy())];
        let got = skills(found, &home, &home);
        assert_eq!((got[0].scope, got[0].source.as_str()), (SkillScope::Personal, "~/.claude/skills"));
    }
}

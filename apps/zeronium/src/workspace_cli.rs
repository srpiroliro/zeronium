//! `zeronium project`, `zeronium profile` and `zeronium section`: the person's own
//! command line for what agents do with `create_project` and `sidebar`. Each runs the
//! same tool code (`zeronium_mcp::Tools`) against the running engine, as the person,
//! so a profile or section made here is the registry change the desktop makes and
//! reaches every device.

use std::io::{IsTerminal as _, Write as _};
use std::path::Path;
use std::sync::Arc;

use serde_json::{Value, json};
use zeronium_cli::{ProfileCommand, ProjectCommand, SectionCommand};
use zeronium_mcp::{Origin, Tools, Zeronium};

struct Workspace {
    zeronium: Arc<Zeronium>,
    tools: Tools,
}

impl Workspace {
    async fn connect(ipc_port: u16, data_dir: &Path) -> anyhow::Result<Self> {
        let client = crate::plugin_cli::connect(ipc_port, data_dir).await?;
        let zeronium = Arc::new(Zeronium::with_client(client, Origin::default()));
        Ok(Self {
            tools: Tools::new(zeronium.clone()),
            zeronium,
        })
    }

    async fn tool(&self, name: &str, args: Value) -> anyhow::Result<Value> {
        self.tools.call(name, args).await.map_err(anyhow::Error::msg)
    }

    async fn sidebar(&self, args: Value) -> anyhow::Result<Value> {
        self.tool("sidebar", args).await
    }
}

fn print_json(value: &Value) -> anyhow::Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

fn str_of<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or("")
}

/// A path on this device, from the current folder when it's relative (`~` is left
/// for the engine, which knows the home folder of the device it runs on).
fn local_path(path: &str) -> String {
    let path = path.trim();
    if path.starts_with('~') || Path::new(path).is_absolute() {
        return path.to_owned();
    }
    std::path::absolute(path)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| path.to_owned())
}

fn project_line(p: &Value) -> String {
    let device = p["deviceName"].as_str().or_else(|| p["deviceId"].as_str()).unwrap_or("?");
    let kind = match str_of(p, "kind") {
        "bot" => " (bot)",
        _ => "",
    };
    format!("{}{kind}  on {device}  {}  [{}]", str_of(p, "name"), str_of(p, "path"), str_of(p, "id"))
}

fn profile_text(profile: &Value) -> String {
    let projects = profile["projects"].as_array().cloned().unwrap_or_default();
    let mut out = format!(
        "{}  [{}]  {} project{}\n",
        str_of(profile, "name"),
        str_of(profile, "id"),
        projects.len(),
        if projects.len() == 1 { "" } else { "s" }
    );
    for p in &projects {
        let device = p["deviceName"].as_str().or_else(|| p["deviceId"].as_str()).unwrap_or("?");
        out.push_str(&format!("  - {} on {device}  {}\n", str_of(p, "name"), str_of(p, "path")));
    }
    out
}

fn section_text(section: &Value) -> String {
    let chats = section["chats"].as_array().cloned().unwrap_or_default();
    let mut out = format!(
        "{}  [{}]{}  {} chat{}\n",
        str_of(section, "name"),
        str_of(section, "id"),
        if section["collapsed"].as_bool() == Some(true) { " (collapsed)" } else { "" },
        chats.len(),
        if chats.len() == 1 { "" } else { "s" }
    );
    for c in &chats {
        let title = c["title"].as_str().unwrap_or("(untitled)");
        out.push_str(&format!("  - {title}  [{}]\n", str_of(c, "id")));
    }
    out
}

fn confirm(question: &str, rerun: &str) -> anyhow::Result<bool> {
    if !std::io::stdin().is_terminal() {
        anyhow::bail!("{rerun}");
    }
    print!("{question} [y/N] ");
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    Ok(matches!(answer.trim().to_lowercase().as_str(), "y" | "yes"))
}

pub async fn run_project(command: ProjectCommand, ipc_port: u16, data_dir: &Path) -> anyhow::Result<()> {
    let ws = Workspace::connect(ipc_port, data_dir).await?;
    match command {
        ProjectCommand::List { device, json } => {
            let listed = ws.tool("list_projects", json!({ "device": device })).await?;
            if json {
                return print_json(&listed);
            }
            let projects = listed["projects"].as_array().cloned().unwrap_or_default();
            if projects.is_empty() {
                println!("No projects yet. Add a folder with `zeronium project add <path>`.");
            }
            for p in &projects {
                println!("{}", project_line(p));
            }
        }
        ProjectCommand::Add { path, name, device, json } => {
            let path = if device.is_none() { local_path(&path) } else { path };
            let made = ws
                .tool("create_project", json!({ "path": path, "name": name, "device": device }))
                .await?;
            if json {
                return print_json(&made);
            }
            let verb = if made["existed"].as_bool() == Some(true) { "Already a project" } else { "Added" };
            let git = if made["git"].as_bool() == Some(true) { " (git)" } else { "" };
            println!("{verb}: {}{git}  {}  [{}]", str_of(&made, "name"), str_of(&made, "path"), str_of(&made, "id"));
        }
        ProjectCommand::Bot { name, instructions, mcp_servers, skills, device, json } => {
            let made = ws
                .tool(
                    "create_project",
                    json!({
                        "name": name,
                        "instructions": instructions,
                        "mcp_servers": mcp_servers,
                        "skills": skills,
                        "device": device,
                    }),
                )
                .await?;
            if json {
                return print_json(&made);
            }
            let id = made["spaceId"].as_str().or_else(|| made["id"].as_str()).unwrap_or("?");
            println!("Made the bot project {name}  [{id}]");
        }
        ProjectCommand::Rename { project, name } => {
            let space = ws.zeronium.resolve_space(&project).await?;
            let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
            ws.zeronium
                .mutate(json!({ "op": "renameSpace", "spaceId": space.id, "name": (!name.is_empty()).then_some(&name) }))
                .await?;
            if name.is_empty() {
                println!("{} goes by its folder's name again.", space.path);
            } else {
                println!("Renamed {} to {name}.", space.display_name());
            }
        }
        ProjectCommand::Remove { project, yes } => {
            let space = ws.zeronium.resolve_space(&project).await?;
            let chats = ws
                .zeronium
                .chats()
                .await?
                .into_iter()
                .filter(|c| c.space_id.as_deref() == Some(space.id.as_str()))
                .count();
            let question = format!(
                "Remove the project {} ({}) and its {chats} chat{}? The folder itself stays.",
                space.display_name(),
                space.path,
                if chats == 1 { "" } else { "s" }
            );
            if !yes && !confirm(&question, &format!("Removing {} takes a yes: run it again with --yes.", space.display_name()))? {
                println!("Kept it.");
                return Ok(());
            }
            ws.zeronium.mutate(json!({ "op": "deleteSpace", "spaceId": space.id })).await?;
            println!("Removed {}.", space.display_name());
        }
    }
    Ok(())
}

pub async fn run_profile(command: ProfileCommand, ipc_port: u16, data_dir: &Path) -> anyhow::Result<()> {
    let ws = Workspace::connect(ipc_port, data_dir).await?;
    let (changed, verb) = match command {
        ProfileCommand::List { json } => {
            let listed = ws.sidebar(json!({})).await?;
            if json {
                return print_json(&json!({ "profiles": listed["profiles"] }));
            }
            let profiles = listed["profiles"].as_array().cloned().unwrap_or_default();
            if profiles.is_empty() {
                println!("No profiles yet. Make one with `zeronium profile create <name> [project…]`.");
            }
            for p in &profiles {
                print!("{}", profile_text(p));
            }
            return Ok(());
        }
        ProfileCommand::Create { name, projects, device } => (
            ws.sidebar(json!({ "make": "profile", "name": name, "add": projects, "device": device }))
                .await?,
            "Made",
        ),
        ProfileCommand::Rename { profile, name } => {
            (ws.sidebar(json!({ "profile": profile, "name": name })).await?, "Renamed")
        }
        ProfileCommand::Delete { profile } => {
            let gone = ws.sidebar(json!({ "profile": profile, "delete": true })).await?;
            println!("Deleted the profile {}.", str_of(&gone["deleted"], "name"));
            return Ok(());
        }
        ProfileCommand::Add { profile, projects, device } => (
            ws.sidebar(json!({ "profile": profile, "add": projects, "device": device })).await?,
            "Changed",
        ),
        ProfileCommand::Remove { profile, projects, device } => (
            ws.sidebar(json!({ "profile": profile, "remove": projects, "device": device })).await?,
            "Changed",
        ),
    };
    print!("{verb} ");
    print!("{}", profile_text(&changed));
    Ok(())
}

pub async fn run_section(command: SectionCommand, ipc_port: u16, data_dir: &Path) -> anyhow::Result<()> {
    let ws = Workspace::connect(ipc_port, data_dir).await?;
    let (changed, verb) = match command {
        SectionCommand::List { json } => {
            let listed = ws.sidebar(json!({})).await?;
            if json {
                return print_json(&json!({ "sections": listed["sections"] }));
            }
            let sections = listed["sections"].as_array().cloned().unwrap_or_default();
            if sections.is_empty() {
                println!("No sections yet. Make one with `zeronium section create <name> [chat…]`.");
            }
            for s in &sections {
                print!("{}", section_text(s));
            }
            return Ok(());
        }
        SectionCommand::Create { name, chats } => (
            ws.sidebar(json!({ "make": "section", "name": name, "add": chats })).await?,
            "Made",
        ),
        SectionCommand::Rename { section, name } => {
            (ws.sidebar(json!({ "section": section, "name": name })).await?, "Renamed")
        }
        SectionCommand::Delete { section } => {
            let gone = ws.sidebar(json!({ "section": section, "delete": true })).await?;
            println!("Deleted the section {}.", str_of(&gone["deleted"], "name"));
            return Ok(());
        }
        SectionCommand::Add { section, chats } => {
            (ws.sidebar(json!({ "section": section, "add": chats })).await?, "Changed")
        }
        SectionCommand::Remove { section, chats } => {
            (ws.sidebar(json!({ "section": section, "remove": chats })).await?, "Changed")
        }
    };
    print!("{verb} ");
    print!("{}", section_text(&changed));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_relative_path_is_from_here() {
        let here = std::env::current_dir().unwrap();
        assert_eq!(local_path("app"), here.join("app").to_string_lossy());
        assert_eq!(local_path("~/app"), "~/app");
        let full = if cfg!(windows) { r"C:\work\app" } else { "/work/app" };
        assert_eq!(local_path(full), full);
    }

    #[test]
    fn a_profile_reads_as_its_projects() {
        let text = profile_text(&json!({
            "id": "profile-1", "name": "Work",
            "projects": [{ "id": "s1", "name": "comet", "path": "/repo/comet", "deviceName": "Laptop" }]
        }));
        assert_eq!(text, "Work  [profile-1]  1 project\n  - comet on Laptop  /repo/comet\n");
    }
}

//! Zeronium tools the person turned off in Settings → Zeronium tools. A tool that's off is left
//! out of every tool list (MCP, the compact bridge's `zeronium_discover`, `zeronium tool list`),
//! refused when called, and dropped from the instructions, so it costs the agent no context.
//!
//! The set is engine-wide on a device. The engine sets it at start and whenever it changes; the
//! stdio fallback server, which runs in its own process, reads it from [`DISABLED_TOOLS_ENV`].

use std::collections::BTreeSet;
use std::sync::RwLock;

use serde::Serialize;

use super::{
    ASK_USER, DEVICE_STATS, REQUEST_SECRET, SHOW_IMAGE, SHOW_VISUAL, WAIT_ON_BACKGROUND,
    ZERONIUM_CALL, ZERONIUM_DISCOVER, catalog, commands, mcp_servers, plugins, projects, sidebar, themes,
};

/// Comma-separated names of the tools that are off, for the stdio fallback server.
pub const DISABLED_TOOLS_ENV: &str = "ZERONIUM_DISABLED_TOOLS";

static OFF: RwLock<BTreeSet<String>> = RwLock::new(BTreeSet::new());

/// Tools that can't be turned off: an agent needs them to find its way and to reach the others.
const ALWAYS_ON: [&str; 3] = ["whoami", ZERONIUM_DISCOVER, ZERONIUM_CALL];

/// Replaces the set of tools that are off. Names that can't be turned off are ignored.
pub fn set_disabled_tools<I, S>(names: I)
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let next: BTreeSet<String> = names
        .into_iter()
        .map(|n| n.as_ref().trim().to_owned())
        .filter(|n| !n.is_empty() && !ALWAYS_ON.contains(&n.as_str()))
        .collect();
    *OFF.write().unwrap_or_else(|e| e.into_inner()) = next;
}

/// Seeds the set from [`DISABLED_TOOLS_ENV`] (the stdio fallback server's process).
pub fn load_disabled_tools_from_env() {
    if let Ok(value) = std::env::var(DISABLED_TOOLS_ENV) {
        set_disabled_tools(value.split(','));
    }
}

/// The tools that are off, sorted.
pub fn disabled_tools() -> BTreeSet<String> {
    OFF.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// The value for [`DISABLED_TOOLS_ENV`].
pub fn disabled_tools_env_value() -> String {
    disabled_tools().into_iter().collect::<Vec<_>>().join(",")
}

pub fn tool_enabled(name: &str) -> bool {
    !OFF.read()
        .unwrap_or_else(|e| e.into_inner())
        .contains(name)
}

/// One row of Settings → Zeronium tools.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SwitchableTool {
    pub name: &'static str,
    /// `chat`, `chats`, `devices`, `projects`, `mcp`, `plugins`, or `themes`.
    pub group: &'static str,
    /// The first sentence of the tool's description.
    pub summary: String,
}

/// Every built-in Zeronium tool that can be turned off, in catalog order.
pub fn switchable_tools() -> Vec<SwitchableTool> {
    catalog()
        .into_iter()
        .filter(|t| !ALWAYS_ON.contains(&t.name))
        .map(|t| SwitchableTool {
            name: t.name,
            group: group(t.name),
            summary: first_sentence(t.description),
        })
        .collect()
}

fn group(name: &str) -> &'static str {
    const PLUGINS: [&str; 15] = [
        plugins::CREATE_PLUGIN,
        plugins::LIST_PLUGINS,
        plugins::PLUGIN_STATUS,
        plugins::INSTALL_PLUGIN,
        plugins::UPDATE_PLUGIN,
        plugins::EXPORT_PLUGIN,
        plugins::DESCRIBE_ELEMENTS,
        plugins::LIST_TEMPLATES,
        plugins::CREATE_TEMPLATE,
        plugins::USE_TEMPLATE,
        plugins::TEMPLATE_STATUS,
        plugins::DELETE_TEMPLATE,
        plugins::DESCRIBE_APP,
        plugins::EXPORT_TEMPLATE,
        plugins::IMPORT_TEMPLATE,
    ];
    match name {
        ASK_USER | REQUEST_SECRET | SHOW_VISUAL | SHOW_IMAGE | WAIT_ON_BACKGROUND => "chat",
        "list_devices" | DEVICE_STATS | "list_harnesses" | "list_models" => "devices",
        n if commands::NAMES.contains(&n) => "devices",
        "list_projects" | sidebar::SIDEBAR => "projects",
        n if projects::NAMES.contains(&n) => "projects",
        n if mcp_servers::NAMES.contains(&n) => "mcp",
        n if themes::NAMES.contains(&n) => "themes",
        n if PLUGINS.contains(&n) => "plugins",
        _ => "chats",
    }
}

fn first_sentence(description: &str) -> String {
    let text = description.split_whitespace().collect::<Vec<_>>().join(" ");
    let end = text
        .match_indices(". ")
        .map(|(i, _)| i + 1)
        .find(|&i| i >= 24)
        .unwrap_or(text.len());
    let sentence = text[..end].trim_end_matches(':');
    if sentence.chars().count() <= MAX_SUMMARY {
        return sentence.to_owned();
    }
    let cut: String = sentence.chars().take(MAX_SUMMARY).collect();
    let cut = cut.rsplit_once(' ').map_or(cut.as_str(), |(head, _)| head);
    format!("{}…", cut.trim_end_matches([',', ';', ':']))
}

const MAX_SUMMARY: usize = 160;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tool_but_the_wayfinders_can_be_turned_off_and_lands_in_a_group() {
        let tools = switchable_tools();
        let names: Vec<_> = tools.iter().map(|t| t.name).collect();
        assert!(names.contains(&SHOW_VISUAL) && names.contains(&"create_chat"));
        assert!(!names.contains(&"whoami") && !names.contains(&ZERONIUM_CALL));
        let group_of = |n: &str| tools.iter().find(|t| t.name == n).unwrap().group;
        assert_eq!(group_of(SHOW_VISUAL), "chat");
        assert_eq!(group_of("run_command"), "devices");
        assert_eq!(group_of("use_theme"), "themes");
        assert_eq!(group_of("use_template"), "plugins");
        assert_eq!(group_of("mcp_call"), "mcp");
        assert_eq!(group_of("create_project"), "projects");
        assert_eq!(group_of("sidebar"), "projects");
        assert_eq!(group_of("create_chats"), "chats");
        assert!(tools.iter().all(|t| !t.summary.is_empty() && t.summary.chars().count() <= MAX_SUMMARY + 1));
    }

    #[test]
    fn summaries_end_at_the_first_full_sentence() {
        assert_eq!(first_sentence("Stop the chat's running turn."), "Stop the chat's running turn.");
        assert_eq!(
            first_sentence("Run a shell command on this device. Then\n  more detail."),
            "Run a shell command on this device."
        );
    }
}

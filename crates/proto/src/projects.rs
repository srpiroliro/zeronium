//! Bot projects: a project Zeronium makes and keeps for the person, set up through
//! its instructions, knowledge, memory, skills and MCP servers rather than through
//! its folder.
//!
//! Everything but the MCP servers lives in the project's own folder, in the shape
//! every agent already reads:
//!
//! - `AGENTS.md`: the instructions. `CLAUDE.md` and `GEMINI.md` link to it.
//! - `.agents/skills/<name>/SKILL.md`: the skills. `.claude/skills` links there.
//! - `knowledge/`: what the person gave it to know.
//! - `memory/`: what its agents learned, indexed by `memory/MEMORY.md`.
//!
//! The MCP servers a bot project may use are kept by the device the project is on,
//! with their sign-ins, and only those are offered to its chats.

use serde::{Deserialize, Serialize};

use crate::SpaceKind;

pub const INSTRUCTIONS_FILE: &str = "AGENTS.md";
pub const INSTRUCTION_LINKS: [&str; 2] = ["CLAUDE.md", "GEMINI.md"];
pub const SKILLS_DIR: &str = ".agents/skills";
/// Skill folders that link to [`SKILLS_DIR`], for agents that don't read it themselves.
pub const SKILL_LINKS: [&str; 1] = [".claude/skills"];
pub const KNOWLEDGE_DIR: &str = "knowledge";
pub const MEMORY_DIR: &str = "memory";
pub const MEMORY_INDEX: &str = "MEMORY.md";

pub const MAX_INSTRUCTIONS_BYTES: usize = 256 * 1024;
pub const MAX_SKILL_BYTES: usize = 256 * 1024;
pub const MAX_NOTE_BYTES: usize = 1024 * 1024;
/// The largest file the person can add to a project's knowledge.
pub const MAX_IMPORT_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_MEMORY_INDEX_BYTES: usize = 64 * 1024;
pub const MAX_SKILL_NAME_LEN: usize = 64;
pub const MAX_SKILL_DESCRIPTION_LEN: usize = 1024;
pub const MAX_PROJECT_NAME_LEN: usize = 80;

/// A skill's name, as the Agent Skills format has it: lowercase letters, digits and
/// single hyphens, 1 to 64 long, not starting or ending with a hyphen.
pub fn valid_skill_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_SKILL_NAME_LEN
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !name.starts_with('-')
        && !name.ends_with('-')
        && !name.contains("--")
}

/// A skill's name made from anything the person typed ("Weekly Report" → "weekly-report").
pub fn skill_name_from(text: &str) -> String {
    let mut out = String::new();
    for ch in text.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
        if out.len() >= MAX_SKILL_NAME_LEN {
            break;
        }
    }
    out.trim_end_matches('-').to_owned()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProjectNoteArea {
    Knowledge,
    Memory,
}

impl ProjectNoteArea {
    pub fn dir(self) -> &'static str {
        match self {
            ProjectNoteArea::Knowledge => KNOWLEDGE_DIR,
            ProjectNoteArea::Memory => MEMORY_DIR,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSkill {
    pub name: String,
    #[serde(default)]
    pub description: String,
}

/// A skill whole: its name and description (its front matter) and what follows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSkillContent {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibrarySkill {
    pub name: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectNote {
    /// Relative to its area's folder, `/`-separated.
    pub path: String,
    pub bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified_at_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectMcpServer {
    pub id: String,
    pub name: String,
    pub agent_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    pub status: String,
    pub enabled: bool,
    /// Offered to this project's chats.
    pub attached: bool,
}

/// A project as its settings show it. Secrets are never in it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectProfile {
    pub space_id: String,
    pub device_id: String,
    pub name: String,
    pub kind: SpaceKind,
    pub instructions: String,
    pub skills: Vec<ProjectSkill>,
    pub knowledge: Vec<ProjectNote>,
    pub memory: Vec<ProjectNote>,
    /// `memory/MEMORY.md` as it stands: one line per thing its agents remember.
    #[serde(default)]
    pub memory_index: String,
    /// Every MCP server on the project's device, with whether this project may use it.
    pub mcp_servers: Vec<ProjectMcpServer>,
    /// The skill asked for, whole.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill: Option<ProjectSkillContent>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_names_follow_the_agent_skills_format() {
        assert!(valid_skill_name("weekly-report"));
        assert!(valid_skill_name("a1"));
        assert!(!valid_skill_name(""));
        assert!(!valid_skill_name("Weekly"));
        assert!(!valid_skill_name("-a"));
        assert!(!valid_skill_name("a-"));
        assert!(!valid_skill_name("a--b"));
        assert!(!valid_skill_name("a/b"));
        assert!(!valid_skill_name(&"a".repeat(65)));
    }

    #[test]
    fn skill_names_are_made_from_typed_text() {
        assert_eq!(skill_name_from("Weekly Report!"), "weekly-report");
        assert_eq!(skill_name_from("  --x__y  "), "x-y");
        assert_eq!(skill_name_from("…"), "");
        assert!(valid_skill_name(&skill_name_from(&"Ab ".repeat(40))));
    }

    #[test]
    fn unknown_space_kinds_read_as_folders() {
        let kind: SpaceKind = serde_json::from_str("\"team\"").unwrap();
        assert_eq!(kind, SpaceKind::Folder);
        let kind: SpaceKind = serde_json::from_str("\"bot\"").unwrap();
        assert_eq!(kind, SpaceKind::Bot);
    }
}

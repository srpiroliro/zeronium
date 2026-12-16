//! What a chat's agent carries in its context besides the conversation: the
//! MCP servers Zeronium gives it and the skills its harness finds, as the
//! device that runs the chat sees them (`GetChatContext`).

use serde::{Deserialize, Serialize};

/// How a set of tools reaches the agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ToolDelivery {
    /// Every tool definition is sent with every message.
    InContext,
    /// Only names (and how to reach them) are in the instructions; the agent
    /// lists and calls tools through the `zeronium` CLI when it needs them.
    #[default]
    OnDemand,
    /// Not given to this chat's agent.
    None,
}

/// Why a server is or isn't available to the chat.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChatServerState {
    /// Connected and offered to the chat.
    #[default]
    Ready,
    /// Turned off in Settings → MCP.
    Off,
    /// Waiting for a sign-in.
    NeedsSignIn,
    /// Can't connect.
    Error,
    /// The chat's bot project doesn't attach it.
    NotAttached,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChatServerSource {
    /// A server set up in Settings → MCP.
    #[default]
    Settings,
    /// A server a plugin brings (always given to the agent directly).
    Plugin,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ChatContextServer {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// The preset it was made from (`linear`, `sentry`…), for its logo.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    pub source: ChatServerSource,
    pub state: ChatServerState,
    pub delivery: ToolDelivery,
    /// How many tools it offers, when the device has listed them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SkillScope {
    /// In the chat's folder or one above it, up to the repository root.
    #[default]
    Project,
    /// In the person's home (`~/.claude/skills`, `~/.agents/skills`…).
    Personal,
    /// Brought by an installed agent plugin.
    Plugin,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ChatContextSkill {
    pub name: String,
    pub description: String,
    pub scope: SkillScope,
    /// The folder it came from, short: `.agents/skills`, `~/.claude/skills`,
    /// or a plugin's name.
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ChatContext {
    /// The harness the answer is for (`claude-code`, `codex`…).
    pub harness: String,
    /// How Zeronium's own tools (chats, devices, visuals, questions) reach the agent.
    pub zeronium: ToolDelivery,
    /// The MCP servers Zeronium knows about, as this chat sees them.
    pub servers: Vec<ChatContextServer>,
    pub skills: Vec<ChatContextSkill>,
    /// The harness may also load MCP servers from its own settings, which
    /// Zeronium can't see (false when the chat runs with only Zeronium's).
    pub harness_servers_hidden: bool,
}

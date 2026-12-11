//! Bot projects: projects Zeronium makes and keeps for the person, set up through
//! instructions, knowledge, memory, skills and MCP servers instead of a folder they
//! pick. See `zeronium_proto::projects` for the folder's shape.
//!
//! - The folder lives under `<data dir>/projects/<name>`, out of the person's way.
//!   `AGENTS.md` and `.agents/skills` are the sources of truth; `CLAUDE.md`,
//!   `GEMINI.md` and `.claude/skills` link to them, so every agent finds them.
//! - The skill library (`<data dir>/skills`) holds the person's own skills. It is
//!   copied into projects, never loaded by agents directly, and only the person
//!   changes it: agents change a project's own copy.
//! - The MCP servers a bot project may use are kept here, per device, in
//!   `project-profiles.json`: its chats are offered those alone (see
//!   [`BotProjects::mcp_scope`]), with the sign-ins the person gave them.

use std::collections::{BTreeMap, HashSet};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};
use zeronium_proto::projects::{
    self as layout, LibrarySkill, ProjectMcpServer, ProjectNote, ProjectNoteArea, ProjectProfile,
    ProjectSkill, ProjectSkillContent,
};
use zeronium_proto::{McpServerView, Space, SpaceKind};

use crate::EngineError;
use crate::workspace_host::WorkspaceHost;

const STORE_FILE: &str = "project-profiles.json";
const STORE_VERSION: u32 = 1;
const PROJECTS_DIR: &str = "projects";
const LIBRARY_DIR: &str = "skills";
const REMOVED_DIR: &str = ".removed";
const MAX_NOTES_LISTED: usize = 2000;
const MAX_TREE_DEPTH: usize = 8;
const MAX_NOTE_PATH_LEN: usize = 512;
const MAX_SKILL_COPY_BYTES: u64 = 32 * 1024 * 1024;
const MEMORY_INDEX_TEMPLATE: &str = "# Memory\n\nOne line per note in this folder: `- [Title](note.md) — what it says`.\n";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoreFile {
    version: u32,
    #[serde(default)]
    projects: BTreeMap<String, StoredProject>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredProject {
    #[serde(default)]
    mcp_servers: Vec<String>,
}

/// Where a skill added to a project comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillSource {
    Library(String),
    Project { space_id: String, name: String },
}

#[derive(Clone)]
pub struct BotProjects {
    inner: Arc<Inner>,
}

struct Inner {
    data_dir: PathBuf,
    store_path: PathBuf,
    device_id: String,
    workspace: WorkspaceHost,
    state: Mutex<StoreFile>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn refused(message: impl Into<String>) -> EngineError {
    EngineError::Other(message.into())
}

impl BotProjects {
    pub fn open(data_dir: &Path, store_root: &Path, device_id: &str, workspace: WorkspaceHost) -> Self {
        let store_path = store_root.join(STORE_FILE);
        let state = match std::fs::read(&store_path) {
            Ok(bytes) => match serde_json::from_slice::<StoreFile>(&bytes) {
                Ok(file) if file.version == STORE_VERSION => file,
                Ok(file) => {
                    tracing::warn!(path = %store_path.display(), version = file.version, "unsupported project profiles version; starting empty");
                    StoreFile::default()
                }
                Err(error) => {
                    tracing::warn!(path = %store_path.display(), %error, "invalid project profiles; starting empty");
                    StoreFile::default()
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => StoreFile::default(),
            Err(error) => {
                tracing::warn!(path = %store_path.display(), %error, "unreadable project profiles; starting empty");
                StoreFile::default()
            }
        };
        Self {
            inner: Arc::new(Inner {
                data_dir: data_dir.to_path_buf(),
                store_path,
                device_id: device_id.to_owned(),
                workspace,
                state: Mutex::new(state),
            }),
        }
    }

    pub fn projects_root(&self) -> PathBuf {
        self.inner.data_dir.join(PROJECTS_DIR)
    }

    pub fn library_root(&self) -> PathBuf {
        self.inner.data_dir.join(LIBRARY_DIR)
    }

    /// The bot project on this device that `chat_id` runs in.
    pub fn chat_project(&self, chat_id: &str) -> Option<Space> {
        let chat = self.inner.workspace.chat(chat_id).ok().flatten()?;
        let space = self.inner.workspace.space(chat.space_id.as_deref()?).ok().flatten()?;
        (space.kind.is_bot() && space.device_id == self.inner.device_id).then_some(space)
    }

    /// The MCP servers (ids) `chat_id` may use: those attached to its bot project, or
    /// `None` when it isn't in one (every server, as before bot projects).
    pub fn mcp_scope(&self, chat_id: &str) -> Option<HashSet<String>> {
        let space = self.chat_project(chat_id)?;
        Some(self.attached(&space.id).into_iter().collect())
    }

    pub fn attached(&self, space_id: &str) -> Vec<String> {
        lock(&self.inner.state)
            .projects
            .get(space_id)
            .map(|p| p.mcp_servers.clone())
            .unwrap_or_default()
    }

    fn update_store(&self, change: impl FnOnce(&mut StoreFile)) -> Result<(), EngineError> {
        let mut state = lock(&self.inner.state);
        let mut next = state.clone();
        change(&mut next);
        next.version = STORE_VERSION;
        let bytes = serde_json::to_vec_pretty(&next).map_err(|e| refused(e.to_string()))?;
        crate::write_private_atomic(&self.inner.store_path, &bytes)?;
        *state = next;
        Ok(())
    }

    /// The servers a bot project may use, by id: all of `ids` replace what it had.
    pub fn set_mcp_servers(&self, space_id: &str, ids: Vec<String>) -> Result<(), EngineError> {
        self.local_bot(space_id)?;
        let mut ids: Vec<String> = ids
            .into_iter()
            .map(|id| id.trim().to_owned())
            .filter(|id| !id.is_empty())
            .collect();
        ids.sort();
        ids.dedup();
        self.update_store(|store| {
            if ids.is_empty() {
                store.projects.remove(space_id);
            } else {
                store.projects.entry(space_id.to_owned()).or_default().mcp_servers = ids;
            }
        })
    }

    /// A project of this device's, as a bot project, with its folder set up.
    pub fn local_bot(&self, space_id: &str) -> Result<(Space, PathBuf), EngineError> {
        let space = self.local_space(space_id)?;
        if !space.kind.is_bot() {
            return Err(refused(
                "That project is a folder the person picked, not a bot project: change its files instead",
            ));
        }
        let root = PathBuf::from(&space.path);
        ensure_layout(&root, space.display_name())?;
        Ok((space, root))
    }

    fn local_space(&self, space_id: &str) -> Result<Space, EngineError> {
        let space = self
            .inner
            .workspace
            .space(space_id)?
            .ok_or_else(|| refused(format!("No such project: {space_id}")))?;
        if space.device_id != self.inner.device_id {
            return Err(refused("That project is on another device"));
        }
        Ok(space)
    }

    /// Makes a bot project: its folder under [`Self::projects_root`], set up, and the
    /// project itself.
    pub fn create(&self, name: &str, instructions: Option<&str>) -> Result<Space, EngineError> {
        let name = clean_project_name(name)?;
        if let Some(text) = instructions
            && text.len() > layout::MAX_INSTRUCTIONS_BYTES
        {
            return Err(refused("Those instructions are too long"));
        }
        let root = claim_dir(&self.projects_root(), &folder_name(&name))?;
        if let Err(error) = scaffold(&root, &name, instructions) {
            let _ = std::fs::remove_dir_all(&root);
            return Err(error);
        }
        let id = crate::new_id();
        let path = root.to_string_lossy().into_owned();
        self.inner.workspace.create_space_of_kind(
            &id,
            &self.inner.device_id,
            &path,
            Some(name),
            false,
            SpaceKind::Bot,
        )?;
        self.inner
            .workspace
            .space(&id)?
            .ok_or_else(|| refused("The project was made but can't be read back"))
    }

    /// Forgets a deleted project's settings and, for a bot project of this device's,
    /// sets its folder aside (under `projects/.removed`) rather than deleting it.
    pub fn forget(&self, space: &Space) {
        if let Err(error) = self.update_store(|store| {
            store.projects.remove(&space.id);
        }) {
            tracing::warn!(space = %space.id, %error, "could not forget a project's MCP servers");
        }
        if !space.kind.is_bot() || space.device_id != self.inner.device_id {
            return;
        }
        let root = PathBuf::from(&space.path);
        let projects = self.projects_root();
        if root.parent() != Some(projects.as_path()) || !root.is_dir() {
            return;
        }
        let removed = projects.join(REMOVED_DIR);
        let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S");
        let leaf = root.file_name().and_then(|n| n.to_str()).unwrap_or("project");
        let target = removed.join(format!("{leaf}-{stamp}"));
        if let Err(error) = std::fs::create_dir_all(&removed).and_then(|()| std::fs::rename(&root, &target)) {
            tracing::warn!(path = %root.display(), %error, "could not set a removed bot project's folder aside");
        }
    }

    pub fn profile(
        &self,
        space_id: &str,
        servers: &[McpServerView],
        skill: Option<&str>,
    ) -> Result<ProjectProfile, EngineError> {
        let space = self.local_space(space_id)?;
        let root = PathBuf::from(&space.path);
        let bot = space.kind.is_bot();
        if bot {
            ensure_layout(&root, space.display_name())?;
        }
        let attached: HashSet<String> = self.attached(&space.id).into_iter().collect();
        let mcp_servers = servers
            .iter()
            .map(|view| ProjectMcpServer {
                id: view.id.clone(),
                name: view.name.clone(),
                agent_name: view.agent_name.clone(),
                account: view.account_label.clone(),
                status: serde_json::to_value(view.status)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .unwrap_or_default(),
                enabled: view.enabled,
                attached: !bot || attached.contains(&view.id),
            })
            .collect();
        let skill = match skill {
            Some(name) => Some(read_skill(&root.join(layout::SKILLS_DIR), name)?),
            None => None,
        };
        Ok(ProjectProfile {
            space_id: space.id.clone(),
            device_id: space.device_id.clone(),
            name: space.display_name().to_owned(),
            kind: space.kind,
            instructions: read_text(&root.join(layout::INSTRUCTIONS_FILE)).unwrap_or_default(),
            skills: list_skills(&root.join(layout::SKILLS_DIR)),
            knowledge: if bot { list_notes(&root.join(layout::KNOWLEDGE_DIR)) } else { Vec::new() },
            memory: if bot { list_notes(&root.join(layout::MEMORY_DIR)) } else { Vec::new() },
            memory_index: if bot {
                let mut index = read_text(&root.join(layout::MEMORY_DIR).join(layout::MEMORY_INDEX)).unwrap_or_default();
                if index.len() > layout::MAX_MEMORY_INDEX_BYTES {
                    let mut end = layout::MAX_MEMORY_INDEX_BYTES;
                    while !index.is_char_boundary(end) {
                        end -= 1;
                    }
                    index.truncate(end);
                }
                index
            } else {
                String::new()
            },
            mcp_servers,
            skill,
        })
    }

    pub fn set_instructions(&self, space_id: &str, text: &str) -> Result<(), EngineError> {
        if text.len() > layout::MAX_INSTRUCTIONS_BYTES {
            return Err(refused("Those instructions are too long"));
        }
        let (_, root) = self.local_bot(space_id)?;
        write_text(&root.join(layout::INSTRUCTIONS_FILE), &with_newline(text))
    }

    pub fn write_skill(
        &self,
        space_id: &str,
        name: &str,
        description: &str,
        body: &str,
    ) -> Result<ProjectSkill, EngineError> {
        let (_, root) = self.local_bot(space_id)?;
        write_skill_at(&root.join(layout::SKILLS_DIR), name, description, body)
    }

    pub fn remove_skill(&self, space_id: &str, name: &str) -> Result<bool, EngineError> {
        let (_, root) = self.local_bot(space_id)?;
        remove_skill_at(&root.join(layout::SKILLS_DIR), name)
    }

    /// Copies a skill into a project: from the library, or from another project on
    /// this device. `replace` overwrites one of the same name.
    pub fn add_skill(
        &self,
        space_id: &str,
        source: &SkillSource,
        replace: bool,
    ) -> Result<ProjectSkill, EngineError> {
        let (_, root) = self.local_bot(space_id)?;
        let (from, name) = match source {
            SkillSource::Library(name) => (self.library_root().join(checked_skill_name(name)?), name.as_str()),
            SkillSource::Project { space_id, name } => {
                let space = self.local_space(space_id)?;
                (
                    PathBuf::from(&space.path).join(layout::SKILLS_DIR).join(checked_skill_name(name)?),
                    name.as_str(),
                )
            }
        };
        if !from.join("SKILL.md").is_file() {
            return Err(refused(match source {
                SkillSource::Library(_) => format!("No skill named {name} in the skill library"),
                SkillSource::Project { .. } => format!("That project has no skill named {name}"),
            }));
        }
        let to = root.join(layout::SKILLS_DIR).join(name);
        copy_skill_dir(&from, &to, replace)?;
        read_skill_summary(&to).ok_or_else(|| refused("The copied skill can't be read"))
    }

    pub fn write_note(
        &self,
        space_id: &str,
        area: ProjectNoteArea,
        path: &str,
        text: &str,
    ) -> Result<ProjectNote, EngineError> {
        if text.len() > layout::MAX_NOTE_BYTES {
            return Err(refused("That note is too long"));
        }
        let (_, root) = self.local_bot(space_id)?;
        let area_root = root.join(area.dir());
        let target = note_path(&area_root, path)?;
        write_text(&target, &with_newline(text))?;
        note_of(&area_root, &target).ok_or_else(|| refused("The note was written but can't be read back"))
    }

    /// Copies files the person chose on this device (whole paths) into an area, each
    /// under its own name (`name-2.ext`, … when one is taken). Returns the notes made.
    pub fn import_notes(
        &self,
        space_id: &str,
        area: ProjectNoteArea,
        paths: &[String],
    ) -> Result<Vec<ProjectNote>, EngineError> {
        let (_, root) = self.local_bot(space_id)?;
        let area_root = root.join(area.dir());
        let mut made = Vec::new();
        for path in paths {
            let from = Path::new(path);
            if !from.is_absolute() {
                return Err(refused(format!("{path}: not a whole path")));
            }
            let meta = std::fs::metadata(from).map_err(|e| refused(format!("{path}: {e}")))?;
            if !meta.is_file() {
                return Err(refused(format!("{path}: only files can be added")));
            }
            if meta.len() > layout::MAX_IMPORT_BYTES {
                return Err(refused(format!("{path}: too big (64 MB at most)")));
            }
            let name = from
                .file_name()
                .and_then(|n| n.to_str())
                .filter(|n| !n.starts_with('.'))
                .ok_or_else(|| refused(format!("{path}: a file needs a visible name")))?;
            let target = free_name(&area_root, name);
            std::fs::create_dir_all(&area_root)?;
            std::fs::copy(from, &target)?;
            if let Some(note) = note_of(&area_root, &target) {
                made.push(note);
            }
        }
        Ok(made)
    }

    pub fn remove_note(&self, space_id: &str, area: ProjectNoteArea, path: &str) -> Result<bool, EngineError> {
        let (_, root) = self.local_bot(space_id)?;
        let target = note_path(&root.join(area.dir()), path)?;
        match std::fs::symlink_metadata(&target) {
            Ok(meta) if meta.is_file() || meta.file_type().is_symlink() => {
                std::fs::remove_file(&target)?;
                Ok(true)
            }
            Ok(_) => Err(refused("That's a folder, not a note")),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    pub fn library(&self) -> Vec<LibrarySkill> {
        list_skills(&self.library_root())
            .into_iter()
            .map(|skill| LibrarySkill {
                name: skill.name,
                description: skill.description,
            })
            .collect()
    }

    pub fn read_library_skill(&self, name: &str) -> Result<ProjectSkillContent, EngineError> {
        read_skill(&self.library_root(), name)
    }

    pub fn save_library_skill(&self, name: &str, description: &str, body: &str) -> Result<LibrarySkill, EngineError> {
        let skill = write_skill_at(&self.library_root(), name, description, body)?;
        Ok(LibrarySkill {
            name: skill.name,
            description: skill.description,
        })
    }

    /// Puts a project's skill in the library, replacing one of the same name.
    pub fn save_library_skill_from(&self, space_id: &str, name: &str) -> Result<LibrarySkill, EngineError> {
        let space = self.local_space(space_id)?;
        let from = PathBuf::from(&space.path).join(layout::SKILLS_DIR).join(checked_skill_name(name)?);
        if !from.join("SKILL.md").is_file() {
            return Err(refused(format!("That project has no skill named {name}")));
        }
        let to = self.library_root().join(name);
        copy_skill_dir(&from, &to, true)?;
        let skill = read_skill_summary(&to).ok_or_else(|| refused("The saved skill can't be read"))?;
        Ok(LibrarySkill {
            name: skill.name,
            description: skill.description,
        })
    }

    pub fn remove_library_skill(&self, name: &str) -> Result<bool, EngineError> {
        remove_skill_at(&self.library_root(), name)
    }

    /// What a bot project's agents are told about it on each run, or `None` outside
    /// one. `servers` are the agent names of the MCP servers it may use.
    pub fn run_note(&self, chat_id: &str, servers: &[String]) -> Option<String> {
        let space = self.chat_project(chat_id)?;
        Some(run_note(space.display_name(), servers))
    }
}

pub(crate) fn run_note(name: &str, servers: &[String]) -> String {
    let servers = if servers.is_empty() {
        "none are attached yet: the person attaches them in the project's settings (or ask to have one attached with `update_project`)".to_owned()
    } else {
        format!("{} (only these; `zeronium mcp tools <server>` lists their tools)", servers.join(", "))
    };
    format!(
        "<zeronium_project>\n\
         You are working in \"{name}\", a Zeronium project the person set up as an assistant. They never see its folder (your working directory): talk about what you know and do, not about files.\n\
         - Instructions: AGENTS.md (CLAUDE.md and GEMINI.md link to it). Follow them.\n\
         - Knowledge: knowledge/ holds what the person gave this project. Search it (rg, grep, reading files) before answering questions it may cover, and say when it doesn't.\n\
         - Memory: memory/ holds what this project learned across chats; memory/MEMORY.md lists each note. Read the index when you start; when you learn something lasting (a preference, a decision, a fact about the person or their work), write or update a note in memory/ and its line in MEMORY.md. Never store secrets there.\n\
         - Skills: .agents/skills/<name>/SKILL.md (.claude/skills links there). Add or change this project's skills only there.\n\
         - MCP servers: {servers}.\n\
         Change only this project. Don't change Zeronium's global settings, skill library or MCP servers.\n\
         </zeronium_project>"
    )
}

fn clean_project_name(name: &str) -> Result<String, EngineError> {
    let name: String = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() {
        return Err(refused("A project needs a name"));
    }
    if name.chars().count() > layout::MAX_PROJECT_NAME_LEN || name.chars().any(char::is_control) {
        return Err(refused("That project name is too long"));
    }
    Ok(name)
}

/// A folder name for a project: its name in lowercase letters, digits and hyphens.
fn folder_name(name: &str) -> String {
    let slug = layout::skill_name_from(name);
    if slug.is_empty() { "project".to_owned() } else { slug }
}

/// Makes a new folder `base` (or `base-2`, `base-3`, …) under `parent`.
fn claim_dir(parent: &Path, base: &str) -> Result<PathBuf, EngineError> {
    std::fs::create_dir_all(parent)?;
    for n in 1..1000 {
        let leaf = if n == 1 { base.to_owned() } else { format!("{base}-{n}") };
        let path = parent.join(leaf);
        match std::fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.into()),
        }
    }
    Err(refused("Too many projects with that name"))
}

fn scaffold(root: &Path, name: &str, instructions: Option<&str>) -> Result<(), EngineError> {
    let text = instructions
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| default_instructions(name));
    write_text(&root.join(layout::INSTRUCTIONS_FILE), &with_newline(&text))?;
    ensure_layout(root, name)
}

fn default_instructions(name: &str) -> String {
    format!("# {name}\n\nYou are the assistant for \"{name}\".\n")
}

/// Puts back whatever a bot project's folder is missing: its folders, its
/// instructions and memory index, and the links to them. A link an agent replaced
/// with a file of its own is folded back in (the newer of the two wins) and linked
/// again, so the sources of truth stay single.
pub(crate) fn ensure_layout(root: &Path, name: &str) -> Result<(), EngineError> {
    if !root.is_dir() {
        return Err(refused("The project's folder is gone"));
    }
    for dir in [layout::SKILLS_DIR, layout::KNOWLEDGE_DIR, layout::MEMORY_DIR] {
        std::fs::create_dir_all(root.join(dir))?;
    }
    let instructions = root.join(layout::INSTRUCTIONS_FILE);
    if std::fs::symlink_metadata(&instructions).is_err() {
        write_text(&instructions, &default_instructions(name))?;
    }
    let index = root.join(layout::MEMORY_DIR).join(layout::MEMORY_INDEX);
    if std::fs::symlink_metadata(&index).is_err() {
        write_text(&index, MEMORY_INDEX_TEMPLATE)?;
    }
    for link in layout::INSTRUCTION_LINKS {
        ensure_instruction_link(root, link);
    }
    for link in layout::SKILL_LINKS {
        ensure_skills_link(root, link);
    }
    Ok(())
}

/// What a link file says when the system can't make a link: an import both
/// Claude Code (`CLAUDE.md`) and Gemini (`GEMINI.md`) follow.
const IMPORT_FALLBACK: &str = "@AGENTS.md\n";

fn ensure_instruction_link(root: &Path, link: &str) {
    let at = root.join(link);
    let source = root.join(layout::INSTRUCTIONS_FILE);
    match std::fs::symlink_metadata(&at) {
        Ok(meta) if meta.file_type().is_symlink() => return,
        Ok(meta) if meta.is_file() => {
            let text = std::fs::read_to_string(&at).unwrap_or_default();
            if text == IMPORT_FALLBACK {
                return;
            }
            let newer = meta
                .modified()
                .ok()
                .zip(std::fs::metadata(&source).and_then(|m| m.modified()).ok())
                .is_some_and(|(link, source)| link > source);
            if newer
                && !text.trim().is_empty()
                && let Err(error) = write_text(&source, &text)
            {
                tracing::warn!(path = %at.display(), %error, "could not fold an edited instructions file back in");
                return;
            }
            if let Err(error) = std::fs::remove_file(&at) {
                tracing::warn!(path = %at.display(), %error, "could not relink an instructions file");
                return;
            }
        }
        Ok(_) => {
            tracing::warn!(path = %at.display(), "an instructions link is a folder; leaving it");
            return;
        }
        Err(_) => {}
    }
    if let Err(error) = symlink_file(Path::new(layout::INSTRUCTIONS_FILE), &at) {
        tracing::debug!(path = %at.display(), %error, "no file link here; writing an import instead");
        if let Err(error) = write_text(&at, IMPORT_FALLBACK) {
            tracing::warn!(path = %at.display(), %error, "could not point an instructions file at AGENTS.md");
        }
    }
}

fn ensure_skills_link(root: &Path, link: &str) {
    let at = root.join(link);
    let Some(parent) = at.parent() else { return };
    if let Err(error) = std::fs::create_dir_all(parent) {
        tracing::warn!(path = %parent.display(), %error, "could not make a skills link's folder");
        return;
    }
    match std::fs::symlink_metadata(&at) {
        Ok(meta) if meta.file_type().is_symlink() => return,
        Ok(meta) if meta.is_dir() => {
            // An agent made skills here itself: move them to the source of truth.
            let skills = root.join(layout::SKILLS_DIR);
            let mut left = false;
            for entry in std::fs::read_dir(&at).into_iter().flatten().flatten() {
                let to = skills.join(entry.file_name());
                if to.exists() || std::fs::rename(entry.path(), &to).is_err() {
                    left = true;
                }
            }
            if left || std::fs::remove_dir(&at).is_err() {
                tracing::warn!(path = %at.display(), "a skills folder an agent made can't be folded in; leaving it");
                return;
            }
        }
        Ok(_) => return,
        Err(_) => {}
    }
    let depth = Path::new(link).components().count().saturating_sub(1);
    let mut target = PathBuf::new();
    for _ in 0..depth {
        target.push("..");
    }
    target.push(layout::SKILLS_DIR);
    if let Err(error) = symlink_dir(&target, &at) {
        tracing::warn!(path = %at.display(), %error, "could not link a skills folder; that agent won't find this project's skills on its own");
    }
}

#[cfg(unix)]
fn symlink_file(target: &Path, at: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, at)
}

#[cfg(unix)]
fn symlink_dir(target: &Path, at: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, at)
}

#[cfg(windows)]
fn symlink_file(target: &Path, at: &Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_file(target, at)
}

#[cfg(windows)]
fn symlink_dir(target: &Path, at: &Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_dir(target, at)
}

fn with_newline(text: &str) -> String {
    let mut text = text.trim_end().to_owned();
    text.push('\n');
    text
}

fn read_text(path: &Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    String::from_utf8(bytes).ok()
}

/// Writes a file whole (a new file renamed over the old), so an agent reading it
/// never sees half of it.
fn write_text(path: &Path, text: &str) -> Result<(), EngineError> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(dir)?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let temp = dir.join(format!(".{name}.tmp-{}", crate::new_id()));
    let result = (|| -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&temp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    Ok(result?)
}

fn checked_skill_name(name: &str) -> Result<&str, EngineError> {
    if layout::valid_skill_name(name) {
        Ok(name)
    } else {
        Err(refused(format!(
            "\"{name}\" isn't a skill name: lowercase letters, digits and single hyphens, up to 64 (like weekly-report)"
        )))
    }
}

/// Skills in `dir`, each a folder with a `SKILL.md`, by name.
fn list_skills(dir: &Path) -> Vec<ProjectSkill> {
    let mut skills: Vec<ProjectSkill> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| !entry.file_name().to_string_lossy().starts_with('.'))
        .filter_map(|entry| read_skill_summary(&entry.path()))
        .collect();
    skills.sort_by(|a, b| a.name.cmp(&b.name));
    skills
}

fn read_skill_summary(dir: &Path) -> Option<ProjectSkill> {
    let path = dir.join("SKILL.md");
    if !path.is_file() {
        return None;
    }
    let fallback = dir.file_name()?.to_str()?.to_owned();
    match zeronium_harness::read_skill_file(&path) {
        Some(skill) => Some(ProjectSkill {
            name: skill.name,
            description: skill.description,
        }),
        None => Some(ProjectSkill {
            name: fallback,
            description: String::new(),
        }),
    }
}

fn read_skill(dir: &Path, name: &str) -> Result<ProjectSkillContent, EngineError> {
    let skill_dir = dir.join(checked_skill_name(name)?);
    let text = read_text(&skill_dir.join("SKILL.md"))
        .ok_or_else(|| refused(format!("No skill named {name}")))?;
    let summary = read_skill_summary(&skill_dir);
    Ok(ProjectSkillContent {
        name: name.to_owned(),
        description: summary.map(|s| s.description).unwrap_or_default(),
        body: strip_front_matter(&text).trim_start_matches('\n').to_owned(),
    })
}

fn strip_front_matter(text: &str) -> &str {
    let Some(rest) = text.strip_prefix("---\n").or_else(|| text.strip_prefix("---\r\n")) else {
        return text;
    };
    let mut offset = 0;
    for line in rest.split_inclusive('\n') {
        offset += line.len();
        if line.trim_end() == "---" {
            return &rest[offset..];
        }
    }
    text
}

fn skill_markdown(name: &str, description: &str, body: &str) -> String {
    let description = serde_json::to_string(description.trim()).unwrap_or_else(|_| "\"\"".into());
    let body = strip_front_matter(body).trim();
    format!("---\nname: {name}\ndescription: {description}\n---\n\n{body}\n")
}

fn write_skill_at(dir: &Path, name: &str, description: &str, body: &str) -> Result<ProjectSkill, EngineError> {
    let name = checked_skill_name(name)?;
    let description = description.trim();
    if description.is_empty() {
        return Err(refused("A skill needs a description: it's how agents know when to use it"));
    }
    if description.chars().count() > layout::MAX_SKILL_DESCRIPTION_LEN {
        return Err(refused("That skill's description is too long (1024 characters at most)"));
    }
    if body.len() > layout::MAX_SKILL_BYTES {
        return Err(refused("That skill is too long"));
    }
    let skill_dir = dir.join(name);
    if std::fs::symlink_metadata(&skill_dir).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(refused("That skill is a link to somewhere else; replace it instead"));
    }
    write_text(&skill_dir.join("SKILL.md"), &skill_markdown(name, description, body))?;
    Ok(ProjectSkill {
        name: name.to_owned(),
        description: description.to_owned(),
    })
}

fn remove_skill_at(dir: &Path, name: &str) -> Result<bool, EngineError> {
    let path = dir.join(checked_skill_name(name)?);
    match std::fs::symlink_metadata(&path) {
        Ok(meta) if meta.file_type().is_symlink() || meta.is_file() => {
            std::fs::remove_file(&path)?;
            Ok(true)
        }
        Ok(_) => {
            std::fs::remove_dir_all(&path)?;
            Ok(true)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

/// Copies a skill's folder (its files, not links), into a fresh folder renamed into
/// place.
fn copy_skill_dir(from: &Path, to: &Path, replace: bool) -> Result<(), EngineError> {
    if std::fs::symlink_metadata(to).is_ok() && !replace {
        return Err(refused(format!(
            "There's already a skill named {} here",
            to.file_name().and_then(|n| n.to_str()).unwrap_or_default()
        )));
    }
    let parent = to.parent().ok_or_else(|| refused("bad skill folder"))?;
    std::fs::create_dir_all(parent)?;
    let staging = parent.join(format!(".copy-{}", crate::new_id()));
    let mut budget = MAX_SKILL_COPY_BYTES;
    let copied = copy_tree(from, &staging, 0, &mut budget);
    if let Err(error) = copied {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(error);
    }
    if std::fs::symlink_metadata(to).is_ok() {
        let _ = remove_skill_at(parent, to.file_name().and_then(|n| n.to_str()).unwrap_or_default());
    }
    if let Err(error) = std::fs::rename(&staging, to) {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(error.into());
    }
    Ok(())
}

fn copy_tree(from: &Path, to: &Path, depth: usize, budget: &mut u64) -> Result<(), EngineError> {
    if depth > MAX_TREE_DEPTH {
        return Err(refused("That skill's folders go too deep to copy"));
    }
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let target = to.join(entry.file_name());
        if kind.is_dir() {
            copy_tree(&entry.path(), &target, depth + 1, budget)?;
        } else if kind.is_file() {
            let len = entry.metadata()?.len();
            if len > *budget {
                return Err(refused("That skill is too big to copy (32 MB at most)"));
            }
            *budget -= len;
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

/// The file a note's relative path names, inside `area_root` and never outside it
/// (no `..`, no hidden or absolute parts, no link leading out).
fn note_path(area_root: &Path, path: &str) -> Result<PathBuf, EngineError> {
    let bad = || refused(format!("\"{path}\" isn't a note's path: a relative path like notes/topic.md"));
    let path = path.trim().replace('\\', "/");
    if path.is_empty() || path.len() > MAX_NOTE_PATH_LEN {
        return Err(bad());
    }
    let relative = Path::new(&path);
    for component in relative.components() {
        match component {
            Component::Normal(part) if !part.to_string_lossy().starts_with('.') => {}
            _ => return Err(bad()),
        }
    }
    let target = area_root.join(relative);
    let parent = target.parent().ok_or_else(bad)?;
    std::fs::create_dir_all(parent)?;
    let root = std::fs::canonicalize(area_root)?;
    if !std::fs::canonicalize(parent)?.starts_with(&root) {
        return Err(bad());
    }
    if std::fs::symlink_metadata(&target).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(bad());
    }
    Ok(target)
}

/// `name` in `dir`, or `stem-2.ext`, `stem-3.ext`, … when it's taken.
fn free_name(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if std::fs::symlink_metadata(&first).is_err() {
        return first;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem, format!(".{ext}")),
        _ => (name, String::new()),
    };
    (2..)
        .map(|n| dir.join(format!("{stem}-{n}{ext}")))
        .find(|p| std::fs::symlink_metadata(p).is_err())
        .unwrap_or(first)
}

fn note_of(area_root: &Path, path: &Path) -> Option<ProjectNote> {
    let meta = std::fs::metadata(path).ok()?;
    let relative = path.strip_prefix(area_root).ok()?;
    Some(ProjectNote {
        path: relative
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/"),
        bytes: meta.len(),
        modified_at_ms: meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as i64),
    })
}

/// The files under `area_root` (not hidden ones), by path.
fn list_notes(area_root: &Path) -> Vec<ProjectNote> {
    let mut out = Vec::new();
    let mut pending = vec![(area_root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = pending.pop() {
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            if out.len() >= MAX_NOTES_LISTED {
                break;
            }
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_dir() && depth < MAX_TREE_DEPTH {
                pending.push((entry.path(), depth + 1));
            } else if kind.is_file()
                && let Some(note) = note_of(area_root, &entry.path())
            {
                out.push(note);
            }
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bot_root() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("research");
        std::fs::create_dir(&root).unwrap();
        scaffold(&root, "Research", Some("Be brief.")).unwrap();
        (dir, root)
    }

    #[test]
    fn scaffold_lays_out_sources_of_truth_and_links() {
        let (_dir, root) = bot_root();
        assert_eq!(std::fs::read_to_string(root.join("AGENTS.md")).unwrap(), "Be brief.\n");
        assert!(root.join(".agents/skills").is_dir());
        assert!(root.join("knowledge").is_dir());
        assert!(root.join("memory/MEMORY.md").is_file());
        #[cfg(unix)]
        {
            assert_eq!(std::fs::read_link(root.join("CLAUDE.md")).unwrap(), Path::new("AGENTS.md"));
            assert_eq!(std::fs::read_link(root.join("GEMINI.md")).unwrap(), Path::new("AGENTS.md"));
            assert_eq!(
                std::fs::read_link(root.join(".claude/skills")).unwrap(),
                Path::new("../.agents/skills")
            );
            assert_eq!(std::fs::read_to_string(root.join("CLAUDE.md")).unwrap(), "Be brief.\n");
        }
    }

    #[cfg(unix)]
    #[test]
    fn an_instructions_link_replaced_by_a_newer_file_is_folded_back() {
        let (_dir, root) = bot_root();
        std::fs::remove_file(root.join("CLAUDE.md")).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(root.join("CLAUDE.md"), "Be thorough.\n").unwrap();
        ensure_layout(&root, "Research").unwrap();
        assert_eq!(std::fs::read_to_string(root.join("AGENTS.md")).unwrap(), "Be thorough.\n");
        assert!(std::fs::symlink_metadata(root.join("CLAUDE.md")).unwrap().file_type().is_symlink());
    }

    #[cfg(unix)]
    #[test]
    fn skills_an_agent_made_in_claude_skills_move_to_agents_skills() {
        let (_dir, root) = bot_root();
        std::fs::remove_file(root.join(".claude/skills")).unwrap();
        write_skill_at(&root.join(".claude/skills"), "notes", "Take notes.", "Write it down.").unwrap();
        ensure_layout(&root, "Research").unwrap();
        assert!(root.join(".agents/skills/notes/SKILL.md").is_file());
        assert!(std::fs::symlink_metadata(root.join(".claude/skills")).unwrap().file_type().is_symlink());
    }

    #[test]
    fn skills_round_trip_with_front_matter() {
        let (_dir, root) = bot_root();
        let skills = root.join(".agents/skills");
        write_skill_at(&skills, "weekly-report", "Writes the weekly report: \"short\".", "---\nname: x\n---\n# Steps\n\n1. Gather.").unwrap();
        let listed = list_skills(&skills);
        assert_eq!(listed, vec![ProjectSkill {
            name: "weekly-report".into(),
            description: "Writes the weekly report: \"short\".".into(),
        }]);
        let read = read_skill(&skills, "weekly-report").unwrap();
        assert_eq!(read.body, "# Steps\n\n1. Gather.\n");
        assert!(write_skill_at(&skills, "Bad Name", "x", "y").is_err());
        assert!(write_skill_at(&skills, "ok", " ", "y").is_err());
        assert!(remove_skill_at(&skills, "weekly-report").unwrap());
        assert!(!remove_skill_at(&skills, "weekly-report").unwrap());
        assert!(remove_skill_at(&skills, "../x").is_err());
    }

    #[test]
    fn skills_copy_whole_and_refuse_to_clobber() {
        let (_dir, root) = bot_root();
        let library = root.parent().unwrap().join("library");
        write_skill_at(&library, "triage", "Sorts issues.", "Sort them.").unwrap();
        std::fs::write(library.join("triage/labels.txt"), "bug\n").unwrap();
        let to = root.join(".agents/skills/triage");
        copy_skill_dir(&library.join("triage"), &to, false).unwrap();
        assert_eq!(std::fs::read_to_string(to.join("labels.txt")).unwrap(), "bug\n");
        assert!(copy_skill_dir(&library.join("triage"), &to, false).is_err());
        copy_skill_dir(&library.join("triage"), &to, true).unwrap();
        assert!(to.join("SKILL.md").is_file());
    }

    #[test]
    fn notes_stay_inside_their_area() {
        let (_dir, root) = bot_root();
        let area = root.join("knowledge");
        let target = note_path(&area, "clients/acme.md").unwrap();
        write_text(&target, "Acme pays net 30.\n").unwrap();
        assert_eq!(list_notes(&area).iter().map(|n| n.path.as_str()).collect::<Vec<_>>(), ["clients/acme.md"]);
        for bad in ["../AGENTS.md", "/etc/passwd", ".hidden", "a/../../b", ""] {
            assert!(note_path(&area, bad).is_err(), "{bad} should be refused");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&root, area.join("escape")).unwrap();
            assert!(note_path(&area, "escape/AGENTS.md").is_err());
        }
    }

    #[test]
    fn imported_names_never_clobber() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(free_name(dir.path(), "a.pdf"), dir.path().join("a.pdf"));
        std::fs::write(dir.path().join("a.pdf"), "x").unwrap();
        assert_eq!(free_name(dir.path(), "a.pdf"), dir.path().join("a-2.pdf"));
        std::fs::write(dir.path().join("a-2.pdf"), "x").unwrap();
        assert_eq!(free_name(dir.path(), "a.pdf"), dir.path().join("a-3.pdf"));
        std::fs::write(dir.path().join("notes"), "x").unwrap();
        assert_eq!(free_name(dir.path(), "notes"), dir.path().join("notes-2"));
    }

    #[test]
    fn folder_names_are_slugs_and_claimed_once() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(folder_name("My Research!"), "my-research");
        assert_eq!(folder_name("…"), "project");
        let first = claim_dir(dir.path(), "a").unwrap();
        let second = claim_dir(dir.path(), "a").unwrap();
        assert_eq!(first.file_name().unwrap(), "a");
        assert_eq!(second.file_name().unwrap(), "a-2");
    }

    async fn call(rpc: &crate::rpc::EngineRpc, method: &str, params: serde_json::Value) -> serde_json::Value {
        use zeronium_rpc::RpcService;
        match rpc.handle(method, params).await.unwrap_or_else(|e| panic!("{method}: {e}")) {
            zeronium_rpc::RpcReply::Value(value) => value,
            zeronium_rpc::RpcReply::Stream(_) => panic!("{method} streamed"),
        }
    }

    async fn stdio_server(core: &crate::EngineCore, id: &str) {
        core.mcp_servers
            .upsert_server(zeronium_proto::UpsertMcpServerRequest {
                id: Some(id.into()),
                name: id.into(),
                transport: zeronium_proto::McpTransport::Stdio,
                command: Some("true".into()),
                local_only: true,
                ..Default::default()
            })
            .await
            .unwrap();
    }

    /// A bot project made, set up and removed through the engine's RPC, and its chats
    /// offered only the MCP servers attached to it, by every path an agent has.
    #[tokio::test]
    async fn a_bot_projects_chats_reach_only_its_mcp_servers() {
        use zeronium_rpc::methods;

        let temp = tempfile::tempdir().unwrap();
        let core = crate::EngineCore::assemble(
            temp.path(),
            Arc::new(crate::HarnessRegistry::new()),
            zeronium_proto::HarnessId::Mock,
        )
        .unwrap();
        stdio_server(&core, "slack").await;
        stdio_server(&core, "linear").await;
        let rpc = core.rpc_service();

        let profile = call(
            &rpc,
            methods::CREATE_BOT_PROJECT,
            serde_json::json!({ "name": "Acme Support", "instructions": "Be kind.", "mcpServers": ["slack"] }),
        )
        .await;
        let space_id = profile["spaceId"].as_str().unwrap().to_owned();
        assert_eq!(profile["kind"], "bot");
        assert_eq!(profile["instructions"], "Be kind.\n");
        let attached: Vec<(&str, bool)> = profile["mcpServers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| (s["id"].as_str().unwrap(), s["attached"].as_bool().unwrap()))
            .collect();
        assert!(attached.contains(&("slack", true)) && attached.contains(&("linear", false)));
        let root = temp.path().join("projects/acme-support");
        assert!(root.join("AGENTS.md").is_file() && root.join("memory/MEMORY.md").is_file());

        core.workspace
            .create_chat("bot-chat", Some(&space_id), Some(&core.device_id), None, None)
            .unwrap();
        let folder = temp.path().join("code");
        std::fs::create_dir(&folder).unwrap();
        core.workspace
            .create_space("folder", &core.device_id, &folder.to_string_lossy(), None, false)
            .unwrap();
        core.workspace
            .create_chat("folder-chat", Some("folder"), Some(&core.device_id), None, None)
            .unwrap();

        let pool = core.mcp_servers.external_pool();
        assert_eq!(pool.ready_server_names_for(Some("bot-chat")), ["slack"]);
        let mut everything = pool.ready_server_names_for(Some("folder-chat"));
        everything.sort();
        assert_eq!(everything, ["linear", "slack"]);
        let scope = |chat: &str| zeronium_mcp::pool::SessionScope {
            chat_id: Some(chat.into()),
            ..Default::default()
        };
        let refused = pool
            .call_tool(&scope("bot-chat"), "linear".into(), "anything".into(), serde_json::json!({}))
            .await
            .unwrap_err();
        assert!(refused.contains("isn't attached to this project"), "{refused}");
        let listed = pool
            .list_tools(&scope("bot-chat"), Some("linear".into()), None, false)
            .await
            .unwrap_err();
        assert!(listed.contains("isn't attached"), "{listed}");
        let origin = |chat: &str| zeronium_mcp::Origin {
            chat_id: Some(chat.into()),
            ..Default::default()
        };
        let direct: Vec<String> = core
            .mcp_servers
            .extra_mcp_servers(None, Some(&origin("bot-chat")))
            .0
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert_eq!(direct, ["slack"]);
        assert_eq!(core.mcp_servers.extra_mcp_servers(None, Some(&origin("folder-chat"))).0.len(), 2);

        call(&rpc, methods::UPDATE_PROJECT_PROFILE, serde_json::json!({
            "spaceId": space_id, "op": "attachMcpServer", "server": "linear"
        }))
        .await;
        let mut now = pool.ready_server_names_for(Some("bot-chat"));
        now.sort();
        assert_eq!(now, ["linear", "slack"]);

        call(&rpc, methods::UPDATE_SKILL_LIBRARY, serde_json::json!({
            "op": "save", "name": "triage", "description": "Sorts tickets.", "body": "Sort them."
        }))
        .await;
        let profile = call(&rpc, methods::UPDATE_PROJECT_PROFILE, serde_json::json!({
            "spaceId": space_id, "op": "addSkill", "name": "triage"
        }))
        .await;
        assert_eq!(profile["skills"][0]["name"], "triage");
        assert_eq!(profile["skill"]["body"], "Sort them.\n");
        let profile = call(&rpc, methods::UPDATE_PROJECT_PROFILE, serde_json::json!({
            "spaceId": space_id, "op": "writeNote", "area": "knowledge", "path": "refunds.md", "text": "30 days."
        }))
        .await;
        assert_eq!(profile["knowledge"][0]["path"], "refunds.md");
        let picked = temp.path().join("price list.pdf");
        std::fs::write(&picked, b"%PDF").unwrap();
        let profile = call(&rpc, methods::UPDATE_PROJECT_PROFILE, serde_json::json!({
            "spaceId": space_id, "op": "importNotes", "area": "knowledge", "paths": [picked.to_string_lossy()]
        }))
        .await;
        let knowledge: Vec<&str> = profile["knowledge"].as_array().unwrap().iter().map(|n| n["path"].as_str().unwrap()).collect();
        assert_eq!(knowledge, ["price list.pdf", "refunds.md"]);
        assert!(profile["memoryIndex"].as_str().unwrap().starts_with("# Memory"));

        let folder_change = {
            use zeronium_rpc::RpcService;
            rpc.handle(methods::UPDATE_PROJECT_PROFILE, serde_json::json!({
                "spaceId": "folder", "op": "setInstructions", "instructions": "x"
            }))
            .await
        };
        assert!(folder_change.is_err(), "a folder project isn't set up as a bot");
        assert!(!folder.join("AGENTS.md").exists());

        call(&rpc, methods::MUTATE, serde_json::json!({ "op": "deleteSpace", "spaceId": space_id })).await;
        for _ in 0..100 {
            if !root.exists() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(!root.exists(), "a removed bot project's folder is set aside");
        assert!(temp.path().join("projects/.removed").read_dir().unwrap().next().is_some());
    }

    #[test]
    fn the_run_note_names_the_project_and_its_servers() {
        let note = run_note("Research", &["linear".into()]);
        assert!(note.contains("\"Research\""));
        assert!(note.contains("linear (only these"));
        assert!(run_note("Research", &[]).contains("none are attached yet"));
    }
}

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use zeronium_doc::WorkspaceState;
use zeronium_proto::view::{SESSION_STALE_MS, attention_rank, display_status, session_expires};
use zeronium_proto::{
    ChangeRequestState, ChangeRequestSummary, Chat, ChatIndicator, CheckoutChangeRequestStatus,
    Device, ReasoningLevel, Session, SidebarPreferences, SleepState, Space, TruchetTile,
    WaitingKind, project_truchet_tile,
};

use crate::catalog;
use crate::connectivity::{PRESENCE_FRESH_MS, SendState};

pub const PROJECT_COLOR_COUNT: u32 = 8;

pub fn project_color_index(space_path: &str) -> u32 {
    let hash = space_path.bytes().fold(2_166_136_261u32, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(16_777_619)
    });
    hash % PROJECT_COLOR_COUNT
}

pub fn relative_time_label(at_ms: i64, now_ms: i64) -> String {
    let secs = (now_ms - at_ms).max(0) / 1000;
    match secs {
        0..60 => "now".to_owned(),
        60..3_600 => format!("{}m", secs / 60),
        3_600..86_400 => format!("{}h", secs / 3_600),
        _ => format!("{}d", secs / 86_400),
    }
}

pub(crate) fn next_relative_time_change_ms(at_ms: i64, now_ms: i64) -> i64 {
    let secs = (now_ms - at_ms).max(0) / 1000;
    let delta_ms = match secs {
        0..60 => 60_000,
        60..3_600 => (secs / 60 + 1).saturating_mul(60_000),
        3_600..86_400 => (secs / 3_600 + 1).saturating_mul(3_600_000),
        _ => (secs / 86_400 + 1).saturating_mul(86_400_000),
    };
    at_ms.saturating_add(delta_ms)
}

fn reasoning_str(level: ReasoningLevel) -> &'static str {
    match level {
        ReasoningLevel::Minimal => "minimal",
        ReasoningLevel::Low => "low",
        ReasoningLevel::Medium => "medium",
        ReasoningLevel::High => "high",
        ReasoningLevel::XHigh => "xhigh",
        ReasoningLevel::Max => "max",
        ReasoningLevel::Ultra => "ultra",
        ReasoningLevel::Ultracode => "ultracode",
        ReasoningLevel::Ultrathink => "ultrathink",
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ProjectRef {
    pub id: String,
    pub name: String,
    pub color_index: u32,
    pub tile: TruchetTile,
    /// The emoji the person gave the project, drawn on its hue instead of the tile.
    pub emoji: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SessionRow {
    pub id: String,
    pub revision: u64,
    pub title: String,
    pub has_title: bool,
    pub preview: Option<String>,
    pub project: Option<ProjectRef>,
    pub device_id: String,
    pub device_name: Option<String>,
    pub device_online: bool,
    pub harness: Option<String>,
    pub harness_label: Option<String>,
    pub model: Option<String>,
    pub model_label: Option<String>,
    pub reasoning: Option<String>,
    pub branch: Option<String>,
    pub cwd: Option<String>,
    pub indicator: ChatIndicator,
    pub host_indicator: ChatIndicator,
    pub working_since_ms: Option<i64>,
    pub last_activity_ms: i64,
    pub time_label: String,
    pub created_at_ms: i64,
    pub unseen: bool,
    pub archived: bool,
    pub pinned: bool,
    pub section_id: Option<String>,
    pub pull_request: Option<ChangeRequestSummary>,
    pub send_state: Option<SendState>,
    pub parent_chat_id: Option<String>,
    pub delegated: bool,
    pub waiting_on: Vec<String>,
    pub waiting_since_ms: Option<i64>,
    pub child_asks: bool,
    pub room_gen: u32,
    pub sleep_until_ms: Option<i64>,
    pub woke_at_ms: Option<i64>,
    pub waits_on_process: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SectionView {
    pub id: String,
    pub name: String,
    pub collapsed: bool,
    pub sessions: Vec<Arc<SessionRow>>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct FrontPage {
    pub pinned: Vec<Arc<SessionRow>>,
    pub sections: Vec<SectionView>,
    pub recent: Vec<Arc<SessionRow>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProjectView {
    pub id: String,
    pub name: String,
    pub path: String,
    pub color_index: u32,
    pub tile: TruchetTile,
    pub emoji: Option<String>,
    pub device_id: String,
    pub device_name: Option<String>,
    pub device_online: bool,
    pub github_repo: Option<String>,
    pub git_detected: bool,
    pub created_at_ms: i64,
    pub group_key: String,
    pub group_name: String,
    pub indicator: ChatIndicator,
    pub unseen_count: u32,
    pub sessions: Vec<Arc<SessionRow>>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PullRequestGroups {
    pub open: Vec<Arc<SessionRow>>,
    pub merged: Vec<Arc<SessionRow>>,
    pub closed: Vec<Arc<SessionRow>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceView {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub online: bool,
    pub last_seen_ms: Option<i64>,
    pub version: Option<String>,
    pub capabilities: Vec<String>,
    pub is_execution_host: bool,
    pub is_self: bool,
    pub session_count: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchField {
    Title,
    Project,
    Branch,
    Preview,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SearchHit {
    pub session: Arc<SessionRow>,
    pub score: u32,
    pub field: SearchField,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct WorkspaceSnapshot {
    pub revision: u64,
    pub computed_at_ms: i64,
    pub pins_ready: bool,
    pub synced: bool,
    pub front: FrontPage,
    pub projects: Vec<ProjectView>,
    pub projectless: Vec<Arc<SessionRow>>,
    pub pull_requests: PullRequestGroups,
    pub archived: Vec<Arc<SessionRow>>,
    pub devices: Vec<DeviceView>,
    pub sessions: HashMap<String, Arc<SessionRow>>,
    children: HashMap<String, Vec<Arc<SessionRow>>>,
    content_hash: u64,
    next_time_change_ms: i64,
}

impl WorkspaceSnapshot {
    pub fn session(&self, chat_id: &str) -> Option<&Arc<SessionRow>> {
        self.sessions.get(chat_id)
    }

    pub fn project(&self, space_id: &str) -> Option<&ProjectView> {
        self.projects.iter().find(|p| p.id == space_id)
    }

    pub fn device(&self, device_id: &str) -> Option<&DeviceView> {
        self.devices.iter().find(|d| d.id == device_id)
    }

    pub fn execution_devices(&self) -> Vec<DeviceView> {
        self.devices
            .iter()
            .filter(|d| d.is_execution_host)
            .cloned()
            .collect()
    }

    pub fn children(&self, parent_id: &str) -> &[Arc<SessionRow>] {
        self.children.get(parent_id).map_or(&[], Vec::as_slice)
    }

    pub(crate) fn content_hash(&self) -> u64 {
        self.content_hash
    }

    pub(crate) fn next_time_change_ms(&self) -> i64 {
        self.next_time_change_ms
    }

    pub fn search(&self, query: &str, limit: usize) -> Vec<SearchHit> {
        let terms: Vec<String> = query.split_whitespace().map(|t| t.to_lowercase()).collect();
        if terms.is_empty() {
            return Vec::new();
        }
        let mut hits: Vec<SearchHit> = self
            .sessions
            .values()
            .filter(|row| row.parent_chat_id.is_none())
            .filter_map(|row| score_row(row, &terms).map(|(score, field)| (row, score, field)))
            .map(|(row, score, field)| SearchHit {
                session: row.clone(),
                score: if row.archived { score / 2 } else { score },
                field,
            })
            .collect();
        hits.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then(b.session.last_activity_ms.cmp(&a.session.last_activity_ms))
                .then(a.session.id.cmp(&b.session.id))
        });
        hits.truncate(limit);
        hits
    }
}

fn score_row(row: &SessionRow, terms: &[String]) -> Option<(u32, SearchField)> {
    let title = row.title.to_lowercase();
    let project = row
        .project
        .as_ref()
        .map(|p| p.name.to_lowercase())
        .unwrap_or_default();
    let branch = row.branch.as_deref().unwrap_or("").to_lowercase();
    let preview = row.preview.as_deref().unwrap_or("").to_lowercase();
    let mut total = 0u32;
    let mut best: Option<(u32, SearchField)> = None;
    for term in terms {
        let candidates = [
            (&title, SearchField::Title, 100u32),
            (&project, SearchField::Project, 40),
            (&branch, SearchField::Branch, 30),
            (&preview, SearchField::Preview, 20),
        ];
        let mut term_best: Option<(u32, SearchField)> = None;
        for (haystack, field, weight) in candidates {
            if let Some(at) = haystack.find(term.as_str()) {
                let prefix_bonus =
                    if at == 0 || !haystack.as_bytes()[at - 1].is_ascii_alphanumeric() {
                        weight / 2
                    } else {
                        0
                    };
                let score = weight + prefix_bonus;
                if term_best.is_none_or(|(s, _)| score > s) {
                    term_best = Some((score, field));
                }
            }
        }
        let (score, field) = term_best?;
        total += score;
        if best.is_none_or(|(s, _)| score > s) {
            best = Some((score, field));
        }
    }
    best.map(|(_, field)| (total, field))
}

pub(crate) struct DeriveContext<'a> {
    pub self_device_id: &'a str,
    pub now: DateTime<Utc>,
    pub presence: &'a HashMap<String, i64>,
    pub change_requests: &'a [CheckoutChangeRequestStatus],
    pub send_states: &'a HashMap<String, SendState>,
    pub synced: bool,
    pub previous: Option<&'a WorkspaceSnapshot>,
}

pub(crate) fn device_display_name(device: &Device) -> Option<String> {
    let name = device.name.trim();
    (!name.is_empty() && name != "unknown-device").then(|| name.to_owned())
}

fn is_execution_host(device: &Device) -> bool {
    !matches!(device.platform.as_str(), "ios" | "ipados")
}

pub(crate) fn device_online(
    device_id: &str,
    presence: &HashMap<String, i64>,
    self_device_id: &str,
    now_ms: i64,
) -> bool {
    device_id == self_device_id
        || presence
            .get(device_id)
            .is_some_and(|at| now_ms - at < PRESENCE_FRESH_MS)
}

fn sort_key(chat: &Chat) -> DateTime<Utc> {
    chat.last_message_at.unwrap_or(chat.created_at)
}

fn sort_recency(rows: &mut [&Chat]) {
    rows.sort_by(|a, b| sort_key(b).cmp(&sort_key(a)).then_with(|| a.id.cmp(&b.id)));
}

#[allow(dead_code)]
pub(crate) fn change_request_for_chat<'a>(
    chat: &Chat,
    statuses: &'a [CheckoutChangeRequestStatus],
) -> Option<&'a ChangeRequestSummary> {
    let source = chat.source_context.as_ref()?;
    let branch = source.branch.trim();
    if branch.is_empty() {
        return None;
    }
    statuses
        .iter()
        .find(|status| {
            status.device_id == chat.device_id
                && status.cwd == source.repo_root
                && status.branch == branch
                && !status.checkout_id.is_empty()
                && status.checkout_id == source.checkout_id
        })
        .and_then(|status| status.change_request.as_ref())
}

fn space_emoji(space: &Space) -> Option<String> {
    space
        .icon
        .as_ref()
        .and_then(|icon| icon.emoji.as_deref())
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .map(str::to_owned)
}

fn hash_row(row: &SessionRow) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    row.id.hash(&mut h);
    row.title.hash(&mut h);
    row.has_title.hash(&mut h);
    row.preview.hash(&mut h);
    row.project.hash(&mut h);
    row.device_id.hash(&mut h);
    row.device_name.hash(&mut h);
    row.device_online.hash(&mut h);
    row.harness.hash(&mut h);
    row.model.hash(&mut h);
    row.reasoning.hash(&mut h);
    row.branch.hash(&mut h);
    row.cwd.hash(&mut h);
    attention_rank(row.indicator).hash(&mut h);
    attention_rank(row.host_indicator).hash(&mut h);
    row.working_since_ms.hash(&mut h);
    row.last_activity_ms.hash(&mut h);
    row.time_label.hash(&mut h);
    row.created_at_ms.hash(&mut h);
    row.unseen.hash(&mut h);
    row.archived.hash(&mut h);
    row.pinned.hash(&mut h);
    row.section_id.hash(&mut h);
    if let Some(pr) = &row.pull_request {
        pr.number.hash(&mut h);
        pr.url.hash(&mut h);
        pr.title.hash(&mut h);
        (pr.state as u8).hash(&mut h);
    }
    row.send_state.hash(&mut h);
    row.parent_chat_id.hash(&mut h);
    row.room_gen.hash(&mut h);
    row.sleep_until_ms.hash(&mut h);
    row.woke_at_ms.hash(&mut h);
    row.waits_on_process.hash(&mut h);
    row.delegated.hash(&mut h);
    row.waiting_on.hash(&mut h);
    row.waiting_since_ms.hash(&mut h);
    row.child_asks.hash(&mut h);
    h.finish()
}

struct RowContext<'a> {
    spaces: HashMap<&'a str, &'a Space>,
    space_looks: HashMap<&'a str, (u32, TruchetTile)>,
    devices: HashMap<&'a str, &'a Device>,
    sessions: HashMap<&'a str, &'a Session>,
    change_requests: HashMap<(&'a str, &'a str, &'a str, &'a str), &'a CheckoutChangeRequestStatus>,
    pinned: HashSet<&'a str>,
    section_of: HashMap<&'a str, &'a str>,
    asking_under: HashSet<&'a str>,
}

fn waiting_line(on: &zeronium_proto::WaitingOn, chat: &Chat, rc: &RowContext<'_>) -> String {
    let mut parts: Vec<String> = Vec::new();
    if on.kind == WaitingKind::SubagentChat {
        parts.extend(on.harness.map(|h| catalog::harness_label(h.as_str())));
        parts.extend(
            on.device_id
                .as_deref()
                .filter(|device| *device != chat.device_id)
                .and_then(|device| rc.devices.get(device))
                .and_then(|device| device_display_name(device)),
        );
    }
    parts.push(zeronium_proto::view::single_line(&on.label));
    parts.join(" · ")
}

fn build_row(chat: &Chat, rc: &RowContext<'_>, cx: &DeriveContext<'_>) -> Arc<SessionRow> {
    let now_ms = cx.now.timestamp_millis();
    let session = rc.sessions.get(chat.id.as_str()).copied();
    let send_state = cx.send_states.get(&chat.id).copied();
    let host_indicator = zeronium_proto::view::native_display_status(chat, session, cx.now);
    let child_asks = rc.asking_under.contains(chat.id.as_str());
    let own = display_status(chat, session, cx.now);
    let indicator = match own {
        ChatIndicator::Waiting | ChatIndicator::Completed | ChatIndicator::Idle if child_asks => {
            ChatIndicator::AwaitingInput
        }
        own => own,
    };
    let (sleep_until_ms, woke_at_ms) = match chat.sleep_state(cx.now) {
        SleepState::Awake => (None, None),
        SleepState::Asleep { until } => (Some(until.timestamp_millis()), None),
        SleepState::Woke { at } => (None, Some(at.timestamp_millis())),
    };
    let waits_on_process = indicator == ChatIndicator::Waiting
        && zeronium_proto::view::waiting(session, cx.now)
            .is_some_and(|w| w.on.iter().any(|on| on.kind == WaitingKind::Process));
    let waiting = session.filter(|_| own == ChatIndicator::Waiting);
    let waiting_on = waiting
        .and_then(|s| zeronium_proto::view::waiting(Some(s), cx.now))
        .map(|w| w.on.iter().map(|on| waiting_line(on, chat, rc)).collect())
        .unwrap_or_default();
    let waiting_since_ms = waiting
        .and_then(|s| s.waiting.as_ref().map(|w| w.since).or(s.started_at))
        .map(|since| since.timestamp_millis());
    let working_since_ms = match host_indicator {
        ChatIndicator::Working | ChatIndicator::AwaitingInput => session
            .and_then(|s| s.started_at)
            .map(|t| t.timestamp_millis()),
        _ => None,
    };
    let project = chat
        .space_id
        .as_deref()
        .and_then(|id| rc.spaces.get(id).copied())
        .map(|space| {
            let (color_index, tile) = rc.space_looks[space.id.as_str()];
            ProjectRef {
                id: space.id.clone(),
                name: space.display_name().to_owned(),
                color_index,
                tile,
                emoji: space_emoji(space),
            }
        });
    let device = rc.devices.get(chat.device_id.as_str());
    let config = chat.config.as_ref();
    let harness = config.map(|c| c.harness.as_str().to_owned());
    let model = config.and_then(|c| c.model.clone());
    let reasoning = config
        .and_then(|c| c.reasoning)
        .map(|r| reasoning_str(r).to_owned());
    let title = chat
        .title
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty());
    let pull_request = chat.source_context.as_ref().and_then(|source| {
        let branch = source.branch.trim();
        if branch.is_empty() || source.checkout_id.is_empty() {
            return None;
        }
        rc.change_requests
            .get(&(
                chat.device_id.as_str(),
                source.repo_root.as_str(),
                branch,
                source.checkout_id.as_str(),
            ))
            .and_then(|status| status.change_request.as_ref())
            .cloned()
    });
    let last_activity_ms = sort_key(chat).timestamp_millis();
    let mut row = SessionRow {
        id: chat.id.clone(),
        revision: 0,
        title: title.unwrap_or("New session").to_owned(),
        has_title: title.is_some(),
        preview: chat
            .last_message_preview
            .as_deref()
            .map(zeronium_proto::view::single_line)
            .filter(|p| !p.is_empty()),
        project,
        device_id: chat.device_id.clone(),
        device_name: device.and_then(|d| device_display_name(d)),
        device_online: device_online(&chat.device_id, cx.presence, cx.self_device_id, now_ms),
        harness_label: harness.as_deref().map(catalog::harness_label),
        model_label: match (harness.as_deref(), model.as_deref()) {
            (Some(h), Some(m)) => Some(catalog::model_label(h, m)),
            (None, Some(m)) => Some(m.to_owned()),
            _ => None,
        },
        harness,
        model,
        reasoning,
        branch: chat
            .source_context
            .as_ref()
            .map(|s| s.branch.clone())
            .or_else(|| chat.branch.clone())
            .filter(|b| !b.trim().is_empty()),
        cwd: chat.cwd.clone(),
        indicator,
        host_indicator,
        working_since_ms,
        last_activity_ms,
        time_label: relative_time_label(last_activity_ms, now_ms),
        created_at_ms: chat.created_at.timestamp_millis(),
        unseen: zeronium_proto::view::has_unseen_activity(chat, session),
        archived: chat.archived,
        pinned: rc.pinned.contains(chat.id.as_str()),
        section_id: rc.section_of.get(chat.id.as_str()).map(|s| (*s).to_owned()),
        pull_request,
        send_state,
        parent_chat_id: chat.parent_chat_id.clone(),
        delegated: chat.child_kind == Some(zeronium_proto::ChildKind::Subagent),
        waiting_on,
        waiting_since_ms,
        child_asks,
        room_gen: chat.room_gen.unwrap_or(1),
        sleep_until_ms,
        woke_at_ms,
        waits_on_process,
    };
    row.revision = hash_row(&row);
    if let Some(previous) = cx.previous.and_then(|p| p.sessions.get(&chat.id))
        && previous.revision == row.revision
        && **previous == row
    {
        return previous.clone();
    }
    Arc::new(row)
}

/// Drops the chats and projects of devices that are no longer in the registry (removed
/// or unpaired). Nothing can ever serve them, so listing them only leads to a chat that
/// waits forever for its host. Nothing is deleted: pairing the device again brings them
/// back. An empty device list means the registry hasn't synced its devices yet, so
/// everything stays until it has. Returns `None` when nothing needs dropping.
fn without_removed_devices(state: &WorkspaceState, self_device_id: &str) -> Option<WorkspaceState> {
    if state.devices.is_empty() {
        return None;
    }
    let known: HashSet<&str> = state
        .devices
        .iter()
        .map(|d| d.id.as_str())
        .chain(std::iter::once(self_device_id))
        .collect();
    let space_ok = |s: &Space| known.contains(s.device_id.as_str());
    let chat_ok = |c: &Chat| known.contains(c.device_id.as_str());
    if state.spaces.iter().all(space_ok) && state.chats.iter().all(chat_ok) {
        return None;
    }
    Some(WorkspaceState {
        devices: state.devices.clone(),
        spaces: state.spaces.iter().filter(|s| space_ok(s)).cloned().collect(),
        chats: state.chats.iter().filter(|c| chat_ok(c)).cloned().collect(),
        sessions: state.sessions.clone(),
    })
}

pub(crate) fn derive(
    state: &WorkspaceState,
    prefs: Option<&SidebarPreferences>,
    cx: &DeriveContext<'_>,
) -> WorkspaceSnapshot {
    let reachable = without_removed_devices(state, cx.self_device_id);
    let state = reachable.as_ref().unwrap_or(state);
    let now_ms = cx.now.timestamp_millis();
    let pinned_order: &[String] = prefs.map_or(&[], |p| p.pinned_session_ids.as_slice());
    let sections: &[zeronium_proto::SidebarSection] = prefs.map_or(&[], |p| p.sections.as_slice());
    let mut section_of: HashMap<&str, &str> = HashMap::new();
    for section in sections {
        for id in &section.session_ids {
            section_of.entry(id.as_str()).or_insert(section.id.as_str());
        }
    }
    let mut repo_representatives: HashMap<&str, &Space> = HashMap::new();
    for space in &state.spaces {
        if let Some(repo_id) = space.repository_id.as_deref() {
            repo_representatives
                .entry(repo_id)
                .and_modify(|best| {
                    if (space.created_at, space.id.as_str()) < (best.created_at, best.id.as_str()) {
                        *best = space;
                    }
                })
                .or_insert(space);
        }
    }
    let space_looks: HashMap<&str, (u32, TruchetTile)> = state
        .spaces
        .iter()
        .map(|space| {
            let rep = space
                .repository_id
                .as_deref()
                .and_then(|repo_id| repo_representatives.get(repo_id).copied())
                .unwrap_or(space);
            (
                space.id.as_str(),
                (project_color_index(&rep.path), project_truchet_tile(space, rep)),
            )
        })
        .collect();
    let mut change_requests: HashMap<(&str, &str, &str, &str), &CheckoutChangeRequestStatus> =
        HashMap::with_capacity(cx.change_requests.len());
    for status in cx.change_requests {
        if !status.checkout_id.is_empty() {
            change_requests
                .entry((
                    status.device_id.as_str(),
                    status.cwd.as_str(),
                    status.branch.as_str(),
                    status.checkout_id.as_str(),
                ))
                .or_insert(status);
        }
    }
    let sessions_map: HashMap<&str, &Session> = state
        .sessions
        .iter()
        .map(|s| (s.chat_id.as_str(), s))
        .collect();
    let asking_under: HashSet<&str> = state
        .chats
        .iter()
        .filter(|c| c.child_kind == Some(zeronium_proto::ChildKind::Subagent) && !c.archived)
        .filter(|c| {
            let session = sessions_map.get(c.id.as_str()).copied();
            zeronium_proto::view::native_display_status(c, session, cx.now)
                == ChatIndicator::AwaitingInput
        })
        .filter_map(|c| c.parent_chat_id.as_deref())
        .collect();
    let rc = RowContext {
        spaces: state.spaces.iter().map(|s| (s.id.as_str(), s)).collect(),
        space_looks,
        devices: state.devices.iter().map(|d| (d.id.as_str(), d)).collect(),
        sessions: sessions_map,
        change_requests,
        pinned: pinned_order.iter().map(String::as_str).collect(),
        section_of,
        asking_under,
    };

    let mut next_time_change_ms = i64::MAX;
    for (device_id, &at_ms) in cx.presence {
        if device_id != cx.self_device_id && now_ms - at_ms < PRESENCE_FRESH_MS {
            next_time_change_ms = next_time_change_ms.min(at_ms.saturating_add(PRESENCE_FRESH_MS));
        }
    }
    for session in &state.sessions {
        if session_expires(session) {
            let updated_ms = session.updated_at.timestamp_millis();
            if now_ms - updated_ms <= SESSION_STALE_MS {
                next_time_change_ms = next_time_change_ms.min(
                    updated_ms
                        .saturating_add(SESSION_STALE_MS)
                        .saturating_add(1),
                );
            }
        }
    }

    let mut rows: HashMap<String, Arc<SessionRow>> = HashMap::with_capacity(state.chats.len());
    for chat in &state.chats {
        let built = build_row(chat, &rc, cx);
        next_time_change_ms = next_time_change_ms
            .min(next_relative_time_change_ms(built.last_activity_ms, now_ms));
        if let Some(until_ms) = built.sleep_until_ms {
            next_time_change_ms = next_time_change_ms.min(until_ms);
        }
        rows.insert(chat.id.clone(), built);
    }

    let mut active: Vec<&Chat> = state
        .chats
        .iter()
        .filter(|c| !c.archived && c.is_top_level())
        .filter(|c| {
            c.space_id
                .as_deref()
                .is_none_or(|id| rc.spaces.contains_key(id))
        })
        .collect();
    sort_recency(&mut active);
    let row = |chat: &Chat| rows[&chat.id].clone();

    let active_ids: HashSet<&str> = active.iter().map(|c| c.id.as_str()).collect();
    let mut seen: HashSet<&str> = HashSet::new();
    let pinned: Vec<Arc<SessionRow>> = pinned_order
        .iter()
        .filter(|id| active_ids.contains(id.as_str()) && seen.insert(id.as_str()))
        .map(|id| rows[id].clone())
        .collect();
    let section_views: Vec<SectionView> = sections
        .iter()
        .map(|section| SectionView {
            id: section.id.clone(),
            name: section.name.clone(),
            collapsed: section.collapsed,
            sessions: section
                .session_ids
                .iter()
                .filter(|id| active_ids.contains(id.as_str()) && !rc.pinned.contains(id.as_str()))
                .filter(|id| rc.section_of.get(id.as_str()) == Some(&section.id.as_str()))
                .filter(|id| seen.insert(id.as_str()))
                .map(|id| rows[id].clone())
                .collect(),
        })
        .collect();
    let recent: Vec<Arc<SessionRow>> = active
        .iter()
        .filter(|c| {
            !rc.pinned.contains(c.id.as_str()) && !rc.section_of.contains_key(c.id.as_str())
        })
        .map(|c| row(c))
        .collect();

    let mut sessions_by_space: HashMap<&str, Vec<Arc<SessionRow>>> = HashMap::new();
    let mut projectless: Vec<Arc<SessionRow>> = Vec::new();
    let mut pull_requests = PullRequestGroups::default();
    let mut device_session_counts: HashMap<&str, u32> = HashMap::new();
    for chat in &active {
        let r = row(chat);
        *device_session_counts
            .entry(chat.device_id.as_str())
            .or_insert(0) += 1;
        match chat.space_id.as_deref() {
            Some(space_id) => sessions_by_space
                .entry(space_id)
                .or_default()
                .push(r.clone()),
            None => projectless.push(r.clone()),
        }
        match r.pull_request.as_ref().map(|pr| pr.state) {
            Some(ChangeRequestState::Open) => pull_requests.open.push(r),
            Some(ChangeRequestState::Merged) => pull_requests.merged.push(r),
            Some(ChangeRequestState::Closed) => pull_requests.closed.push(r),
            None => {}
        }
    }

    let mut spaces: Vec<&Space> = state.spaces.iter().collect();
    spaces.sort_by(|a, b| {
        a.created_at
            .cmp(&b.created_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    // One environment per project: every space is a project of its own, never merged with
    // clones on other devices. A name shared with a space on another device carries the
    // device, so both stay listed and tell apart.
    enum NameOwners<'a> {
        One(&'a str),
        Multiple,
    }
    let mut name_owners: HashMap<String, NameOwners<'_>> = HashMap::with_capacity(state.spaces.len());
    for space in &state.spaces {
        let lowered = space.display_name().to_lowercase();
        name_owners
            .entry(lowered)
            .and_modify(|owner| {
                if let NameOwners::One(dev) = *owner
                    && dev != space.device_id.as_str()
                {
                    *owner = NameOwners::Multiple;
                }
            })
            .or_insert(NameOwners::One(space.device_id.as_str()));
    }
    let projects: Vec<ProjectView> = spaces
        .iter()
        .map(|space| {
            let sessions = sessions_by_space
                .remove(space.id.as_str())
                .unwrap_or_default();
            let indicator = sessions
                .iter()
                .map(|r| r.indicator)
                .min_by_key(|i| attention_rank(*i))
                .unwrap_or(ChatIndicator::Idle);
            let (color_index, tile) = rc.space_looks[space.id.as_str()];
            let device_name = rc
                .devices
                .get(space.device_id.as_str())
                .and_then(|d| device_display_name(d));
            let name = space.display_name();
            let lowered = name.to_lowercase();
            let twin_elsewhere = matches!(name_owners.get(&lowered), Some(NameOwners::Multiple));
            let group_name = match device_name.as_deref() {
                Some(device) if twin_elsewhere => format!("{name} · {device}"),
                _ => name.to_owned(),
            };
            ProjectView {
                id: space.id.clone(),
                name: name.to_owned(),
                path: space.path.clone(),
                color_index,
                tile,
                emoji: space_emoji(space),
                device_id: space.device_id.clone(),
                device_name,
                device_online: device_online(
                    &space.device_id,
                    cx.presence,
                    cx.self_device_id,
                    now_ms,
                ),
                github_repo: space.github_repo.clone(),
                git_detected: space.git_detected,
                created_at_ms: space.created_at.timestamp_millis(),
                group_key: space.id.clone(),
                group_name,
                indicator,
                unseen_count: sessions.iter().filter(|r| r.unseen).count() as u32,
                sessions,
            }
        })
        .collect();

    let mut archived_chats: Vec<&Chat> = state
        .chats
        .iter()
        .filter(|c| c.archived && c.is_top_level())
        .collect();
    sort_recency(&mut archived_chats);
    let archived: Vec<Arc<SessionRow>> = archived_chats.iter().map(|c| row(c)).collect();

    let mut children: HashMap<String, Vec<Arc<SessionRow>>> = HashMap::new();
    let mut child_chats: Vec<&Chat> = state
        .chats
        .iter()
        .filter(|c| c.parent_chat_id.is_some())
        .collect();
    sort_recency(&mut child_chats);
    for chat in child_chats {
        if let Some(parent) = &chat.parent_chat_id {
            children.entry(parent.clone()).or_default().push(row(chat));
        }
    }

    let mut devices: Vec<DeviceView> = state
        .devices
        .iter()
        .map(|device| DeviceView {
            id: device.id.clone(),
            name: device_display_name(device).unwrap_or_else(|| "Unknown device".to_owned()),
            platform: device.platform.clone(),
            online: device_online(&device.id, cx.presence, cx.self_device_id, now_ms),
            last_seen_ms: cx
                .presence
                .get(&device.id)
                .copied()
                .or_else(|| device.last_seen_at.map(|t| t.timestamp_millis())),
            version: device.version.clone(),
            capabilities: device.capabilities.clone(),
            is_execution_host: is_execution_host(device),
            is_self: device.id == cx.self_device_id,
            session_count: device_session_counts
                .get(device.id.as_str())
                .copied()
                .unwrap_or(0),
        })
        .collect();
    devices.sort_by(|a, b| {
        b.is_execution_host
            .cmp(&a.is_execution_host)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.id.cmp(&b.id))
    });

    let mut snapshot = WorkspaceSnapshot {
        revision: 0,
        computed_at_ms: now_ms,
        pins_ready: prefs.is_some(),
        synced: cx.synced,
        front: FrontPage {
            pinned,
            sections: section_views,
            recent,
        },
        projects,
        projectless,
        pull_requests,
        archived,
        devices,
        sessions: rows,
        children,
        content_hash: 0,
        next_time_change_ms,
    };
    snapshot.content_hash = snapshot_hash(&snapshot);
    snapshot
}

fn snapshot_hash(s: &WorkspaceSnapshot) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let ids = |h: &mut std::collections::hash_map::DefaultHasher, rows: &[Arc<SessionRow>]| {
        rows.len().hash(h);
        for row in rows {
            row.revision.hash(h);
        }
    };
    s.pins_ready.hash(&mut h);
    s.synced.hash(&mut h);
    ids(&mut h, &s.front.pinned);
    for section in &s.front.sections {
        section.id.hash(&mut h);
        section.name.hash(&mut h);
        section.collapsed.hash(&mut h);
        ids(&mut h, &section.sessions);
    }
    ids(&mut h, &s.front.recent);
    for project in &s.projects {
        project.id.hash(&mut h);
        project.name.hash(&mut h);
        project.path.hash(&mut h);
        project.color_index.hash(&mut h);
        project.tile.hash(&mut h);
        project.emoji.hash(&mut h);
        project.group_key.hash(&mut h);
        project.group_name.hash(&mut h);
        project.device_name.hash(&mut h);
        project.device_online.hash(&mut h);
        project.github_repo.hash(&mut h);
        project.git_detected.hash(&mut h);
        ids(&mut h, &project.sessions);
    }
    ids(&mut h, &s.projectless);
    ids(&mut h, &s.archived);
    for device in &s.devices {
        device.hash(&mut h);
    }
    let mut all: Vec<(&String, u64)> = s.sessions.iter().map(|(k, v)| (k, v.revision)).collect();
    all.sort();
    all.hash(&mut h);
    h.finish()
}

impl Hash for DeviceView {
    fn hash<H: Hasher>(&self, h: &mut H) {
        self.id.hash(h);
        self.name.hash(h);
        self.platform.hash(h);
        self.online.hash(h);
        self.version.hash(h);
        self.capabilities.hash(h);
        self.is_execution_host.hash(h);
        self.session_count.hash(h);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_labels() {
        let now = 10 * 86_400_000;
        assert_eq!(relative_time_label(now - 59_000, now), "now");
        assert_eq!(relative_time_label(now + 5_000, now), "now");
        assert_eq!(relative_time_label(now - 34 * 60_000, now), "34m");
        assert_eq!(relative_time_label(now - 4 * 3_600_000 - 1, now), "4h");
        assert_eq!(relative_time_label(now - 2 * 86_400_000, now), "2d");
    }

    #[test]
    fn delegated_chats_join_the_spawns_with_where_and_what_they_run_on() {
        use crate::subagents::{SubagentOrigin, SubagentState, all_subagents};
        use zeronium_proto::{ChildKind, Session, SessionStatus, SessionWaiting, WaitingKind, WaitingOn};
        let now = chrono::Utc::now();
        let chat = |id: &str, device: &str, parent: Option<&str>, kind: Option<ChildKind>| -> zeronium_proto::Chat {
            serde_json::from_value(serde_json::json!({
                "id": id, "deviceId": device, "title": id, "archived": false,
                "parentChatId": parent, "childKind": kind, "createdAt": now,
                "config": { "harness": "codex", "model": "gpt-5", "reasoning": null, "sandbox": "workspace-write" },
            }))
            .unwrap()
        };
        let session = |id: &str, device: &str, status: SessionStatus, waiting| Session {
            last_turn_outcome: None,
            terminal_activity: None,
            last_completed_turn: None,
            chat_id: id.into(),
            device_id: device.into(),
            status,
            started_at: Some(now),
            updated_at: now,
            running_subagents: 0,
            background_tasks: Vec::new(),
            waiting,
            blocked_on_wait: false,
        };
        let device = |id: &str, name: &str| -> zeronium_proto::Device {
            serde_json::from_value(serde_json::json!({ "id": id, "name": name, "platform": "macos" })).unwrap()
        };
        let mut waits_on = WaitingOn::runtime("t1", WaitingKind::SubagentChat, "Fix the parser");
        waits_on.device_id = Some("mini".into());
        waits_on.harness = Some(zeronium_proto::HarnessId::Codex);
        let state = WorkspaceState {
            chats: vec![
                chat("parent", "mac", None, None),
                chat("work", "mini", Some("parent"), Some(ChildKind::Subagent)),
                chat("side", "mac", Some("parent"), Some(ChildKind::Side)),
            ],
            devices: vec![device("mac", "MacBook"), device("mini", "Mac mini")],
            sessions: vec![
                session(
                    "parent",
                    "mac",
                    SessionStatus::Idle,
                    Some(SessionWaiting { since: now, on: vec![waits_on] }),
                ),
                session("work", "mini", SessionStatus::Working, None),
            ],
            spaces: Vec::new(),
        };
        let derive = |state: &WorkspaceState| {
            super::derive(
                state,
                None,
                &DeriveContext {
                    self_device_id: "phone",
                    now,
                    presence: &HashMap::new(),
                    change_requests: &[],
                    send_states: &HashMap::new(),
                    synced: true,
                    previous: None,
                },
            )
        };
        let snapshot = derive(&state);
        let row = snapshot.session("parent").unwrap();
        assert_eq!(row.indicator, ChatIndicator::Waiting);
        assert_eq!(row.waiting_on, ["Codex · Mac mini · Fix the parser"]);
        let listed = all_subagents(&[], "parent", &snapshot);
        assert_eq!(listed.len(), 1, "the person's side chat isn't one");
        assert_eq!(listed[0].state, SubagentState::Running);
        assert_eq!(
            listed[0].origin,
            SubagentOrigin::Delegated {
                chat_id: "work".into(),
                device_id: "mini".into(),
                device_name: Some("Mac mini".into()),
                harness: Some("codex".into()),
                asks: false,
            }
        );
        let mut state = state;
        state.sessions[1].status = SessionStatus::AwaitingInput;
        let snapshot = derive(&state);
        assert_eq!(snapshot.session("parent").unwrap().indicator, ChatIndicator::AwaitingInput);
        state.sessions[0].status = SessionStatus::Working;
        state.sessions[0].waiting = None;
        let snapshot = derive(&state);
        assert_eq!(snapshot.session("parent").unwrap().indicator, ChatIndicator::Working);
        state.sessions[0].blocked_on_wait = true;
        state.sessions[1].status = SessionStatus::Working;
        let snapshot = derive(&state);
        let row = snapshot.session("parent").unwrap();
        assert_eq!(row.indicator, ChatIndicator::Waiting);
        assert!(row.waiting_on.is_empty() && row.waiting_since_ms.is_some());
    }

    #[test]
    fn project_truchet_tiles_match_across_clones_and_follow_icon_hue() {
        let now = Utc::now();
        let make_space = |id: &str, device: &str, repo: Option<&str>, hue: Option<&str>, secs: i64| Space {
            id: id.to_owned(),
            device_id: device.to_owned(),
            path: format!("/code/{id}"),
            name: Some("Zeronium".to_owned()),
            git_detected: repo.is_some(),
            git_checked_at: None,
            checkout_id: None,
            repository_id: repo.map(str::to_owned),
            github_repo: None,
            icon: hue.map(|h| zeronium_proto::SpaceIcon { emoji: None, image: None, hue: Some(h.to_owned()) }),
            created_at: now + chrono::Duration::seconds(secs),
            kind: Default::default(),
        };
        let make_chat = |id: &str, space: &str, device: &str| -> Chat {
            serde_json::from_value(serde_json::json!({
                "id": id,
                "deviceId": device,
                "title": id,
                "archived": false,
                "cwd": format!("/code/{space}"),
                "branch": "main",
                "spaceId": space,
                "createdAt": now,
                "lastMessageAt": now,
            }))
            .unwrap()
        };
        let mut state = WorkspaceState {
            chats: vec![make_chat("c1", "mac-space", "mac"), make_chat("c2", "linux-space", "linux")],
            devices: Vec::new(),
            sessions: Vec::new(),
            spaces: vec![
                make_space("mac-space", "mac", Some("commit:abc"), None, 0),
                make_space("linux-space", "linux", Some("commit:abc"), None, 10),
            ],
        };
        let derive = |st: &WorkspaceState| {
            super::derive(
                st,
                None,
                &DeriveContext {
                    self_device_id: "phone",
                    now,
                    presence: &HashMap::new(),
                    change_requests: &[],
                    send_states: &HashMap::new(),
                    synced: true,
                    previous: None,
                },
            )
        };
        let snap1 = derive(&state);
        let p_mac = snap1.project("mac-space").unwrap();
        let p_linux = snap1.project("linux-space").unwrap();
        assert_eq!(p_mac.tile, p_linux.tile);
        assert_eq!(snap1.session("c1").unwrap().project.as_ref().unwrap().tile, p_mac.tile);
        assert_eq!(snap1.session("c2").unwrap().project.as_ref().unwrap().tile, p_linux.tile);

        // Changing the representative's synced icon hue recolors both clones and updates content_hash.
        state.spaces[0].icon = Some(zeronium_proto::SpaceIcon { emoji: None, image: None, hue: Some("amber".to_owned()) });
        let snap2 = derive(&state);
        assert_ne!(snap1.content_hash, snap2.content_hash);
        assert_eq!(snap2.project("mac-space").unwrap().tile.mask, p_mac.tile.mask);
        assert_eq!(snap2.project("mac-space").unwrap().tile.bg, 0x523302);
        assert_eq!(snap2.project("linux-space").unwrap().tile, snap2.project("mac-space").unwrap().tile);

        // A project's emoji reaches its rows and its project view, and changes the snapshot.
        assert_eq!(snap2.project("mac-space").unwrap().emoji, None);
        state.spaces[0].icon = Some(zeronium_proto::SpaceIcon { emoji: Some("🚀".to_owned()), image: None, hue: Some("amber".to_owned()) });
        let snap3 = derive(&state);
        assert_ne!(snap2.content_hash, snap3.content_hash);
        assert_eq!(snap3.project("mac-space").unwrap().emoji.as_deref(), Some("🚀"));
        assert_eq!(snap3.session("c1").unwrap().project.as_ref().unwrap().emoji.as_deref(), Some("🚀"));
        assert_eq!(snap3.project("linux-space").unwrap().emoji, None, "a clone keeps its own icon");
    }

    #[test]
    fn same_named_projects_on_different_devices_are_each_listed_with_their_device() {
        let now = Utc::now();
        let space = |id: &str, device: &str, name: &str, repo: Option<&str>, secs: i64| Space {
            id: id.to_owned(),
            device_id: device.to_owned(),
            path: format!("/code/{id}"),
            name: Some(name.to_owned()),
            git_detected: repo.is_some(),
            git_checked_at: None,
            checkout_id: None,
            repository_id: repo.map(str::to_owned),
            github_repo: None,
            icon: None,
            created_at: now + chrono::Duration::seconds(secs),
            kind: Default::default(),
        };
        let device = |id: &str| -> zeronium_proto::Device {
            serde_json::from_value(serde_json::json!({ "id": id, "name": id, "platform": "linux" })).unwrap()
        };
        let state = WorkspaceState {
            chats: Vec::new(),
            devices: vec![device("empire"), device("imperium")],
            sessions: Vec::new(),
            spaces: vec![
                space("here", "empire", "zeronium", Some("commit:abc"), 0),
                space("there", "imperium", "Zeronium", Some("commit:abc"), 10),
                space("downloads", "imperium", "Downloads", None, 20),
            ],
        };
        let snap = super::derive(
            &state,
            None,
            &DeriveContext {
                self_device_id: "phone",
                now,
                presence: &HashMap::new(),
                change_requests: &[],
                send_states: &HashMap::new(),
                synced: true,
                previous: None,
            },
        );
        let here = snap.project("here").unwrap();
        let there = snap.project("there").unwrap();
        assert_eq!((here.group_key.as_str(), there.group_key.as_str()), ("here", "there"));
        assert_eq!(here.group_name, "zeronium · empire");
        assert_eq!(there.group_name, "Zeronium · imperium");
        assert_eq!(snap.project("downloads").unwrap().group_name, "Downloads");
        assert_eq!(here.tile, there.tile, "clones still share their look");
    }

    #[test]
    fn chats_and_projects_of_removed_devices_are_not_listed() {
        let now = Utc::now();
        let device = |id: &str| -> zeronium_proto::Device {
            serde_json::from_value(serde_json::json!({ "id": id, "name": id, "platform": "macos" })).unwrap()
        };
        let space = |id: &str, device: &str| Space {
            id: id.to_owned(),
            device_id: device.to_owned(),
            path: format!("/code/{id}"),
            name: Some(id.to_owned()),
            git_detected: false,
            git_checked_at: None,
            checkout_id: None,
            repository_id: None,
            github_repo: None,
            icon: None,
            created_at: now,
            kind: Default::default(),
        };
        let chat = |id: &str, device: &str, space: Option<&str>, archived: bool| -> Chat {
            serde_json::from_value(serde_json::json!({
                "id": id, "deviceId": device, "title": id, "archived": archived,
                "spaceId": space, "createdAt": now, "lastMessageAt": now,
            }))
            .unwrap()
        };
        let mut state = WorkspaceState {
            devices: vec![device("mac")],
            spaces: vec![space("mine", "mac"), space("theirs", "gone")],
            chats: vec![
                chat("kept", "mac", Some("mine"), false),
                chat("loose", "mac", None, false),
                chat("orphan", "gone", Some("theirs"), false),
                chat("orphan-loose", "gone", None, false),
                chat("orphan-archived", "gone", None, true),
            ],
            sessions: Vec::new(),
        };
        let derive = |st: &WorkspaceState| {
            super::derive(
                st,
                None,
                &DeriveContext {
                    self_device_id: "phone",
                    now,
                    presence: &HashMap::new(),
                    change_requests: &[],
                    send_states: &HashMap::new(),
                    synced: true,
                    previous: None,
                },
            )
        };
        let snap = derive(&state);
        let ids = |rows: &[Arc<SessionRow>]| rows.iter().map(|r| r.id.clone()).collect::<Vec<_>>();
        assert!(snap.project("mine").is_some());
        assert!(snap.project("theirs").is_none(), "a removed device's project is gone");
        assert_eq!(ids(&snap.projectless), ["loose"]);
        assert!(snap.archived.is_empty());
        let mut recent = ids(&snap.front.recent);
        recent.sort();
        assert_eq!(recent, ["kept", "loose"]);
        assert!(snap.session("orphan").is_none() && snap.search("orphan", 10).is_empty());

        // Pairing the device again brings everything back: nothing was deleted.
        state.devices.push(device("gone"));
        let snap = derive(&state);
        assert!(snap.project("theirs").is_some());
        assert_eq!(snap.front.recent.len(), 4);
        assert_eq!(ids(&snap.archived), ["orphan-archived"]);

        // Before the registry has synced any device, nothing is hidden.
        state.devices.clear();
        assert_eq!(derive(&state).front.recent.len(), 4);
    }

    #[test]
    fn direct_harness_and_reasoning_strings_match_serde() {
        for harness in zeronium_proto::HarnessId::ALL {
            assert_eq!(
                serde_json::to_value(harness).unwrap().as_str().unwrap(),
                harness.as_str()
            );
        }
        let all_reasoning = [
            ReasoningLevel::Minimal,
            ReasoningLevel::Low,
            ReasoningLevel::Medium,
            ReasoningLevel::High,
            ReasoningLevel::XHigh,
            ReasoningLevel::Max,
            ReasoningLevel::Ultra,
            ReasoningLevel::Ultracode,
            ReasoningLevel::Ultrathink,
        ];
        for level in all_reasoning {
            assert_eq!(
                serde_json::to_value(level).unwrap().as_str().unwrap(),
                reasoning_str(level)
            );
        }
    }

    #[test]
    fn derive_indexed_matches_reference_lookups_and_div009_invariants() {
        let now = Utc::now();
        let make_space = |id: &str, device: &str, name: &str, repo: Option<&str>, secs: i64| Space {
            id: id.to_owned(),
            device_id: device.to_owned(),
            path: format!("/repos/{device}/{id}"),
            name: Some(name.to_owned()),
            git_detected: repo.is_some(),
            git_checked_at: None,
            checkout_id: None,
            repository_id: repo.map(str::to_owned),
            github_repo: None,
            icon: None,
            created_at: now + chrono::Duration::seconds(secs),
            kind: Default::default(),
        };
        let make_device = |id: &str, name: &str, platform: &str| -> Device {
            serde_json::from_value(serde_json::json!({
                "id": id, "name": name, "platform": platform
            }))
            .unwrap()
        };
        let make_chat = |id: &str,
                         device: &str,
                         space_id: Option<&str>,
                         branch: &str,
                         checkout: &str,
                         secs: i64|
         -> Chat {
            serde_json::from_value(serde_json::json!({
                "id": id,
                "deviceId": device,
                "title": format!("Chat {id}"),
                "archived": false,
                "spaceId": space_id,
                "cwd": format!("/repos/{device}"),
                "sourceContext": {
                    "cwd": format!("/repos/{device}"),
                    "repoRoot": format!("/repos/{device}"),
                    "branch": branch,
                    "checkoutId": checkout,
                    "observedAt": now,
                },
                "config": {
                    "harness": "claude-code",
                    "model": "claude-sonnet-4-6",
                    "reasoning": "xhigh",
                    "sandbox": "workspace-write"
                },
                "createdAt": now + chrono::Duration::seconds(secs),
                "lastMessageAt": now + chrono::Duration::seconds(secs),
            }))
            .unwrap()
        };

        let spaces = vec![
            make_space("s-mac-new", "mac", "App", Some("repo-1"), 20),
            make_space("s-srv-old", "srv", "app", Some("repo-1"), 5),
            make_space("s-mac-dup1", "mac", "LocalOnly", None, 10),
            make_space("s-mac-dup2", "mac", "localonly", None, 15),
        ];
        let chats = vec![
            make_chat("c1", "mac", Some("s-mac-new"), "feat-a", "chk-1", 100),
            make_chat("c2", "srv", Some("s-srv-old"), "feat-b", "chk-2", 90),
            make_chat("c3", "mac", None, "main", "chk-3", 80),
            make_chat("c4", "mac", Some("s-mac-dup1"), "feat-c", "", 70),
        ];
        let pr1 = ChangeRequestSummary {
            provider: "github".into(),
            number: 42,
            url: "https://example.com/pr/42".into(),
            title: "First PR".into(),
            state: ChangeRequestState::Open,
            head_ref: "feat-a".into(),
            base_ref: "main".into(),
            signals: None,
        };
        let pr2 = ChangeRequestSummary {
            provider: "github".into(),
            number: 99,
            url: "https://example.com/pr/99".into(),
            title: "Merged PR".into(),
            state: ChangeRequestState::Merged,
            head_ref: "feat-b".into(),
            base_ref: "main".into(),
            signals: None,
        };
        let change_requests = vec![
            // Duplicate key: first match (pr1) must win, matching `.iter().find()`.
            CheckoutChangeRequestStatus {
                device_id: "mac".into(),
                cwd: "/repos/mac".into(),
                branch: "feat-a".into(),
                checkout_id: "chk-1".into(),
                change_request: Some(pr1.clone()),
                updated_at: now,
            },
            CheckoutChangeRequestStatus {
                device_id: "mac".into(),
                cwd: "/repos/mac".into(),
                branch: "feat-a".into(),
                checkout_id: "chk-1".into(),
                change_request: Some(pr2.clone()),
                updated_at: now,
            },
            CheckoutChangeRequestStatus {
                device_id: "srv".into(),
                cwd: "/repos/srv".into(),
                branch: "feat-b".into(),
                checkout_id: "chk-2".into(),
                change_request: Some(pr2.clone()),
                updated_at: now,
            },
            // Empty checkout_id must never match.
            CheckoutChangeRequestStatus {
                device_id: "mac".into(),
                cwd: "/repos/mac".into(),
                branch: "feat-c".into(),
                checkout_id: String::new(),
                change_request: Some(pr1.clone()),
                updated_at: now,
            },
        ];
        let state = WorkspaceState {
            chats: chats.clone(),
            devices: vec![
                make_device("mac", "MacBook", "macos"),
                make_device("srv", "Server", "linux"),
                make_device("phone", "iPhone", "ios"),
            ],
            sessions: Vec::new(),
            spaces: spaces.clone(),
        };
        let snap = super::derive(
            &state,
            None,
            &DeriveContext {
                self_device_id: "phone",
                now,
                presence: &HashMap::from([("mac".into(), now.timestamp_millis())]),
                change_requests: &change_requests,
                send_states: &HashMap::new(),
                synced: true,
                previous: None,
            },
        );

        // DIV-009: every space is its own group_key, twins on other devices add device name,
        // same-name spaces on the SAME device do NOT add device name.
        let p_mac = snap.project("s-mac-new").unwrap();
        let p_srv = snap.project("s-srv-old").unwrap();
        let p_dup1 = snap.project("s-mac-dup1").unwrap();
        let p_dup2 = snap.project("s-mac-dup2").unwrap();
        assert_eq!(p_mac.group_key, "s-mac-new");
        assert_eq!(p_srv.group_key, "s-srv-old");
        assert_eq!(p_mac.group_name, "App · MacBook");
        assert_eq!(p_srv.group_name, "app · Server");
        assert_eq!(p_dup1.group_name, "LocalOnly");
        assert_eq!(p_dup2.group_name, "localonly");

        // Representative space look parity with zeronium_proto::view::representative_space.
        for space in &spaces {
            let expected_rep = zeronium_proto::view::representative_space(&spaces, space);
            let proj = snap.project(&space.id).unwrap();
            assert_eq!(proj.color_index, project_color_index(&expected_rep.path));
            assert_eq!(proj.tile, project_truchet_tile(space, expected_rep));
        }

        // Change request lookup parity with linear change_request_for_chat.
        for chat in &chats {
            let expected_pr = change_request_for_chat(chat, &change_requests).cloned();
            let row = snap.session(&chat.id).unwrap();
            assert_eq!(row.pull_request, expected_pr);
            assert_eq!(row.harness.as_deref(), Some("claude-code"));
            assert_eq!(row.reasoning.as_deref(), Some("xhigh"));
        }
        assert_eq!(snap.pull_requests.open.len(), 1);
        assert_eq!(snap.pull_requests.open[0].id, "c1");
        assert_eq!(snap.pull_requests.merged.len(), 1);
        assert_eq!(snap.pull_requests.merged[0].id, "c2");
        assert_eq!(snap.projectless.len(), 1);
        assert_eq!(snap.projectless[0].id, "c3");
        assert_eq!(snap.device("mac").unwrap().session_count, 3);
        assert_eq!(snap.device("srv").unwrap().session_count, 1);
        assert_eq!(snap.device("phone").unwrap().session_count, 0);
    }

    #[test]
    fn next_relative_time_change_hits_exact_bucket_boundaries() {
        let base = 1_000_000i64;
        for offset in [0, 30_000, 59_999, 60_000, 119_999, 3_540_000, 3_600_000, 86_399_999, 86_400_000] {
            let now = base + offset;
            let cur = relative_time_label(base, now);
            let next = next_relative_time_change_ms(base, now);
            assert!(next > now, "next={next} <= now={now}");
            assert_eq!(relative_time_label(base, next - 1), cur, "changed early for offset {offset}");
            assert_ne!(relative_time_label(base, next), cur, "did not change at boundary for offset {offset}");
        }
    }
}

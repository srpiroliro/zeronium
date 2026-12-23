use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use zeronium_doc::MessagePart;
use zeronium_proto::{
    AgentEvent, AttributedClaimInput, ClaimCitation, HarnessId, ReasoningLevel, RunRequest,
    SandboxLevel, ToolCall, ToolDiff, ToolEvidence, ground_text_part, merge_citations,
    verify_attributed_citations,
};

use crate::doc_host::ChatDocHandle;
use crate::registry::HarnessRegistry;

const MAX_CAPTURED_OUTPUT_BYTES: usize = 192 * 1024;
const MAX_PROMPT_OUTPUT_CHARS: usize = 4_000;
const MAX_PROMPT_TOOLS: usize = 18;
const ATTRIBUTION_TIMEOUT_SECS: u64 = 25;

#[derive(Debug, Clone)]
pub(crate) struct CapturedTool {
    pub id: String,
    pub call: ToolCall,
    pub output: Option<String>,
    pub diff: Option<ToolDiff>,
    pub additions: Option<u64>,
    pub deletions: Option<u64>,
    pub is_error: bool,
    pub exit_code: Option<i32>,
    pub duration_ms: Option<u64>,
}

#[derive(Default)]
pub(crate) struct TurnEvidenceCollector {
    tools: Vec<CapturedTool>,
    index_by_id: HashMap<String, usize>,
    started_by_id: HashMap<String, Instant>,
}

#[derive(Debug, Clone)]
pub(crate) struct AttributionJob {
    pub text_parts: Vec<(String, String)>,
    pub tools: Vec<CapturedTool>,
}

fn cap_bytes(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

fn diff_counts(diff: &ToolDiff) -> (u64, u64) {
    if let (Some(a), Some(d)) = (diff.total_additions, diff.total_deletions) {
        return (a, d);
    }
    let old: Vec<&str> = diff.old_text.as_deref().unwrap_or("").lines().collect();
    let new: Vec<&str> = diff.new_text.lines().collect();
    let mut prefix = 0;
    while prefix < old.len() && prefix < new.len() && old[prefix] == new[prefix] {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < old.len().saturating_sub(prefix)
        && suffix < new.len().saturating_sub(prefix)
        && old[old.len() - 1 - suffix] == new[new.len() - 1 - suffix]
    {
        suffix += 1;
    }
    (
        new.len().saturating_sub(prefix + suffix) as u64,
        old.len().saturating_sub(prefix + suffix) as u64,
    )
}

impl TurnEvidenceCollector {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn clear(&mut self) {
        self.tools.clear();
        self.index_by_id.clear();
        self.started_by_id.clear();
    }

    pub(crate) fn observe(&mut self, event: &AgentEvent) {
        match event {
            AgentEvent::ToolCall { id, call } => {
                if id == zeronium_proto::LIVE_PLAN_TOOL_ID {
                    return;
                }
                self.started_by_id
                    .entry(id.clone())
                    .or_insert_with(Instant::now);
                if let Some(&idx) = self.index_by_id.get(id) {
                    self.tools[idx].call = call.clone();
                } else {
                    let idx = self.tools.len();
                    self.index_by_id.insert(id.clone(), idx);
                    self.tools.push(CapturedTool {
                        id: id.clone(),
                        call: call.clone(),
                        output: None,
                        diff: None,
                        additions: None,
                        deletions: None,
                        is_error: false,
                        exit_code: None,
                        duration_ms: None,
                    });
                }
            }
            AgentEvent::ToolResult {
                id,
                is_error,
                output,
                diff,
                exit_code,
                ..
            } => {
                let Some(&idx) = self.index_by_id.get(id) else {
                    return;
                };
                let entry = &mut self.tools[idx];
                entry.is_error = *is_error;
                entry.exit_code = *exit_code;
                if let Some(started) = self.started_by_id.remove(id) {
                    entry.duration_ms = Some(started.elapsed().as_millis() as u64);
                }
                if let Some(text) = output.as_deref()
                    && !text.is_empty()
                {
                    entry.output = Some(cap_bytes(text, MAX_CAPTURED_OUTPUT_BYTES));
                }
                if let Some(d) = diff.as_ref() {
                    let (a, del) = diff_counts(d);
                    entry.additions = Some(a);
                    entry.deletions = Some(del);
                    entry.diff = Some(d.clone());
                }
            }
            _ => {}
        }
    }

    fn as_evidence(&self) -> Vec<ToolEvidence<'_>> {
        self.tools
            .iter()
            .map(|t| ToolEvidence {
                id: &t.id,
                call: &t.call,
                output: t.output.as_deref(),
                diff: t.diff.as_ref(),
                additions: t.additions,
                deletions: t.deletions,
                is_error: t.is_error,
                exit_code: t.exit_code,
                duration_ms: t.duration_ms,
            })
            .collect()
    }

    pub(crate) fn ground_folded(&self, folded: &[MessagePart]) -> Vec<ClaimCitation> {
        if self.tools.is_empty() {
            return Vec::new();
        }
        let evidence = self.as_evidence();
        let mut out = Vec::new();
        for part in folded {
            if let MessagePart::Text { id, text } = part {
                out.extend(ground_text_part(id, text, &evidence));
            }
        }
        out
    }

    pub(crate) fn snapshot_for_attribution(&self, folded: &[MessagePart]) -> Option<AttributionJob> {
        let has_textual_tool = self.tools.iter().any(|t| {
            t.output.as_deref().is_some_and(|o| o.trim().len() >= 24)
                && matches!(
                    t.call,
                    ToolCall::WebFetch { .. }
                        | ToolCall::WebSearch { .. }
                        | ToolCall::ReadFile { .. }
                        | ToolCall::Mcp { .. }
                        | ToolCall::Exec { .. }
                        | ToolCall::Search { .. }
                        | ToolCall::Unknown { .. }
                )
        });
        if !has_textual_tool {
            return None;
        }
        let text_parts: Vec<(String, String)> = folded
            .iter()
            .filter_map(|p| match p {
                MessagePart::Text { id, text } if text.trim().len() >= 40 => {
                    Some((id.clone(), text.clone()))
                }
                _ => None,
            })
            .collect();
        if text_parts.is_empty() {
            return None;
        }
        Some(AttributionJob {
            text_parts,
            tools: self.tools.clone(),
        })
    }
}

struct Inner {
    registry: Arc<HarnessRegistry>,
    in_flight: Mutex<HashSet<String>>,
}

#[derive(Clone)]
pub struct CitationAttributor {
    inner: Arc<Inner>,
}

const ATTRIBUTION_INSTRUCTIONS: &str = "\
You link concrete factual claims in an assistant reply to the exact tool calls that support them.\n\
Return ONLY a JSON array (no prose, no markdown explanation). Each item has:\n\
- \"partId\": string (the text part's id)\n\
- \"anchor\": string (exact short token or phrase copied verbatim from the reply, e.g. \"100 req/s\", \"30-day written notice\", \"18ms\")\n\
- \"toolIndex\": integer (1-based index of the tool call below)\n\
- \"quote\": string (exact verbatim supporting substring copied from that tool call's output)\n\
- \"url\": optional string (only if that exact URL appears in the tool call)\n\
- \"title\": optional string (page or document title if present)\n\
- \"page\": optional integer (PDF/document page number if present)\n\
- \"heading\": optional string (section heading if present)\n\
- \"status\": \"supported\" or \"contradicted\"\n\
Rules:\n\
- Only cite specific verifiable claims (metrics, dates, limits, rules, web/document facts, error messages).\n\
- Copy \"anchor\" and \"quote\" verbatim. Never invent quotes or URLs.\n\
- Return [] if no additional paraphrased claims need linking.";

impl CitationAttributor {
    pub fn new(registry: Arc<HarnessRegistry>) -> Self {
        Self {
            inner: Arc::new(Inner {
                registry,
                in_flight: Mutex::new(HashSet::new()),
            }),
        }
    }

    pub(crate) fn maybe_attribute(
        &self,
        doc: Arc<ChatDocHandle>,
        message_id: String,
        harness_id: HarnessId,
        job: AttributionJob,
        deterministic: Vec<ClaimCitation>,
    ) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        if !self
            .inner
            .in_flight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(message_id.clone())
        {
            return;
        }
        let this = self.clone();
        tokio::spawn(async move {
            this.run(doc, &message_id, harness_id, job, deterministic)
                .await;
            this.inner
                .in_flight
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&message_id);
        });
    }

    async fn run(
        &self,
        doc: Arc<ChatDocHandle>,
        message_id: &str,
        harness_id: HarnessId,
        job: AttributionJob,
        deterministic: Vec<ClaimCitation>,
    ) {
        let Some(raw) = self.run_attribution_model(harness_id, &job).await else {
            return;
        };
        let parsed = parse_attributed_json(&raw);
        if parsed.is_empty() {
            return;
        }
        let part_refs: Vec<(&str, &str)> = job
            .text_parts
            .iter()
            .map(|(id, text)| (id.as_str(), text.as_str()))
            .collect();
        let evidence: Vec<ToolEvidence<'_>> = job
            .tools
            .iter()
            .map(|t| ToolEvidence {
                id: &t.id,
                call: &t.call,
                output: t.output.as_deref(),
                diff: t.diff.as_ref(),
                additions: t.additions,
                deletions: t.deletions,
                is_error: t.is_error,
                exit_code: t.exit_code,
                duration_ms: t.duration_ms,
            })
            .collect();
        let verified = verify_attributed_citations(&part_refs, &evidence, &parsed);
        if verified.is_empty() {
            return;
        }
        let merged = merge_citations(deterministic, verified);
        if let Err(err) = doc.set_message_citations(message_id, &merged) {
            tracing::debug!(message = %message_id, error = %err, "citation update failed");
        }
    }

    async fn run_attribution_model(
        &self,
        harness_id: HarnessId,
        job: &AttributionJob,
    ) -> Option<String> {
        let settings = self.inner.registry.title_settings();
        let enabled = self.inner.registry.enabled_set();
        let harness_id = settings.harness.or_else(|| {
            if zeronium_harness::supports_titles(harness_id) {
                Some(harness_id)
            } else {
                enabled
                    .iter()
                    .copied()
                    .find(|id| zeronium_harness::supports_titles(*id))
            }
        })?;
        if !zeronium_harness::supports_titles(harness_id) {
            return None;
        }
        let execution_lease = Arc::new(self.inner.registry.execution_lease(harness_id).await);
        let scratch = tempfile::tempdir().ok()?;
        let harness = self.inner.registry.resolve(harness_id).ok()?;
        let model = match settings.model {
            Some(model) => Some(model),
            None => crate::titles::cheapest_model(
                &tokio::time::timeout(
                    std::time::Duration::from_secs(8),
                    self.inner
                        .registry
                        .discover_models_with_lease(harness_id, execution_lease.clone()),
                )
                .await
                .ok()?
                .ok()
                .unwrap_or_default(),
            ),
        };
        let prompt = build_attribution_prompt(job);
        let mut request = RunRequest {
            mcp: None,
            prompt,
            harness: Some(harness_id),
            model,
            reasoning: Some(ReasoningLevel::Minimal),
            model_options: serde_json::Map::new(),
            cwd: scratch.path().to_string_lossy().into_owned(),
            sandbox: SandboxLevel::ReadOnly,
            auto_approve: false,
            access: Default::default(),
            plan: false,
            code_mode: false,
            zeronium_mcp_only: false,
            attachments: Vec::new(),
            resume: None,
            worktree: None,
            env: Default::default(),
            extra_mcp: Vec::new(),
            system_instructions: None,
            disable_native_subagents: false,
        };
        self.inner
            .registry
            .prepare_run(harness_id, None, &mut request)
            .await
            .ok()?;
        tokio::time::timeout(
            std::time::Duration::from_secs(ATTRIBUTION_TIMEOUT_SECS),
            crate::titles::collect_text(harness.as_ref(), request, Some(execution_lease)),
        )
        .await
        .ok()?
        .ok()
    }
}

fn build_attribution_prompt(job: &AttributionJob) -> String {
    let mut out = String::from(ATTRIBUTION_INSTRUCTIONS);
    out.push_str("\n\n=== ASSISTANT REPLY PARTS ===\n");
    for (part_id, text) in &job.text_parts {
        out.push_str(&format!("[partId={part_id}]\n"));
        out.push_str(&cap_bytes(text, 8_000));
        out.push_str("\n\n");
    }
    out.push_str("=== TOOL CALLS ===\n");
    for (idx, tool) in job.tools.iter().take(MAX_PROMPT_TOOLS).enumerate() {
        let n = idx + 1;
        out.push_str(&format!("[toolIndex={n}] {}\n", describe_tool_header(&tool.call)));
        if let Some(output) = &tool.output {
            let trimmed: String = output.chars().take(MAX_PROMPT_OUTPUT_CHARS).collect();
            out.push_str(&trimmed);
            out.push('\n');
        }
        out.push('\n');
    }
    out
}

fn describe_tool_header(call: &ToolCall) -> String {
    match call {
        ToolCall::Exec { command } => format!("Exec: {command}"),
        ToolCall::ReadFile { path } => format!("ReadFile: {path}"),
        ToolCall::WriteFile { path, .. } => format!("WriteFile: {path}"),
        ToolCall::EditFile { path, .. } => format!("EditFile: {path}"),
        ToolCall::ApplyPatch { path } => format!("ApplyPatch: {}", path.as_deref().unwrap_or("")),
        ToolCall::Search { pattern, path } => {
            format!("Search: {pattern} in {}", path.as_deref().unwrap_or("."))
        }
        ToolCall::Glob { pattern } => format!("Glob: {pattern}"),
        ToolCall::WebFetch { url, .. } => format!("WebFetch: {url}"),
        ToolCall::WebSearch { query } => format!("WebSearch: {query}"),
        ToolCall::Mcp { server, tool, .. } => format!("MCP: {server} {tool}"),
        ToolCall::Todo { .. } => "Todo".into(),
        ToolCall::Unknown { name, .. } => format!("Tool: {name}"),
    }
}

pub fn parse_attributed_json(raw: &str) -> Vec<AttributedClaimInput> {
    let trimmed = raw.trim();
    if let Ok(items) = serde_json::from_str::<Vec<AttributedClaimInput>>(trimmed) {
        return items;
    }
    // Strip markdown fences or surrounding chatter by locating the outer JSON array.
    let Some(start) = trimmed.find('[') else {
        return Vec::new();
    };
    let Some(end) = trimmed.rfind(']') else {
        return Vec::new();
    };
    if end <= start {
        return Vec::new();
    }
    serde_json::from_str::<Vec<AttributedClaimInput>>(&trimmed[start..=end]).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fenced_and_plain_attribution_json() {
        let fenced = "```json\n[{\"partId\":\"t0\",\"anchor\":\"100 req/s\",\"toolIndex\":1,\"quote\":\"limit of 100 req/s\"}]\n```";
        let items = parse_attributed_json(fenced);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].anchor, "100 req/s");
        assert_eq!(items[0].tool_index, 1);
        assert!(parse_attributed_json("not json").is_empty());
    }

    #[test]
    fn collector_grounds_turn_events_end_to_end() {
        let mut collector = TurnEvidenceCollector::new();
        collector.observe(&AgentEvent::ToolCall {
            id: "c1".into(),
            call: ToolCall::Exec {
                command: "node scripts/bench.mjs --load".into(),
            },
        });
        collector.observe(&AgentEvent::ToolResult {
            id: "c1".into(),
            is_error: false,
            output: Some("50,000 requests, 0 errors\np50 4ms  p95 11ms  p99 18ms".into()),
            diff: None,
            preview_paths: Vec::new(),
            image_payloads: Vec::new(),
            exit_code: Some(0),
        });
        let folded = vec![MessagePart::Text {
            id: "t0".into(),
            text: "Load latency p99 dropped to 18ms.".into(),
        }];
        let citations = collector.ground_folded(&folded);
        assert_eq!(citations.len(), 1);
        assert_eq!(citations[0].anchor, "18ms");
        assert_eq!(citations[0].tool_id, "c1");
        assert!(collector.snapshot_for_attribution(&folded).is_none()); // < 40 chars
    }
}

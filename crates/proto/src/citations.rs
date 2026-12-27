use std::collections::HashSet;
use std::ops::Range;

use serde::{Deserialize, Serialize};

use crate::{ToolCall, ToolDiff};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CitationStatus {
    #[default]
    Supported,
    Unverified,
    Contradicted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CitationSource {
    #[default]
    Deterministic,
    Attributed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CitationKind {
    Exec,
    Edit,
    Read,
    WebPage,
    Document,
    Chat,
    #[default]
    ToolOutput,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CitationLineKind {
    #[default]
    Context,
    Match,
    Add,
    Remove,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CitationLine {
    pub text: String,
    #[serde(default)]
    pub kind: CitationLineKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub highlight_start: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub highlight_end: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum EvidenceTarget {
    File {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        line: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        end_line: Option<u32>,
    },
    WebPage {
        url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
    },
    Document {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        page: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        heading: Option<String>,
    },
    Chat {
        chat_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message_id: Option<String>,
    },
    ToolOutput {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        line: Option<u32>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaimCitation {
    pub id: String,
    pub part_id: String,
    pub start: u32,
    pub end: u32,
    pub anchor: String,
    pub tool_id: String,
    #[serde(default)]
    pub status: CitationStatus,
    #[serde(default)]
    pub source: CitationSource,
    #[serde(default)]
    pub kind: CitationKind,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<CitationLine>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub clipped_top: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub clipped_bottom: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote: Option<String>,
    pub target: EvidenceTarget,
}

#[derive(Debug, Clone)]
pub struct ToolEvidence<'a> {
    pub id: &'a str,
    pub call: &'a ToolCall,
    pub output: Option<&'a str>,
    pub diff: Option<&'a ToolDiff>,
    pub additions: Option<u64>,
    pub deletions: Option<u64>,
    pub is_error: bool,
    pub exit_code: Option<i32>,
    pub duration_ms: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttributedClaimInput {
    pub part_id: String,
    pub anchor: String,
    pub tool_index: usize,
    pub quote: String,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub page: Option<u32>,
    #[serde(default)]
    pub heading: Option<String>,
    #[serde(default)]
    pub status: Option<CitationStatus>,
}

const MAX_CITATIONS_PER_PART: usize = 24;
const MAX_LINE_CHARS: usize = 160;
const MAX_QUOTE_CHARS: usize = 320;
const MAX_DIFF_LINES: usize = 5;
const MAX_OUTPUT_LINES: usize = 4;

pub fn format_duration_short(ms: u64) -> String {
    if ms < 1_000 {
        format!("{ms}ms")
    } else if ms < 60_000 {
        let secs = ((ms + 500) / 1_000).max(1);
        format!("{secs}s")
    } else {
        let total = (ms + 500) / 1_000;
        let mins = total / 60;
        let secs = total % 60;
        if secs == 0 {
            format!("{mins}m")
        } else {
            format!("{mins}m {secs}s")
        }
    }
}

fn clip_utf8(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn clean_single_line(s: &str) -> String {
    let stripped = strip_ansi(s);
    stripped
        .replace('\t', "  ")
        .trim_end_matches(['\r', '\n'])
        .to_owned()
}

fn strip_ansi(input: &str) -> String {
    if !input.contains('\x1b') {
        return input.to_owned();
    }
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'[' {
            i += 2;
            while i < bytes.len() && !(0x40..=0x7e).contains(&bytes[i]) {
                i += 1;
            }
            if i < bytes.len() {
                i += 1;
            }
            continue;
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn basename(path: &str) -> &str {
    path.trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(path)
}

fn language_for_path(path: &str) -> Option<String> {
    let ext = basename(path).rsplit('.').next()?.to_ascii_lowercase();
    let lang = match ext.as_str() {
        "rs" => "rust",
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "tsx",
        "js" | "mjs" | "cjs" => "javascript",
        "jsx" => "jsx",
        "py" => "python",
        "luau" | "lua" => "lua",
        "swift" => "swift",
        "go" => "go",
        "json" => "json",
        "toml" => "toml",
        "yaml" | "yml" => "yaml",
        "sh" | "bash" | "zsh" => "shell",
        "md" | "markdown" | "mdx" => "markdown",
        "html" | "htm" => "html",
        "css" => "css",
        "sql" => "sql",
        "c" | "h" => "c",
        "cc" | "cpp" | "cxx" | "hpp" => "cpp",
        _ => return None,
    };
    Some(lang.to_owned())
}

fn is_document_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    if lower.contains("/knowledge/") || lower.starts_with("knowledge/") || lower.contains("/memory/") {
        return true;
    }
    matches!(
        basename(&lower).rsplit('.').next(),
        Some("pdf" | "md" | "markdown" | "mdx" | "txt" | "rst" | "doc" | "docx" | "rtf" | "csv")
    )
}

fn domain_of(url: &str) -> Option<String> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let host = rest.split(['/', '?', '#']).next()?;
    let host = host.split('@').next_back()?;
    let host = host.split(':').next()?;
    let host = host.strip_prefix("www.").unwrap_or(host);
    (!host.is_empty()).then(|| host.to_owned())
}

fn is_web_mcp_tool(server: &str, tool: &str) -> bool {
    let s = server.to_ascii_lowercase();
    let t = tool.to_ascii_lowercase();
    matches!(
        s.as_str(),
        "exa" | "context7" | "notion" | "atlassian" | "linear" | "github" | "sentry" | "firecrawl" | "tavily" | "brave" | "fetch" | "browser"
    ) || t.contains("search")
        || t.contains("fetch")
        || t.contains("web")
        || t.contains("doc")
        || t.contains("page")
        || t.contains("url")
}

fn fenced_code_ranges(text: &str) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let mut open_start: Option<usize> = None;
    let mut fence_char = b'`';
    let mut fence_len = 0usize;
    let mut offset = 0usize;
    for raw_line in text.split_inclusive('\n') {
        let trimmed = raw_line.trim_start_matches(' ');
        let leading_spaces = raw_line.len() - trimmed.len();
        if leading_spaces <= 3 {
            let b = trimmed.as_bytes();
            if let Some(first) = b.first().copied()
                && (first == b'`' || first == b'~')
            {
                let count = b.iter().take_while(|&&c| c == first).count();
                if count >= 3 {
                    if let Some(start) = open_start {
                        if first == fence_char
                            && count >= fence_len
                            && trimmed[count..].trim().is_empty()
                        {
                            ranges.push(start..(offset + raw_line.len()));
                            open_start = None;
                        }
                    } else {
                        open_start = Some(offset);
                        fence_char = first;
                        fence_len = count;
                    }
                }
            }
        }
        offset += raw_line.len();
    }
    if let Some(start) = open_start {
        ranges.push(start..text.len());
    }
    ranges
}

fn inside_ranges(ranges: &[Range<usize>], start: usize, end: usize) -> bool {
    ranges.iter().any(|r| start < r.end && end > r.start)
}

fn markdown_link_ranges(text: &str, fenced: &[Range<usize>]) -> Vec<(Range<usize>, Range<usize>, String)> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'['
            && (i == 0 || bytes[i - 1] != b'!')
            && let Some(close_bracket) = find_unescaped(bytes, i + 1, b']')
            && close_bracket + 1 < bytes.len()
            && bytes[close_bracket + 1] == b'('
            && let Some(close_paren) = find_matching_paren(bytes, close_bracket + 2)
        {
            let full = i..(close_paren + 1);
            if !inside_ranges(fenced, full.start, full.end) {
                let label = (i + 1)..close_bracket;
                let url = text[(close_bracket + 2)..close_paren].trim().to_owned();
                if !label.is_empty() && !url.is_empty() {
                    out.push((full, label, url));
                }
            }
            i = close_paren + 1;
            continue;
        }
        i += 1;
    }
    out
}

fn find_unescaped(bytes: &[u8], from: usize, needle: u8) -> Option<usize> {
    let mut i = from;
    while i < bytes.len() {
        if bytes[i] == b'\n' {
            return None;
        }
        if bytes[i] == b'\\' {
            i += 2;
            continue;
        }
        if bytes[i] == needle {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn find_matching_paren(bytes: &[u8], from: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut i = from;
    while i < bytes.len() {
        match bytes[i] {
            b'\n' => return None,
            b'\\' => {
                i += 2;
                continue;
            }
            b'(' => depth += 1,
            b')' => {
                if depth == 0 {
                    return Some(i);
                }
                depth -= 1;
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn is_word_boundary(text: &str, start: usize, end: usize) -> bool {
    let prev_ok = text[..start]
        .chars()
        .next_back()
        .is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_' && c != '/' && c != '.');
    let next_ok = text[end..]
        .chars()
        .next()
        .is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_' && c != '/');
    prev_ok && next_ok
}

fn exec_summary_label(command: &str) -> String {
    let first_line = command.lines().next().unwrap_or(command).trim();
    let trimmed = first_line
        .strip_prefix("bash -lc ")
        .or_else(|| first_line.strip_prefix("sh -c "))
        .unwrap_or(first_line)
        .trim_matches(['\'', '"']);
    if trimmed.contains("bench") {
        return "Benchmark".into();
    }
    if trimmed.contains("test") || trimmed.contains("pytest") || trimmed.contains("vitest") || trimmed.contains("jest") {
        return "Test run".into();
    }
    if trimmed.contains("cargo check") || trimmed.contains("tsc") || trimmed.contains("build") {
        return "Build check".into();
    }
    if trimmed.contains("git diff") || trimmed.contains("git log") || trimmed.contains("git status") {
        return "Git output".into();
    }
    let words: Vec<&str> = trimmed.split_whitespace().take(3).collect();
    clip_utf8(&words.join(" "), 40)
}

type DiffSnippet = (
    Vec<CitationLine>,
    bool,
    bool,
    Option<u64>,
    Option<u64>,
    Option<u32>,
    Option<u32>,
);

fn build_diff_snippet(
    diff: Option<&ToolDiff>,
    call: &ToolCall,
    additions: Option<u64>,
    deletions: Option<u64>,
) -> DiffSnippet {
    if let Some(d) = diff {
        let old_lines: Vec<&str> = d.old_text.as_deref().unwrap_or("").lines().collect();
        let new_lines: Vec<&str> = d.new_text.lines().collect();
        let (lines, clipped_top, clipped_bottom, computed_add, computed_del) =
            compact_diff_lines(&old_lines, &new_lines);
        let add = d.total_additions.or(additions).or(Some(computed_add));
        let del = d.total_deletions.or(deletions).or(Some(computed_del));
        let start = d.start_line.map(|n| n as u32);
        let end = start.map(|s| s + new_lines.len().saturating_sub(1) as u32);
        return (lines, clipped_top, clipped_bottom, add, del, start, end);
    }
    match call {
        ToolCall::EditFile {
            old_string,
            new_string,
            ..
        } => {
            let old_lines: Vec<&str> = old_string.as_deref().unwrap_or("").lines().collect();
            let new_lines: Vec<&str> = new_string.as_deref().unwrap_or("").lines().collect();
            if !old_lines.is_empty() || !new_lines.is_empty() {
                let (lines, clipped_top, clipped_bottom, computed_add, computed_del) =
                    compact_diff_lines(&old_lines, &new_lines);
                return (
                    lines,
                    clipped_top,
                    clipped_bottom,
                    additions.or(Some(computed_add)),
                    deletions.or(Some(computed_del)),
                    None,
                    None,
                );
            }
        }
        ToolCall::WriteFile { content, .. } => {
            if let Some(body) = content.as_deref() {
                let raw: Vec<&str> = body.lines().collect();
                let clipped_bottom = raw.len() > MAX_DIFF_LINES;
                let lines = raw
                    .iter()
                    .take(MAX_DIFF_LINES)
                    .map(|l| CitationLine {
                        text: clip_utf8(&clean_single_line(l), MAX_LINE_CHARS),
                        kind: CitationLineKind::Add,
                        highlight_start: None,
                        highlight_end: None,
                    })
                    .collect();
                return (
                    lines,
                    false,
                    clipped_bottom,
                    additions.or(Some(raw.len() as u64)),
                    deletions.or(Some(0)),
                    Some(1),
                    Some(raw.len().max(1) as u32),
                );
            }
        }
        _ => {}
    }
    (Vec::new(), false, false, additions, deletions, None, None)
}

fn compact_diff_lines(
    old_lines: &[&str],
    new_lines: &[&str],
) -> (Vec<CitationLine>, bool, bool, u64, u64) {
    let mut prefix = 0usize;
    while prefix < old_lines.len()
        && prefix < new_lines.len()
        && old_lines[prefix] == new_lines[prefix]
    {
        prefix += 1;
    }
    let mut suffix = 0usize;
    while suffix < old_lines.len().saturating_sub(prefix)
        && suffix < new_lines.len().saturating_sub(prefix)
        && old_lines[old_lines.len() - 1 - suffix] == new_lines[new_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let removed = &old_lines[prefix..old_lines.len().saturating_sub(suffix)];
    let added = &new_lines[prefix..new_lines.len().saturating_sub(suffix)];
    let computed_del = removed.len() as u64;
    let computed_add = added.len() as u64;

    let mut out = Vec::new();
    let mut clipped_top = prefix > 0;
    let mut clipped_bottom = suffix > 0;

    if !removed.is_empty() {
        let keep_removed = if added.is_empty() {
            removed.len().min(MAX_DIFF_LINES)
        } else {
            1
        };
        if removed.len() > keep_removed {
            clipped_top = true;
        }
        for line in removed.iter().skip(removed.len() - keep_removed) {
            out.push(CitationLine {
                text: clip_utf8(&clean_single_line(line), MAX_LINE_CHARS),
                kind: CitationLineKind::Remove,
                highlight_start: None,
                highlight_end: None,
            });
        }
    }
    let remaining = MAX_DIFF_LINES.saturating_sub(out.len());
    if added.len() > remaining {
        clipped_bottom = true;
    }
    for line in added.iter().take(remaining) {
        out.push(CitationLine {
            text: clip_utf8(&clean_single_line(line), MAX_LINE_CHARS),
            kind: CitationLineKind::Add,
            highlight_start: None,
            highlight_end: None,
        });
    }
    if out.is_empty() {
        for line in new_lines.iter().take(MAX_DIFF_LINES) {
            out.push(CitationLine {
                text: clip_utf8(&clean_single_line(line), MAX_LINE_CHARS),
                kind: CitationLineKind::Context,
                highlight_start: None,
                highlight_end: None,
            });
        }
        clipped_bottom = new_lines.len() > MAX_DIFF_LINES;
    }
    (out, clipped_top, clipped_bottom, computed_add, computed_del)
}

fn extract_window_around(
    source: &str,
    needle: &str,
    max_lines: usize,
) -> Option<(Vec<CitationLine>, bool, bool, u32, String)> {
    let cleaned = strip_ansi(source);
    let raw_lines: Vec<&str> = cleaned.lines().collect();
    if raw_lines.is_empty() {
        return None;
    }
    let (match_line_idx, match_range) = find_line_match(&raw_lines, needle)?;

    let before = 1usize;
    let mut start_idx = match_line_idx.saturating_sub(before);
    let mut end_idx = (start_idx + max_lines).min(raw_lines.len());
    if end_idx - start_idx < max_lines && start_idx > 0 {
        start_idx = end_idx.saturating_sub(max_lines);
    }

    // Trim leading/trailing blank lines from the window.
    while start_idx < match_line_idx && raw_lines[start_idx].trim().is_empty() {
        start_idx += 1;
    }
    while end_idx > match_line_idx + 1 && raw_lines[end_idx - 1].trim().is_empty() {
        end_idx -= 1;
    }

    let clipped_top = start_idx > 0;
    let clipped_bottom = end_idx < raw_lines.len();
    let mut lines = Vec::new();
    for (idx, raw) in raw_lines[start_idx..end_idx].iter().enumerate() {
        let abs_idx = start_idx + idx;
        let line_clean = clean_single_line(raw);
        let clipped = clip_utf8(&line_clean, MAX_LINE_CHARS);
        let (kind, hs, he) = if abs_idx == match_line_idx {
            let (hs, he) = match_range
                .as_ref()
                .filter(|r| r.end <= clipped.len())
                .map(|r| (Some(r.start as u32), Some(r.end as u32)))
                .unwrap_or((None, None));
            (CitationLineKind::Match, hs, he)
        } else {
            (CitationLineKind::Context, None, None)
        };
        lines.push(CitationLine {
            text: clipped,
            kind,
            highlight_start: hs,
            highlight_end: he,
        });
    }

    let quote_text = clip_utf8(raw_lines[match_line_idx].trim(), MAX_QUOTE_CHARS);
    Some((lines, clipped_top, clipped_bottom, (match_line_idx + 1) as u32, quote_text))
}

fn find_line_match(lines: &[&str], needle: &str) -> Option<(usize, Option<Range<usize>>)> {
    let trimmed = needle.trim();
    if trimmed.is_empty() {
        return None;
    }
    // 1. Exact substring match (with word/token awareness for short numeric tokens)
    let is_short_num = trimmed.len() <= 8
        && trimmed
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, ',' | '.' | '%' | '-' | '+'));
    for (idx, line) in lines.iter().enumerate() {
        if let Some(pos) = line.find(trimmed) {
            let end = pos + trimmed.len();
            if !is_short_num || is_numeric_boundary(line, pos, end) {
                return Some((idx, Some(pos..end)));
            }
        }
    }
    // 2. Case-insensitive match
    let needle_low = trimmed.to_ascii_lowercase();
    for (idx, line) in lines.iter().enumerate() {
        let line_low = line.to_ascii_lowercase();
        if let Some(pos) = line_low.find(&needle_low) {
            let end = pos + needle_low.len();
            if line.is_char_boundary(pos)
                && line.is_char_boundary(end)
                && (!is_short_num || is_numeric_boundary(line, pos, end))
            {
                return Some((idx, Some(pos..end)));
            }
        }
    }
    // 3. Whitespace/punctuation-normalized match (great for web/PDF/document quotes)
    let norm_needle = normalize_for_match(trimmed);
    if norm_needle.len() >= 6 {
        for (idx, line) in lines.iter().enumerate() {
            let norm_line = normalize_for_match(line);
            if norm_line.contains(&norm_needle) {
                return Some((idx, None));
            }
        }
        // Check sliding 2-line join for wrapped prose quotes
        for idx in 0..lines.len().saturating_sub(1) {
            let joined = format!("{} {}", lines[idx].trim(), lines[idx + 1].trim());
            if normalize_for_match(&joined).contains(&norm_needle) {
                return Some((idx, None));
            }
        }
    }
    None
}

fn is_numeric_boundary(line: &str, start: usize, end: usize) -> bool {
    let prev_ok = line[..start]
        .chars()
        .next_back()
        .is_none_or(|c| !c.is_ascii_digit() && c != '.' && c != ',');
    let next_ok = line[end..]
        .chars()
        .next()
        .is_none_or(|c| !c.is_ascii_digit());
    prev_ok && next_ok
}

pub fn normalize_for_match(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut last_space = true;
    for ch in s.chars() {
        let mapped = match ch {
            '\u{2018}' | '\u{2019}' => '\'',
            '\u{201C}' | '\u{201D}' => '"',
            '\u{2013}' | '\u{2014}' => '-',
            '\u{00A0}' => ' ',
            other => other,
        };
        if mapped.is_whitespace() {
            if !last_space {
                out.push(' ');
                last_space = true;
            }
        } else if matches!(mapped, '*' | '_' | '`' | '~') {
            // Skip inline markdown emphasis punctuation when comparing quotes
            continue;
        } else {
            for lc in mapped.to_lowercase() {
                out.push(lc);
            }
            last_space = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn extract_urls_from_text(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut rest = text;
    while let Some(pos) = rest.find("http://").or_else(|| rest.find("https://")) {
        let tail = &rest[pos..];
        let end = tail
            .find(|c: char| {
                c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | ')' | ']' | '}' | ',')
            })
            .unwrap_or(tail.len());
        let mut url = &tail[..end];
        url = url.trim_end_matches(['.', ';', ':', '!']);
        if url.len() > "https://a.b".len() && seen.insert(url.to_owned()) {
            out.push(url.to_owned());
        }
        rest = &tail[end.max(1)..];
    }
    out
}

fn detect_page_near(source: &str, line_1based: u32) -> Option<u32> {
    let target = (line_1based as usize).saturating_sub(1);
    let lines: Vec<&str> = source.lines().collect();
    let scan_from = target.saturating_sub(40);
    for line in lines.iter().take(target + 1).skip(scan_from).rev() {
        let low = line.to_ascii_lowercase();
        for marker in ["page ", "p. ", "p."] {
            if let Some(at) = low.find(marker) {
                let digits: String = low[at + marker.len()..]
                    .chars()
                    .take_while(|c| c.is_ascii_digit())
                    .collect();
                if let Ok(page) = digits.parse::<u32>()
                    && page > 0
                    && page < 10_000
                {
                    return Some(page);
                }
            }
        }
    }
    None
}

fn detect_heading_near(source: &str, line_1based: u32) -> Option<String> {
    let target = (line_1based as usize).saturating_sub(1);
    let lines: Vec<&str> = source.lines().collect();
    for line in lines.iter().take(target + 1).rev() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix('#') {
            let title = rest.trim_start_matches('#').trim();
            if !title.is_empty() {
                return Some(clip_utf8(title, 60));
            }
        }
    }
    None
}

fn extract_title_from_output(output: &str) -> Option<String> {
    for line in output.lines().take(12) {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("# ") {
            let t = rest.trim();
            if !t.is_empty() {
                return Some(clip_utf8(t, 60));
            }
        }
        if let Some(rest) = trimmed
            .strip_prefix("Title:")
            .or_else(|| trimmed.strip_prefix("title:"))
        {
            let t = rest.trim().trim_matches('"');
            if !t.is_empty() {
                return Some(clip_utf8(t, 60));
            }
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn citation_for_tool_match(
    part_id: &str,
    text: &str,
    range: Range<usize>,
    tool: &ToolEvidence<'_>,
    needle: &str,
    source: CitationSource,
    status: CitationStatus,
    explicit_url: Option<&str>,
    explicit_title: Option<&str>,
    explicit_page: Option<u32>,
    explicit_heading: Option<&str>,
) -> Option<ClaimCitation> {
    let anchor = text.get(range.clone())?.to_owned();
    let id = format!("{part_id}:{}:{}", range.start, range.end);
    match tool.call {
        ToolCall::EditFile { path, .. }
        | ToolCall::WriteFile { path, .. }
        | ToolCall::ApplyPatch { path: Some(path) } => {
            let (lines, clipped_top, clipped_bottom, added, removed, line, end_line) =
                build_diff_snippet(tool.diff, tool.call, tool.additions, tool.deletions);
            let name = basename(path);
            let verb = if matches!(tool.call, ToolCall::WriteFile { .. }) {
                "Created"
            } else {
                "Edited"
            };
            Some(ClaimCitation {
                id,
                part_id: part_id.to_owned(),
                start: range.start as u32,
                end: range.end as u32,
                anchor,
                tool_id: tool.id.to_owned(),
                status,
                source,
                kind: CitationKind::Edit,
                label: format!("{verb} {name}"),
                meta: None,
                added,
                removed,
                command: None,
                language: language_for_path(path),
                lines,
                clipped_top,
                clipped_bottom,
                quote: None,
                target: EvidenceTarget::File {
                    path: path.clone(),
                    line,
                    end_line,
                },
            })
        }
        ToolCall::Exec { command } => {
            let output = tool.output?;
            let (lines, clipped_top, clipped_bottom, line_no, quote) =
                extract_window_around(output, needle, MAX_OUTPUT_LINES)?;
            Some(ClaimCitation {
                id,
                part_id: part_id.to_owned(),
                start: range.start as u32,
                end: range.end as u32,
                anchor,
                tool_id: tool.id.to_owned(),
                status,
                source,
                kind: CitationKind::Exec,
                label: exec_summary_label(command),
                meta: tool.duration_ms.map(format_duration_short),
                added: None,
                removed: None,
                command: Some(clip_utf8(command.lines().next().unwrap_or(command).trim(), 96)),
                language: None,
                lines,
                clipped_top,
                clipped_bottom,
                quote: Some(quote),
                target: EvidenceTarget::ToolOutput {
                    line: Some(line_no),
                },
            })
        }
        ToolCall::WebFetch { url, .. } => {
            let output = tool.output?;
            let (lines, clipped_top, clipped_bottom, _, quote) =
                extract_window_around(output, needle, MAX_OUTPUT_LINES)?;
            let target_url = explicit_url.unwrap_or(url.as_str()).to_owned();
            let title = explicit_title
                .map(ToOwned::to_owned)
                .or_else(|| extract_title_from_output(output));
            let label = domain_of(&target_url).unwrap_or_else(|| clip_utf8(&target_url, 40));
            Some(ClaimCitation {
                id,
                part_id: part_id.to_owned(),
                start: range.start as u32,
                end: range.end as u32,
                anchor,
                tool_id: tool.id.to_owned(),
                status,
                source,
                kind: CitationKind::WebPage,
                label,
                meta: title.clone(),
                added: None,
                removed: None,
                command: None,
                language: None,
                lines,
                clipped_top,
                clipped_bottom,
                quote: Some(quote),
                target: EvidenceTarget::WebPage {
                    url: target_url,
                    title,
                },
            })
        }
        ToolCall::WebSearch { query } => {
            let output = tool.output?;
            let (lines, clipped_top, clipped_bottom, line_no, quote) =
                extract_window_around(output, needle, MAX_OUTPUT_LINES)?;
            let urls = extract_urls_from_text(output);
            let target_url = explicit_url
                .map(ToOwned::to_owned)
                .or_else(|| urls.into_iter().next());
            let title = explicit_title
                .map(ToOwned::to_owned)
                .or_else(|| extract_title_from_output(output));
            if let Some(url) = target_url {
                let label = domain_of(&url).unwrap_or_else(|| clip_utf8(&url, 40));
                Some(ClaimCitation {
                    id,
                    part_id: part_id.to_owned(),
                    start: range.start as u32,
                    end: range.end as u32,
                    anchor,
                    tool_id: tool.id.to_owned(),
                    status,
                    source,
                    kind: CitationKind::WebPage,
                    label,
                    meta: title.clone().or_else(|| Some(clip_utf8(query, 36))),
                    added: None,
                    removed: None,
                    command: None,
                    language: None,
                    lines,
                    clipped_top,
                    clipped_bottom,
                    quote: Some(quote),
                    target: EvidenceTarget::WebPage { url, title },
                })
            } else {
                Some(ClaimCitation {
                    id,
                    part_id: part_id.to_owned(),
                    start: range.start as u32,
                    end: range.end as u32,
                    anchor,
                    tool_id: tool.id.to_owned(),
                    status,
                    source,
                    kind: CitationKind::WebPage,
                    label: "Web search".into(),
                    meta: Some(clip_utf8(query, 40)),
                    added: None,
                    removed: None,
                    command: None,
                    language: None,
                    lines,
                    clipped_top,
                    clipped_bottom,
                    quote: Some(quote),
                    target: EvidenceTarget::ToolOutput {
                        line: Some(line_no),
                    },
                })
            }
        }
        ToolCall::ReadFile { path } => {
            let output = tool.output.unwrap_or("");
            let is_doc = is_document_path(path);
            let (lines, clipped_top, clipped_bottom, line_no, quote) =
                extract_window_around(output, needle, MAX_OUTPUT_LINES).unwrap_or_else(|| {
                    let raw: Vec<&str> = output.lines().collect();
                    let clipped_bottom = raw.len() > MAX_OUTPUT_LINES;
                    let lines = raw
                        .iter()
                        .take(MAX_OUTPUT_LINES)
                        .map(|l| CitationLine {
                            text: clip_utf8(&clean_single_line(l), MAX_LINE_CHARS),
                            kind: CitationLineKind::Context,
                            highlight_start: None,
                            highlight_end: None,
                        })
                        .collect();
                    let q = raw.first().map(|l| clip_utf8(l.trim(), MAX_QUOTE_CHARS)).unwrap_or_default();
                    (lines, false, clipped_bottom, 1, q)
                });
            let name = basename(path);
            if is_doc {
                let page = explicit_page.or_else(|| detect_page_near(output, line_no));
                let heading = explicit_heading
                    .map(ToOwned::to_owned)
                    .or_else(|| detect_heading_near(output, line_no));
                let meta = page
                    .map(|p| format!("p. {p}"))
                    .or_else(|| heading.clone())
                    .or_else(|| (line_no > 1).then(|| format!("L{line_no}")));
                Some(ClaimCitation {
                    id,
                    part_id: part_id.to_owned(),
                    start: range.start as u32,
                    end: range.end as u32,
                    anchor,
                    tool_id: tool.id.to_owned(),
                    status,
                    source,
                    kind: CitationKind::Document,
                    label: format!("Read {name}"),
                    meta,
                    added: None,
                    removed: None,
                    command: None,
                    language: None,
                    lines,
                    clipped_top,
                    clipped_bottom,
                    quote: (!quote.is_empty()).then_some(quote),
                    target: EvidenceTarget::Document {
                        path: path.clone(),
                        page,
                        heading,
                    },
                })
            } else {
                Some(ClaimCitation {
                    id,
                    part_id: part_id.to_owned(),
                    start: range.start as u32,
                    end: range.end as u32,
                    anchor,
                    tool_id: tool.id.to_owned(),
                    status,
                    source,
                    kind: CitationKind::Read,
                    label: format!("Read {name}"),
                    meta: Some(format!("L{line_no}")),
                    added: None,
                    removed: None,
                    command: None,
                    language: language_for_path(path),
                    lines,
                    clipped_top,
                    clipped_bottom,
                    quote: (!quote.is_empty()).then_some(quote),
                    target: EvidenceTarget::File {
                        path: path.clone(),
                        line: Some(line_no),
                        end_line: None,
                    },
                })
            }
        }
        ToolCall::Search { pattern, path } => {
            let output = tool.output?;
            let (lines, clipped_top, clipped_bottom, line_no, quote) =
                extract_window_around(output, needle, MAX_OUTPUT_LINES)?;
            let target = match path {
                Some(p) if basename(p).contains('.') => EvidenceTarget::File {
                    path: p.clone(),
                    line: Some(line_no),
                    end_line: None,
                },
                _ => EvidenceTarget::ToolOutput {
                    line: Some(line_no),
                },
            };
            Some(ClaimCitation {
                id,
                part_id: part_id.to_owned(),
                start: range.start as u32,
                end: range.end as u32,
                anchor,
                tool_id: tool.id.to_owned(),
                status,
                source,
                kind: CitationKind::Read,
                label: format!("Search {}", clip_utf8(pattern, 32)),
                meta: path.as_deref().map(|p| basename(p).to_owned()),
                added: None,
                removed: None,
                command: None,
                language: path.as_deref().and_then(language_for_path),
                lines,
                clipped_top,
                clipped_bottom,
                quote: Some(quote),
                target,
            })
        }
        ToolCall::Mcp {
            server,
            tool: tool_name,
            input,
        } => {
            let output = tool.output?;
            let (lines, clipped_top, clipped_bottom, line_no, quote) =
                extract_window_around(output, needle, MAX_OUTPUT_LINES)?;
            let input_str = input.as_ref().map(|v| v.to_string()).unwrap_or_default();
            let mut urls = extract_urls_from_text(&input_str);
            urls.extend(extract_urls_from_text(output));
            let target_url = explicit_url
                .map(ToOwned::to_owned)
                .or_else(|| urls.into_iter().next());
            let title = explicit_title
                .map(ToOwned::to_owned)
                .or_else(|| extract_title_from_output(output));
            if let Some(url) = target_url
                && is_web_mcp_tool(server, tool_name)
            {
                let label = domain_of(&url).unwrap_or_else(|| format!("{server} {tool_name}"));
                return Some(ClaimCitation {
                    id,
                    part_id: part_id.to_owned(),
                    start: range.start as u32,
                    end: range.end as u32,
                    anchor,
                    tool_id: tool.id.to_owned(),
                    status,
                    source,
                    kind: CitationKind::WebPage,
                    label,
                    meta: title.clone().or_else(|| Some(server.clone())),
                    added: None,
                    removed: None,
                    command: None,
                    language: None,
                    lines,
                    clipped_top,
                    clipped_bottom,
                    quote: Some(quote),
                    target: EvidenceTarget::WebPage { url, title },
                });
            }
            Some(ClaimCitation {
                id,
                part_id: part_id.to_owned(),
                start: range.start as u32,
                end: range.end as u32,
                anchor,
                tool_id: tool.id.to_owned(),
                status,
                source,
                kind: CitationKind::ToolOutput,
                label: format!("{server} {tool_name}"),
                meta: tool.duration_ms.map(format_duration_short),
                added: None,
                removed: None,
                command: None,
                language: None,
                lines,
                clipped_top,
                clipped_bottom,
                quote: Some(quote),
                target: EvidenceTarget::ToolOutput {
                    line: Some(line_no),
                },
            })
        }
        ToolCall::Unknown { name, input } => {
            let output = tool.output?;
            let (lines, clipped_top, clipped_bottom, line_no, quote) =
                extract_window_around(output, needle, MAX_OUTPUT_LINES)?;
            let input_str = input.as_ref().map(|v| v.to_string()).unwrap_or_default();
            let mut urls = extract_urls_from_text(&input_str);
            urls.extend(extract_urls_from_text(output));
            let target_url = explicit_url
                .map(ToOwned::to_owned)
                .or_else(|| urls.into_iter().next());
            let title = explicit_title
                .map(ToOwned::to_owned)
                .or_else(|| extract_title_from_output(output));
            if let Some(url) = target_url {
                let label = domain_of(&url).unwrap_or_else(|| name.clone());
                return Some(ClaimCitation {
                    id,
                    part_id: part_id.to_owned(),
                    start: range.start as u32,
                    end: range.end as u32,
                    anchor,
                    tool_id: tool.id.to_owned(),
                    status,
                    source,
                    kind: CitationKind::WebPage,
                    label,
                    meta: title.clone(),
                    added: None,
                    removed: None,
                    command: None,
                    language: None,
                    lines,
                    clipped_top,
                    clipped_bottom,
                    quote: Some(quote),
                    target: EvidenceTarget::WebPage { url, title },
                });
            }
            Some(ClaimCitation {
                id,
                part_id: part_id.to_owned(),
                start: range.start as u32,
                end: range.end as u32,
                anchor,
                tool_id: tool.id.to_owned(),
                status,
                source,
                kind: CitationKind::ToolOutput,
                label: clip_utf8(name, 40),
                meta: tool.duration_ms.map(format_duration_short),
                added: None,
                removed: None,
                command: None,
                language: None,
                lines,
                clipped_top,
                clipped_bottom,
                quote: Some(quote),
                target: EvidenceTarget::ToolOutput {
                    line: Some(line_no),
                },
            })
        }
        ToolCall::ApplyPatch { path: None } | ToolCall::Glob { .. } | ToolCall::Todo { .. } => None,
    }
}

/// Deterministic, zero-LLM claim grounding over one assistant text part using
/// the turn's observed tool calls, outputs, and diffs.
pub fn ground_text_part(
    part_id: &str,
    text: &str,
    tools: &[ToolEvidence<'_>],
) -> Vec<ClaimCitation> {
    if text.trim().is_empty() || tools.is_empty() {
        return Vec::new();
    }
    let fenced = fenced_code_ranges(text);
    let links = markdown_link_ranges(text, &fenced);
    let mut used: Vec<Range<usize>> = Vec::new();
    let mut out: Vec<ClaimCitation> = Vec::new();

    fn push_citation(
        out: &mut Vec<ClaimCitation>,
        used: &mut Vec<Range<usize>>,
        fenced: &[Range<usize>],
        c: ClaimCitation,
        span: Range<usize>,
    ) -> bool {
        if out.len() >= MAX_CITATIONS_PER_PART {
            return false;
        }
        if inside_ranges(fenced, span.start, span.end) || inside_ranges(used, span.start, span.end)
        {
            return false;
        }
        used.push(span);
        out.push(c);
        true
    }

    // 1. Markdown links pointing to URLs or files that were actually fetched/read in this turn.
    for (full_span, label_span, url) in &links {
        if let Some(chat_id) = url.strip_prefix("zeronium-chat:") {
            let label_text = text[label_span.clone()].to_owned();
            if let Some(tool) = tools.iter().rev().find(|t| {
                t.output.is_some_and(|o| o.contains(chat_id))
                    || matches!(t.call, ToolCall::Mcp { tool, .. } if tool == "list_chats" || tool == "read_chat")
            }) {
                let quote = tool
                    .output
                    .and_then(|o| extract_window_around(o, &label_text, 3))
                    .map(|(lines, ct, cb, _, q)| (lines, ct, cb, q));
                let (lines, clipped_top, clipped_bottom, q) =
                    quote.unwrap_or_else(|| (Vec::new(), false, false, label_text.clone()));
                push_citation(
                    &mut out,
                    &mut used,
                    &fenced,
                    ClaimCitation {
                        id: format!("{part_id}:{}:{}", label_span.start, label_span.end),
                        part_id: part_id.to_owned(),
                        start: label_span.start as u32,
                        end: label_span.end as u32,
                        anchor: label_text.clone(),
                        tool_id: tool.id.to_owned(),
                        status: CitationStatus::Supported,
                        source: CitationSource::Deterministic,
                        kind: CitationKind::Chat,
                        label: format!("Chat {label_text}"),
                        meta: None,
                        added: None,
                        removed: None,
                        command: None,
                        language: None,
                        lines,
                        clipped_top,
                        clipped_bottom,
                        quote: Some(q),
                        target: EvidenceTarget::Chat {
                            chat_id: chat_id.to_owned(),
                            message_id: None,
                        },
                    },
                    full_span.clone(),
                );
            }
            continue;
        }

        if url.starts_with("http://") || url.starts_with("https://") {
            if let Some(tool) = find_tool_for_url(tools, url) {
                let label_text = &text[label_span.clone()];
                let needle = if tool
                    .output
                    .is_some_and(|o| find_line_match(&o.lines().collect::<Vec<_>>(), label_text).is_some())
                {
                    label_text
                } else {
                    url.as_str()
                };
                if let Some(mut c) = citation_for_tool_match(
                    part_id,
                    text,
                    label_span.clone(),
                    tool,
                    needle,
                    CitationSource::Deterministic,
                    CitationStatus::Supported,
                    Some(url.as_str()),
                    None,
                    None,
                    None,
                ) {
                    c.id = format!("{part_id}:{}:{}", label_span.start, label_span.end);
                    push_citation(&mut out, &mut used, &fenced, c, full_span.clone());
                }
            }
            continue;
        }
    }

    // 2. File / document mentions (prefer edits over reads when both exist in this turn).
    let mut file_tools: Vec<(&str, &ToolEvidence<'_>, bool)> = Vec::new();
    let mut seen_paths = HashSet::new();
    // Edits / Writes / Patches first (newest first)
    for tool in tools.iter().rev() {
        let path = match tool.call {
            ToolCall::EditFile { path, .. }
            | ToolCall::WriteFile { path, .. }
            | ToolCall::ApplyPatch { path: Some(path) } => Some(path.as_str()),
            _ => None,
        };
        if let Some(path) = path
            && seen_paths.insert(path.to_owned())
        {
            file_tools.push((path, tool, true));
        }
    }
    // Reads second (newest first)
    for tool in tools.iter().rev() {
        if let ToolCall::ReadFile { path } = tool.call
            && seen_paths.insert(path.clone())
        {
            file_tools.push((path.as_str(), tool, false));
        }
    }

    // Count basename collisions so we only match unambiguous basenames.
    let mut basename_counts: std::collections::HashMap<&str, usize> = Default::default();
    for (path, _, _) in &file_tools {
        *basename_counts.entry(basename(path)).or_insert(0) += 1;
    }

    for (path, tool, _is_edit) in &file_tools {
        let base = basename(path);
        let mut needles: Vec<&str> = Vec::new();
        if !path.is_empty() {
            needles.push(path);
        }
        if base != *path && base.contains('.') && basename_counts.get(base).copied() == Some(1) {
            needles.push(base);
        }
        for needle in needles {
            if let Some(range) = find_prose_occurrence(text, needle, &fenced, &used)
                && let Some(c) = citation_for_tool_match(
                    part_id,
                    text,
                    range.clone(),
                    tool,
                    needle,
                    CitationSource::Deterministic,
                    CitationStatus::Supported,
                    None,
                    None,
                    None,
                    None,
                )
            {
                push_citation(&mut out, &mut used, &fenced, c, range);
                break;
            }
        }
    }

    // 3. Verbatim quoted phrases in prose ("..." or “...”) matched against web/doc/exec/MCP outputs.
    for quote_range in find_quoted_phrases(text, &fenced) {
        if inside_ranges(&used, quote_range.start, quote_range.end) {
            continue;
        }
        let inner = text[quote_range.clone()].trim();
        if inner.len() < 10 {
            continue;
        }
        if let Some(tool) = find_tool_matching_text(tools, inner)
            && let Some(c) = citation_for_tool_match(
                part_id,
                text,
                quote_range.clone(),
                tool,
                inner,
                CitationSource::Deterministic,
                CitationStatus::Supported,
                None,
                None,
                None,
                None,
            )
        {
            push_citation(&mut out, &mut used, &fenced, c, quote_range);
        }
    }

    // 4. Concrete metrics and formatted numbers (1,842 / 18ms / 99.9% / $18/mo / 100 req/s / 420 MB / 30-day).
    for metric_range in find_metric_candidates(text, &fenced) {
        if inside_ranges(&used, metric_range.start, metric_range.end) {
            continue;
        }
        let token = &text[metric_range.clone()];
        if let Some(tool) = find_tool_matching_metric(tools, token)
            && let Some(c) = citation_for_tool_match(
                part_id,
                text,
                metric_range.clone(),
                tool,
                token,
                CitationSource::Deterministic,
                CitationStatus::Supported,
                None,
                None,
                None,
                None,
            )
        {
            push_citation(&mut out, &mut used, &fenced, c, metric_range);
        }
    }

    out.sort_by_key(|c| c.start);
    out
}

fn find_tool_for_url<'a>(tools: &'a [ToolEvidence<'a>], url: &str) -> Option<&'a ToolEvidence<'a>> {
    let trimmed = url.trim_end_matches('/');
    tools.iter().rev().find(|t| match t.call {
        ToolCall::WebFetch { url: u, .. } => u.trim_end_matches('/') == trimmed,
        ToolCall::WebSearch { .. } | ToolCall::Mcp { .. } | ToolCall::Unknown { .. } => {
            t.output.is_some_and(|o| o.contains(trimmed))
        }
        _ => false,
    })
}

fn find_tool_matching_text<'a>(
    tools: &'a [ToolEvidence<'a>],
    needle: &str,
) -> Option<&'a ToolEvidence<'a>> {
    // Prefer WebFetch / WebSearch / ReadFile / MCP / Exec (newest first).
    let priority = |call: &ToolCall| -> u8 {
        match call {
            ToolCall::WebFetch { .. } | ToolCall::WebSearch { .. } => 0,
            ToolCall::ReadFile { .. } => 1,
            ToolCall::Mcp { .. } | ToolCall::Unknown { .. } => 2,
            ToolCall::Exec { .. } => 3,
            ToolCall::Search { .. } => 4,
            _ => 5,
        }
    };
    let mut best: Option<(u8, &'a ToolEvidence<'a>)> = None;
    for tool in tools.iter().rev() {
        let Some(output) = tool.output else {
            continue;
        };
        let lines: Vec<&str> = output.lines().collect();
        if find_line_match(&lines, needle).is_some() {
            let p = priority(tool.call);
            if best.is_none_or(|(bp, _)| p < bp) {
                best = Some((p, tool));
            }
        }
    }
    best.map(|(_, t)| t)
}

fn find_tool_matching_metric<'a>(
    tools: &'a [ToolEvidence<'a>],
    token: &str,
) -> Option<&'a ToolEvidence<'a>> {
    // Prefer Exec outputs first for metrics/benchmarks/tests, then Web/MCP/Documents.
    let priority = |call: &ToolCall| -> u8 {
        match call {
            ToolCall::Exec { .. } => 0,
            ToolCall::WebFetch { .. } | ToolCall::WebSearch { .. } => 1,
            ToolCall::Mcp { .. } | ToolCall::Unknown { .. } => 2,
            ToolCall::ReadFile { .. } => 3,
            ToolCall::Search { .. } => 4,
            _ => 5,
        }
    };
    let mut best: Option<(u8, &'a ToolEvidence<'a>)> = None;
    for tool in tools.iter().rev() {
        let Some(output) = tool.output else {
            continue;
        };
        let lines: Vec<&str> = output.lines().collect();
        if find_line_match(&lines, token).is_some() {
            let p = priority(tool.call);
            if best.is_none_or(|(bp, _)| p < bp) {
                best = Some((p, tool));
            }
        }
    }
    best.map(|(_, t)| t)
}

fn find_prose_occurrence(
    text: &str,
    needle: &str,
    fenced: &[Range<usize>],
    used: &[Range<usize>],
) -> Option<Range<usize>> {
    let mut from = 0usize;
    while let Some(rel) = text[from..].find(needle) {
        let start = from + rel;
        let end = start + needle.len();
        if is_word_boundary(text, start, end)
            && !inside_ranges(fenced, start, end)
            && !inside_ranges(used, start, end)
        {
            return Some(start..end);
        }
        from = end;
    }
    None
}

fn find_quoted_phrases(text: &str, fenced: &[Range<usize>]) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let pairs = [('"', '"'), ('\u{201C}', '\u{201D}')];
    for (open, close) in pairs {
        let mut iter = text.char_indices().peekable();
        while let Some((idx, ch)) = iter.next() {
            if ch != open {
                continue;
            }
            let content_start = idx + ch.len_utf8();
            let mut content_end = None;
            for (j, c2) in iter.by_ref() {
                if c2 == '\n' {
                    break;
                }
                if c2 == close {
                    content_end = Some(j);
                    break;
                }
            }
            if let Some(end) = content_end
                && end > content_start
                && !inside_ranges(fenced, content_start, end)
            {
                out.push(content_start..end);
            }
        }
    }
    out.sort_by_key(|r| r.start);
    out
}

fn find_metric_candidates(text: &str, fenced: &[Range<usize>]) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        let starts_currency = matches!(b, b'$' | b'~')
            && i + 1 < bytes.len()
            && bytes[i + 1].is_ascii_digit();
        let starts_digit = b.is_ascii_digit();
        if !starts_digit && !starts_currency {
            i += 1;
            continue;
        }
        // Skip numbers glued to identifiers (like `p99`, `v2`, `sha256`, `line12`)
        if i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_' || bytes[i - 1] == b'.' || bytes[i - 1] == b'/') {
            while i < bytes.len() && bytes[i].is_ascii_alphanumeric() {
                i += 1;
            }
            continue;
        }
        let start = i;
        if starts_currency {
            i += 1;
        }
        let mut has_comma = false;
        let mut has_dot = false;
        while i < bytes.len() {
            match bytes[i] {
                b'0'..=b'9' => i += 1,
                b',' if i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit() => {
                    has_comma = true;
                    i += 1;
                }
                b'.' if i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit() => {
                    has_dot = true;
                    i += 1;
                }
                _ => break,
            }
        }
        let num_end = i;
        // Optional attached or spaced unit (ms, s, %, MB, GB, KB, KiB, MiB, req/s, /mo, x, fps, -day)
        let mut unit_end = num_end;
        let tail = &text[num_end..];
        let unit_patterns = [
            " req/s", "req/s", " ops/s", "ops/s", " ms", "ms", " us", "us", " ns", "ns",
            " KiB", "KiB", " MiB", "MiB", " GiB", "GiB", " KB", "KB", " MB", "MB", " GB", "GB",
            " TB", "TB", " fps", "fps", " Hz", "Hz", "/mo", "/yr", "/s", "%", "s", "x", "-day",
            "-hour", "-minute",
        ];
        let mut has_unit = false;
        for pat in unit_patterns {
            if let Some(after) = tail.strip_prefix(pat)
                && after
                    .chars()
                    .next()
                    .is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_')
            {
                unit_end = num_end + pat.len();
                has_unit = true;
                break;
            }
        }
        let token = &text[start..unit_end];
        let digit_count = token.bytes().filter(|c| c.is_ascii_digit()).count();
        // Avoid noisy tiny bare numbers like "1" or "2" unless they have a unit, currency, comma, or decimal
        let qualifying = has_unit || starts_currency || has_comma || has_dot || digit_count >= 3;
        // Skip years like 2024..2030 when bare
        let bare_year = !has_unit
            && !starts_currency
            && !has_comma
            && !has_dot
            && token.len() == 4
            && token.starts_with("20");
        if qualifying
            && !bare_year
            && !inside_ranges(fenced, start, unit_end)
            && !out.iter().any(|r: &Range<usize>| start < r.end && unit_end > r.start)
        {
            out.push(start..unit_end);
        }
        i = unit_end.max(start + 1);
    }
    out
}

/// Mechanically verifies attributed claim inputs from an async post-turn
/// attributor against the actual text part and full tool evidence. Any claim
/// whose anchor, tool index, URL, or quote cannot be verified against real
/// observed tool data is rejected.
pub fn verify_attributed_citations(
    parts: &[(&str, &str)],
    tools: &[ToolEvidence<'_>],
    inputs: &[AttributedClaimInput],
) -> Vec<ClaimCitation> {
    let mut out = Vec::new();
    let mut used_by_part: std::collections::HashMap<&str, Vec<Range<usize>>> = Default::default();

    for item in inputs {
        if item.tool_index == 0 || item.tool_index > tools.len() {
            continue;
        }
        let tool = &tools[item.tool_index - 1];
        let Some(&(part_id, text)) = parts.iter().find(|(id, _)| *id == item.part_id.as_str()) else {
            continue;
        };
        let anchor = item.anchor.trim();
        let quote = item.quote.trim();
        if anchor.is_empty() || quote.len() < 3 {
            continue;
        }
        let fenced = fenced_code_ranges(text);
        let used = used_by_part.entry(part_id).or_default();
        let Some(range) = find_prose_occurrence(text, anchor, &fenced, used) else {
            continue;
        };

        // Mechanical check 1: quote must appear (normalized) in tool output, diff, or call input.
        let tool_haystack = tool_searchable_text(tool);
        let norm_quote = normalize_for_match(quote);
        if norm_quote.len() < 3 || !normalize_for_match(&tool_haystack).contains(&norm_quote) {
            continue;
        }

        // Mechanical check 2: if a URL is claimed, that URL's host+path must appear in the tool.
        if let Some(url) = item.url.as_deref() {
            let clean_url = url.trim_end_matches('/');
            if !tool_haystack.contains(clean_url) {
                continue;
            }
        }

        let status = item.status.unwrap_or(CitationStatus::Supported);
        if let Some(citation) = citation_for_tool_match(
            part_id,
            text,
            range.clone(),
            tool,
            quote,
            CitationSource::Attributed,
            status,
            item.url.as_deref(),
            item.title.as_deref(),
            item.page,
            item.heading.as_deref(),
        ) {
            used.push(range);
            out.push(citation);
        }
    }

    out.sort_by(|a, b| a.part_id.cmp(&b.part_id).then(a.start.cmp(&b.start)));
    out
}

fn tool_searchable_text(tool: &ToolEvidence<'_>) -> String {
    let mut buf = String::new();
    if let Some(output) = tool.output {
        buf.push_str(output);
        buf.push('\n');
    }
    if let Some(diff) = tool.diff {
        buf.push_str(&diff.path);
        buf.push('\n');
        if let Some(old) = &diff.old_text {
            buf.push_str(old);
            buf.push('\n');
        }
        buf.push_str(&diff.new_text);
        buf.push('\n');
    }
    match tool.call {
        ToolCall::Exec { command } => buf.push_str(command),
        ToolCall::ReadFile { path } | ToolCall::WriteFile { path, .. } | ToolCall::EditFile { path, .. } => {
            buf.push_str(path);
        }
        ToolCall::WebFetch { url, .. } => buf.push_str(url),
        ToolCall::WebSearch { query } => buf.push_str(query),
        ToolCall::Mcp { input: Some(v), .. } | ToolCall::Unknown { input: Some(v), .. } => {
            buf.push_str(&v.to_string());
        }
        _ => {}
    }
    buf
}

/// Merge two sets of citations per `part_id`, preferring `primary` when byte
/// ranges overlap and dropping duplicates.
pub fn merge_citations(
    primary: Vec<ClaimCitation>,
    secondary: Vec<ClaimCitation>,
) -> Vec<ClaimCitation> {
    let mut out = primary;
    for candidate in secondary {
        let overlaps = out.iter().any(|existing| {
            existing.part_id == candidate.part_id
                && existing.start < candidate.end
                && candidate.start < existing.end
        });
        if !overlaps {
            out.push(candidate);
        }
    }
    out.sort_by(|a, b| a.part_id.cmp(&b.part_id).then(a.start.cmp(&b.start)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grounds_files_diffs_and_exec_metrics() {
        let edit_diff = ToolDiff {
            path: "src/retry.ts".into(),
            old_text: Some("if (res.ok) return res\nreturn fetch(url)".into()),
            new_text: "for (let i = 0; i < 3; i++) {\n  const res = await fetch(url)\n  if (res.ok || res.status < 500 && res.status !== 429) return res\n  await sleep(backoffMs(i, res.headers.get(\"retry-after\")))\n}".into(),
            start_line: Some(12),
            truncated: false,
            total_additions: Some(3),
            total_deletions: Some(2),
        };
        let call_edit = ToolCall::EditFile {
            path: "src/retry.ts".into(),
            old_string: None,
            new_string: None,
        };
        let call_test = ToolCall::Exec {
            command: "npm test".into(),
        };
        let call_bench = ToolCall::Exec {
            command: "node scripts/bench.mjs --load".into(),
        };
        let tools = vec![
            ToolEvidence {
                id: "t-edit-1",
                call: &call_edit,
                output: None,
                diff: Some(&edit_diff),
                additions: Some(3),
                deletions: Some(2),
                is_error: false,
                exit_code: None,
                duration_ms: Some(120),
            },
            ToolEvidence {
                id: "t-test",
                call: &call_test,
                output: Some("Running suite...\n1,842 passed (0 failed)\nDone in 2.1s"),
                diff: None,
                additions: None,
                deletions: None,
                is_error: false,
                exit_code: Some(0),
                duration_ms: Some(2100),
            },
            ToolEvidence {
                id: "t-bench",
                call: &call_bench,
                output: Some("50,000 requests, 0 errors, 0 timeouts\np50  4ms   p95  11ms   p99  18ms"),
                diff: None,
                additions: None,
                deletions: None,
                is_error: false,
                exit_code: Some(0),
                duration_ms: Some(3000),
            },
        ];

        let prose = "Fixed the retry storm in retry.ts.\n\nAll 1,842 tests pass, and p99 latency dropped to 18ms under load.";
        let citations = ground_text_part("p0", prose, &tools);

        assert_eq!(citations.len(), 3);
        assert_eq!(citations[0].anchor, "retry.ts");
        assert_eq!(citations[0].kind, CitationKind::Edit);
        assert_eq!(citations[0].label, "Edited retry.ts");
        assert_eq!(citations[0].added, Some(3));
        assert_eq!(citations[0].removed, Some(2));
        assert_eq!(citations[0].language.as_deref(), Some("typescript"));

        assert_eq!(citations[1].anchor, "1,842");
        assert_eq!(citations[1].tool_id, "t-test");
        assert_eq!(citations[1].kind, CitationKind::Exec);

        assert_eq!(citations[2].anchor, "18ms");
        assert_eq!(citations[2].tool_id, "t-bench");
        assert_eq!(citations[2].meta.as_deref(), Some("3s"));
        assert_eq!(citations[2].command.as_deref(), Some("node scripts/bench.mjs --load"));
    }

    #[test]
    fn grounds_website_and_document_quotes_and_rejects_unverified_urls() {
        let call_web = ToolCall::WebFetch {
            url: "https://docs.stripe.com/rate-limits".into(),
            prompt: None,
        };
        let call_doc = ToolCall::ReadFile {
            path: "knowledge/msa-2026.pdf".into(),
        };
        let tools = vec![
            ToolEvidence {
                id: "t-web",
                call: &call_web,
                output: Some("# Rate limits\nIn live mode, the API enforces a default limit of 100 req/s across read and write operations.\nContact support for higher limits."),
                diff: None,
                additions: None,
                deletions: None,
                is_error: false,
                exit_code: None,
                duration_ms: Some(640),
            },
            ToolEvidence {
                id: "t-doc",
                call: &call_doc,
                output: Some("Page 12\nSection 4.2 Termination\nEither party must provide 30-day written notice prior to renewal."),
                diff: None,
                additions: None,
                deletions: None,
                is_error: false,
                exit_code: None,
                duration_ms: Some(90),
            },
        ];

        let prose = "Stripe allows 100 req/s in [live mode](https://docs.stripe.com/rate-limits), and \"Either party must provide 30-day written notice\" appears in msa-2026.pdf. See [unfetched](https://example.com/never-fetched).";
        let citations = ground_text_part("p0", prose, &tools);

        // Unfetched URL must NOT be cited!
        assert!(!citations.iter().any(|c| c.anchor == "unfetched"));
        assert!(citations.iter().any(|c| {
            c.anchor == "100 req/s"
                && c.kind == CitationKind::WebPage
                && matches!(&c.target, EvidenceTarget::WebPage { url, .. } if url == "https://docs.stripe.com/rate-limits")
        }));
        assert!(citations.iter().any(|c| {
            c.kind == CitationKind::Document
                && matches!(&c.target, EvidenceTarget::Document { path, page: Some(12), .. } if path == "knowledge/msa-2026.pdf")
        }));
    }

    #[test]
    fn cites_a_document_whose_read_kept_no_output() {
        let call = ToolCall::ReadFile {
            path: "docs/notes.md".into(),
        };
        for output in [None, Some(""), Some("\n")] {
            let tools = [ToolEvidence {
                id: "t-doc",
                call: &call,
                output,
                diff: None,
                additions: None,
                deletions: None,
                is_error: false,
                exit_code: None,
                duration_ms: None,
            }];
            let citations = ground_text_part("p0", "See docs/notes.md for details.", &tools);
            assert_eq!(citations.len(), 1, "output {output:?}");
            assert_eq!(citations[0].label, "Read notes.md");
            assert!(matches!(
                &citations[0].target,
                EvidenceTarget::Document { page: None, heading: None, .. }
            ));
        }
        assert_eq!(detect_page_near("", 1), None);
        assert_eq!(detect_heading_near("", 1), None);
    }

    #[test]
    fn mechanical_verifier_accepts_real_quotes_and_drops_hallucinated_ones() {
        let call_exa = ToolCall::Mcp {
            server: "exa".into(),
            tool: "get_contents".into(),
            input: Some(serde_json::json!({ "url": "https://example.org/pricing" })),
        };
        let tools = vec![ToolEvidence {
            id: "t-exa",
            call: &call_exa,
            output: Some("# Pricing\nTeam seats drop to $18/mo when billed annually.\nhttps://example.org/pricing"),
            diff: None,
            additions: None,
            deletions: None,
            is_error: false,
            exit_code: None,
            duration_ms: Some(450),
        }];
        let parts = [("p0", "Annual billing lowers Team seats to $18/mo, with unlimited SSO.")];
        let inputs = vec![
            AttributedClaimInput {
                part_id: "p0".into(),
                anchor: "$18/mo".into(),
                tool_index: 1,
                quote: "Team seats drop to $18/mo when billed annually.".into(),
                url: Some("https://example.org/pricing".into()),
                title: Some("Pricing".into()),
                page: None,
                heading: None,
                status: Some(CitationStatus::Supported),
            },
            // Fabricated quote: must be dropped!
            AttributedClaimInput {
                part_id: "p0".into(),
                anchor: "unlimited SSO".into(),
                tool_index: 1,
                quote: "All plans include unlimited SSO for free.".into(),
                url: Some("https://example.org/pricing".into()),
                title: None,
                page: None,
                heading: None,
                status: Some(CitationStatus::Supported),
            },
        ];

        let verified = verify_attributed_citations(&parts, &tools, &inputs);
        assert_eq!(verified.len(), 1);
        assert_eq!(verified[0].anchor, "$18/mo");
        assert_eq!(verified[0].source, CitationSource::Attributed);
        assert_eq!(verified[0].kind, CitationKind::WebPage);
    }
}

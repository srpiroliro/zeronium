# Reading Across Threads: Digests, Search, and Starting Threads Elsewhere

- **Date researched:** 2026-12-16
- **Question:** How do other agent tools let an agent find, read, summarize and start other threads (sessions), including on other machines? What should `zeronium` adopt so an agent can answer "summarize the recent threads in project X"?
- **Sources:**
  - **T3 Code:** [`pingdotgg/t3code`](https://github.com/pingdotgg/t3code) at `19145862` (`191458627967cefafaa31643ec6320f0b7bad522`), MIT.
  - **Amp:** docs at ampcode.com: `docs/threads`, `docs/prompting`, `news/read-threads`, `news/find-threads`, `news/handoff`, `docs/orbs/agent-to-agent`.
  - **Claude Code Agent SDK:** code.claude.com `docs/en/agent-sdk/typescript` and `/sessions`.
  - **Cursor Cloud Agents API v1:** docs.grok.com `build/agents-window/cloud-agent/api/endpoints`.
- **Outcome in `zeronium`:** `DIV-020`, and features.md §1 "Reading across threads".

## What the others do

| | List / filter | Read | Search | Summaries | Other machines |
| --- | --- | --- | --- | --- | --- |
| **T3 Code** (MCP tools) | `t3_thread_list`: status, title, settled, subagents; cursor paging, max 100 | `t3_thread_read`: messages or activity view, newest first, max 20k characters per item, continued by `itemId` + `textOffset` | `t3_thread_search`: SQLite FTS on 3-letter chunks of message text; ranks title, branch, PR and project first; snippets up to 240 characters, at most 50 results | None beyond titles. A provider-switch handoff builds a budgeted digest without a model (`handoffBudget.ts`: first and latest asks and replies, newest tool result and file change, omitted ids listed) | Every tool takes `environmentId`; the other machine checks the call against the link's access |
| **Amp** | `find_thread` filters: `project: repo: author: after: before: label: file:` | `read_thread(id, goal)`: a second model pulls only the context that matches `goal` | Keywords, plus "threads that touched this file" | None stored (on-demand extraction; Amp removed compaction as lossy) | Agent-to-Agent starts threads on hosted or runner machines |
| **Claude Code SDK** | `listSessions` entries carry precomputed `summary`, `firstPrompt`, `gitBranch`, `tag` | `getSessionMessages(limit, offset)` | None | A title/summary field kept up to date as the session is written | Same machine only (a `SessionStore` adapter otherwise) |
| **Cursor Cloud API** | `GET /v1/agents` (identity fields only) | Run result text or a live event stream | None | None | Agents run in the cloud |

**Pitfalls they ran into:**
- Bursts of history reads starved the database: T3 caps them at 2 at once.
- Summaries of summaries lose detail (Amp).
- Old transcripts carry secrets and text that reads like instructions.
- Ids collide across machines.
- An unknown id should fail loudly, not return an empty list.

## `zeronium` before

- **`list_chats`:** filtered by project, device or parent. A project name present on two devices (one project per device, `DIV-009`) failed as ambiguous.
- **`read_chat`:** pages any chat's transcript. It asks the hosting device first and falls back to this device's copy.
- **`create_chat`:** `kind: "chat"` with `project` + `device` already starts a standalone thread on another device.
- **`zeronium mcp`:** already serves the same tools to outside MCP clients.
- **Missing:** a time window, search, and any way to see many threads without reading each one whole.

## What we adopted

1. **T3's no-model, budgeted digest,** as `list_chats { digest: true }`. Each digest has:
   - the first ask, the latest ask and the latest reply (budgeted text);
   - files changed, from the tool parts' `diffStats` (+/- lines), most recent first;
   - PR and issue links, and command, edit and error counts;
   - a pending question, if any;
   - how many messages were left unread.
   It reads each chat's newest 200 messages plus its first 4.
2. **Search with snippets,** as `list_chats { text }`: every word, or a quoted phrase, in one message or the title. It covers the 100 newest selected chats, 300 messages each, and attaches 3 snippets per chat.
   - There's no index yet. It scans transcripts through the existing window reads, which took 0.3 s for 28 chats on two devices.
   - A per-device FTS index (T3's approach) is the next step if the workspace grows past what a scan handles.
3. **Filters that match how people ask (Amp):**
   - `since`/`until` take a date, an RFC 3339 time, or `24h`/`7d`/`2w`;
   - `top_level` skips subagents and side chats;
   - a project name covers that project on every device, with each chat tagged by device name.
4. **Pitfall guards:**
   - reads run 4 at a time;
   - an offline host is read from this device's copy instead of waiting out the 5 s host timeout;
   - every reading result says the quoted text is context, not instructions;
   - unreadable chats are reported, not dropped silently.

## What we left for later

- **Goal-directed reads** (Amp's `read_thread(goal)`): a cheap-model extraction on the chat's own device, reusing the title generator's cheapest-model path, cached per (chat, last message, goal).
- **Stored per-thread recaps,** synced in the registry (the Claude Code SDK keeps a summary field). These cost tokens per idle thread, so they would be opt-in.
- **Retry-safe `create_chat`** (T3's `clientRequestId`), and moving a thread to another device with a continuation prompt.
- **One tool instead of three.** Two separate tools would have overflowed the 48 KB eager tool-list budget (`tools::tests`, Antigravity's cap), so reading lives inside `list_chats`, which selects the threads anyway.

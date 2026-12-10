# Zeronium — Current App Feature Catalog

This document tracks the **current capabilities of `zeronium`** — both features inherited from upstream `zeronsh/zeron` and features customized, planned, or intentionally removed in `zeronium`.

Use this catalog to:
- Orient quickly before making changes so you reuse existing subsystems rather than duplicating them.
- Compare `zeronium` side-by-side against other ADEs (e.g., T3 Code) and open-source projects.
- Record new features and status transitions as `zeronium` evolves.

## Status Legend

- `Inherited` — Present from upstream `zeronsh/zeron` and actively used as-is.
- `Custom (Implemented)` — Built or materially customized specifically for `zeronium`.
- `Custom (In Progress)` — Actively being built or refactored for `zeronium`.
- `Planned` — Intended `zeronium` feature/change not yet implemented.
- `Deprecated / Removing` — Inherited upstream subsystem scheduled for removal or replacement (see [differences.md](./differences.md)).

---

## 1. Agent Harnesses & Orchestration

| Feature | Status | Implementation / Paths | Comparison Notes |
| --- | --- | --- | --- |
| Multi-agent `Harness` trait & drivers | `Inherited` | `crates/harness/` | Unified trait across native drivers (Claude Code, Codex, Cursor, OpenCode, Pi, Muse Code) + shared ACP driver (`AcpHarness`: Devin, Grok, Hermes, fx, Antigravity) + `MockHarness`. |
| Sessions engine & steerable runs | `Inherited` | `crates/engine/src/sessions.rs`, `runner.rs`, `run_journal.rs` | Per-session broadcast hub, resumable on-disk run journal, mid-run steering mailbox, background subagent/process tracking, crash recovery. |
| Agent account slots & rate-limit probes | `Inherited` | `crates/engine/src/agent_accounts.rs`, `model_catalogs.rs` | Multi-account provider credentials, usage/rate-limit meters, model catalogs per harness. |
| Built-in MCP server & tool surface | `Inherited` | `crates/mcp/`, `crates/engine/src/mcp_servers/` | Exposes chat, device, plugin, template, theme, visual, and remote command tools to agents. |

---

## 2. Data Model, Sync & Persistence

| Feature | Status | Implementation / Paths | Comparison Notes |
| --- | --- | --- | --- |
| Local-first Loro CRDT session & registry docs | `Inherited` | `crates/doc/`, `crates/sync/` (`DocsStore` in SQLite) | Per-chat session doc (transcript + durable command queue) and workspace registry doc (spaces, chats index, devices, diff summaries) persisted locally in SQLite. |
| Local vs. Synced workspace profile isolation | `Inherited` | `crates/engine/src/profile.rs` | `WorkspaceScope` captured once at startup; local profile never opens online transports. |
| Centralized Cloudflare DO sync (`ChatRoom`, `RegistryRoom`, `DeviceRoom`) | `Deprecated / Removing` | `edge/`, `crates/sync/`, `crates/rpc/src/device_room.rs` | Inherited upstream relay model; being replaced by direct P2P LAN/Tailscale sync (`DIV-002`, `DIV-003`). |

---

## 3. Remote Connectivity, Pairing & Multi-Device

| Feature | Status | Implementation / Paths | Comparison Notes |
| --- | --- | --- | --- |
| Headless daemon mode (`zeron headless`) | `Inherited` | `apps/zeron/`, `crates/cli/`, `crates/engine/` | Pure Rust engine runs detached without a desktop window; desktop app connects over localhost WebSocket IPC. |
| Direct P2P LAN & Tailscale remote transport | `Planned` | `crates/rpc/`, `crates/sync/`, `crates/engine/src/doc_host.rs`, `registry.rs`, `remote_terminals.rs` | Replaces centralized DO relay with one uniform P2P transport covering both LAN (IP/mDNS) and Tailscale (Tailscale IP/MagicDNS/Serve) (`DIV-003`). Key area for cross-ADE prior-art comparison. |
| Remote pairing & device onboarding | `Planned` | TBD (transport + CLI + ZGX settings) | Zero-account device pairing flow (links, QR, trust/auth over LAN or Tailscale) without central login (`DIV-002`, `DIV-003`). |
| Direct P2P remote terminal link | `Inherited` | `crates/term-link/`, `crates/engine/src/remote_terminals.rs` | Opportunistic direct WebRTC P2P terminal transport with numbered/acknowledged input; currently falls back to `DeviceRoom` relay (to be adapted to P2P transport). |
| Remote workspace file browsing & diff sync | `Inherited` | `crates/engine/src/workspace_files.rs`, `diff_sync.rs` | Owning engine enforces path containment, symlink, and write-conflict checks for remote peer requests. |

---

## 4. Desktop UI (`apps/zgx`)

| Feature | Status | Implementation / Paths | Comparison Notes |
| --- | --- | --- | --- |
| GPU-rendered Rust host + hot-reloading Luau UI | `Inherited` | `apps/zgx/src/`, `apps/zgx/ui/` | Standalone Cargo workspace (`apps/zgx/Cargo.toml`) pinned to `zgx`; talks to `zeron-engine` over localhost WS IPC. |
| Multi-pane split chats & spaces sidebar | `Inherited` | `apps/zgx/ui/app.luau`, `apps/zgx/ui/screens/`, `apps/zgx/ui/ds/` | Up to 6 side-by-side panes (Zeron v3 default) or single-page (Zeron v2); spaces grouped by git repository identity; companion panel (files, git, terminals, browser, previews). |
| Templates, plugins & theme system | `Inherited` | `apps/zgx/ui/templates/`, `apps/zgx/plugins-builtin/`, `crates/theme/` | Hot-swappable UI templates, Luau plugins (`git`, `github`, `parallax-scenes`) with capability grants (`crates/plugin-guard`), VS Code theme import + contrast hardening + frosted/opaque surfaces. |
| Rich transcript rendering | `Inherited` | `crates/markdown/`, `crates/syntax/`, `crates/zatex/`, `crates/visual/`, `crates/visual-gpu/` | Incremental streaming markdown, tree-sitter syntax highlighting, LaTeX math, Mermaid diagrams, sandboxed Luau visuals & 3D GPU scenes. |
| Custom `zeronium` visual tweaks & UI elements | `Planned` | `apps/zgx/ui/`, `apps/zgx/src/`, `crates/theme/`, `assets/` | Fork-specific UI/UX customizations protected across upstream UI updates and `zgx` pin bumps (`DIV-004`). |

---

## 5. Workspace, Git, Terminals & Previews

| Feature | Status | Implementation / Paths | Comparison Notes |
| --- | --- | --- | --- |
| Git repos, managed worktrees & checkout diffs | `Inherited` | `crates/engine/src/repos.rs`, `source_control.rs` | Managed worktrees under `~/.zeron/worktrees`, filesystem watchers, bounded 3 MiB checkout diff summaries. |
| Fast workspace search | `Inherited` | `crates/engine/src/workspace_search.rs` | Workspace file/content search (`fff-search`). |
| Session-scoped PTY terminals | `Inherited` | `crates/term/`, `crates/engine/src/terminals/`, `apps/zgx/src/terminal.rs` | `portable-pty` with 1 MB replay buffer, detach ≠ close; Ghostty rendering on macOS, built-in zgx renderer on Linux/Windows. |
| Embedded companion browser | `Inherited` | `apps/zgx/` (`ui.webview`) | Native webviews (WKWebView on macOS, WebView2 on Windows, WebKitGTK 4.1 on Linux). |
| Local dev-server discovery & previews | `Inherited` | `crates/preview/`, `crates/preview-label/` | Local dev-server discovery and proxying; upstream `PreviewRoom` Cloudflare tunnel portion is deprecated (`DIV-002`). |
| Voice dictation & audio stack | `Inherited` | `crates/voice/`, `crates/voice-session/`, `crates/voice-media/`, `crates/audio/` | Optional on-device Parakeet v3 speech-to-text dictation and WebRTC AEC3 audio stack. |
| Desktop notifications & deep links | `Inherited` | `crates/notify/`, `crates/engine/src/desktop_notify.rs`, `apps/zgx/src/links.rs` | Engine-owned notifications (`zeron://notification/...`) that work even when the desktop window is closed. |

---

## 6. Mobile Clients

| Feature | Status | Implementation / Paths | Comparison Notes |
| --- | --- | --- | --- |
| Shared Rust mobile core + native iOS / Android apps | `Inherited` | `crates/client/`, `crates/mobile/`, `apps/ios/`, `apps/android/` | UniFFI Rust core handles sync, markdown, text layout, virtualization, and terminal emulation; Swift/UIKit and Kotlin/Compose paint. Transport to be adapted from edge DOs to direct P2P (`DIV-003`). |

---

## 7. Auth, Cloud, Updates & Telemetry

| Feature | Status | Implementation / Paths | Comparison Notes |
| --- | --- | --- | --- |
| Centralized WorkOS login, Zeron Cloud sandboxes, `edge/vault`, SaaS web apps | `Deprecated / Removing` | `edge/`, `apps/admin-web/`, `apps/card-web/`, `apps/landing/`, `apps/www-redirect/`, `**/cloud*`, `**/auth*` | Being removed/bypassed so `zeronium` has zero centralized account or cloud dependencies (`DIV-002`). |
| Upstream `zeron.sh` auto-updater & telemetry | `Deprecated / Removing` | `crates/update/`, `apps/zgx/src/engine_update.rs`, `apps/zgx/src/errors.rs` | Must not auto-replace `zeronium` with upstream `zeron.sh` binaries or report telemetry to `admin.zeron.sh` (`DIV-005`). |

---

## 8. Fork Governance & Agent Tooling

| Feature | Status | Implementation / Paths | Comparison Notes |
| --- | --- | --- | --- |
| Canonical project context (`docs/zeronium/`) | `Custom (Implemented)` | `docs/zeronium/` | Single source of truth for product principles, current features, upstream differences, and cross-project comparisons (`DIV-001`). |
| Multi-agent instructions & shared skills | `Custom (Implemented)` | `AGENTS.md`, `CLAUDE.md`, `.agents/skills/` (symlinked to `.claude`, `.codex`, `.cursor`, `.gemini`) | Includes `upstream-sync` (controlled upstream triage) and `prior-art-research` (non-exclusive reference repo & OSS solution discovery) (`DIV-001`). |

---

## How to Maintain This File

When you **add, materially modify, or remove** a feature in `zeronium`:
1. Add a row in the appropriate domain section (or update an existing row's `Status`, `Implementation / Paths`, and `Comparison Notes`).
2. Keep descriptions concise and concrete — emphasize *how it works today* and *key architectural constraints* so future comparisons against other projects stay accurate.
3. If the change creates or updates a divergence from upstream `zeronsh/zeron`, also update [differences.md](./differences.md).

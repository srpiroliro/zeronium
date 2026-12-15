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
| Multi-agent `Harness` trait & drivers | `Custom (Implemented)` | `crates/harness/`, `crates/harness/src/acp/elicitation.rs` | Unified trait across native drivers (Claude Code, Codex, Cursor, OpenCode, Pi, Muse Code) + shared ACP driver (`AcpHarness`: Devin, Grok, Hermes, fx, Antigravity) + `MockHarness`; ACP runs advertise `elicitation.form`, handle `elicitation/create` forms (incl. Antigravity `ask_question` `qN`/`qN_other` folding & Devin `cognition.ai/allowOther`), and recognize Antigravity `interaction_*` user questions (`DIV-008`). |
| Sessions engine & steerable runs | `Inherited` | `crates/engine/src/sessions.rs`, `runner.rs`, `run_journal.rs` | Per-session broadcast hub, resumable on-disk run journal, mid-run steering mailbox, background subagent/process tracking, crash recovery. |
| Agent account slots & rate-limit probes | `Inherited` | `crates/engine/src/agent_accounts.rs`, `model_catalogs.rs` | Multi-account provider credentials, usage/rate-limit meters, model catalogs per harness. |
| Built-in MCP server & tool surface | `Custom (Implemented)` | `crates/mcp/`, `crates/engine/src/mcp_servers/`, `crates/engine/src/rpc.rs` | Exposes chat, device, plugin, template, theme, visual, remote command, and interactive `ask_user` (`methods::ASK_USER`) tools to agents (`DIV-008`). |
| Failed sends stay visible, with the reason | `Custom (Implemented)` | `crates/engine/src/{doc_host,rpc}.rs`, `crates/harness/src/claude/normalize.rs`, `apps/zgx/src/chat.rs`, `apps/zgx/ui/ds/{transcript,user_message}.luau`, `apps/zgx/ui/screens/chat/{composer,carried}.luau`, `apps/zgx/ui/templates/zeronium-v2/screens/chat/composer.luau` | A message that can't start a turn (often a chat's first message) never disappears and is never left unexplained. Refused before it lands in the chat (worktree or claim failure, attachments that never arrived, nobody took it in time): `WatchWaitingMessages` reports it with a `failure` reason, and the desktop shows the message as "Not delivered" with that reason and a retry (`RetryDelivery`). Refused after it lands (agent missing, bad folder, invalid invocation): the engine adds an error reply under it. Empty messages are refused in the composer (it checks the message as it would go out, so chips that write nothing don't count), the desktop host, and `QueueCommand`. A new chat's first message that fails to send comes back to that chat's composer with a notice. A user message stored with nothing in it shows as an "Empty message" bubble, so the reply under it reads right. Claude errors show the provider's own reason (for example "prompt is too long" becomes a context-window explanation) instead of a generic "invalid request" (`DIV-013`). |

---

## 2. Data Model, Sync & Persistence

| Feature | Status | Implementation / Paths | Comparison Notes |
| --- | --- | --- | --- |
| Local-first Loro CRDT session & registry docs | `Custom (Implemented)` | `crates/doc/`, `crates/sync/` (`DocsStore` in SQLite), `crates/engine/src/peer_mesh.rs` | Per-chat session doc (transcript + durable command queue) and workspace registry doc (spaces, chats index, devices, diff summaries) persisted locally in SQLite and synced peer-to-peer via HLC row digests + Loro VV binary deltas. |
| Single local workspace profile | `Custom (Implemented)` | `crates/engine/src/profile.rs`, `crates/engine/src/lib.rs` | Clean single `{data_dir}/profiles/local/` profile on boot; zero WorkOS or synced org profile gating (`DIV-002`). |
| Centralized Cloudflare DO sync (`ChatRoom`, `RegistryRoom`, `DeviceRoom`) | `Removed` | Deleted `edge/`, `crates/sync/src/{client,chat2,registry,session,relay}.rs`, `crates/rpc/src/device_room.rs`; replaced by `crates/peer/`, `crates/rpc/src/peer_link.rs`, `crates/engine/src/peer_mesh.rs` | Completely removed from Rust, desktop, and iOS; replaced by direct multi-route mTLS QUIC + TLS/TCP peer-to-peer transport (`DIV-002`, `DIV-003`). |

---

## 3. Remote Connectivity, Pairing & Multi-Device

| Feature | Status | Implementation / Paths | Comparison Notes |
| --- | --- | --- | --- |
| Headless daemon mode (`zeronium headless`) | `Inherited` | `apps/zeronium/`, `crates/cli/`, `crates/engine/` | Pure Rust engine runs detached without a desktop window; desktop app connects over localhost WebSocket IPC. |
| Direct P2P LAN & Tailscale remote transport | `Custom (Implemented)` | `crates/peer/` (incl. `mdns.rs`, `lan_pair.rs`), `crates/rpc/src/peer_link.rs`, `crates/engine/src/peer_mesh.rs`, `crates/engine/src/doc_host.rs`, `crates/engine/src/workspace_host.rs`, `crates/preview/`, `crates/client/src/live/peer.rs` | Unified direct mTLS QUIC (`quinn` + Ed25519 certs, 1200B Tailscale MTU clamping) + TLS 1.3 over TCP fallback (`TcpMux`) covering LAN IP, active RFC 6762 DNS-SD mDNS (`_zeronium._udp.local.`) with live `WatchNearbyPeers`, goodbye packets, and fingerprint-verified LAN route healing, Tailscale IP/MagicDNS, manual & user-removable learned routes (`suppressed_routes` + `ResetPeerRoutes` + active-route failover), parallel Happy-Eyeballs dialing, live RTT probing, and make-before-break route promotion (`DIV-003`). |
| Remote pairing & device onboarding | `Custom (Implemented)` | `crates/peer/src/{store,lan_pair,node}.rs`, `crates/engine/src/rpc.rs`, `apps/zeronium/src/peer_cli.rs`, `apps/zgx/src/peers.rs`, `apps/zgx/ui/screens/settings/devices.luau`, `apps/zgx/ui/screens/shell/lan_pairing_prompt.luau`, `crates/mobile/src/client_ffi/mod.rs`, `apps/ios/` | Interactive same-LAN 6-digit code pairing (`ALPN_PAIR_LAN` + RFC 9382 SPAKE2 `Ed25519Group` + global desktop code modal & desktop notifications) for desktop-to-desktop pairing without passing links, alongside single-use `zeronium://pair?v=1&...` URIs & QR codes for iOS (QR/link-only, no LAN pairing), remote networks, and CLI (`zeronium pair`). Desktop Settings → Devices hides advanced fingerprints/ports/IPs behind a clean three-dot menu (`Retry`, `Routes…` dialog with per-route `×` removal, red `Unpair` with confirmation) (`DIV-002`, `DIV-003`). |
| Direct P2P remote terminal link | `Custom (Implemented)` | `crates/term-link/src/remote.rs`, `crates/preview/src/service.rs`, `crates/engine/src/peer_mesh.rs` | Streams interactive PTYs directly over `StreamKind::Terminal` on the mTLS QUIC/TCP peer connection with zero-gap `after_seq` reconnection (no WebRTC signaling or `DeviceRoom` relay). |
| Remote workspace file browsing & diff sync | `Inherited` | `crates/engine/src/workspace_files.rs`, `diff_sync.rs` | Owning engine enforces path containment, symlink, and write-conflict checks for remote peer requests. |

---

## 4. Desktop UI (`apps/zgx`)

| Feature | Status | Implementation / Paths | Comparison Notes |
| --- | --- | --- | --- |
| GPU-rendered Rust host + hot-reloading Luau UI | `Inherited` | `apps/zgx/src/`, `apps/zgx/ui/` | Standalone Cargo workspace (`apps/zgx/Cargo.toml`) pinned to `zgx`; talks to `zeronium-engine` over localhost WS IPC. |
| Multi-pane split chats & spaces sidebar | `Inherited` | `apps/zgx/ui/app.luau`, `apps/zgx/ui/screens/`, `apps/zgx/ui/ds/` | Up to 6 side-by-side panes (Zeronium v3 default) or single-page (Zeronium v2); companion panel (files, git, terminals, browser, previews). Sidebar project grouping is customized below. |
| One environment per project (desktop & iOS) | `Custom (Implemented)` | `apps/zgx/ui/screens/shell/{sidebar,palette}.luau`, `apps/zgx/ui/ds/{sidebar,session_row,panel_home}.luau`, `apps/zgx/ui/screens/panel/home.luau`, `apps/zgx/ui/templates/zeronium-v2/ds/sidebar.luau`, `crates/client/src/workspace/view.rs`, `crates/proto/src/view.rs` | Every project is exactly one space (one device's folder): clones of a repository on other devices or folders stay separate projects (they still share the repository's default name, icon, and color), so a project never shows device sub-groups. A project on another device is tagged with that device's name (sidebar, panel, and the palette's "New chat in…"), and its `+` starts the chat there. A project named like one in use on another device stays listed even before it has chats of its own. Projectless chats are grouped per device (this device's `Chats`, then a `Chats` tagged for each other device). Organize offers By project (default), By device, or None; with both on, devices contain projects, never the reverse. A saved `project>device` setting reads as By project. On iOS, the mobile core gives every space its own group (`group_key` = space id), named with its device when another device has a project of the same name (`DIV-009`). |
| Templates, plugins & theme system | `Inherited` | `apps/zgx/ui/templates/`, `apps/zgx/plugins-builtin/`, `crates/theme/` | Hot-swappable UI templates, Luau plugins (`git`, `github`, `parallax-scenes`) with capability grants (`crates/plugin-guard`), VS Code theme import + contrast hardening + frosted/opaque surfaces. The `github` plugin has no sidebar "Pull requests" board page. It keeps per-session PR badges, cards, notices, and the PR viewer tab (`DIV-012`). |
| Rich transcript rendering | `Inherited` | `crates/markdown/`, `crates/syntax/`, `crates/zatex/`, `crates/visual/`, `crates/visual-gpu/` | Incremental streaming markdown, tree-sitter syntax highlighting, LaTeX math, Mermaid diagrams, sandboxed Luau visuals & 3D GPU scenes. |
| Interactive composer questions & custom answers | `Custom (Implemented)` | `crates/proto/src/agent.rs`, `apps/zgx/src/chat.rs`, `apps/zgx/ui/ds/composer_ask.luau`, `apps/zgx/ui/ds/composer.luau`, `apps/ios/Zeronium/Composer/QuestionPanel.swift` | Interactive single/multi-select and free-text forms in the composer with option descriptions (`optionDescriptions`), `prefill`, 1-click/1-key single-select auto-advance, custom-text override (single-select) and composition (multi-select), multi-page Back/Next, and dismiss (`DIV-008`). |
| Headless offscreen UI snapshots & layout overlap verification | `Custom (Implemented)` | `scripts/ui-snap.sh`, `apps/zgx/src/audit_shots.rs`, `apps/zgx/ui/devices_fixture.luau` | Renders offscreen 2× Retina PNGs of ZGX screens via native GPU renderer without a window, engine, or Docker, and runs automated flex sibling overlap checks (`AUDIT_CHECK_LAYOUT` / `AUDIT_STRICT_LAYOUT`) across dark/light themes and presets (`devices`, `question`, custom `--spec`) (`DIV-001`, `DIV-003`). |
| Custom `zeronium` visual tweaks & UI elements | `Planned` | `apps/zgx/ui/`, `apps/zgx/src/`, `crates/theme/`, `assets/` | Fork-specific UI/UX customizations protected across upstream UI updates and `zgx` pin bumps (`DIV-004`). |

---

## 5. Workspace, Git, Terminals & Previews

| Feature | Status | Implementation / Paths | Comparison Notes |
| --- | --- | --- | --- |
| Git repos, managed worktrees & checkout diffs | `Inherited` | `crates/engine/src/repos.rs`, `source_control.rs` | Managed worktrees under `~/.zeronium/worktrees`, filesystem watchers, bounded 3 MiB checkout diff summaries. |
| Fast workspace search | `Inherited` | `crates/engine/src/workspace_search.rs` | Workspace file/content search (`fff-search`). |
| Session-scoped PTY terminals | `Inherited` | `crates/term/`, `crates/engine/src/terminals/`, `apps/zgx/src/terminal.rs` | `portable-pty` with 1 MB replay buffer, detach ≠ close; Ghostty rendering on macOS, built-in zgx renderer on Linux/Windows. |
| Embedded companion browser | `Inherited` | `apps/zgx/` (`ui.webview`) | Native webviews (WKWebView on macOS, WebView2 on Windows, WebKitGTK 4.1 on Linux). |
| Local & remote dev-server previews | `Custom (Implemented)` | `crates/preview/`, `crates/preview-label/`, `crates/engine/src/peer_mesh.rs` | Local dev-server discovery and proxying; remote previews replicate over `Ctrl::PreviewCatalog` and tunnel directly over `StreamKind::Preview` mTLS QUIC/TCP (`DIV-002`, `DIV-003`). |
| Voice dictation & audio stack | `Inherited` | `crates/voice/`, `crates/voice-session/`, `crates/voice-media/`, `crates/audio/` | Optional on-device Parakeet v3 speech-to-text dictation and WebRTC AEC3 audio stack. |
| Desktop notifications & deep links | `Inherited` | `crates/notify/`, `crates/engine/src/desktop_notify.rs`, `apps/zgx/src/links.rs` | Engine-owned notifications (`zeronium://notification/...`) that work even when the desktop window is closed. |

---

## 6. Mobile Clients

| Feature | Status | Implementation / Paths | Comparison Notes |
| --- | --- | --- | --- |
| Shared Rust mobile core + native iOS app | `Custom (Implemented)` | `crates/client/src/live/peer.rs`, `crates/mobile/src/client_ffi/`, `apps/ios/CoreFFI/`, `apps/ios/Zeronium/` | UniFFI Rust core & regenerated Swift bindings boot native iOS directly into `Credentials::Peer` mTLS QUIC/TCP (`ClientPeerMesh` + `LinkCache::from_peer_node` + direct `term-link` PTYs + `StreamKind::Blob` + `StreamKind::Preview`) with `zeronium://pair` deep links and Settings pairing/route UI (`DIV-003`). |
| Removed devices' chats hidden on iOS | `Custom (Implemented)` | `crates/client/src/workspace/view.rs` | When a device is removed or unpaired, its chats and projects drop out of the phone's lists, archive, and search, instead of opening to "This chat lives on another device". Nothing is deleted, so pairing the device again brings them back. Chats on a paired device that is only offline are still listed (`DIV-011`). |
| TestFlight distribution | `Custom (Implemented)` | `apps/ios/Zeronium.xcodeproj/`, `scripts/ios/release-testflight.sh`, `.github/workflows/testflight.yml` | Fork-owned signing and bundle IDs. Local releases and GitHub Actions share build numbering, cloud signing, upload and processing verification. The workflow runs on iOS release tags or manual dispatch (`DIV-010`). |
| Android app (`apps/android`) | `Removed` | Deleted `apps/android/`, `scripts/android/`, `.github/workflows/android.yml`, `crates/mobile/uniffi.toml` | `zeronium` targets iOS and desktop/server only (`DIV-007`). |

---

## 7. Auth, Cloud, Updates & Telemetry

| Feature | Status | Implementation / Paths | Comparison Notes |
| --- | --- | --- | --- |
| Centralized WorkOS login, Zeron Cloud sandboxes, `edge/vault`, SaaS web apps, Cloudflare R2 / WebRTC signaling | `Removed` | Deleted `edge/`, `apps/{admin-web,card-web,landing,www-redirect}/`, `infra/ci-cache/`, `crates/engine/src/{auth,cloud_client,hosted_models,model_publish,runner_auth,vault,device_room,preview_room,chat_room,registry_room}.rs`, `crates/rpc/src/device_room.rs`, `crates/client/src/{auth,live/relay}.rs`, `apps/zgx/src/{auth,cloud,github}.rs`, `apps/zgx/ui/{account/auth,account/cloud,screens/settings/cloud,screens/settings/account,screens/settings/members,screens/chat/cloud_*}.luau`, `apps/ios/Zeronium/{Cloud/CloudStore,Cloud/CloudRoutes,Cloud/CloudSettingsViewController,Cloud/BillingViewController,Cloud/CloudRepoPickerViewController,Cloud/GitHubConnectViewController,Shell/SignInViewController,App/PushNotifications}.swift` | Completely deleted across root workspace, desktop, iOS, packaging, and CI — zero WorkOS, Cloud sandbox, Cloudflare DO/R2, Vault, or APNs code remains (`DIV-002`). |
| Upstream `zeron.sh` / `zeronium.sh` self-updater & crash/error telemetry | `Removed` | Deleted `crates/update/`, `crates/cli/src/update_cli.rs`, `crates/engine/src/{wake_update,update_trial}.rs`, `apps/zeronium/src/crash.rs`, `crates/client/src/crash.rs`, `apps/zgx/src/{errors,windows_install}.rs`, `scripts/e2e-smoke.sh`; removed error capture & self-update UI/CLI/CI (`zeronium-update.json`, R2 release upload, compatibility feed polling) | Completely deleted — zero self-update HTTP checks, zero remote compatibility feed polling, and zero crash/error telemetry uploads (`DIV-005`). Local agent CLI updates and local dev engine rebuild checks remain. |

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

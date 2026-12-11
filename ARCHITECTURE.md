# Zeronium — Architecture

Zeronium is a local-first, direct peer-to-peer multi-device controller for coding agents (Claude Code, Codex, Cursor, OpenCode, Devin, Grok, Hermes, fx, Pi, Antigravity, Muse Code). Everything is written in **Rust**, with a **[zgx](https://zgx.zeron.sh)** desktop UI (native Rust host + hot-reloading Luau interface) and a native **iOS** mobile client sharing a Rust core. There is no centralized edge server, account system, Cloud sandbox service, crash telemetry, or self-updater.

**Core pillars:**
- **Local-first with direct P2P CRDT sync:** sessions and workspace metadata are Loro CRDT documents persisted locally in SQLite (`{data_dir}/profiles/local/`). Paired devices sync directly peer-to-peer over mTLS QUIC + TLS-over-TCP fallback (`crates/peer`, `crates/engine/src/peer_mesh.rs`) across LAN, mDNS, and Tailscale; unpaired engines never open external sync connections.
- **Zero central backend:** all centralized WorkOS login, Cloudflare Workers/Durable Objects/R2 sync, Vault, Cloud sandboxes, crash/error telemetry, and upstream self-updaters have been completely removed. See [`docs/zeronium/differences.md`](docs/zeronium/differences.md).
- **ZGX desktop app (`apps/zgx`):** the desktop app for macOS (Apple silicon, macOS 13+), Linux, and Windows is built on `zgx` — a GPU-rendered Rust host running a hot-reloading Luau UI (`apps/zgx/ui/`) with first-class templates, signed plugins, and separated themes.
- **Headed or headless:** the desktop app talks to a detached background `zeronium-engine` process over localhost IPC; Linux servers run the same engine headless (`zeronium headless`).

## 1. Topology

```
zgx UI (Rust + Luau) ─ localhost IPC ─ engine A ══ mTLS QUIC / TLS-TCP (crates/peer) ══ engine B ─ IPC ─ zgx UI
                                           │          direct LAN / mDNS / Tailscale P2P          │
                                           └─────────────── iOS (UIKit) ── crates/mobile ────────┘
```

- **Engine (`crates/engine`, binary `zeronium-engine`):** pure Rust daemon that runs coding agents, owns local agent credentials, terminals, repos/worktrees, checkout-diff sync, local & P2P previews, plugin verification/services, MCP tools, direct P2P peer mesh, and Loro doc hosting. Fully functional headless.
- **Desktop UI (`apps/zgx`, packaged as `zeronium`):** zgx viewport rendering engine state over local WebSocket IPC (`127.0.0.1`). Does not link the engine. Organized around **spaces** (device + folder pairs; each one is its own sidebar project, one environment per project — see `docs/zeronium/differences.md` `DIV-009`) with multi-pane split chats (up to 6 side-by-side in the default **Zeronium v3** template, or single-page in **Zeronium v2**), a session companion panel (files, git changes, terminals, browser, previews), customizable templates, signed plugins, and data-only themes.
- **Mobile client (`apps/ios`):** peer device over direct mTLS QUIC/TCP built on the shared Rust mobile core (`crates/mobile`, UniFFI). No agent runs on the phone; Rust handles P2P sync, markdown/text layout, virtualization, and terminal emulation while Swift (UIKit) paints and handles gestures.

### Headed / headless
Packaged releases ship the ZGX app binary (`zeronium`) alongside the engine helper (`zeronium-engine`, built from `apps/zeronium`):

- **CLI dispatch (`crates/cli`):** `zeronium` handles `--version`, `daemon`, and help directly, and delegates engine subcommands (`headless`, `pair`, `peer`, `status`, `plugin`, `template`, etc.) to the bundled engine helper beside it (`zeronium_cli::Engines::Helper`): `Zeronium Engine` inside `Zeronium.app/Contents/MacOS/` on macOS, `zeronium-engine` beside `zeronium` on Linux, and `beta/<version>/engine/zeronium.exe` on Windows. The standalone `apps/zeronium` `zeronium` binary links the engine in-process (`Engines::InProcess`) for headless CLI usage and opens no window.
- **Windowed launch (`apps/zgx/src/engine/manager.rs`, `crates/launch`):** if an engine is already listening on the IPC port (`27654` / `~/.zeronium` in release builds; `27871` / `~/.zeronium-staging` in dev builds by default), `zeronium` connects to it. Otherwise it spawns the background engine detached (own session/process group, no inherited pipes) so on macOS privacy permissions stay attributed to the app and no background-item approval is needed. Closing or quitting the app leaves the engine and all running sessions alive. The app reconnects if the connection drops, and the engine exits once idle if its app is moved to the Trash or uninstalled, rotating its log to `.old` past 64 MB.
- **Provider CLI updates (`crates/engine/src/harness_updates.rs`):** user-triggered local agent CLI updates (using built-in compatibility metadata, with zero remote release-feed polling) run under live chats where the installer keeps old files, or wait until idle otherwise.
- **Desktop notifications** are the engine's (`desktop_notify.rs`, advertised as `desktop-notifications-v1`): finished runs, questions, failures, connection loss, and agent updates keep arriving with the app closed. Preferences come from the app's settings; "only in the background" uses window focus the app reports (`SetViewportFocus`), and clicking a banner opens the chat via `zeronium://notification/…` (`apps/zgx/src/links.rs`). The app plays chimes using the same baselines.
- **`zeronium headless`** — engine only. A clean installation immediately serves its local profile over localhost IPC and accepts direct mTLS P2P connections from paired devices (`zeronium pair` / `zeronium peer add`). A VPS can run this while a laptop's UI or phone drives it.

### Local-first profile & P2P trust boundary

Zeronium boots directly into a single local workspace profile stored under `{data_dir}/profiles/local/` (SQLite stores, run journals, and `{data_dir}/profiles/local/uploads/`). Local identity lives in `{data_dir}/local-profile.json` and is stable across restarts.

Device identity and machine resources live under the common data directory: `device-id`, peer pairing store (`peers.json` + Ed25519 TLS identity), repository registration, managed worktrees, agent credentials/accounts, plugins/templates/themes, and UI settings.

##### Remote workspace file trust boundary

Explicitly paired devices (via one-time `zeronium://pair?v=1&...` URI / QR code with pinned Ed25519 certificate verification) are trusted peers for remote workspace control. A peer may send workspace file requests over the mTLS P2P link to the device that owns a checkout; the owning engine resolves the target and enforces workspace-relative path, containment, symlink, and write-conflict checks before touching its filesystem.

Ignored-file visibility is not an authorization boundary. A remote peer may request ignored entries and then read or write them, including potentially sensitive files such as `.env`, when `includeIgnored` is enabled. `.git` remains unavailable regardless of that option. Zeronium intentionally does not maintain a filename denylist because it would be incomplete and could imply a security guarantee it cannot provide.

## 2. Data model — all Loro

Two persistent doc kinds, stored locally in SQLite (`DocsStore`) and synchronized directly peer-to-peer over mTLS QUIC / TLS-over-TCP (`crates/engine/src/peer_mesh.rs`):

1. **Session doc** (per chat) — the transcript + durable command queue (`crates/doc`): `meta` map, `messages` list (parts as list-of-maps with **LoroText bodies** — the measured 1.03× oplog shape; never LWW value rewrites), `commands` list with ledger rules 1–3 (append-only per-device entries; host-only outcomes; dedupe/TTL/supersede evaluation). Continuation splitting at 256 KB, render-only tool parts (full inputs stay in the host's local run journal), tail/diff sidecars. Constants: `STREAM_COMMIT_MS=120`, compaction at 8 MB, retain 30 d, tail 64.

2. **Workspace registry doc** (per profile) — the `registry1` snapshot stores spaces (`id`, `deviceId`, `path`, `name?`, `gitDetected`, `checkoutId`, `repositoryId`), the chats index (`id`, `deviceId`, `title`, `archived`, `cwd`, `branch`, `checkoutId`, `spaceId`, `lastSeenAt`, `lastMessagePreview/At`, `config`), devices, session-status rows, and checkout-diff summary pointers. A space is a device+folder pair in the local profile; the owning device's `SpacesSync` stamps git presence so branch pickers and the diff sidebar can gate without another RPC, plus a repository identity (the trunk's root commit, so renames, transfers, and remote spellings don't split a repository; a shallow or empty history falls back to the normalized origin remote, then a device-scoped common-git-dir hash) that clones of one repository share for their default name, icon, and color (the sidebar still lists each clone as a project of its own).

   Writer discipline: each device writes its own device and session-status rows, rows for chats it hosts, and git stamps for spaces it owns. Creates, renames, archives, and seen marks are LWW sets accepted from any paired peer. `deleteSpace` tombstones the space and every chat/session row in it in one commit. Presence is exchanged directly between connected peers.

   *Why one registry and not N tiny docs:* the sidebar needs one subscription for the whole list (grouping, resort animations, unseen markers). Its rows contain indexes rather than transcripts, so one local snapshot and, when enabled, one room connection remain bounded and cheap.

3. **Mirror layer (`crates/doc`)** — typed Rust structs over Loro with incremental application of `doc.subscribe` diffs into cached state (avoiding O(transcript) re-hydration per change) and per-entry change deltas streamed over `WatchDocMessages`.

### Command plane
Send/steer/interrupt/respondInput are durable command entries in the session doc (`QueueCommand`), executed by the chat's **host** device (executor gated on chat ownership; mark-processed BEFORE execute; steer with no live run dispatches as the next turn). Offline sends queue in the doc.

## 3. Repository & Cargo workspaces

Zeronium uses **two Cargo workspaces** so `apps/zgx` can carry zgx's `[patch.crates-io]` (`winit`, `wgpu-hal`, `accesskit_*`) without affecting the root workspace (the engine, shared crates, and mobile core):

```
zeronium/
  Cargo.toml                       # root workspace (engine, CLI, shared crates, mobile core)
  assets/                          # shared fonts, icons, file icons, sounds
  apps/
    zgx/                           # DESKTOP APP (standalone Cargo workspace)
      Cargo.toml                   # zeronium-zgx binary; links UI-free shared crates, no engine
      src/                         # Rust host: windows, IPC, engine manager, bridges, plugins/templates
      ui/                          # hot-reloading Luau UI: app.luau, gallery.luau, ds/, screens/, locales/
      plugins-builtin/             # built-in plugins: git, github, parallax-scenes
      plugins-dev/                 # example plugins
      docs/                        # composer, plugins, templates, themes, i18n specs
    zeronium/                      # `zeronium-engine` binary + headless CLI `zeronium` binary (no window)
    ios/                           # iOS app (Swift / UIKit, links crates/mobile via UniFFI)
  crates/
    proto/          zeronium-proto    # wire types, RPC envelopes, capabilities, pure shared view derivations
    doc/            zeronium-doc      # session-doc + workspace-registry schemas, mirror layer, continuations, ledger
    sync/           zeronium-sync     # SQLite DocsStore for local Loro docs and registry persistence
    peer/           zeronium-peer     # mTLS QUIC + TLS-over-TCP P2P transport, mDNS, pairing URIs/QR
    harness/        zeronium-harness  # Harness trait + native/ACP drivers for 11 agents + mock
    engine/         zeronium-engine   # sessions engine, doc host, repos/diffs, terminals, plugin host, peer mesh
    rpc/            zeronium-rpc      # typed req/resp/stream over WS + in-memory + direct P2P links
    cli/            zeronium-cli      # shared CLI parser & dispatch (`Engines::Helper` in zgx, `Engines::InProcess` in apps/zeronium)
    launch/         zeronium-launch   # detached engine spawning and bundle/helper resolution
    notify/         zeronium-notify   # desktop notification formatting & `zeronium://` link payloads
    mcp/            zeronium-mcp      # Zeronium's MCP server (chats, devices, plugins, templates, themes, visuals, commands)
    plugin-guard/   zeronium-plugin-guard  # shared plugin path, program, and network guardrails
    theme/          zeronium-theme    # source-neutral theme catalog, VS Code compiler, contrast hardening
    preview/        zeronium-preview  # local dev-server discovery, proxying, and direct P2P preview tunnels
    preview-label/  zeronium-preview-label # preview process labeling & command redaction
    term/           zeronium-term     # renderer-free alacritty_terminal state machine + echo predictor
    term-link/      zeronium-term-link # direct P2P terminal streaming over mTLS QUIC/TCP
    syntax/         zeronium-syntax   # tree-sitter syntax highlighting
    markdown/       zeronium-markdown # markdown parsing/layout shared with mobile
    text/           zeronium-text     # analytic text measurement and line layout (rustybuzz)
    zatex/          zatex          # OpenType MATH-table LaTeX layout engine
    visual/         zeronium-visual   # sandboxed Luau runtime for agent `show_visual` scripts
    visual-gpu/     zeronium-visual-gpu # offscreen wgpu renderer for agent visual shaders & 3D scenes
    voice/          zeronium-voice    # desktop-local optional Parakeet v3 speech-to-text dictation
    voice-session/  zeronium-voice-session # voice call session state & protocol
    voice-media/    zeronium-voice-media   # voice media transport
    audio/          zeronium-audio    # WebRTC AEC3 audio stack
    orb/            zeronium-orb      # renderer-free thinking-orb animation geometry
    veil/           zeronium-veil     # renderer-free streaming fade-in veil
    client/         zeronium-client   # high-level P2P sync client shared by mobile
    mobile/         zeronium-mobile   # UniFFI library for iOS
    mobile-bindgen/ zeronium-mobile-bindgen # UniFFI Swift binding generator
  dist/                            # platform icons, Info.plist, entitlements, Windows installer (.iss/.rc), .desktop
  scripts/                         # packaging, CI planner/admission/reuse, smoke rigs, profiling
  docs/                            # design docs, references, performance notes, research records
```

## 4. Desktop UI (`apps/zgx`)

Detailed developer guide: [`apps/zgx/README.md`](apps/zgx/README.md).

- **Host + Luau split:** the Rust host (`apps/zgx/src/`) creates windows, registers fonts, manages the engine (`src/engine/manager.rs`), speaks local WebSocket IPC (`src/engine/rpc.rs`), handles files/git/terminals/previews/visuals/dictation/appshots/peers, and runs the plugin/template runtime. The UI (`apps/zgx/ui/`) is written in strict-mode Luau and hot-reloads in place on save while preserving state. Packaged builds ship `ui/` and `plugins-builtin/` alongside the binary (`Contents/Resources/` on macOS, beside `zeronium` on Linux, `beta/<version>/` on Windows).
- **Design system & reactivity (`apps/zgx/ui/ds/`):** token-driven components built with `ui.variants` (`themes/zeronium-dark.json`, `themes/zeronium-light.json`, `tokens.luau`) and enforced by `ui.theme.strict("warn")` (`ZGX_DESIGN_LINT=error`). Data updates in place through keyed `ui.each` and live functions/states rather than rebuilding subtrees, and the host publishes per-entry list updates so streaming touches only the active part. `cargo run --release -- gallery` runs the interactive component workbench in light and dark mode side by side.
- **Templates (`apps/zgx/docs/templates.md`):** whole-interface overrides stored in `<data>/templates/<id>/`. The main window runs from `<data>/templates/.live/` — Zeronium's own `ui/` with the active template overlaid — reloading changed files in place. Ships with **Zeronium v3** (`zeronium`, default: rounded inset cards and split chats up to 6 side by side) and **Zeronium v2** (`zeronium-v2`, built-in classic single-page layout). Per-file errors fall back to Zeronium's copy; templates created or modified via agents run as restricted **previews** until explicitly kept in Zeronium's own consent window; safe mode (`--zeronium-template`, holding Option at launch, or View → Use Zeronium v3) always restores Zeronium's own UI.
- **Plugins (`apps/zgx/docs/plugins.md`, `apps/zgx/plugins-dev/README.md`):** folders in `<data>/plugins/<id>/` with `zeronium-plugin.json` and `init.luau` (plus optional headless `service.luau` run by the engine). The engine verifies local Ed25519 keys, tracks user consent, and publishes immutable snapshots (`WatchPlugins`). The app loads only those snapshots with explicit zgx capability grants (`src/plugins/grants.rs`), scoped read records (`src/plugins/records.rs`), an isolated consent window (`ui/consent.luau`), per-plugin SQLite (`zeronium.db`), cross-device plugin messaging, and agent MCP tools. Ships with built-in plugins in `apps/zgx/plugins-builtin/` (`git`, `github`, `parallax-scenes`).
- **Themes (`apps/zgx/docs/themes.md`):** color palettes separated from templates, backed by `zeronium-theme::catalog`. Supports built-in families, template-provided `theme.luau`, imported VS Code color themes, independent light/dark choices (`theme-choice.json`), automatic contrast legibility checks, frosted/opaque surface preferences, and live restyling via agent MCP tools (`WatchThemes`).
- **Transcript & rich content (`apps/zgx/src/chat.rs`, `ui/ds/transcript.luau`):** virtualized transcript with block-level incremental markdown streaming (`append` frames write only to `chat.draft`, while completed/structural changes reconcile `chat.messages` in place), syntax highlighting, LaTeX math (`zatex` with bundled OpenType math fonts), Mermaid diagrams (`mermaid-rs-renderer` + `usvg`/`resvg`), sandboxed Luau agent visuals and 3D scenes (`zeronium-visual`, `zeronium-visual-gpu`, `zgx-script`'s `scene3d`), and owner-targeted image attachments with lightbox.
- **Composer (`apps/zgx/docs/composer.md`):** send/queue/steer/stop flow, per-chat drafts and image attachments, `@` file/workspace mentions, interactive question/approval panel, harness/model/effort/access pickers, optional on-device dictation (`zeronium-voice` Parakeet v3), and macOS Appshots capture (`src/appshots/`).
- **Terminals & embedded browser:**
  - **Terminals (`apps/zgx/src/terminal.rs`):** `ui.terminal` backed by `zeronium-zgx terminal-bridge`, which bridges zgx's local PTY to the engine's session-scoped PTY (local or remote over direct mTLS P2P `zeronium-term-link`). On macOS, `zgx-desktop`'s `ghostty` feature renders terminals with Ghostty (built via Zig 0.16); Linux and Windows use zgx's built-in terminal renderer.
  - **Browser (`ui.webview`):** native webviews in the companion panel — WKWebView on macOS, WebView2 on Windows (`zgx-desktop` `webview2` feature), and WebKitGTK 4.1 on Linux (`zgx-desktop` `webkitgtk` feature, loaded at runtime with `WEBKIT_DMABUF_RENDERER_FORCE_SHM=1`).
- **Localization (`apps/zgx/docs/i18n.md`):** ICU MessageFormat via `zgx-script`'s `i18n` feature (`ui/locales/en.json`, `zh-Hans.json`).

## 5. Mobile client (`apps/ios`, `crates/mobile`)

See [`apps/ios/README.md`](apps/ios/README.md) and [`docs/mobile-rewrite.md`](docs/mobile-rewrite.md).

- iOS (Swift / UIKit) links the UniFFI library (`zeronium-mobile` over `zeronium-client`).
- Rust owns direct P2P sync, incremental session-doc projection, markdown parsing (`zeronium-markdown`), analytic text measurement (`zeronium-text`), prefix-sum virtualization, display lists, and terminal emulation (`zeronium-term` + `zeronium-term-link`); Swift paints, scrolls, and handles gestures.
- Phones act as paired peer devices on the mesh: they browse spaces/sessions, stream transcripts, queue runs/steers/answers into the session doc, inspect subagents and side chats, and attach to host terminals.

## 6. Engine (`crates/engine`, `crates/harness`, `crates/mcp`)

Engine async runtime is **tokio** throughout:

- **Sessions engine:** per-session broadcast hub, on-disk run journal (resumable `seq` replay, crash recovery with `aborted` stamps), persistent steerable sessions (steering mailbox at step/turn boundaries, background subagent/process tracking, stall/idle handling).
- **Doc host:** per-chat handle synced directly over `peer_mesh`, streamed assistant writes at 120 ms commits, host-only command draining with mark-before-execute idempotence in SQLite (`docs.sqlite`), diff sidecar publishing, nudge-driven cold opens.
- **Harnesses (`crates/harness`):** one `Harness` trait over native and ACP drivers plus `MockHarness`:
  - **Native drivers:** Claude Code (`claude` stream-json), Codex (`codex app-server` JSON-RPC), Cursor (pinned `@cursor/sdk` shim), OpenCode (`opencode serve` HTTP/SSE), Pi (JSONL RPC), Muse Code (`muse serve` MSP JSON-RPC).
  - **Shared ACP driver (`AcpHarness`):** Devin (`devin acp`), Grok (`grok agent stdio`), Hermes (`hermes acp`), fx (`fx acp`), Antigravity (`agy_acp_server`).
  - Explicit user-triggered CLI installation (`crates/harness/README.md`).
- **Repos, worktrees & diffs:** `git` subprocess operations, managed worktrees under `~/.zeronium/worktrees`, filesystem watchers (`notify`) + periodic repair, bounded checkout diffs (3 MiB cap, sha256) published to workspace registry summaries and diff sidecars, workspace search via `fff-search`.
- **Terminals (`crates/engine/src/terminals/`):** `portable-pty` sessions (1 MB replay buffer, detach ≠ close, Job Objects on Windows), plus direct mTLS P2P streaming (`zeronium-term-link`) for remote terminals with zero-gap `after_seq` reconnection.
- **Plugin host & MCP server:** local Ed25519 signature verification, snapshot staging, headless plugin services (`service.luau`), guardrails (`zeronium-plugin-guard`), and Zeronium's MCP server (`crates/mcp`) exposing chat, device, plugin, template, theme, visual, and command tools to agents.
- **Agent accounts:** multi-account credential-slot management, usage/rate-limit probes, and provider OAuth flows (local to the user's machine).
- **Local & P2P previews (`crates/preview`):** automatic discovery of local dev servers and direct P2P preview tunnels over `StreamKind::Preview`.

## 7. Deliberate design decisions

- **No centralized cloud, telemetry, or self-updater:** all multi-device RPC, CRDT sync, blob transfer, remote terminals, and dev-server previews run directly peer-to-peer over mTLS QUIC / TLS-over-TCP (`crates/peer`).
- **No CRDT-synced token-usage display:** profile heatmaps, lifetime stats, and per-message token columns are excluded (poor fit for CRDTs). Rate-limit meters on agent accounts and live context-window usage are kept separately.
- **Two Cargo workspaces:** `apps/zgx` stays outside the root Cargo workspace so zgx's upstream crate patches (`winit`, `wgpu-hal`, `accesskit_*`) stay isolated from the engine and mobile core, while still depending on shared UI-free root crates by path.
- **Compatibility across versions:** devices update independently, so wire/document fields (`zeronium-proto`, `zeronium-doc`) stay additive (`#[serde(default)]`) and cross-device features gate on `zeronium_proto::capabilities`.


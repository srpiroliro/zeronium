# Zeronium Fork Divergence Registry

This is a **living document** governing how `srpiroliro/zeronium` intentionally diverges from upstream `zeronsh/zeron`.
Every upstream sync MUST cross-check incoming changes against **both** this registry and live fork commits (`merge-base..HEAD`).

## Core Fork Principles

1. **Fork-First Priority**: When upstream conflicts with `zeronium`, `zeronium`'s design and features take priority.
2. **Zero Centralized Account Lock-In**: `zeronium` must work fully without creating an account on Zeron's servers, without WorkOS login, and without Cloudflare Workers / Durable Objects relays.
3. **Uniform Peer-to-Peer Remote Model (LAN & Tailscale)**: Remote machine connectivity replaces Zeron's centralized relay with direct peer-to-peer connections (via SSH, direct WebSocket/TLS, or custom peer transport). **LAN and Tailscale are treated identically** — the same transport protocol and configuration model, differing only in peer address (LAN IP/mDNS hostname vs. Tailscale IP/MagicDNS URL).
4. **Explicit Approval on Critical Changes**: Any upstream change with high blast radius, architectural impact, or conflict with a fork divergence requires explicit human approval before integration.

---

## Subsystem Zone Map

Use these zones during Phase 1 triage to classify risk and default dispositions. Always inspect actual diffs before finalizing a disposition.

### Zone 1 — Centralized Account, Cloud, Edge & SaaS Web (REMOVE / REPLACE)
*Default disposition: `SKIP` (unless a commit also bundles an unrelated core fix that must be cherry-picked/extracted).*

- **Cloudflare Edge & Vault**: `edge/`, `edge/vault/` (`ChatRoom`, `DeviceRoom`, `RegistryRoom`, `PreviewRoom`, `CloudAccount` DOs, Workflows, R2 storage, WorkOS `/auth/*`, Stripe billing, `zeron-vault`)
- **Zeron SaaS Web Apps**: `apps/admin-web/`, `apps/card-web/`, `apps/landing/`, `apps/www-redirect/`
- **Zeron Cloud Rust & UI Modules**:
  - `crates/engine/src/cloud_accounts.rs`, `crates/engine/src/cloud_client.rs`, `crates/engine/src/cloud_disk.rs`, `crates/engine/src/hosted_models.rs`, `crates/engine/src/hosted_models_tests.rs`
  - `crates/proto/src/cloud.rs`
  - `crates/client/src/cloud.rs`, `crates/client/src/cloud_stage.rs`
  - `apps/zgx/src/cloud.rs`, `apps/zgx/ui/cloud_stub.luau`, `apps/zgx/ui/account/cloud.luau`, `apps/zgx/ui/account/billing.luau`
  - `scripts/cloud-dev.sh`, `docs/design/cloud-device.md`, `docs/design/cloud-attachments.md`
- **Centralized Account / WorkOS Auth & Cloud Onboarding**:
  - `crates/engine/src/auth.rs`, `crates/engine/src/sign_in_catalog.rs`
  - `apps/zgx/src/auth.rs`, `apps/zgx/ui/account/auth.luau`, `apps/zgx/ui/intro.luau`, `apps/zgx/ui/onboarding_order.luau`
  - `crates/client/src/auth.rs`
- **Upstream Distribution, Auto-Updater & Telemetry**:
  - `crates/update/`, `apps/zgx/src/engine_update.rs`, `.github/` release/deploy workflows targeting `zeron.sh` (reject anything that auto-downloads upstream binaries over `zeronium` or sends telemetry to `admin.zeron.sh`).

### Zone 2 — Remote Transport & Multi-Device Sync Boundary (REFACTORING TO P2P LAN/TAILSCALE)
*Default disposition: `HOLD-FOR-REVIEW` or `TAKE-WITH-ADAPTATION`.*

These modules sit directly on the seam where centralized relay/DO transport is being replaced by direct LAN/Tailscale P2P remote connectivity:

- **RPC & Remote Sockets**: `crates/rpc/` (especially `device_room.rs`, `ws.rs`, `server.rs`, `client.rs`, `ipc_auth.rs`)
- **CRDT Sync & Persistence**: `crates/sync/` (keep local SQLite `DocsStore` and Loro mechanics; watch for Cloudflare DO / WorkOS bearer assumptions in `chat_client.rs`, `chat_relay.rs`, `registry.rs`, `dial.rs`, `socket.rs`, `wake.rs`)
- **Loro Document Schemas**: `crates/doc/` (valuable local-first schema & mirror layer; review wire/schema changes carefully)
- **Wire Protocol & Capabilities**: `crates/proto/` (review additive wire changes carefully for cloud/account coupling)
- **Engine Remote & Profile Boundary**: `crates/engine/src/profile.rs`, `doc_host.rs`, `doc_host_delivery.rs`, `doc_host_attachments.rs`, `registry.rs`, `remote_terminals.rs`, `diff_sync.rs`, `uploads.rs`, `rpc.rs`, `lib.rs`
- **Direct P2P Terminal Transport**: `crates/term-link/` (high interest — direct P2P mechanics may be reusable/adaptable for LAN/Tailscale)
- **Local Previews**: `crates/preview/` (keep local dev-server discovery; reject `PreviewRoom` Cloudflare tunnel requirements)
- **Mobile & Shared Client**: `crates/client/`, `crates/mobile/`, `apps/ios/`, `apps/android/` (keep rendering/core fixes; adapt connectivity to P2P endpoints)

### Zone 3 — Visual, UI & UX Customizations (FORK-CUSTOMIZED)
*Default disposition: Inspect carefully -> `TAKE`, `TAKE-WITH-ADAPTATION`, or `HOLD-FOR-REVIEW`.*

- **Desktop Luau UI & Design System**: `apps/zgx/ui/` (`app.luau`, `ds/`, `screens/`, `themes/`, templates, locales)
- **Desktop Rust Host & Visuals**: `apps/zgx/src/` (windowing, layout, menus, custom visual elements)
- **Themes & Assets**: `crates/theme/`, `assets/`
- **External `zgx` Pin (`apps/zgx/Cargo.toml`)**: Upstream frequently bumps `https://github.com/zeronsh/zgx` revisions for scrolling/rendering fixes. Always verify whether the bump introduces breaking Luau API or layout changes affecting `zeronium`'s custom UI before accepting.

### Zone 4 — High-Value Core ADE Functionality (USUALLY WELCOME)
*Default disposition: `TAKE` (after checking diffs for hidden Zone 1/2 coupling).*

- **Agent Harnesses**: `crates/harness/` (Claude Code, Codex, Antigravity, Cursor, OpenCode, Pi, Devin, Grok, Hermes, fx, Muse, ACP drivers — core ADE value)
- **Local Sessions, Git, Search & Terminals**: `crates/engine/src/sessions.rs`, `runner.rs`, `run_journal.rs`, `repos.rs`, `source_control.rs`, `terminals.rs`, `workspace_files.rs`, `workspace_search.rs`, `mcp_servers/`, `agent_accounts.rs`, `model_catalogs.rs`, `desktop_notify.rs`
- **Rich Content, Visuals & Utilities**: `crates/mcp/`, `crates/markdown/`, `crates/syntax/`, `crates/text/`, `crates/zatex/`, `crates/visual/`, `crates/visual-gpu/`, `crates/term/`, `crates/voice/`, `crates/orb/`, `crates/veil/`, `crates/plugin-guard/`
- **Desktop Performance & Stability Fixes**: Non-auth, non-cloud crash/scroll/memory fixes in `apps/zgx/src/`

### Zone 5 — Fork Governance & Tooling (FORK-OWNED)
*Default disposition: `KEEP OURS` (never overwrite with upstream).*

- `.agents/skills/` and agent symlinks (`.claude/skills/`, `.codex/skills/`, `.cursor/skills/`, `.gemini/skills/`)
- `.gitignore` (removes upstream's `.agents`, `.claude`, and `CLAUDE.md` ignores so agent configs, docs, and skills are tracked in git)

---

## Active Divergences Ledger

Update this table whenever a planned divergence moves to `In Progress` / `Implemented`, or whenever a new custom feature is added to `zeronium`.

| ID | Area / Feature | Status | Owned / Impacted Paths | Fork Invariant | Upstream Conflict Policy |
| --- | --- | --- | --- | --- | --- |
| `DIV-001` | Multi-agent fork skills & git tracking | `Implemented` | `.gitignore`, `.agents/**`, `.claude/**`, `.codex/**`, `.cursor/**`, `.gemini/**`, `CLAUDE.md`, `AGENTS.md` | Repo does not ignore AI agent folders/docs (`.agents`, `.claude`, `CLAUDE.md` removed from `.gitignore`) and tracks shared skills in `.agents/skills/` with relative symlinks for Claude, Codex, Cursor, and Gemini/Antigravity. | Never let upstream re-add `.agents`, `.claude`, or `CLAUDE.md` to `.gitignore`; merge any other new upstream `.gitignore` entries cleanly alongside ours. |
| `DIV-002` | Remove centralized account / WorkOS / Cloud / Cloudflare Edge system | `Planned` | `edge/**`, `apps/admin-web/**`, `apps/card-web/**`, `apps/landing/**`, `apps/www-redirect/**`, `**/cloud*.rs`, `**/cloud*.luau`, `crates/engine/src/auth.rs`, `apps/zgx/src/auth.rs`, `apps/zgx/ui/account/auth.luau`, `apps/zgx/ui/account/billing.luau` | Users never need a Zeron account or Cloudflare edge backend to use local or remote features. | `SKIP` pure cloud/edge/account commits; strip or adapt cloud coupling when cherry-picking mixed commits. Never resurrect deleted cloud/edge modules. |
| `DIV-003` | Direct Peer-to-Peer LAN & Tailscale remote transport | `Planned` | `crates/rpc/**`, `crates/sync/**`, `crates/engine/src/profile.rs`, `crates/engine/src/doc_host.rs`, `crates/engine/src/registry.rs`, `crates/engine/src/remote_terminals.rs`, `crates/term-link/**` | Remote servers connect peer-to-peer without a central server; LAN and Tailscale share one unified endpoint/transport mechanism (differing only by IP/URL/hostname). | `HOLD-FOR-REVIEW` or `TAKE-WITH-ADAPTATION` on any upstream remote/sync change; never accept changes that hard-require `DeviceRoom`/`ChatRoom` DOs or WorkOS org IDs. |
| `DIV-004` | Custom visual tweaks & UI elements | `Planned` | `apps/zgx/ui/**`, `apps/zgx/src/**`, `crates/theme/**`, `assets/**` | Custom visual and UI elements added in `zeronium` must be preserved across upstream UI updates and `zgx` pin bumps. | Inspect diffs line-by-line; `TAKE-WITH-ADAPTATION` when upstream edits overlap customized components; `HOLD-FOR-REVIEW` on `zgx` rev bumps that affect customized APIs. |
| `DIV-005` | Disable upstream `zeron.sh` auto-updater & telemetry | `Planned` | `crates/update/**`, `apps/zgx/src/engine_update.rs`, `apps/zgx/src/errors.rs`, `.github/**` | `zeronium` must not auto-replace itself with upstream `zeron.sh` binaries or upload telemetry to `admin.zeron.sh`. | `SKIP` upstream release/telemetry plumbing; carefully review generic update-transaction fixes only if decoupled from upstream endpoints. |
| `DIV-006` | Full repository rename (`Zeron` -> `Zeronium`) | `Implemented` | Entire monorepo (`Cargo.toml`, `crates/**`, `apps/zeronium/**`, `apps/zgx/**`, `apps/ios/**`, `apps/android/**`, `edge/**`, `dist/**`, `scripts/**`, `.github/**`, `docs/**`, `README*.md`) | All product branding, crates (`zeronium-*`), binaries (`zeronium`, `zeronium-engine`, `zeronium-zgx`), env vars (`ZERONIUM_*`), data dir (`~/.zeronium`), URLs (`srpiroliro/zeronium`, `zeronium.sh`), bundle/package IDs (`sh.zeronium.*`), and UniFFI scaffolding (`zeronium_core`) use `Zeronium` while keeping external dependencies (`zeronsh/zgx`, `zgx.zeron.sh`) and historical legal attribution intact. | Translate incoming upstream `Zeron`/`zeron`/`ZERON`/`zeronsh/zeron` references to `Zeronium`/`zeronium`/`ZERONIUM`/`srpiroliro/zeronium` during cherry-picks/ports; never revert paths, crate names, bundle IDs, or repo URLs back to `Zeron`. |

---

## How to Add a New Divergence

When developing a new feature that modifies or contradicts upstream behavior:
1. Assign the next sequential ID (`DIV-006`, etc.).
2. Record its `Status` (`Planned`, `In Progress`, or `Implemented`), exact file paths/globs, the **Fork Invariant** that must never be broken, and the **Upstream Conflict Policy**.
3. If the divergence adds new permanently skipped directories or high-risk boundary paths, also update `ZONE_RULES` in [scripts/sync_inspect.py](../scripts/sync_inspect.py).

# Zeronium — Upstream Differences & Fork Invariants

This is the **canonical living ledger** of how `srpiroliro/zeronium` intentionally differs from upstream `zeronsh/zeron`.

Every feature change, cross-project comparison, and upstream sync consults this file so `zeronium`'s invariants are never accidentally weakened or overwritten. Automated upstream inspection (`.agents/skills/upstream-sync/scripts/sync_inspect.py`) parses the `## Active Divergences Ledger` table below directly.

See [README.md](./README.md) for core product principles and [features.md](./features.md) for the complete current app capability map.

---

## Active Divergences Ledger

Update this table whenever a planned divergence moves to `In Progress` / `Implemented`, or whenever a new custom feature or intentional upstream change is added to `zeronium`.

| ID | Area / Feature | Status | Owned / Impacted Paths | Fork Invariant | Upstream Conflict Policy |
| --- | --- | --- | --- | --- | --- |
| `DIV-001` | Canonical project context, multi-agent instructions & skills | `Implemented` | `.gitignore`, `AGENTS.md`, `CLAUDE.md`, `docs/zeronium/**`, `.agents/**`, `.claude/**`, `.codex/**`, `.cursor/**`, `.gemini/**` | Repo tracks `docs/zeronium/`, `AGENTS.md`, `CLAUDE.md`, and shared skills in `.agents/skills/` (with relative symlinks for Claude, Codex, Cursor, and Gemini/Antigravity) and does not ignore them in `.gitignore`. | Never let upstream re-add `.agents`, `.claude`, or `CLAUDE.md` to `.gitignore`, and never overwrite `docs/zeronium/` or `AGENTS.md`; merge any other new upstream `.gitignore` entries cleanly alongside ours. |
| `DIV-002` | Remove centralized account / WorkOS / Cloud / Cloudflare Edge system | `Implemented` | `edge/**`, `apps/admin-web/**`, `apps/card-web/**`, `apps/landing/**`, `apps/www-redirect/**`, `infra/ci-cache/**`, `.github/workflows/{ci,pr-ci}.yml`, `scripts/ci/{plan,reuse}.py`, `scripts/ci/{ghostty-cache,fetch-zgx-cli}.sh`, `crates/cli/src/env.rs`, `crates/engine/src/lib.rs`, `crates/engine/src/hosted_models.rs`, `crates/engine/src/cloud_client.rs`, `crates/engine/src/plugins/mod.rs`, `crates/client/src/auth.rs`, `apps/zgx/src/{auth,cloud,main}.rs`, `apps/zgx/src/engine/manager.rs`, `apps/zgx/ui/account/cloud.luau`, `apps/zgx/ui/screens/settings/{init,about}.luau`, `apps/ios/Zeron/Cloud/CloudStore.swift` | Users never need a Zeron account or Cloudflare edge backend to use local or remote features; clean single local profile on boot with zero outbound `edge.zeron.sh` requests. | `SKIP` pure cloud/edge/account commits; strip or adapt cloud coupling when cherry-picking mixed commits. Never resurrect deleted cloud/edge modules. |
| `DIV-003` | Direct Peer-to-Peer LAN & Tailscale remote transport | `Implemented` | `crates/peer/**`, `crates/doc/src/registry.rs`, `crates/rpc/src/{lib,peer_link,device_room}.rs`, `crates/preview/src/{proxy,service,discovery}.rs`, `crates/term-link/src/remote.rs`, `crates/engine/src/{peer_mesh,workspace_host,doc_host,lib,rpc}.rs`, `crates/engine/tests/peer_e2e.rs`, `crates/cli/src/lib.rs`, `apps/zeron/src/{peer_cli,engine_commands,lib}.rs`, `crates/client/src/{config,client,terminal,lib}.rs`, `crates/client/src/live/{mod,peer,relay}.rs`, `crates/client/src/session/mod.rs`, `crates/mobile/src/client_ffi/{mod,types}.rs`, `apps/ios/CoreFFI/**`, `apps/ios/Zeron/Core/Generated/zeron_core.swift`, `apps/ios/Zeron/App/{AppModel,SceneDelegate}.swift`, `apps/ios/Zeron/Shell/MoreViewController.swift`, `apps/zgx/src/peers.rs`, `apps/zgx/ui/account/peers.luau`, `apps/zgx/ui/screens/settings/devices.luau`, `apps/zgx/tests/peer_devices_ui.rs` | Remote devices connect directly peer-to-peer over mTLS QUIC + TLS/TCP fallback with multi-route Happy-Eyeballs failover (LAN, active RFC 6762 mDNS, Tailscale IP/MagicDNS, direct IP) without a central server; LAN and Tailscale share one unified endpoint/transport mechanism. | `HOLD-FOR-REVIEW` or `TAKE-WITH-ADAPTATION` on any upstream remote/sync change; never accept changes that hard-require `DeviceRoom`/`ChatRoom` DOs or WorkOS org IDs. |
| `DIV-004` | Custom visual tweaks & UI elements | `Planned` | `apps/zgx/ui/**`, `apps/zgx/src/**`, `crates/theme/**`, `assets/**` | Custom visual and UI elements added in `zeronium` must be preserved across upstream UI updates and `zgx` pin bumps. | Inspect diffs line-by-line; `TAKE-WITH-ADAPTATION` when upstream edits overlap customized components; `HOLD-FOR-REVIEW` on `zgx` rev bumps that affect customized APIs. |
| `DIV-005` | Disable upstream `zeron.sh` auto-updater & telemetry | `Implemented` | `crates/proto/src/workspace.rs`, `crates/cli/src/update_cli.rs`, `crates/engine/src/{lib,rpc}.rs`, `apps/zeron/src/crash.rs`, `crates/client/src/crash.rs`, `apps/zgx/src/{about,errors}.rs` | `zeronium` must not auto-replace itself with upstream `zeron.sh` binaries or upload crash spools/telemetry to `admin.zeron.sh` or `edge.zeron.sh`. | `SKIP` upstream release/telemetry plumbing; carefully review generic update-transaction fixes only if decoupled from upstream endpoints. |
| `DIV-006` | Drop Android client (iOS & desktop/server only) | `Implemented` | `apps/android/**`, `scripts/android/**`, `.github/workflows/android.yml`, `crates/mobile/uniffi.toml`, `.github/workflows/{ci,pr-ci}.yml`, `.github/CODEOWNERS`, `scripts/ci/{plan,reuse,admit}.py`, `scripts/make-app-icons.py` | `zeronium` only ships iOS, desktop (`apps/zgx`), and server/CLI (`apps/zeron`, `crates/`); no Android app, Gradle build, Kotlin UniFFI bindings, or Android CI jobs are maintained. | `SKIP` all upstream Android/Kotlin-binding commits; never resurrect `apps/android/` or `scripts/android/`. |

---

## How to Add or Update a Divergence

When `zeronium` introduces a new custom feature or intentionally modifies upstream behavior:
1. Assign the next sequential ID (`DIV-006`, etc.) or update the existing row's `Status` (`Planned` -> `In Progress` -> `Implemented`).
2. Record exact owned/impacted file paths or globs in backticks (used by `sync_inspect.py` to detect undocumented fork drift).
3. State the **Fork Invariant** that must never be broken and the **Upstream Conflict Policy**.
4. Keep [features.md](./features.md) updated alongside this ledger.
5. If the change adds new permanently skipped directories or high-risk sync boundaries, also update `.agents/skills/upstream-sync/references/sync-zones.md` and `ZONE_RULES` in `.agents/skills/upstream-sync/scripts/sync_inspect.py`.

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
| `DIV-002` | Remove centralized account / WorkOS / Cloud / Cloudflare Edge system | `Planned` | `edge/**`, `apps/admin-web/**`, `apps/card-web/**`, `apps/landing/**`, `apps/www-redirect/**`, `**/cloud*.rs`, `**/cloud*.luau`, `crates/engine/src/auth.rs`, `apps/zgx/src/auth.rs`, `apps/zgx/ui/account/auth.luau`, `apps/zgx/ui/account/billing.luau` | Users never need a Zeron account or Cloudflare edge backend to use local or remote features. | `SKIP` pure cloud/edge/account commits; strip or adapt cloud coupling when cherry-picking mixed commits. Never resurrect deleted cloud/edge modules. |
| `DIV-003` | Direct Peer-to-Peer LAN & Tailscale remote transport | `Planned` | `crates/rpc/**`, `crates/sync/**`, `crates/engine/src/profile.rs`, `crates/engine/src/doc_host.rs`, `crates/engine/src/registry.rs`, `crates/engine/src/remote_terminals.rs`, `crates/term-link/**` | Remote servers connect peer-to-peer without a central server; LAN and Tailscale share one unified endpoint/transport mechanism (differing only by IP/URL/hostname). | `HOLD-FOR-REVIEW` or `TAKE-WITH-ADAPTATION` on any upstream remote/sync change; never accept changes that hard-require `DeviceRoom`/`ChatRoom` DOs or WorkOS org IDs. |
| `DIV-004` | Custom visual tweaks & UI elements | `Planned` | `apps/zgx/ui/**`, `apps/zgx/src/**`, `crates/theme/**`, `assets/**` | Custom visual and UI elements added in `zeronium` must be preserved across upstream UI updates and `zgx` pin bumps. | Inspect diffs line-by-line; `TAKE-WITH-ADAPTATION` when upstream edits overlap customized components; `HOLD-FOR-REVIEW` on `zgx` rev bumps that affect customized APIs. |
| `DIV-005` | Disable upstream `zeron.sh` auto-updater & telemetry | `Planned` | `crates/update/**`, `apps/zgx/src/engine_update.rs`, `apps/zgx/src/errors.rs`, `.github/**` | `zeronium` must not auto-replace itself with upstream `zeron.sh` binaries or upload telemetry to `admin.zeron.sh`. | `SKIP` upstream release/telemetry plumbing; carefully review generic update-transaction fixes only if decoupled from upstream endpoints. |

---

## How to Add or Update a Divergence

When `zeronium` introduces a new custom feature or intentionally modifies upstream behavior:
1. Assign the next sequential ID (`DIV-006`, etc.) or update the existing row's `Status` (`Planned` -> `In Progress` -> `Implemented`).
2. Record exact owned/impacted file paths or globs in backticks (used by `sync_inspect.py` to detect undocumented fork drift).
3. State the **Fork Invariant** that must never be broken and the **Upstream Conflict Policy**.
4. Keep [features.md](./features.md) updated alongside this ledger.
5. If the change adds new permanently skipped directories or high-risk sync boundaries, also update `.agents/skills/upstream-sync/references/sync-zones.md` and `ZONE_RULES` in `.agents/skills/upstream-sync/scripts/sync_inspect.py`.

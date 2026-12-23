# Upstream Sync Subsystem Zone Map

Sync-triage zone heuristics used by `upstream-sync` and [scripts/sync_inspect.py](../scripts/sync_inspect.py) to classify incoming upstream commits by risk and default disposition.

> **Source of truth for product principles, current features, and fork invariants:** Always read [`docs/zeronium/README.md`](../../../../docs/zeronium/README.md), [`docs/zeronium/features.md`](../../../../docs/zeronium/features.md), and [`docs/zeronium/differences.md`](../../../../docs/zeronium/differences.md). This file only maps upstream path globs to triage risk zones.

Always inspect actual diffs before finalizing any disposition.

---

### Zone 1 — Centralized Account, Cloud, Edge & SaaS Web (REMOVE / REPLACE)
*Default disposition: `SKIP` (unless a commit also bundles an unrelated core fix that must be cherry-picked/extracted).*

- **Cloudflare Edge & Vault**: `edge/`, `edge/vault/`
- **Zeron SaaS Web Apps**: `apps/admin-web/`, `apps/card-web/`, `apps/landing/`, `apps/www-redirect/`
- **Zeron Cloud Rust & UI Modules**:
  - `crates/engine/src/cloud_accounts.rs`, `cloud_client.rs`, `cloud_disk.rs`, `hosted_models.rs`, `hosted_models_tests.rs`
  - `crates/proto/src/cloud.rs`, `crates/client/src/cloud.rs`, `cloud_stage.rs`
  - `apps/zgx/src/cloud.rs`, `apps/zgx/ui/cloud_stub.luau`, `apps/zgx/ui/account/cloud.luau`, `apps/zgx/ui/account/billing.luau`
  - `scripts/cloud-dev.sh`, `docs/design/cloud-*.md`
- **Centralized Account / Auth & Onboarding**:
  - `crates/engine/src/auth.rs`, `sign_in_catalog.rs`, `crates/client/src/auth.rs`
  - `apps/zgx/src/auth.rs`, `apps/zgx/ui/account/auth.luau`, `apps/zgx/ui/intro.luau`, `apps/zgx/ui/onboarding_order.luau`
- **Upstream Distribution, Auto-Updater & Telemetry**:
  - `crates/update/`, `apps/zgx/src/engine_update.rs`, `.github/` release/deploy workflows targeting `zeron.sh`
  - Not to be confused with Zeronium's own GitHub Releases updater (`crates/app-update/`, `crates/engine/src/app_updates.rs`, `scripts/install.sh`, `DIV-032`): fork-only, never replaced by upstream's.
- **Removed Android Client**:
  - `apps/android/`, `scripts/android/`, `.github/workflows/android.yml`, `crates/mobile/uniffi.toml`

### Zone 2 — Remote Transport & Multi-Device Sync Boundary
*Default disposition: `HOLD-FOR-REVIEW` or `TAKE-WITH-ADAPTATION`.*

- `crates/rpc/`, `crates/sync/`, `crates/doc/`, `crates/proto/`
- `crates/engine/src/profile.rs`, `doc_host*.rs`, `registry.rs`, `remote_terminals.rs`, `diff_sync.rs`, `uploads.rs`, `rpc.rs`, `lib.rs`
- `crates/term-link/`, `crates/preview/`
- `crates/client/`, `crates/mobile/`, `crates/mobile-bindgen/`, `apps/ios/`

### Zone 3 — Desktop UI, Themes & Visual Layer
*Default disposition: Inspect carefully -> `TAKE`, `TAKE-WITH-ADAPTATION`, or `HOLD-FOR-REVIEW`.*

- `apps/zgx/ui/`, `apps/zgx/src/`, `crates/theme/`, `assets/`
- External `zgx` pin in `apps/zgx/Cargo.toml` (check for Luau/API impact against `zeronium` UI changes)

### Zone 4 — Core ADE Functionality (USUALLY WELCOME)
*Default disposition: `TAKE` (after checking diffs for hidden Zone 1/2 coupling).*

- `crates/harness/`
- `crates/engine/src/sessions.rs`, `runner.rs`, `run_journal.rs`, `repos.rs`, `source_control.rs`, `terminals.rs`, `workspace_files.rs`, `workspace_search.rs`, `mcp_servers/`, `agent_accounts.rs`, `model_catalogs.rs`, `desktop_notify.rs`
- `crates/mcp/`, `crates/markdown/`, `crates/syntax/`, `crates/text/`, `crates/zatex/`, `crates/visual/`, `crates/visual-gpu/`, `crates/term/`, `crates/voice/`, `crates/orb/`, `crates/veil/`, `crates/plugin-guard/`
- Non-auth, non-cloud stability/performance fixes in `apps/zgx/src/`

### Zone 5 — Fork Governance, Context & Agent Tooling (FORK-OWNED)
*Default disposition: `KEEP OURS` (never overwrite with upstream).*

- `docs/zeronium/**`
- `AGENTS.md`, `CLAUDE.md`
- `.agents/**`, `.claude/**`, `.codex/**`, `.cursor/**`, `.gemini/**`
- `.gitignore` (preserve fork-specific tracking rules while merging useful upstream ignores)

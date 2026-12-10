---
name: upstream-sync
description: >-
  Analyze, triage, and selectively integrate upstream changes from zeronsh/zeron
  into the zeronium fork. Trigger whenever the user says "update this fork",
  "update the fork", "sync this fork", or asks to sync with upstream, pull or
  check latest Zeron features/updates, update from the original repo, evaluate
  incoming upstream commits or releases, or register a new fork divergence that
  must be protected during future syncs.
---

# Upstream Sync (`zeronsh/zeron` -> `srpiroliro/zeronium`)

Safely analyze and selectively integrate upstream improvements from `zeronsh/zeron` while protecting `zeronium`'s product principles, features, and fork invariants documented in [`docs/zeronium/`](../../../docs/zeronium/README.md).

## Non-Negotiable Governance Rules

1. **Fork-First Priority**: `zeronium` ALWAYS wins over upstream on any contradiction, overlap, or architectural conflict. Never weaken, overwrite, or revert a fork feature to make an upstream merge easier.
2. **Mandatory Approval Gate**: NEVER merge, cherry-pick, or edit application code before completing Phase 1 analysis and obtaining explicit user approval on the triage plan—especially for anything critical, architectural, ambiguous, or touching diverged/fork-modified areas.
3. **Static + Live Divergence Checking**: Never rely solely on documented divergences. Always cross-check incoming commits against BOTH:
   - The canonical project context in [`docs/zeronium/differences.md`](../../../docs/zeronium/differences.md) and [`docs/zeronium/features.md`](../../../docs/zeronium/features.md)
   - Live git fork history (`merge-base..HEAD`) computed by [scripts/sync_inspect.py](./scripts/sync_inspect.py)
4. **Branch Isolation**: Always integrate on a dedicated branch (`sync/upstream-YYYY-MM-DD-<shortsha>`), never directly on `main`. Never push to `upstream` (push URL is disabled) and never push to `origin` unless the user asks.
5. **Living Ledger**: After every sync evaluation (even if everything is skipped), update [references/sync-log.md](./references/sync-log.md). Whenever a new undocumented fork feature or rule is found, update [`docs/zeronium/features.md`](../../../docs/zeronium/features.md) and [`docs/zeronium/differences.md`](../../../docs/zeronium/differences.md).

---

## Workflow

### Phase 0: Preflight & Automated Inventory

1. Check working tree cleanliness:
   ```bash
   git status --short
   ```
   If the tree is dirty and the user intends to integrate changes, stop and ask whether to stash/commit first or run a read-only Phase 1 analysis only.

2. Run the inspection helper script:
   ```bash
   python3 .agents/skills/upstream-sync/scripts/sync_inspect.py
   ```
   - Use `--no-fetch` for offline inspection, `--since <sha>` to override the sync log cursor, or `--format json` for structured parsing.
   - The script verifies the read-only `upstream` remote (`https://github.com/zeronsh/zeron.git`), fetches `upstream/main`, computes the live fork footprint (`merge-base..HEAD`), lists all untriaged upstream commits since `last_triaged_upstream_sha`, tags subsystem zones and direct file overlaps, and flags undocumented fork-modified files.
   - If there are **0 new upstream commits**, report that `zeronium` is already triaged up to `upstream/main` and stop.

### Phase 1: Deep Change Analysis & Triage (Read-Only)

1. Read [`docs/zeronium/README.md`](../../../docs/zeronium/README.md), [`docs/zeronium/features.md`](../../../docs/zeronium/features.md), [`docs/zeronium/differences.md`](../../../docs/zeronium/differences.md), [references/sync-zones.md](./references/sync-zones.md), and [references/sync-log.md](./references/sync-log.md).
2. **Audit undocumented fork changes first**: If `sync_inspect.py` flags fork-modified files not yet captured in `docs/zeronium/differences.md`, inspect their commits (`git log <merge-base>..HEAD -- <paths>`) so you understand every custom feature currently in `zeronium` before evaluating upstream.
3. **Group incoming commits into logical Change Units** (by PR, release, or cohesive feature/fix). Separate mechanical release-bump commits from feature/fix commits.
4. **Inspect actual diffs — never judge by commit title alone**:
   - Use `git show <sha>` (or `git diff <from>..<to> -- <paths>`) for every unit that is not strictly confined to an explicitly rejected pure-SaaS directory (Zone 1 in [references/sync-zones.md](./references/sync-zones.md)).
   - Check each unit for:
     - **Value & intent**: What bug it fixes or feature it adds for `zeronium`.
     - **Direct fork overlap**: Touches files modified in `zeronium` (`merge-base..HEAD`).
     - **Architectural contradiction**: Conflicts with any principle in `docs/zeronium/README.md` or active `DIV-XXX` invariant in `docs/zeronium/differences.md`.
     - **Hidden transitive coupling**: An otherwise desirable engine/UI fix that imports removed/deprecated modules, bumps the external `zgx` git revision in `apps/zgx/Cargo.toml`, modifies `crates/doc` Loro schemas or `crates/proto` wire capabilities, or alters core lifecycle boundaries (`crates/engine/src/profile.rs`, `rpc.rs`, `lib.rs`, `apps/zgx/src/main.rs`).
     - **Criticality / Blast Radius**: `Low`, `Medium`, `High`, or `Critical`.
5. **Classify each Change Unit** with exactly one disposition:
   - `TAKE` — Independent, safe, valuable change with zero conflict against fork invariants.
   - `TAKE-WITH-ADAPTATION` — Valuable change that touches a diverged or customized area and needs targeted adaptation to fit `zeronium`. Specify the exact adaptation.
   - `HOLD-FOR-REVIEW` — Critical, architectural, high-blast-radius, or ambiguous change (e.g., `zgx` pin upgrade, Loro schema change, `crates/proto` wire change, major engine/UI refactor, new external service/dependency) requiring explicit human judgment.
   - `SKIP` — Belongs to removed/rejected upstream scope per `docs/zeronium/differences.md` and `references/sync-zones.md`.
   - `SKIP-SUPERSEDED` — Upstream addresses a problem that `zeronium` has already solved differently; `zeronium`'s approach takes precedence.
6. **Choose a recommended integration strategy** using [references/integration-strategies.md](./references/integration-strategies.md) (`Selective Cherry-Pick`, `Surgical Merge`, or `Manual Port`).
7. **Present the Phase 1 Triage Report** using [references/report-template.md](./references/report-template.md), putting critical/conflicting items first, then **STOP and ask for explicit user approval** on the dispositions and integration strategy before touching any code.

### Phase 2: Controlled Integration (Post-Approval Only)

Execute only after the user approves (and respect any disposition overrides they give):

1. Create an isolated sync branch from current `HEAD`:
   ```bash
   git checkout -b sync/upstream-$(date +%Y-%m-%d)-<upstream-short-sha>
   ```
2. Apply approved units following [references/integration-strategies.md](./references/integration-strategies.md).
3. **Conflict & Escalation Discipline**:
   - On any merge/cherry-pick conflict, inspect both sides' intent; NEVER blindly accept `theirs`.
   - Prioritize `zeronium`'s implementation and invariants.
   - If an unexpected conflict or undocumented contradiction surfaces that was not covered in Phase 1 approval, **STOP and escalate to the user** before proceeding.
   - Guard against **file resurrection** when merging: verify deleted/removed cloud or edge paths did not reappear.
   - Keep both Cargo workspaces (`Cargo.toml` + `Cargo.lock`, and `apps/zgx/Cargo.toml` + `apps/zgx/Cargo.lock`) consistent.

### Phase 3: Verification & Ledger Update

1. **Fork Invariant Audit**:
   - Inspect `git diff main..HEAD --stat`.
   - Confirm every active invariant in [`docs/zeronium/differences.md`](../../../docs/zeronium/differences.md) still holds and all fork-owned files (`docs/zeronium/`, `AGENTS.md`, `CLAUDE.md`, `.gitignore`, `.agents/skills/` and agent symlinks) remain intact.
2. **Build & Test Verification** (run for every affected workspace):
   - If root crates (`crates/*`, `apps/zeronium`, root `Cargo.toml`) changed:
     ```bash
     cargo check --workspace
     cargo test -p <changed-crates>
     ```
   - If desktop UI host (`apps/zgx`) or crates it links changed:
     ```bash
     cargo check --manifest-path apps/zgx/Cargo.toml
     cargo test --manifest-path apps/zgx/Cargo.toml
     ```
   - If `apps/zgx/ui/` Luau files changed, run any relevant `apps/zgx` UI/layout tests and note any runtime/visual checks the user should verify.
3. **Update Governance & Context Files**:
   - Update `last_triaged_upstream_sha` and append a structured entry in [references/sync-log.md](./references/sync-log.md) recording every taken, adapted, held, and skipped unit with rationale.
   - Update [`docs/zeronium/features.md`](../../../docs/zeronium/features.md) and [`docs/zeronium/differences.md`](../../../docs/zeronium/differences.md) if any new feature, fork divergence, owned path, or permanent skip rule was established or discovered.
4. **Report Completion**:
   - Summarize what landed, what was adapted, what was skipped/held, verification results, and the sync branch name ready for the user to review and merge into `main`.

---

## Registering a New Fork Divergence (Outside a Sync)

When `zeronium` introduces a new custom feature or intentionally changes upstream behavior, update [`docs/zeronium/features.md`](../../../docs/zeronium/features.md) and add a `DIV-XXX` entry to [`docs/zeronium/differences.md`](../../../docs/zeronium/differences.md) recording its status, owned paths, invariant, and conflict policy so every future upstream sync protects it automatically.

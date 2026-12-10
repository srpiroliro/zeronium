# Upstream Integration Strategies

Choose the integration strategy in Phase 1 based on the ratio of wanted vs. skipped upstream commits and how heavily `zeronium` has diverged in the touched areas.

---

## Strategy A — Selective Cherry-Pick (`git cherry-pick -x`)

**Use when:**
- Many incoming commits belong to `SKIP` zones (Cloud, Edge, WorkOS, billing, SaaS web apps) and only a subset are `TAKE` / `TAKE-WITH-ADAPTATION`.
- `zeronium` has already removed `edge/` or replaced the remote/auth layer, making full git merges noisy with delete/modify conflicts.

**Procedure:**
1. Create the sync branch from `HEAD`:
   ```bash
   git checkout -b sync/upstream-YYYY-MM-DD-<short-sha>
   ```
2. Cherry-pick approved commits in **chronological order** (oldest first) using `-x` so upstream provenance is preserved in commit messages:
   ```bash
   git cherry-pick -x <sha1> <sha2> ...
   ```
   - For `TAKE-WITH-ADAPTATION` commits, use `git cherry-pick --no-commit <sha>`, apply the adaptation, verify no fork invariant is broken, and commit with a clear message referencing `(adapted from zeronsh/zeron@<short-sha>)`.
3. Update `last_triaged_upstream_sha` in `references/sync-log.md` to the tip of the triaged range so skipped commits are never re-flagged on the next run.

---

## Strategy B — Surgical Merge (`git merge --no-commit --no-ff`)

**Use when:**
- Most incoming upstream commits are `TAKE` (for example, early in the fork lifecycle or during a large core engine/harness/UI release with few `SKIP` commits).
- Preserving git's 3-way merge-base ancestry will reduce conflict overhead on future syncs.

**Procedure:**
1. Create the sync branch from `HEAD`:
   ```bash
   git checkout -b sync/upstream-YYYY-MM-DD-<short-sha>
   ```
2. Start a non-committing merge up to the target upstream SHA:
   ```bash
   git merge --no-commit --no-ff <target-sha>
   ```
3. **Protect fork-owned files and remove `SKIP` changes before committing**:
   - Restore fork-owned governance and context files if conflicted:
     ```bash
     git checkout HEAD -- .gitignore AGENTS.md CLAUDE.md docs/zeronium .agents/skills .claude/skills .codex/skills .cursor/skills .gemini/skills
     ```
     (Re-apply any genuinely useful new upstream `.gitignore` lines manually.)
   - **Prevent file resurrection**: If `zeronium` previously deleted removed upstream subsystems (see `docs/zeronium/differences.md`), verify they were not re-added by the merge; remove any resurrected paths with `git rm -rf <path>`.
   - Reverse-apply any specific `SKIP` commits that touched shared files (`git revert -n <skip-sha>` or surgical edit), and apply approved adaptations for `TAKE-WITH-ADAPTATION` units.
4. Inspect `git status` and `git diff --cached --stat` carefully against `docs/zeronium/differences.md`.
5. Commit the merge with a clear summary listing taken, adapted, and excluded upstream units, then update `references/sync-log.md`.

---

## Strategy C — Manual Port / Patch Extraction

**Use when:**
- An upstream commit mixes a valuable core fix with Cloud/Edge/WorkOS code in the same files, or relies on heavily refactored upstream APIs that no longer exist in `zeronium`.

**Procedure:**
1. Extract the relevant hunks (`git show <sha> -- <paths>`) and implement the equivalent fix natively against `zeronium`'s architecture (for example, wiring a new remote capability into `zeronium`'s LAN/Tailscale P2P transport instead of `DeviceRoom`).
2. Reference `zeronsh/zeron@<short-sha>` in the commit message and `references/sync-log.md`.

---

## Repository-Specific Gotchas

### 1. Two Independent Cargo Workspaces
Zeronium maintains **two separate Cargo workspaces**:
- Root workspace: `Cargo.toml` + `Cargo.lock` (engine, CLI, harnesses, shared crates, mobile core)
- Desktop UI workspace: `apps/zgx/Cargo.toml` + `apps/zgx/Cargo.lock` (`zeronium-zgx` binary)

Never assume a single `cargo check` covers both. After resolving `Cargo.toml` changes, regenerate lockfiles cleanly (`cargo update --workspace` or `cargo check` in each workspace) rather than hand-merging `Cargo.lock` conflict markers.

### 2. External `zgx` Git Revision Pins (`apps/zgx/Cargo.toml`)
Upstream frequently updates `zgx`, `zgx-desktop`, `zgx-script`, `zgx-gpu`, and `zgx-run` to a new commit SHA of `https://github.com/zeronsh/zgx`.
- Always check whether all five `zgx*` crates are pinned to the same `rev`.
- Test both Rust compilation (`cargo check --manifest-path apps/zgx/Cargo.toml`) and Luau UI compatibility when our custom UI elements (`DIV-004`) exist.

### 3. Additive Wire & Loro Schema Evolution (`crates/proto`, `crates/doc`)
Upstream relies on `#[serde(default)]` and `zeronium_proto::capabilities` for cross-version compatibility. When adapting or skipping upstream `proto`/`doc` changes, verify that skipped fields do not break compilation in `crates/engine`, `crates/rpc`, `crates/client`, or `apps/zgx`.

### 4. Upstream `.gitignore`, Context & Agent Files
Upstream ignores `.agents`, `.claude`, and `CLAUDE.md`. `zeronium` tracks those alongside `AGENTS.md` and `docs/zeronium/` (`DIV-001` in `docs/zeronium/differences.md`); never let an upstream merge or cherry-pick re-add those ignores or overwrite fork-owned docs.

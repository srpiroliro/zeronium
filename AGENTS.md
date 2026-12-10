# Agent Instructions (`zeronium`)

## 1. Canonical Project Context (`docs/zeronium/`)

`docs/zeronium/` is the single source of truth for `zeronium`'s product principles, current features, intentional differences from upstream `zeronsh/zeron`, and cross-project comparisons.

- **Read before changing or comparing:** Before designing features, making architectural changes, or comparing against external projects, read [`docs/zeronium/README.md`](docs/zeronium/README.md), [`docs/zeronium/features.md`](docs/zeronium/features.md), and [`docs/zeronium/differences.md`](docs/zeronium/differences.md). Where `docs/zeronium/` differs from upstream [`ARCHITECTURE.md`](ARCHITECTURE.md), `docs/zeronium/` takes precedence.
- **Update when features or rules change:** Whenever you add, materially modify, or remove a feature, update [`docs/zeronium/features.md`](docs/zeronium/features.md) in the same change. If it introduces or alters an intentional difference from upstream `zeronsh/zeron`, also update [`docs/zeronium/differences.md`](docs/zeronium/differences.md).

## 2. Prior Art & Reuse Before Building

Before designing any non-trivial feature, protocol, transport, or UX flow from scratch, investigate proven solutions first:

1. **Prefer proven solutions over greenfield invention**, in order:
   1. Existing capabilities or crates already in `zeronium`
   2. Maintained libraries, crates, or standard protocols
   3. Proven architectural and UX patterns from other ADEs or open-source projects, adapted cleanly to `zeronium`'s stack
   4. Novel custom design only for what is genuinely unique to `zeronium`
2. **Use the `prior-art-research` skill** (`.agents/skills/prior-art-research/SKILL.md`) when investigating how another project solves a problem, comparing alternatives, or adding a reference project.
3. **Never restrict research to the local reference catalog.** Projects listed in `.agents/skills/prior-art-research/references/catalog.md` are convenient starting points, not an exclusive list—freely inspect any relevant external repository, crate, spec, or documentation.

## 3. Repository Essentials & Skills

- **Two Cargo workspaces:** Root workspace (`Cargo.toml` — engine, CLI, harnesses, shared crates, mobile core) and desktop UI workspace (`apps/zgx/Cargo.toml` — ZGX Rust host + hot-reloading Luau UI). Check/test whichever workspace(s) your changes touch; see [`CONTRIBUTORS.md`](CONTRIBUTORS.md) and [`CONTEXT.md`](CONTEXT.md).
- **Visual UI verification (`scripts/ui-snap.sh`):** Whenever you add or modify desktop UI screens or components in `apps/zgx/ui/`, render headless offscreen Retina PNG snapshots and run automated flex overlap checks via `scripts/ui-snap.sh <preset|--spec ...> --strict` (e.g., `scripts/ui-snap.sh devices --strict --both`, `scripts/ui-snap.sh question --strict`) and inspect the generated PNGs before finishing.
- **Available repo skills** (source in `.agents/skills/`, symlinked to `.claude/`, `.codex/`, `.cursor/`, `.gemini/`):
  - `prior-art-research` — Study external ADEs/projects, compare multiple solutions, and persist findings to `docs/zeronium/comparisons/`.
  - `upstream-sync` — Analyze, triage, and selectively integrate upstream changes from `zeronsh/zeron` while protecting `docs/zeronium/differences.md`.

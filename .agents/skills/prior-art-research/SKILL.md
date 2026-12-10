---
name: prior-art-research
description: >-
  Investigate how other ADEs, open-source projects, libraries, and protocols
  solve a problem before building from scratch in zeronium. Trigger whenever
  the user asks how another project implemented X (e.g., "how does t3code do
  Tailscale?"), asks what solutions or alternatives exist for a feature or
  architecture problem, wants to compare approaches across multiple projects,
  wants to reuse or adapt an existing proven pattern, or wants to register a
  new reference repository.
---

# Prior-Art Research & Solution Discovery

Avoid reinventing solved engineering problems. Inspect real implementations across curated reference projects **and** the wider open-source ecosystem, compare concrete alternatives, and translate the best fit into `zeronium`.

## Core Principles

1. **Always Ground in `docs/zeronium/` First**: Before comparing or recommending solutions, read [`docs/zeronium/README.md`](../../../docs/zeronium/README.md), [`docs/zeronium/features.md`](../../../docs/zeronium/features.md), and [`docs/zeronium/differences.md`](../../../docs/zeronium/differences.md) so you know what `zeronium` already has, what its principles are, and which invariants must hold.
2. **Non-Exclusive Reference Catalog**: [references/catalog.md](./references/catalog.md) is a fast starting shortlist, **never** a restriction or whitelist. Always remain free—and proactively look—beyond the catalog (other ADEs, Rust crates, RFCs, protocol docs, ad-hoc GitHub repositories, web research) whenever another project or library may have a better or complementary answer.
3. **Inspect Real Code, Never Guess from Memory**: When analyzing a repository, fetch/read actual source files and cite `<repo>@<short-sha>:<path>` (or exact crate version/doc URL). Do not reconstruct implementation details from vague memory.
4. **Compare Before Committing**: Do not assume the first reference project checked has the best design for `zeronium`. For architectural or feature decisions, surface multiple concrete solutions with trade-offs rather than single-tracking one repo.
5. **Adapt to `zeronium` — Don't Import Foreign Assumptions**: Explicitly distinguish:
   - **What to adopt** (architecture, protocols, state machines, pairing/UX flows, reconnect/fallback heuristics, edge cases)
   - **What to leave behind** (foreign runtime/framework assumptions or anything contradicting `docs/zeronium/README.md` and `docs/zeronium/differences.md`)
6. **Clean-Room & License Hygiene**: Note the source repository's license. Treat reference projects as architectural and behavioral prior art reimplemented natively in `zeronium`'s codebase—never copy-paste code across incompatible licenses.

---

## Reuse Hierarchy

When proposing how to build a capability in `zeronium`, evaluate options in this order:
1. **Already in `zeronium`**: Extend or reuse existing crates/subsystems listed in `docs/zeronium/features.md` and `ARCHITECTURE.md`.
2. **Existing crate, library, or standard protocol**: Adopt a maintained dependency or standard protocol where appropriate.
3. **Proven pattern from reference projects**: Adapt a battle-tested architecture or UX flow from reference ADEs or OSS tools cleanly into `zeronium`.
4. **Custom greenfield design**: Invent from scratch only for requirements genuinely unique to `zeronium`.

---

## Workflows

### Mode A — Targeted Study ("How did Project X implement Y?")

1. Read `docs/zeronium/features.md` and `docs/zeronium/differences.md` for the relevant subsystem so you know `zeronium`'s baseline.
2. Fetch or locate the target project (works with any catalog slug, `owner/repo`, or git URL):
   ```bash
   python3 .agents/skills/prior-art-research/scripts/ref_fetch.py ensure <slug-or-url>
   ```
   - Pass `--update` to refresh an already-cached shallow clone.
   - Clones live outside git history (default `~/.cache/zeronium-refs/`, falling back to gitignored `.refs/`). Never commit reference repos into `zeronium`.
   - For quick lightweight lookups, `gh`, GitHub URLs, or web/docs search are also fine when a full clone isn't needed.
3. Trace the real end-to-end flow in source code (entry points, data/protocol types, state transitions, error/reconnect handling, UI/CLI wiring).
4. Present findings using **Template A** in [references/report-template.md](./references/report-template.md), including exact `<repo>@<short-sha>:<path>` citations and a concrete mapping to `zeronium`'s architecture.

### Mode B — Multi-Source Solution Discovery ("What are the different ways to solve Y?")

1. Check `docs/zeronium/` (`features.md`, `differences.md`, and `comparisons/`) plus relevant `zeronium` crates so we don't duplicate existing work or re-do past research.
2. Check matching entries in [references/catalog.md](./references/catalog.md) by domain/tag.
3. Expand beyond the catalog: identify 1–3 additional relevant OSS projects, libraries/crates, or standard protocols that solve the same problem differently.
4. Compare all serious candidates using **Template B** in [references/report-template.md](./references/report-template.md) (solution matrix, trade-offs, alignment with `docs/zeronium/`, reuse vs. adaptation effort, and a clear recommendation).

### Mode C — Persist Durable Comparisons

When a study or comparison will inform upcoming implementation work or multiple sessions:
1. Save a concise, structured writeup to `docs/zeronium/comparisons/<topic>.md` (with date, source repo URLs, exact commit SHAs/versions, licenses, and takeaways).
2. Add a link to the index in `docs/zeronium/comparisons/README.md`.
3. If the research leads to new planned features or fork differences, also update `docs/zeronium/features.md` and `docs/zeronium/differences.md` once the user approves the direction.

### Mode D — Register or Update a Reference Project

When the user introduces a new reference project or service worth reusing across sessions:
1. Add (or update) its section in [references/catalog.md](./references/catalog.md) following the existing format (`slug`, `Repo`, optional `HTTPS Mirror`, `Tags`, `Stack`, `License`, `Best consulted for`, `Notes / Key paths`).
2. Optionally run `ref_fetch.py ensure <slug>` to verify reachability, record its actual license, and populate initial key paths.

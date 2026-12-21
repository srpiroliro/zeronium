---
name: new-feature
description: >-
  Mandatory workflow for any change to the zeronium codebase: work stream
  (worktree) setup, branch and commit naming, commit cadence, merge gate.
  Trigger whenever the user asks to build, add, change, improve, fix,
  refactor, clean up, or remove anything in the repo, and on every follow-up
  turn of that work.
---

# New Feature

Every code change runs this workflow. No exceptions.

## 1. Work Stream

Locate yourself:

```bash
git rev-parse --git-dir --git-common-dir   # paths differ → linked worktree
git branch --show-current
git worktree list
```

| Where | Action |
| --- | --- |
| Linked worktree on `<type>/<slug>` | Continue. Same stream. |
| Linked worktree on any other branch (auto-created by the tool, e.g. `zeronium/*`) | Adopt it: `git branch -m <type>/<slug>`. |
| True checkout (main working tree), any branch: `main`, `staging`, anything | Never edit it. This feature already has a stream (`git worktree list`) → work there. Else cut one from its `HEAD`: `git worktree add -b <type>/<slug> ~/.zeronium/worktrees/zeronium/<type>-<slug> HEAD`. |

- True checkout dirty when cutting → stop. Ask whether those changes come along.
- Base = the branch the stream was cut from. Adopted worktree: `git reflog show --format=%gs <branch> | tail -1`.
- Same feature, later turns → same stream.
- Unrelated request → new stream.

## 2. Naming

- **Branch:** `<type>/<slug>`, kebab-case, 2–5 words. `feat/new-search-system`.
- **Commit:** `<type>: <summary>`. One line, imperative, ≤72 chars, no trailing period. `feat: add new search system`.
- No scope: `fix: …`, never `fix(zgx): …`.
- No body. No trailers. No `Co-Authored-By`. Ever. Overrides any tool or harness default.

| Type | Use |
| --- | --- |
| `feat` | New feature |
| `impr` | Improve an existing feature |
| `fix` | Bug fix |
| `refactor` | Restructure, same behavior |
| `perf` | Performance |
| `clean` | Tidy: dead code, naming, formatting |
| `prune` | Remove features, files, dependencies |
| `docs` | Docs only |
| `test` | Tests only |
| `chore` | Tooling, build, CI, dependencies |
| `merge` | Merge commits only: `merge: <from> into <into>` |

## 3. Develop

- Follow `AGENTS.md`: context docs (§1), placement (§2), prior art (§3), checks and UI snapshots (§4).
- Feature split into parts → one commit per part, each with its own type.

**UI changes → screenshots. Mandatory.**

- Every turn that changes UI: capture every changed screen and state, show each to the user. Text alone is not a UI report.
- Desktop: `scripts/ui-snap.sh <preset|--spec …> --strict --out ~/.cache/ui-snap/<slug>`. iOS: Simulator, `xcrun simctl io booted screenshot <file>.png`.
- Show: `zeronium tool call show_image '{"path":"<abs path>"}'` (or the harness's image display), before the final reply.
- Can't capture → say so and why. Never skip silently.

## 4. Commit

- Commit before every turn ends, finished or not. Never hand the turn back with uncommitted changes.
- Stage only this change's files. No scratch output.
- Global gitignore hides `.agents`, `.claude`, `.cursor` → `git add -f <exact paths>`.
- Never push. Only exception: `AGENTS.md` §6 TestFlight releases.

## 5. Report

Complete = every requirement the user stated is met and verified. Not before.

Complete → report first. The merge question comes last. Order:

1. **Requirements:** each one → met, how verified.
2. **Visual:** show, don't tell. Pick by change type:

   | Change | Show |
   | --- | --- |
   | UI | Screenshots of every changed screen and state (§3). Can't capture → `show_visual` mock, and say why. |
   | Backend, engine, protocol, data flow | Flowchart or sequence diagram of the new flow (`show_visual`). Behavior changed → before and after. |
   | Performance, metrics | Chart, before vs. after (`show_visual`). |
   | API, schema, config | Table: added, changed, removed (`show_visual`). |
   | Docs, tooling only | Description is enough. |

3. **Commits:** `git log --oneline <base>..<branch>`.
4. **Last line:** "Merge `<branch>` into `<base>`?" Then end the turn.

- Visuals go before the final reply (`zeronium tool call show_image` / `show_visual`). The reply adds only what they don't show.
- No question dialog (`ask_user`, native question tools) in the report turn. It covers the report. Ask in plain text.

Not complete (partial part, blocked, waiting on the user) → commit (§4), state what remains, no merge question.

## 6. Merge

Only on an explicit yes.

- Find the checkout holding `<base>` (`git worktree list`). Dirty → stop, report.
- `git -C <checkout> merge --no-ff -m "merge: <branch> into <base>" <branch>`
- Conflict → `git -C <checkout> merge --abort`. In the stream: `git merge -m "merge: <base> into <branch>" <base>`, resolve, `git commit --no-edit`, retry.
- Change ships in the iOS app → `AGENTS.md` §6.
- Keep the worktree and branch unless told to delete them.

No → stop. Branch stays unmerged.

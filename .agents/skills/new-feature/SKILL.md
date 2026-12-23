---
name: new-feature
description: >-
  Mandatory workflow for any change to the zeronium codebase: where to work,
  branch and commit naming, commit cadence, committing only your own changes,
  merge gate. Trigger whenever the user asks to build, add, change, improve,
  fix, refactor, clean up, or remove anything in the repo, and on every
  follow-up turn of that work.
---

# New Feature

Every code change runs this workflow. No exceptions.

## 0. Start Every Turn with `nf`

Run `.agents/skills/new-feature/nf` (`NF` below) first, every turn, before any edit. One call prints the branch, base, commits ahead, what is already uncommitted here (others' work), and the checks the branch's paths need. It also remembers that state, so `NF commit` can keep others' changes out. Don't run git to rediscover any of it.

## 1. Where to Work

The current checkout, on its current branch, linked worktree or not. Never create, switch, or remove worktrees or branches for a change.

- Branch auto-named by the tool (`zeronium/*`) → rename it: `git branch -m <type>/<slug>`.
- Base = the branch this one was created from (`NF` shows it). On the base itself (e.g. `main`), commits land there and there is no merge step.
- Other people and chats may have uncommitted changes here. Never stage, commit, revert, stash, or reformat them.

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

- Follow `AGENTS.md`: context docs (§1), placement (§2), prior art (§3), checks and UI snapshots (§4). `NF` lists the checks your paths need.
- Feature split into parts → one commit per part, each with its own type.

**UI changes → screenshots. Mandatory.**

- Every turn that changes UI: capture every changed screen and state, show each to the user. Text alone is not a UI report.
- Desktop: `scripts/ui-snap.sh <preset|--spec …> --strict --out ~/.cache/ui-snap/<slug>`. iOS: Simulator, `xcrun simctl io booted screenshot <file>.png`.
- Show: `zeronium tool call show_image '{"path":"<abs path>"}'` (or the harness's image display), before the final reply.
- Can't capture → say so and why. Never skip silently.

## 4. Commit

- Commit before every turn ends, finished or not. Never hand the turn back with uncommitted changes.
- Commit only what you changed: `NF commit -m "<type>: <summary>" <files you changed>`. In a file that was already uncommitted when `NF` ran, it takes just your lines. Everything else, staged or not, stays as it was. The globally ignored `.agents`/`.claude`/… paths need no `-f`.
  - It refuses when your lines overlap ones that were already there, or when a file you named was already changed before `NF`. If all of it is yours (e.g. left over from your last turn) → `--whole <path>`. Not sure → ask the user.
  - Split commits → one `NF commit` per part, each with its own files.
- Never `git add -A`/`.`/`-u` or `git commit -a`: they sweep up others' changes.
- `NF commit` prints the branch's commits and the checks. Use them for the report.
- Never push. Only exceptions: post-merge GitHub releases (§6) and `AGENTS.md` §6 TestFlight releases.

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

3. **Commits:** `<base>..<branch>`, as `NF commit` printed them.
4. **Last line:** "Merge `<branch>` into `<base>`?" Then end the turn. On the base itself: no merge question.

- Visuals go before the final reply (`zeronium tool call show_image` / `show_visual`). The reply adds only what they don't show.
- No question dialog (`ask_user`, native question tools) in the report turn. It covers the report. Ask in plain text.

Not complete (partial part, blocked, waiting on the user) → commit (§4), state what remains, no merge question.

## 6. Merge

Only on an explicit yes.

- `git -C <checkout of base> merge --no-ff -m "merge: <branch> into <base>" <branch>` (`git worktree list` finds the checkout).
- The target may hold others' uncommitted changes. Git refuses a merge that would overwrite them → stop, report.
- Conflict → `git -C <checkout> merge --abort`. On your branch: `git merge -m "merge: <base> into <branch>" <base>`, resolve, `git commit --no-edit`, retry.
- Merged a new feature (or any user-facing desktop, engine, or CLI change) into `main` → cut and push a GitHub release from the clean, up-to-date `main` checkout: `scripts/dev/zrelease <x.y.z> --push`. This is a standing instruction; don't ask again after merge approval. Skip for docs-only, test-only, CI, or skill/tooling changes that don't alter what ships.
  - Pick `<x.y.z>` as you see fit each time from the current `[workspace.package]` version in `Cargo.toml` and what is shipping since the last `v*` tag: bump patch (`x.y.(z+1)`) for fixes, small improvements, or focused incremental features; bump minor (`x.(y+1).0`) for major features or large multi-feature milestones; bump major only when explicitly asked.
  - Ensure `main` is up to date with `origin/main` first. If the change also ships in the iOS app (`AGENTS.md` §6), run `zrelease <x.y.z> --push` first so `main` gets bumped and pushed once, then ship TestFlight from that exact tip.
  - Report the version, tag, commit SHA, and release workflow URL (`https://github.com/srpiroliro/zeronium/actions/workflows/release.yml`). If `main` has others' uncommitted changes or `zrelease` fails, report why; never skip silently.
- Change ships in the iOS app → `AGENTS.md` §6.
- Keep the branch unless told to delete it.

No → stop. Branch stays unmerged.

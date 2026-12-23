# Agent Instructions (`zeronium`)

## 1. Canonical Project Context (`docs/zeronium/`)

`docs/zeronium/` is the single source of truth for `zeronium`'s product principles, current features, intentional differences from upstream `zeronsh/zeron`, and cross-project comparisons.

- **Read before changing or comparing:** Before designing features, making architectural changes, or comparing against external projects, read [`docs/zeronium/README.md`](docs/zeronium/README.md), [`docs/zeronium/features.md`](docs/zeronium/features.md), and [`docs/zeronium/differences.md`](docs/zeronium/differences.md). Where `docs/zeronium/` differs from upstream [`ARCHITECTURE.md`](ARCHITECTURE.md), `docs/zeronium/` takes precedence.
- **Update when features or rules change:** Whenever you add, materially modify, or remove a feature, update [`docs/zeronium/features.md`](docs/zeronium/features.md) in the same change. If it introduces or alters an intentional difference from upstream `zeronsh/zeron`, also update [`docs/zeronium/differences.md`](docs/zeronium/differences.md).

## 2. Plugin vs. Core Codebase Triage

Before implementing any feature or change, first evaluate **where it belongs** and state your recommendation clearly to the user up front (destination + brief reason) before writing code — especially when a request can be solved cleanly as a plugin instead of modifying core code, or when a plugin limitation forces core edits.

| Destination | When to use |
| --- | --- |
| **User Plugin** (`~/.zeronium/plugins/<id>/`, `create_plugin`) | Optional, personal, or shareable desktop/automation features that fit the plugin API ([`apps/zgx/docs/plugins.md`](apps/zgx/docs/plugins.md)) — zero core edits and zero upstream merge friction. |
| **Built-in Plugin** (`apps/zgx/plugins-builtin/<id>/`) | Default-shipped features (e.g., `git`, `github`, `parallax-scenes`) that fit the plugin API cleanly while staying decoupled from core screens and engine internals. |
| **Theme / UI Template** (`create_theme`, `apps/zgx/ui/templates/`) | Pure palette/surface changes (Theme) or full desktop layout reskins (Template) without new engine capabilities. |
| **Core Codebase** (`crates/`, `apps/zeronium/`, `apps/zgx/`, `apps/ios/`) | Required whenever the change hits a plugin limitation below, fixes a core bug, or changes default core UX/protocols. |

- **Prefer a plugin** when the request only needs desktop UI additions/targeted replacements at exposed selectors (`ui.add`/`ui.change`), panel tabs, sidebar pages, context menus, manifest settings, composer drafts/review comments, agent tools/native MCP servers (`tools`/`native`), headless per-device `service.luau` jobs or allowlisted CLIs (`commands`), guarded HTTP (`network`), or reacting to / driving turns, accounts, and models (`zeronium.on`, `messages.send`, `accounts.*`, `models.*`). Avoid using `ui.replace` as a hack to rewrite core screen internals — use a Core change or Template instead.
- **Use the core codebase** when the request requires any of these plugin boundaries:
  - **iOS / mobile support** — plugins do not run on `apps/ios/` or `crates/mobile/`.
  - **Engine, protocol, or CLI internals** — agent harnesses/ACP drivers, CRDT/sync/P2P transport, core RPC methods, `zeronium` CLI subcommands, deep links, PTY terminals, preview proxy, voice/audio, or workspace search.
  - **Protected UI or core UX internals** — `hook = false` / private containers (shell frame, composer internals, interactive questions, approvals, Settings pages, plugin/account screens), non-manifest settings UI, new `@ds`/ZGX host primitives, or global/unmodified shortcuts.
  - **Deep data access or pre-action interception** — reading tool-call payloads or non-open chat transcripts (`messages.read` is `{ id, role, text }` for the open chat only), deleting/mutating chats/projects/worktrees or cancelling runs, or blocking/modifying turns and tool calls before execution (only `run.preparing` is a pre-hook, solely for account pinning).
  - **Heavy, stateful, or streaming background services** — headless `service.luau` has no SQLite (`zeronium.db`), no `zeronium.setting()` access, and no outbound cross-device calls; it is also capped at 64 MB RAM, 2 s CPU slice, 5 min idle shutdown, ≥30 s timers, and non-streaming `run` (16 MB output / 300 s max timeout).

## 3. Prior Art & Reuse Before Building

Before designing any non-trivial feature, protocol, transport, or UX flow from scratch, investigate proven solutions first:

1. **Prefer proven solutions over greenfield invention**, in order:
   1. Existing capabilities or crates already in `zeronium`
   2. Maintained libraries, crates, or standard protocols
   3. Proven architectural and UX patterns from other ADEs or open-source projects, adapted cleanly to `zeronium`'s stack
   4. Novel custom design only for what is genuinely unique to `zeronium`
2. **Use the `prior-art-research` skill** (`.agents/skills/prior-art-research/SKILL.md`) when investigating how another project solves a problem, comparing alternatives, or adding a reference project.
3. **Never restrict research to the local reference catalog.** Projects listed in `.agents/skills/prior-art-research/references/catalog.md` are convenient starting points, not an exclusive list—freely inspect any relevant external repository, crate, spec, or documentation.

## 4. Repository Essentials & Skills

- **Two Cargo workspaces:** Root workspace (`Cargo.toml` — engine, CLI, harnesses, shared crates, mobile core) and desktop UI workspace (`apps/zgx/Cargo.toml` — ZGX Rust host + hot-reloading Luau UI). Check/test whichever workspace(s) your changes touch; see [`CONTRIBUTORS.md`](CONTRIBUTORS.md) and [`CONTEXT.md`](CONTEXT.md).
- **Visual UI verification (`scripts/ui-snap.sh`):** Whenever you add or modify desktop UI screens or components in `apps/zgx/ui/`, render headless offscreen Retina PNG snapshots and run automated flex overlap checks via `scripts/ui-snap.sh <preset|--spec ...> --strict` (e.g., `scripts/ui-snap.sh devices --strict --both`, `scripts/ui-snap.sh question --strict`), inspect the generated PNGs, and show them to the user (§7).
- **Available repo skills** (source in `.agents/skills/`, symlinked to `.claude/`, `.codex/`, `.cursor/`, `.gemini/`):
  - `prior-art-research` — Study external ADEs/projects, compare multiple solutions, and persist findings to `docs/zeronium/comparisons/`.
  - `upstream-sync` — Analyze, triage, and selectively integrate upstream changes from `zeronsh/zeron` while protecting `docs/zeronium/differences.md`.
  - `new-feature` — Mandatory workflow for every code change: where to work, naming, commit cadence, committing only your own changes (`nf`), report before merge (§7).

## 5. Apple Developer Seat (iOS releases, TestFlight, App Store Connect)

A persistent `seatbox` desktop seat is signed in to the Apple Developer account that owns the iOS app (`io.github.srpiroliro.zeronium`, App Store Connect app `6846422597`). **Always use this seat** for anything in developer.apple.com or App Store Connect that needs a browser: TestFlight testers and feedback, certificates/identifiers/profiles, membership, app settings. Do it yourself through the seat rather than asking the person to do it, and don't sign in anywhere else or start another seat for this account. Don't create new API keys or certificates when the existing ones work: the release key is already on `imperium` (below).

- **Where:** seat `zeronium` (project `zeronium`) on the device `empire`, run by the `seatbox` MCP server (load the `seatbox` skill first). Its viewer is served over Tailscale HTTPS at `https://empire.tail1fdcd6.ts.net:6911/`; get the full link with its token from `seat_url` (seat `zeronium`). Never write the token into files, commits, or messages to anyone but the person.
- **How:** `seat_acquire(seat="zeronium", project="zeronium")` → drive it (screenshot → act → `computer_wait` → screenshot) → always `seat_release` when done. If it's stopped, `seat_start` it; stopping and starting keep the sign-in.
- **Never destroy, recreate, or reset this seat.** It is `"protected": true` in `~/.seatbox/seats/zeronium/seat.json`, so `seat_destroy` refuses it even with `force`; never edit that flag or delete the seat's folder. Don't commit it into a Golden Base either (that would sign every future seat into this account).
- **Sign-in and 2FA belong to the person.** No Apple password is stored anywhere. If Apple asks for a password, a 2FA code, or a CAPTCHA, stop and give the person the viewer link so they can do it themselves.
- **Prefer the API for data:** read-only App Store Connect data (builds, TestFlight crash logs via `betaFeedbackCrashSubmissions/{id}/crashLog`) is faster through the App Store Connect API key used by `scripts/ios/release-testflight.sh` (`.env.local` in `~/Projects/zeronium` on `imperium`). Use the seat for what the API can't do.

## 6. Every Mobile Update Ships to TestFlight

Any change that alters the shipped iOS app ends with a TestFlight release to both internal and external testers, so the phone and every tester always run what was just built. That means anything under `apps/ios/` other than the test targets, plus any crate the iOS core links (`cargo tree -p zeronium-mobile`: `mobile`, `client`, `peer`, `proto`, `doc`, `sync`, `rpc`, …). Changes that touch only tests or docs don't need an upload.

- **When:** after the change is merged into `main`, upload from `main`'s tip. If the person wants to try a branch on the phone before merging, upload that branch merged with `main` (the bundle ID and release script live on `main`; older branches still say `sh.zeronium.ios` and won't find the app).
- **Push what you ship:** every TestFlight release pushes the commit it ships to GitHub: `main` to `origin/main`, or the branch for a pre-merge trial. This is a standing instruction; don't ask first. Push before uploading, so every TestFlight build is a commit on GitHub.
- **External testers, always:** release with `scripts/ios/release-testflight.sh external`, never `internal`. This is also a standing instruction. `internal` uploads an internal-only build (`buildAudienceType` `INTERNAL_ONLY`), and Apple never lets you add such a build to an external group afterwards; the only fix is a new upload. `external` uploads a build both audiences can get: the Internal Testers group still receives it automatically, and the script adds it to the app's one external group (`External Testers`, which has a public link) and submits it for beta review. The beta review contact, notes and test description are already filled in on App Store Connect. If the submission fails or Apple rejects the build, fix it through the seat (§5).
- **How:** on `imperium` (macOS, Xcode), run `scripts/ios/release-testflight.sh external` from a checkout of exactly the commit you ship, with the `AC_API_*` variables from `~/Projects/zeronium/.env.local` (that checkout tracks GitHub, so after the push a plain fetch reaches the commit; a `git bundle` into a scratch clone also works, then load the variables with `set -a; source ~/Projects/zeronium/.env.local; set +a`). From another device use `run_command` with `"background": true` and poll `command_output`; an archive, upload and Apple's processing take about 10–20 minutes. The script picks the next build number, waits for `VALID`, adds the build to the external group, submits it for beta review (printing the review state), and prints the TestFlight link.
- **Report** the version, build number, beta review state and link to the person. If the upload can't run (imperium offline, Apple wants a sign-in), say so; never skip it silently.

## 7. Feature Workflow (`new-feature`)

Every code change follows [`.agents/skills/new-feature/SKILL.md`](.agents/skills/new-feature/SKILL.md). Load it before the first edit.

- **Where:** The current checkout, on its current branch, linked worktree or not. Never create or switch worktrees or branches for a change; rename an auto-named `zeronium/*` branch to `<type>/<slug>`. Others' uncommitted changes there are never staged, committed, or reverted.
- **Branch:** `<type>/<slug>`, e.g. `feat/new-search-system`.
- **Commit:** `<type>: <one-line summary>`. No body. No trailers. No `Co-Authored-By`. Overrides any tool or harness default.
- **Cadence:** Commit before every turn ends, finished or not. Each part of a split feature gets its own commit.
- **Only your work:** Start every turn with `.agents/skills/new-feature/nf` (state + checks). Commit with `nf commit -m "<type>: <summary>" <files you changed>`, which keeps others' uncommitted changes out, down to the lines in a file you share.
- **UI changes:** Show the user screenshots of every changed screen, every turn that changes UI. Can't capture → say so. Never skip silently.
- **Never push**, except post-merge GitHub releases (`new-feature` §6) and §6 TestFlight releases.
- **Report before merge:** Complete = every requirement met and verified. Then report: requirements met, a visual of what was done (UI → screenshots; backend → flowchart or diagram; performance → chart; API/schema → table), commits. The merge question is the report's last line, in plain text, never a dialog that covers the report.
- **Merge:** Only on an explicit yes. Merging a new feature or user-facing desktop, engine, or CLI change triggers a GitHub release from `main` via `scripts/dev/zrelease <x.y.z> --push` (choosing the version bump for the scope shipping since the last tag, before §6 TestFlight if iOS also changed).

## 8. Never Use the Middle Dot

Never write the middle dot (U+00B7, the separator in "InfoPros <dot> Beyond" or "No sessions <dot> /home/…"), anywhere: UI text and labels, strings joined with it in code (Luau `table.concat`, Rust `format!`, Swift interpolation), locale files, docs, commit messages, and replies to the person. The same goes for the lookalikes used the same way: bullet U+2022, bullet operator U+2219, dot operator U+22C5 and katakana middle dot U+30FB.

- **Instead:** in UI, put the parts in separate text elements with a gap between them, or on separate lines. In text, use a comma, a line break, or words ("on", "in", "and").
- **Existing ones:** the codebase still has many. Don't add new ones, and replace any on a line you change.
- **Check before committing:** this must print nothing:
  `git diff -U0 | grep '^+' | grep -P '[\x{00B7}\x{2022}\x{2219}\x{22C5}\x{30FB}]'`

#!/usr/bin/env python3
"""Inspect upstream changes from zeronsh/zeron against the zeronium fork.

Zero external dependencies (Python 3 stdlib only). Computes:
  - Read-only upstream remote verification & optional fetch
  - Live fork divergence footprint (merge-base..HEAD)
  - Undocumented fork-modified files not matched by docs/zeronium/differences.md
  - Incoming upstream commits since last_triaged_upstream_sha (or --since)
  - Automatic subsystem zone classification, direct fork overlaps, and boundary flags
"""

from __future__ import annotations

import argparse
import fnmatch
import json
import re
import subprocess
import sys
from pathlib import Path
from typing import Any

DEFAULT_UPSTREAM_REMOTE = "upstream"
DEFAULT_UPSTREAM_URL = "https://github.com/zeronsh/zeron.git"
DEFAULT_UPSTREAM_BRANCH = "main"

ZONE_RULES: list[tuple[str, list[str]]] = [
    (
        "Zone 5 (Fork Governance & Context)",
        [
            ".gitignore",
            "AGENTS.md",
            "CLAUDE.md",
            "docs/zeronium/**",
            ".agents/**",
            ".claude/**",
            ".codex/**",
            ".cursor/**",
            ".gemini/**",
        ],
    ),
    (
        "Zone 1 (Cloud/Edge/Account/SaaS)",
        [
            "edge/**",
            "apps/admin-web/**",
            "apps/card-web/**",
            "apps/landing/**",
            "apps/www-redirect/**",
            "**/cloud*.rs",
            "**/cloud*.luau",
            "crates/engine/src/hosted_models*.rs",
            "crates/engine/src/auth.rs",
            "crates/engine/src/sign_in_catalog.rs",
            "crates/client/src/auth.rs",
            "apps/zgx/src/auth.rs",
            "apps/zgx/ui/account/auth.luau",
            "apps/zgx/ui/account/billing.luau",
            "apps/zgx/ui/intro.luau",
            "apps/zgx/ui/onboarding_order.luau",
            "scripts/cloud-dev.sh",
            "docs/design/cloud-*.md",
            "crates/update/**",
            "apps/zgx/src/engine_update.rs",
            "apps/android/**",
            "scripts/android/**",
            "crates/mobile/uniffi.toml",
            ".github/**",
        ],
    ),
    (
        "Zone 2 (Remote/Sync/RPC/Doc/Client/Mobile)",
        [
            "crates/rpc/**",
            "crates/sync/**",
            "crates/doc/**",
            "crates/proto/**",
            "crates/client/**",
            "crates/mobile/**",
            "crates/mobile-bindgen/**",
            "crates/term-link/**",
            "crates/preview/**",
            "apps/ios/**",
            "crates/engine/src/profile.rs",
            "crates/engine/src/doc_host*.rs",
            "crates/engine/src/doc_host/**",
            "crates/engine/src/registry.rs",
            "crates/engine/src/remote_terminals.rs",
            "crates/engine/src/diff_sync*.rs",
            "crates/engine/src/diff_sync/**",
            "crates/engine/src/uploads.rs",
            "crates/engine/src/rpc.rs",
            "crates/engine/src/rpc/**",
            "crates/engine/src/lib.rs",
            "docs/design/relay-*.md",
            "docs/*sync*.md",
            "docs/remote-*.md",
            "docs/transport-*.md",
        ],
    ),
    (
        "Zone 3 (ZGX UI/Themes/Assets)",
        [
            "apps/zgx/**",
            "crates/theme/**",
            "assets/**",
        ],
    ),
    (
        "Zone 4 (Core ADE/Engine/Harnesses)",
        [
            "crates/harness/**",
            "crates/engine/**",
            "crates/mcp/**",
            "crates/markdown/**",
            "crates/syntax/**",
            "crates/text/**",
            "crates/zatex/**",
            "crates/visual/**",
            "crates/visual-gpu/**",
            "crates/term/**",
            "crates/voice*/**",
            "crates/audio/**",
            "crates/orb/**",
            "crates/veil/**",
            "crates/notify/**",
            "crates/launch/**",
            "crates/cli/**",
            "crates/plugin-guard/**",
            "crates/preview-label/**",
            "apps/zeron/**",
            "apps/zeronium/**",
        ],
    ),
]

BOUNDARY_PATTERNS: list[tuple[str, list[str]]] = [
    ("zgx-pin-or-manifest", ["apps/zgx/Cargo.toml"]),
    ("root-manifest", ["Cargo.toml", "Cargo.lock", "apps/zgx/Cargo.lock"]),
    ("proto-or-doc-schema", ["crates/proto/**", "crates/doc/**"]),
    ("telemetry-or-errors", ["apps/zgx/src/errors.rs"]),
    (
        "engine-core-boundary",
        [
            "crates/engine/src/lib.rs",
            "crates/engine/src/rpc.rs",
            "crates/engine/src/profile.rs",
            "crates/engine/src/doc_host.rs",
            "crates/engine/src/registry.rs",
        ],
    ),
    ("zgx-entry-or-shell", ["apps/zgx/src/main.rs", "apps/zgx/ui/app.luau"]),
    (
        "gitignore-context-or-skills",
        [
            ".gitignore",
            "AGENTS.md",
            "CLAUDE.md",
            "docs/zeronium/**",
            ".agents/**",
            ".claude/**",
            ".codex/**",
            ".cursor/**",
            ".gemini/**",
        ],
    ),
]


def run_git(args: list[str], cwd: Path, check: bool = True) -> subprocess.CompletedProcess[str]:
    proc = subprocess.run(
        ["git", *args],
        cwd=str(cwd),
        text=True,
        capture_output=True,
        check=False,
    )
    if check and proc.returncode != 0:
        raise RuntimeError(f"git {' '.join(args)} failed ({proc.returncode}): {proc.stderr.strip()}")
    return proc


def match_glob(path: str, pattern: str) -> bool:
    """Match a POSIX relative path against simple glob patterns supporting **."""
    norm_path = path.lstrip("./")
    norm_pat = pattern.lstrip("./")
    if "**" not in norm_pat:
        return fnmatch.fnmatchcase(norm_path, norm_pat)
    # Translate glob with ** into regex.
    regex_parts: list[str] = ["^"]
    i = 0
    n = len(norm_pat)
    while i < n:
        if norm_pat[i : i + 3] == "**/":
            regex_parts.append("(?:.+/)?")
            i += 3
        elif norm_pat[i : i + 2] == "**":
            regex_parts.append(".*")
            i += 2
        elif norm_pat[i] == "*":
            regex_parts.append("[^/]*")
            i += 1
        elif norm_pat[i] == "?":
            regex_parts.append("[^/]")
            i += 1
        else:
            regex_parts.append(re.escape(norm_pat[i]))
            i += 1
    regex_parts.append("$")
    return re.match("".join(regex_parts), norm_path) is not None


def classify_file_zone(path: str) -> str:
    for zone_name, patterns in ZONE_RULES:
        for pat in patterns:
            if match_glob(path, pat):
                return zone_name
    return "Other / Docs / Scripts"


def boundary_flags_for_files(files: list[str], subject: str) -> list[str]:
    flags: list[str] = []
    for flag_name, patterns in BOUNDARY_PATTERNS:
        if any(match_glob(f, pat) for f in files for pat in patterns):
            flags.append(flag_name)
    if re.match(r"^Zeron\s+\d+\.\d+", subject):
        flags.append("release-version-bump")
    return flags


def parse_sync_log_metadata(sync_log_path: Path) -> dict[str, str]:
    meta: dict[str, str] = {}
    if not sync_log_path.exists():
        return meta
    text = sync_log_path.read_text(encoding="utf-8")
    block = re.search(r"```yaml\s*\n(.*?)\n```", text, re.DOTALL)
    if not block:
        return meta
    for line in block.group(1).splitlines():
        line = line.strip()
        if not line or line.startswith("#") or ":" not in line:
            continue
        key, val = line.split(":", 1)
        meta[key.strip()] = val.strip().strip('"').strip("'")
    return meta


def parse_documented_divergence_globs(divergences_path: Path) -> list[str]:
    """Extract backtick-quoted file patterns from the Active Divergences Ledger table."""
    if not divergences_path.exists():
        return []
    text = divergences_path.read_text(encoding="utf-8")
    globs: list[str] = []
    in_ledger = False
    for line in text.splitlines():
        if line.startswith("## Active Divergences Ledger"):
            in_ledger = True
            continue
        if in_ledger and line.startswith("## "):
            break
        if in_ledger and line.startswith("| `DIV-"):
            cols = [c.strip() for c in line.strip("|").split("|")]
            if len(cols) >= 4:
                paths_col = cols[3]
                globs.extend(re.findall(r"`([^`]+)`", paths_col))
    return globs


def ensure_upstream_remote(repo_root: Path, remote: str, url: str, auto_setup: bool) -> dict[str, Any]:
    existing = run_git(["remote"], repo_root).stdout.splitlines()
    created = False
    if remote not in existing:
        if not auto_setup:
            raise RuntimeError(
                f"Git remote '{remote}' does not exist. Add it with:\n"
                f"  git remote add {remote} {url}\n"
                f"  git remote set-url --push {remote} DISABLED"
            )
        run_git(["remote", "add", remote, url], repo_root)
        run_git(["remote", "set-url", "--push", remote, "DISABLED"], repo_root)
        created = True

    fetch_url = run_git(["remote", "get-url", remote], repo_root).stdout.strip()
    push_url = run_git(["remote", "get-url", "--push", remote], repo_root).stdout.strip()
    return {
        "remote": remote,
        "fetch_url": fetch_url,
        "push_url": push_url,
        "push_disabled": push_url == "DISABLED",
        "created_now": created,
    }


def commit_exists(repo_root: Path, ref: str) -> bool:
    proc = run_git(["cat-file", "-e", f"{ref}^{{commit}}"], repo_root, check=False)
    return proc.returncode == 0


def get_commit_details(repo_root: Path, sha: str, fork_files: set[str]) -> dict[str, Any]:
    fmt = "%H%x1f%h%x1f%ad%x1f%an%x1f%s"
    meta_line = run_git(
        ["show", "-s", "--date=short", f"--format={fmt}", sha], repo_root
    ).stdout.strip()
    full_sha, short_sha, date, author, subject = meta_line.split("\x1f", 4)

    pr_match = re.search(r"\(#(\d+)\)", subject)
    pr_num = f"#{pr_match.group(1)}" if pr_match else None

    diff_tree = run_git(
        ["diff-tree", "--no-commit-id", "--name-status", "-r", "-m", "--first-parent", full_sha],
        repo_root,
    ).stdout.splitlines()

    files: list[dict[str, str]] = []
    seen_paths: set[str] = set()
    for line in diff_tree:
        if not line.strip():
            continue
        parts = line.split("\t")
        status = parts[0]
        path = parts[-1]
        if path in seen_paths:
            continue
        seen_paths.add(path)
        files.append({"status": status, "path": path, "zone": classify_file_zone(path)})

    numstat = run_git(
        ["diff-tree", "--no-commit-id", "--numstat", "-r", "-m", "--first-parent", full_sha],
        repo_root,
    ).stdout.splitlines()
    added = 0
    deleted = 0
    for line in numstat:
        parts = line.split("\t")
        if len(parts) >= 2:
            if parts[0].isdigit():
                added += int(parts[0])
            if parts[1].isdigit():
                deleted += int(parts[1])

    paths = [f["path"] for f in files]
    zones = sorted({f["zone"] for f in files})
    overlaps = sorted(p for p in paths if p in fork_files)
    flags = boundary_flags_for_files(paths, subject)

    # Heuristic risk & hint (agent must still inspect diffs in Phase 1).
    pure_zone1 = bool(zones) and all(z == "Zone 1 (Cloud/Edge/Account/SaaS)" for z in zones)
    has_zone1 = "Zone 1 (Cloud/Edge/Account/SaaS)" in zones
    has_zone2 = "Zone 2 (Remote/Sync/RPC/Doc/Client/Mobile)" in zones
    has_zone3 = "Zone 3 (ZGX UI/Themes/Assets)" in zones
    has_zone5 = "Zone 5 (Fork Governance & Context)" in zones

    if overlaps or has_zone5 or ("engine-core-boundary" in flags and (has_zone1 or has_zone2)):
        risk = "High"
    elif "zgx-pin-or-manifest" in flags or "proto-or-doc-schema" in flags or (has_zone1 and not pure_zone1):
        risk = "High"
    elif has_zone2 or "root-manifest" in flags or "zgx-entry-or-shell" in flags:
        risk = "Medium"
    elif has_zone3 or "release-version-bump" in flags:
        risk = "Medium"
    else:
        risk = "Low"

    if pure_zone1:
        hint = "Likely SKIP (pure Zone 1 Cloud/Edge/Account/SaaS — verify diff has no unrelated fix)"
    elif overlaps:
        hint = "Review closely: DIRECT FORK FILE OVERLAP (TAKE-WITH-ADAPTATION or HOLD-FOR-REVIEW)"
    elif has_zone5:
        hint = "Protect fork governance files (KEEP OURS / manual merge)"
    elif has_zone1 and not pure_zone1:
        hint = "Mixed Zone 1 + Core/UI — inspect diff for cloud coupling (ADAPT / EXTRACT / HOLD)"
    elif "release-version-bump" in flags:
        hint = "Release/version bump — usually SKIP or extract non-version changes only"
    elif "zgx-pin-or-manifest" in flags:
        hint = "ZGX pin/manifest change — HOLD-FOR-REVIEW against custom UI"
    elif has_zone2:
        hint = "Remote/Sync/RPC boundary — HOLD-FOR-REVIEW or ADAPT against docs/zeronium/differences.md"
    elif "telemetry-or-errors" in flags:
        hint = "Touches apps/zgx/src/errors.rs — inspect for upstream telemetry hooks (DIV-005)"
    elif has_zone3:
        hint = "ZGX UI/Theme change — inspect diff against custom UI tweaks"
    else:
        hint = "Candidate TAKE — verify diff for hidden Zone 1/2 coupling"

    return {
        "sha": full_sha,
        "short_sha": short_sha,
        "date": date,
        "author": author,
        "subject": subject,
        "pr": pr_num,
        "file_count": len(files),
        "insertions": added,
        "deletions": deleted,
        "zones": zones,
        "fork_overlaps": overlaps,
        "boundary_flags": flags,
        "preliminary_risk": risk,
        "triage_hint": hint,
        "files": files,
    }


def render_markdown(report: dict[str, Any]) -> str:
    lines: list[str] = []
    lines.append("# Upstream Sync Inspection Report")
    lines.append("")
    rem = report["remote"]
    lines.append(
        f"- **Upstream remote**: `{rem['remote']}` -> `{rem['fetch_url']}` "
        f"(push: `{rem['push_url']}`)"
    )
    lines.append(f"- **Current fork HEAD**: `{report['head']['short_sha']}` ({report['head']['branch']}) — {report['head']['subject']}")
    lines.append(f"- **Upstream tip**: `{report['upstream_tip']['short_sha']}` (`{report['upstream_tip']['ref']}`) — {report['upstream_tip']['subject']}")
    lines.append(f"- **Git merge-base**: `{report['merge_base'][:8]}`")
    lines.append(
        f"- **Triage cursor (`since`)**: `{report['since']['sha'][:8]}` "
        f"(source: `{report['since']['source']}`)"
    )
    wt = report["working_tree"]
    wt_status = "Clean" if wt["clean"] else f"DIRTY ({len(wt['changes'])} changed/untracked paths)"
    lines.append(f"- **Working tree**: {wt_status}")
    if not rem["push_disabled"]:
        lines.append("- **WARNING**: Push URL for upstream remote is NOT `DISABLED`. Run `git remote set-url --push upstream DISABLED`.")
    lines.append("")

    fork = report["fork_footprint"]
    lines.append("## Live Fork Footprint (`merge-base..HEAD`)")
    lines.append(
        f"- **Fork commits ahead of merge-base**: {fork['commit_count']}"
    )
    lines.append(
        f"- **Fork-modified files**: {len(fork['modified_files'])}"
    )
    if fork["recent_commits"]:
        lines.append("- **Recent fork commits**:")
        for c in fork["recent_commits"][:15]:
            lines.append(f"  - `{c['short_sha']}` {c['subject']}")
    if fork["undocumented_files"]:
        lines.append("- **Undocumented fork-modified files** (not matched by `DIV-XXX` in `docs/zeronium/differences.md` — inspect before triaging!):")
        for f in fork["undocumented_files"][:30]:
            lines.append(f"  - `{f}`")
        if len(fork["undocumented_files"]) > 30:
            lines.append(f"  - ... and {len(fork['undocumented_files']) - 30} more")
    else:
        lines.append("- **Undocumented fork-modified files**: None")
    lines.append("")

    commits = report["incoming_commits"]
    lines.append(f"## Incoming Upstream Commits (`{report['since']['sha'][:8]}..{report['upstream_tip']['ref']}`)")
    if not commits:
        lines.append("")
        lines.append("No new untriaged upstream commits found. `zeronium` is already triaged up to upstream tip.")
        return "\n".join(lines)

    lines.append("")
    lines.append(f"Found **{len(commits)}** untriaged commit(s) (oldest to newest):")
    lines.append("")
    lines.append("| # | Commit | Date | PR | Risk | Zones | Fork Overlaps | Boundary Flags | Subject |")
    lines.append("| --- | --- | --- | --- | --- | --- | --- | --- | --- |")
    for idx, c in enumerate(commits, 1):
        pr = c["pr"] or "—"
        zones_s = ", ".join(c["zones"]) if c["zones"] else "—"
        ov_s = ", ".join(f"`{p}`" for p in c["fork_overlaps"][:3]) if c["fork_overlaps"] else "None"
        if len(c["fork_overlaps"]) > 3:
            ov_s += f" (+{len(c['fork_overlaps']) - 3})"
        flags_s = ", ".join(f"`{f}`" for f in c["boundary_flags"]) if c["boundary_flags"] else "—"
        subj = c["subject"].replace("|", "\\|")
        lines.append(
            f"| {idx} | `{c['short_sha']}` | {c['date']} | {pr} | **{c['preliminary_risk']}** | {zones_s} | {ov_s} | {flags_s} | {subj} |"
        )

    lines.append("")
    lines.append("### Commit Details & Heuristic Hints")
    for idx, c in enumerate(commits, 1):
        lines.append(
            f"{idx}. **`{c['short_sha']}` — {c['subject']}** "
            f"(+{c['insertions']}/-{c['deletions']}, {c['file_count']} files)"
        )
        lines.append(f"   - **Hint**: {c['triage_hint']}")
        if c["fork_overlaps"]:
            lines.append("   - **Direct fork overlap**: " + ", ".join(f"`{p}`" for p in c["fork_overlaps"]))
        top_files = [f"`{f['status']} {f['path']}`" for f in c["files"][:8]]
        if len(c["files"]) > 8:
            top_files.append(f"... (+{len(c['files']) - 8} more)")
        if top_files:
            lines.append("   - **Files**: " + ", ".join(top_files))

    return "\n".join(lines)


def main() -> int:
    parser = argparse.ArgumentParser(description="Inspect upstream zeronsh/zeron commits against zeronium.")
    parser.add_argument("--remote", default=DEFAULT_UPSTREAM_REMOTE, help="Upstream git remote name (default: upstream)")
    parser.add_argument("--branch", default=None, help="Upstream branch name (default: from sync-log.md or main)")
    parser.add_argument("--since", default=None, help="Override start commit/ref instead of sync-log.md cursor")
    parser.add_argument("--commit", default=None, help="Inspect a single specific upstream commit SHA")
    parser.add_argument("--no-fetch", action="store_true", help="Skip git fetch (offline / cached inspection)")
    parser.add_argument("--no-setup-remote", action="store_true", help="Fail instead of auto-adding missing upstream remote")
    parser.add_argument("--format", choices=["markdown", "json"], default="markdown", help="Output format")
    args = parser.parse_args()

    try:
        repo_root = Path(run_git(["rev-parse", "--show-toplevel"], Path.cwd()).stdout.strip())
    except RuntimeError as exc:
        print(f"Error: {exc}", file=sys.stderr)
        return 1

    skill_dir = Path(__file__).resolve().parent.parent
    sync_log_path = skill_dir / "references" / "sync-log.md"
    divergences_path = repo_root / "docs" / "zeronium" / "differences.md"

    meta = parse_sync_log_metadata(sync_log_path)
    upstream_url = meta.get("upstream_repo", DEFAULT_UPSTREAM_URL)
    upstream_branch = args.branch or meta.get("upstream_branch", DEFAULT_UPSTREAM_BRANCH)

    remote_info = ensure_upstream_remote(repo_root, args.remote, upstream_url, auto_setup=not args.no_setup_remote)

    if not args.no_fetch:
        run_git(["fetch", args.remote, upstream_branch, "--no-tags"], repo_root)

    upstream_ref = f"{args.remote}/{upstream_branch}"
    if not commit_exists(repo_root, upstream_ref):
        print(f"Error: Upstream ref '{upstream_ref}' does not exist locally. Run without --no-fetch.", file=sys.stderr)
        return 1

    wt_lines = [l for l in run_git(["status", "--short"], repo_root).stdout.splitlines() if l.strip()]
    head_branch = run_git(["rev-parse", "--abbrev-ref", "HEAD"], repo_root).stdout.strip()
    head_sha = run_git(["rev-parse", "HEAD"], repo_root).stdout.strip()
    head_subj = run_git(["show", "-s", "--format=%s", "HEAD"], repo_root).stdout.strip()

    tip_sha = run_git(["rev-parse", upstream_ref], repo_root).stdout.strip()
    tip_subj = run_git(["show", "-s", "--format=%s", upstream_ref], repo_root).stdout.strip()

    merge_base = run_git(["merge-base", "HEAD", upstream_ref], repo_root).stdout.strip()

    # Live fork footprint
    fork_commits_raw = run_git(
        ["log", "--format=%H%x1f%h%x1f%s", f"{merge_base}..HEAD"], repo_root
    ).stdout.splitlines()
    fork_commits = []
    for line in fork_commits_raw:
        if not line.strip():
            continue
        f_sha, f_short, f_subj = line.split("\x1f", 2)
        fork_commits.append({"sha": f_sha, "short_sha": f_short, "subject": f_subj})

    fork_diff_lines = run_git(
        ["diff", "--name-only", f"{merge_base}..HEAD"], repo_root
    ).stdout.splitlines()
    fork_modified_files = sorted({l.strip() for l in fork_diff_lines if l.strip()})
    fork_files_set = set(fork_modified_files)

    documented_globs = parse_documented_divergence_globs(divergences_path)
    undocumented_files = [
        f for f in fork_modified_files if not any(match_glob(f, pat) for pat in documented_globs)
    ]

    if args.commit:
        if not commit_exists(repo_root, args.commit):
            print(f"Error: Commit '{args.commit}' not found.", file=sys.stderr)
            return 1
        detail = get_commit_details(repo_root, args.commit, fork_files_set)
        if args.format == "json":
            print(json.dumps(detail, indent=2))
        else:
            print(f"## Commit `{detail['short_sha']}` — {detail['subject']}")
            print(f"- **Date**: {detail['date']} | **Author**: {detail['author']} | **PR**: {detail['pr'] or '—'}")
            print(f"- **Risk**: **{detail['preliminary_risk']}** | **Zones**: {', '.join(detail['zones'])}")
            print(f"- **Hint**: {detail['triage_hint']}")
            print(f"- **Boundary flags**: {', '.join(detail['boundary_flags']) or 'None'}")
            print(f"- **Direct fork overlaps**: {', '.join(detail['fork_overlaps']) or 'None'}")
            print("- **Files**:")
            for f in detail["files"]:
                print(f"  - `{f['status']}` `{f['path']}` ({f['zone']})")
        return 0

    # Determine triage cursor
    if args.since:
        since_sha = run_git(["rev-parse", args.since], repo_root).stdout.strip()
        since_source = f"--since ({args.since})"
    elif meta.get("last_triaged_upstream_sha") and commit_exists(repo_root, meta["last_triaged_upstream_sha"]):
        since_sha = run_git(["rev-parse", meta["last_triaged_upstream_sha"]], repo_root).stdout.strip()
        since_source = "references/sync-log.md"
    else:
        since_sha = merge_base
        since_source = "git merge-base fallback"

    incoming_shas = [
        s.strip()
        for s in run_git(
            ["log", "--reverse", "--first-parent", "--format=%H", f"{since_sha}..{upstream_ref}"],
            repo_root,
        ).stdout.splitlines()
        if s.strip()
    ]
    incoming_commits = [get_commit_details(repo_root, sha, fork_files_set) for sha in incoming_shas]

    report: dict[str, Any] = {
        "remote": remote_info,
        "working_tree": {"clean": len(wt_lines) == 0, "changes": wt_lines},
        "head": {"branch": head_branch, "sha": head_sha, "short_sha": head_sha[:8], "subject": head_subj},
        "upstream_tip": {"ref": upstream_ref, "sha": tip_sha, "short_sha": tip_sha[:8], "subject": tip_subj},
        "merge_base": merge_base,
        "since": {"sha": since_sha, "source": since_source},
        "fork_footprint": {
            "commit_count": len(fork_commits),
            "modified_files": fork_modified_files,
            "undocumented_files": undocumented_files,
            "recent_commits": fork_commits,
        },
        "incoming_commits": incoming_commits,
    }

    if args.format == "json":
        print(json.dumps(report, indent=2))
    else:
        print(render_markdown(report))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

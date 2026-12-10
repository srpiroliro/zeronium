#!/usr/bin/env python3
"""Fetch and manage local shallow caches of external reference repositories.

Zero external dependencies (Python 3 stdlib only).

Features:
  - Parses curated reference repositories from references/catalog.md
  - Also supports ad-hoc external git URLs or GitHub `owner/repo` targets
    (never restricts lookups to the catalog)
  - Caches shallow read-only clones outside git history:
      1) $ZERONIUM_REFS_DIR (if set)
      2) ~/.cache/zeronium-refs (shared across worktrees, if writable)
      3) <repo-root>/.refs (gitignored fallback for workspace-only sandboxes)
  - Automatically falls back from SSH to HTTPS for public GitHub repos when
    SSH auth is unavailable
"""

from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path
from typing import Any


LICENSE_CANDIDATES = (
    "LICENSE",
    "LICENSE.md",
    "LICENSE.txt",
    "COPYING",
    "COPYING.md",
    "LICENSE-MIT",
    "LICENSE-APACHE",
)


def run_git(args: list[str], cwd: Path | None = None, check: bool = True) -> subprocess.CompletedProcess[str]:
    env = os.environ.copy()
    env.setdefault("GIT_TERMINAL_PROMPT", "0")
    proc = subprocess.run(
        ["git", *args],
        cwd=str(cwd) if cwd else None,
        text=True,
        capture_output=True,
        check=False,
        env=env,
    )
    if check and proc.returncode != 0:
        raise RuntimeError(f"git {' '.join(args)} failed ({proc.returncode}): {proc.stderr.strip()}")
    return proc


def find_repo_root() -> Path:
    proc = run_git(["rev-parse", "--show-toplevel"], cwd=Path.cwd(), check=False)
    if proc.returncode == 0 and proc.stdout.strip():
        return Path(proc.stdout.strip())
    return Path.cwd()


def resolve_cache_dir(repo_root: Path, override: str | None = None) -> Path:
    candidates: list[Path] = []
    if override:
        candidates.append(Path(override).expanduser())
    elif os.environ.get("ZERONIUM_REFS_DIR"):
        candidates.append(Path(os.environ["ZERONIUM_REFS_DIR"]).expanduser())
    else:
        candidates.append(Path.home() / ".cache" / "zeronium-refs")
        candidates.append(repo_root / ".refs")

    last_err: Exception | None = None
    for path in candidates:
        try:
            path.mkdir(parents=True, exist_ok=True)
            probe = path / ".write-probe"
            probe.write_text("", encoding="utf-8")
            probe.unlink()
            return path
        except OSError as exc:
            last_err = exc
    raise RuntimeError(f"Unable to create writable refs cache directory: {last_err}")


def parse_catalog(catalog_path: Path) -> dict[str, dict[str, Any]]:
    """Parse curated entries from references/catalog.md."""
    entries: dict[str, dict[str, Any]] = {}
    if not catalog_path.exists():
        return entries

    text = catalog_path.read_text(encoding="utf-8")
    current_slug: str | None = None
    in_curated = False

    for raw_line in text.splitlines():
        line = raw_line.strip()
        if line.startswith("## Curated Projects"):
            in_curated = True
            continue
        if in_curated and line.startswith("## ") and not line.startswith("### "):
            break
        if not in_curated:
            continue

        header_match = re.match(r"^###\s+`([^`]+)`(?:\s*[—–-]\s*(.+))?$", line)
        if header_match:
            slug = header_match.group(1).strip()
            title = (header_match.group(2) or slug).strip()
            current_slug = slug
            entries[slug] = {
                "slug": slug,
                "name": title,
                "repo": "",
                "https_mirror": "",
                "tags": [],
                "stack": "",
                "license": "",
            }
            continue

        if current_slug is None:
            continue

        entry = entries[current_slug]
        m_repo = re.match(r"^-\s+\*\*Repo:\*\*\s+`([^`]+)`", line)
        if m_repo:
            entry["repo"] = m_repo.group(1).strip()
            continue

        m_https = re.match(r"^-\s+\*\*HTTPS Mirror:\*\*\s+`([^`]+)`", line)
        if m_https:
            entry["https_mirror"] = m_https.group(1).strip()
            continue

        m_tags = re.match(r"^-\s+\*\*Tags:\*\*\s+(.+)$", line)
        if m_tags:
            entry["tags"] = re.findall(r"`([^`]+)`", m_tags.group(1))
            continue

        m_stack = re.match(r"^-\s+\*\*Stack:\*\*\s+(.+)$", line)
        if m_stack:
            entry["stack"] = m_stack.group(1).strip()
            continue

        m_lic = re.match(r"^-\s+\*\*License:\*\*\s+(.+)$", line)
        if m_lic:
            entry["license"] = m_lic.group(1).strip()
            continue

    return entries


def github_https_fallback(url: str) -> str | None:
    """Convert git@github.com:org/repo(.git) to https://github.com/org/repo.git."""
    m = re.match(r"^git@github\.com:([^/]+/[^/]+?)(?:\.git)?$", url.strip())
    if m:
        return f"https://github.com/{m.group(1)}.git"
    return None


def slugify_target(target: str) -> str:
    cleaned = target.strip().rstrip("/")
    cleaned = re.sub(r"\.git$", "", cleaned)
    # Extract last 1-2 path segments for readability without collisions
    cleaned = re.sub(r"^git@[^:]+:", "", cleaned)
    cleaned = re.sub(r"^https?://[^/]+/", "", cleaned)
    cleaned = re.sub(r"^ssh://[^/]+/", "", cleaned)
    slug = re.sub(r"[^a-zA-Z0-9._-]+", "-", cleaned).strip("-").lower()
    return slug or "external-ref"


def looks_like_url_or_gh_shorthand(target: str) -> bool:
    if any(target.startswith(p) for p in ("git@", "https://", "http://", "ssh://", "file://")):
        return True
    if re.match(r"^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$", target):
        return True
    return False


def expand_target_urls(target: str, catalog: dict[str, dict[str, Any]], slug_override: str | None) -> tuple[str, list[str], bool]:
    """Return (slug, candidate_urls, in_catalog)."""
    if target in catalog:
        entry = catalog[target]
        urls: list[str] = []
        if entry.get("repo"):
            urls.append(entry["repo"])
        if entry.get("https_mirror") and entry["https_mirror"] not in urls:
            urls.append(entry["https_mirror"])
        fb = github_https_fallback(entry.get("repo", ""))
        if fb and fb not in urls:
            urls.append(fb)
        if not urls:
            raise RuntimeError(f"Catalog entry '{target}' has no Repo URL configured.")
        return slug_override or target, urls, True

    if not looks_like_url_or_gh_shorthand(target):
        known = ", ".join(sorted(catalog)) or "(none)"
        raise RuntimeError(
            f"Unknown catalog slug '{target}' (known: {known}). "
            "Pass a git URL or GitHub 'owner/repo' to fetch an ad-hoc external repository."
        )

    if re.match(r"^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$", target):
        urls = [f"https://github.com/{target}.git", f"git@github.com:{target}.git"]
    else:
        urls = [target]
        fb = github_https_fallback(target)
        if fb and fb not in urls:
            urls.append(fb)

    slug = slug_override or slugify_target(target)
    return slug, urls, False


def detect_license(repo_dir: Path) -> dict[str, Any]:
    for name in LICENSE_CANDIDATES:
        candidate = repo_dir / name
        if candidate.is_file():
            try:
                head_lines = [
                    l.strip()
                    for l in candidate.read_text(encoding="utf-8", errors="replace").splitlines()[:6]
                    if l.strip()
                ]
            except OSError:
                head_lines = []
            return {"file": name, "preview": " | ".join(head_lines[:3])}
    # Fallback: check package.json or Cargo.toml license field
    pkg = repo_dir / "package.json"
    if pkg.is_file():
        try:
            data = json.loads(pkg.read_text(encoding="utf-8", errors="replace"))
            if isinstance(data, dict) and data.get("license"):
                return {"file": "package.json", "preview": str(data["license"])}
        except Exception:
            pass
    return {"file": None, "preview": "Not detected (inspect repository manually)"}


def inspect_cached_repo(repo_dir: Path, slug: str, in_catalog: bool) -> dict[str, Any]:
    sha = run_git(["rev-parse", "HEAD"], cwd=repo_dir).stdout.strip()
    short_sha = run_git(["rev-parse", "--short", "HEAD"], cwd=repo_dir).stdout.strip()
    branch = run_git(["rev-parse", "--abbrev-ref", "HEAD"], cwd=repo_dir).stdout.strip()
    commit_date = run_git(["show", "-s", "--format=%cs", "HEAD"], cwd=repo_dir).stdout.strip()
    subject = run_git(["show", "-s", "--format=%s", "HEAD"], cwd=repo_dir).stdout.strip()
    remote_url = run_git(["remote", "get-url", "origin"], cwd=repo_dir, check=False).stdout.strip()
    top_entries = sorted(
        p.name + ("/" if p.is_dir() else "")
        for p in repo_dir.iterdir()
        if p.name != ".git"
    )
    return {
        "slug": slug,
        "in_catalog": in_catalog,
        "path": str(repo_dir),
        "remote_url": remote_url,
        "branch": branch,
        "sha": sha,
        "short_sha": short_sha,
        "commit_date": commit_date,
        "subject": subject,
        "license": detect_license(repo_dir),
        "top_level": top_entries[:40],
    }


def cmd_list(catalog: dict[str, dict[str, Any]], cache_dir: Path, fmt: str) -> int:
    rows: list[dict[str, Any]] = []
    seen_slugs: set[str] = set()

    for slug, entry in sorted(catalog.items()):
        seen_slugs.add(slug)
        local_dir = cache_dir / slug
        cached = (local_dir / ".git").exists()
        short_sha = ""
        if cached:
            proc = run_git(["rev-parse", "--short", "HEAD"], cwd=local_dir, check=False)
            short_sha = proc.stdout.strip() if proc.returncode == 0 else ""
        rows.append(
            {
                "slug": slug,
                "name": entry["name"],
                "in_catalog": True,
                "repo": entry["repo"],
                "tags": entry["tags"],
                "cached": cached,
                "short_sha": short_sha,
                "path": str(local_dir) if cached else None,
            }
        )

    # Also show ad-hoc cached repos outside the catalog
    if cache_dir.exists():
        for child in sorted(cache_dir.iterdir()):
            if child.is_dir() and (child / ".git").exists() and child.name not in seen_slugs:
                proc = run_git(["rev-parse", "--short", "HEAD"], cwd=child, check=False)
                remote = run_git(["remote", "get-url", "origin"], cwd=child, check=False).stdout.strip()
                rows.append(
                    {
                        "slug": child.name,
                        "name": "(ad-hoc cached)",
                        "in_catalog": False,
                        "repo": remote,
                        "tags": [],
                        "cached": True,
                        "short_sha": proc.stdout.strip() if proc.returncode == 0 else "",
                        "path": str(child),
                    }
                )

    if fmt == "json":
        print(json.dumps({"cache_dir": str(cache_dir), "repos": rows}, indent=2))
        return 0

    print(f"Cache directory: {cache_dir}")
    print()
    if not rows:
        print("No reference repositories registered or cached.")
        return 0

    print("| Slug | Source | Cached | SHA | Tags |")
    print("| --- | --- | --- | --- | --- |")
    for r in rows:
        src = "catalog" if r["in_catalog"] else "ad-hoc"
        cached_str = "yes" if r["cached"] else "no"
        sha = f"`{r['short_sha']}`" if r["short_sha"] else "—"
        tags = ", ".join(f"`{t}`" for t in r["tags"][:6]) or "—"
        print(f"| `{r['slug']}` | {src} | {cached_str} | {sha} | {tags} |")
    return 0


def cmd_ensure(
    target: str,
    catalog: dict[str, dict[str, Any]],
    cache_dir: Path,
    slug_override: str | None,
    branch: str | None,
    depth: int,
    update: bool,
    fmt: str,
) -> int:
    slug, urls, in_catalog = expand_target_urls(target, catalog, slug_override)
    dest = cache_dir / slug
    action = "cached"

    if not (dest / ".git").exists():
        if dest.exists():
            shutil.rmtree(dest)
        errors: list[str] = []
        cloned = False
        for url in urls:
            clone_args = ["clone", "--depth", str(depth), "--single-branch"]
            if branch:
                clone_args.extend(["--branch", branch])
            clone_args.extend([url, str(dest)])
            proc = run_git(clone_args, check=False)
            if proc.returncode == 0:
                cloned = True
                action = "cloned"
                # Mark push URL disabled so reference clones remain read-only
                run_git(["remote", "set-url", "--push", "origin", "DISABLED"], cwd=dest, check=False)
                break
            errors.append(f"{url}: {proc.stderr.strip()}")
            if dest.exists():
                shutil.rmtree(dest, ignore_errors=True)
        if not cloned:
            raise RuntimeError("Failed to clone target from all candidate URLs:\n  - " + "\n  - ".join(errors))
    elif update:
        fetch_args = ["fetch", "--depth", str(depth), "origin"]
        if branch:
            fetch_args.append(branch)
        proc = run_git(fetch_args, cwd=dest, check=False)
        if proc.returncode != 0:
            # Try fallback URL if origin failed (e.g., SSH -> HTTPS)
            current_origin = run_git(["remote", "get-url", "origin"], cwd=dest, check=False).stdout.strip()
            fallback_ok = False
            for url in urls:
                if url == current_origin:
                    continue
                run_git(["remote", "set-url", "origin", url], cwd=dest, check=False)
                run_git(["remote", "set-url", "--push", "origin", "DISABLED"], cwd=dest, check=False)
                retry = run_git(fetch_args, cwd=dest, check=False)
                if retry.returncode == 0:
                    fallback_ok = True
                    break
            if not fallback_ok:
                raise RuntimeError(f"Failed to update '{slug}': {proc.stderr.strip()}")
        target_ref = f"origin/{branch}" if branch else "FETCH_HEAD"
        run_git(["reset", "--hard", target_ref], cwd=dest)
        action = "updated"

    info = inspect_cached_repo(dest, slug, in_catalog)
    info["action"] = action

    if fmt == "json":
        print(json.dumps(info, indent=2))
        return 0

    print(f"Reference `{info['slug']}` ({action})")
    print(f"- **Path:** `{info['path']}`")
    print(f"- **Remote:** `{info['remote_url']}`")
    print(f"- **HEAD:** `{info['short_sha']}` ({info['commit_date']}) on `{info['branch']}` — {info['subject']}")
    lic = info["license"]
    print(f"- **License:** {lic['file'] or 'Unknown'} — {lic['preview']}")
    print(f"- **Top-level:** {', '.join(f'`{e}`' for e in info['top_level'][:20])}")
    return 0


def cmd_info(slug: str, catalog: dict[str, dict[str, Any]], cache_dir: Path, fmt: str) -> int:
    dest = cache_dir / slug
    if not (dest / ".git").exists():
        raise RuntimeError(f"'{slug}' is not cached at {dest}. Run `ensure {slug}` first.")
    info = inspect_cached_repo(dest, slug, slug in catalog)
    if fmt == "json":
        print(json.dumps(info, indent=2))
        return 0
    print(f"Reference `{info['slug']}` (cached)")
    print(f"- **Path:** `{info['path']}`")
    print(f"- **Remote:** `{info['remote_url']}`")
    print(f"- **HEAD:** `{info['short_sha']}` ({info['commit_date']}) on `{info['branch']}` — {info['subject']}")
    lic = info["license"]
    print(f"- **License:** {lic['file'] or 'Unknown'} — {lic['preview']}")
    print(f"- **Top-level:** {', '.join(f'`{e}`' for e in info['top_level'][:20])}")
    return 0


def cmd_clean(slug: str | None, clean_all: bool, cache_dir: Path) -> int:
    if clean_all:
        removed: list[str] = []
        if cache_dir.exists():
            for child in sorted(cache_dir.iterdir()):
                if child.is_dir():
                    shutil.rmtree(child)
                    removed.append(child.name)
        print(f"Removed {len(removed)} cached repo(s) from {cache_dir}: {', '.join(removed) or '(none)'}")
        return 0

    if not slug:
        raise RuntimeError("Specify a <slug> or pass --all.")
    target = cache_dir / slug
    if not target.exists():
        print(f"Nothing cached at {target}")
        return 0
    shutil.rmtree(target)
    print(f"Removed cached reference `{slug}` ({target})")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description="Fetch and manage cached external reference repos for prior-art research.")
    parser.add_argument("--cache-dir", default=None, help="Override cache directory (default: $ZERONIUM_REFS_DIR or ~/.cache/zeronium-refs)")
    parser.add_argument("--format", choices=["markdown", "json"], default="markdown", help="Output format")

    sub = parser.add_subparsers(dest="command", required=True)

    sub.add_parser("list", help="List cataloged and locally cached reference repos")

    p_ensure = sub.add_parser("ensure", help="Clone (or reuse/update) a catalog slug, GitHub owner/repo, or git URL")
    p_ensure.add_argument("target", help="Catalog slug (e.g. t3code), GitHub owner/repo, or git URL")
    p_ensure.add_argument("--slug", default=None, help="Optional custom cache folder name")
    p_ensure.add_argument("--branch", default=None, help="Optional branch or tag to fetch")
    p_ensure.add_argument("--depth", type=int, default=1, help="Shallow clone depth (default: 1)")
    p_ensure.add_argument("--update", action="store_true", help="Fetch latest commits if already cached")

    p_info = sub.add_parser("info", help="Show metadata for an already-cached repo (offline)")
    p_info.add_argument("slug", help="Cached repo slug")

    p_clean = sub.add_parser("clean", help="Delete cached reference clone(s)")
    p_clean.add_argument("slug", nargs="?", default=None, help="Slug to remove")
    p_clean.add_argument("--all", action="store_true", help="Remove all cached clones")

    args = parser.parse_args()

    repo_root = find_repo_root()
    skill_dir = Path(__file__).resolve().parent.parent
    catalog_path = skill_dir / "references" / "catalog.md"
    catalog = parse_catalog(catalog_path)
    cache_dir = resolve_cache_dir(repo_root, args.cache_dir)

    try:
        if args.command == "list":
            return cmd_list(catalog, cache_dir, args.format)
        if args.command == "ensure":
            return cmd_ensure(
                args.target,
                catalog,
                cache_dir,
                args.slug,
                args.branch,
                args.depth,
                args.update,
                args.format,
            )
        if args.command == "info":
            return cmd_info(args.slug, catalog, cache_dir, args.format)
        if args.command == "clean":
            return cmd_clean(args.slug, args.all, cache_dir)
    except RuntimeError as exc:
        print(f"Error: {exc}", file=sys.stderr)
        return 1

    return 0


if __name__ == "__main__":
    raise SystemExit(main())

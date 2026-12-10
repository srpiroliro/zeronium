# Reference Projects Catalog

> **Non-Exclusive Starting Index:** Projects listed here are high-signal references we consult repeatedly. This catalog is **never** a restriction—agents remain free to inspect any other open-source repository, crate, specification, or service via `ref_fetch.py ensure <url-or-owner/repo>`, docs, or web search.

Machine-readable convention: `scripts/ref_fetch.py` parses each `### \`<slug>\`` section below using its `Repo` and optional `HTTPS Mirror` / `Tags` fields.

---

## Curated Projects

### `t3code` — T3 Code
- **Repo:** `git@github.com:pingdotgg/t3code.git`
- **HTTPS Mirror:** `https://github.com/pingdotgg/t3code.git`
- **Tags:** `ade`, `remote-transport`, `tailscale`, `ssh`, `lan`, `pairing`, `multi-route`, `mobile-client`, `agent-orchestration`, `source-control`, `issue-trackers`, `secrets`
- **Stack:** TypeScript / Effect monorepo (`apps/server`, `apps/web`, `apps/desktop`, `apps/mobile`, `packages/*`)
- **License:** MIT (`LICENSE`, verified at `e036e0ae`)
- **Best consulted for:**
  - Remote Tailscale connectivity & pairing (`packages/tailscale/`, `apps/server/`)
  - SSH remote transport & multi-route client runtime (`packages/ssh/`, `packages/client-runtime/`, `packages/contracts/`)
  - Agent provider / ACP abstractions (`packages/provider-*`, `packages/effect-acp`, `packages/effect-codex-app-server`)
  - Modular integrations: source control (`packages/source-control-*`), issue trackers (`packages/issue-tracker-*`), secret providers (`packages/secret-provider-*`)
  - Desktop & mobile ADE UX flows (`apps/desktop/`, `apps/web/`, `apps/mobile/`)
- **Notes / Key paths:**
  - `packages/tailscale/src/tailscale.ts` — Tailscale integration & tests
  - `packages/ssh/` — SSH transport utilities
  - `packages/client-runtime/` & `packages/contracts/` — Client connection runtime & shared wire contracts
  - `apps/server/` — Host backend server & remote pairing/routing
  - `apps/web/`, `apps/desktop/`, `apps/mobile/` — Multi-platform ADE clients

---

## How to Register a New Reference Project

Append a new entry under `## Curated Projects` using this structure:

```markdown
### `<slug>` — <Project Name>
- **Repo:** `<git-ssh-or-https-url>`
- **HTTPS Mirror:** `<optional-https-fallback-url>`
- **Tags:** `<comma-separated backtick tags>`
- **Stack:** `<primary languages / runtimes>`
- **License:** `<SPDX or summary>`
- **Best consulted for:**
  - <feature/problem area 1>
  - <feature/problem area 2>
- **Notes / Key paths:**
  - `<path/in/repo>` — <what lives there>
```

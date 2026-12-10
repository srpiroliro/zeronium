# Phase 1 Upstream Sync Triage Report Template

Present this report to the user at the end of Phase 1 and wait for explicit approval before making any code or git history changes.

```markdown
## Upstream Sync Triage: `<from-short-sha>..<to-short-sha>`

- **Upstream range**: `<count>` commits (`<from-ref>` -> `<to-ref>`)
- **Live fork drift**: `<fork-commit-count>` commits in `zeronium`, `<fork-file-count>` files modified
- **Undocumented fork files detected**: `<None | list of files needing DIV-XXX review>`
- **Recommended integration strategy**: `<Selective Cherry-Pick | Surgical Merge | Manual Port>` — `<1-sentence reason>`

### Critical / Conflicting Items Requiring Decision
> Highlight every `HOLD-FOR-REVIEW`, `TAKE-WITH-ADAPTATION`, or `Critical`/`High` blast-radius item first so nothing important is buried.

1. **`<Unit Name>` (`<PR/SHAs>`) — `<HOLD-FOR-REVIEW | TAKE-WITH-ADAPTATION>` (`<Critical | High>`)**
   - **What upstream changed**: `<concise summary from inspecting actual diff>`
   - **Conflict / impact on `zeronium`**: `<exact DIV-XXX or fork-modified files affected>`
   - **Options**:
     - A (Recommended): `<concrete option>`
     - B: `<alternative option>`

### Full Triage Table

| # | Change Unit | Upstream Ref | Zone(s) | Fork Overlap | Risk | Recommended Disposition | Notes / Required Adaptation |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | `<short title>` | `#1234` (`<sha>`) | `Zone 4 (Harness)` | None | `Low` | `TAKE` | `<why it is safe & useful>` |
| 2 | `<short title>` | `#1235` (`<sha>`) | `Zone 1 (Cloud)` | None | `Low` | `SKIP` | `DIV-002`: Cloudflare DO / WorkOS only |
| 3 | `<short title>` | `#1236` (`<sha>`) | `Zone 2 (Sync)` | `crates/rpc/...` | `High` | `TAKE-WITH-ADAPTATION` | `DIV-003`: adapt to direct LAN/Tailscale transport |

### Approval Needed
Reply to confirm:
- Approve the recommended dispositions and `<strategy>` as listed, **or**
- Override any row by `#` (e.g., "`#3 -> SKIP`, `#5 -> TAKE`").

No branch, merge, cherry-pick, or file edits will be executed until you approve.
```

# Prior-Art Research Report Templates

Use **Template A** for targeted single-project studies and **Template B** for multi-source solution comparisons. Keep sections concise and evidence-backed.

---

## Template A — Targeted Study ("How did Project X implement Y?")

```markdown
## Prior-Art Study: `<topic>` in `<project>`

- **Source:** `<repo-url>` @ `<short-sha>` (`<commit-date>`)
- **License:** `<SPDX / summary>` (clean-room pattern inspiration only)
- **Relevant `zeronium` baseline:** `<crates/files from docs/zeronium/features.md>`

### How `<project>` Solves It (Verified from Source)
1. **Entry point & configuration:** `<what triggers it>` (`<repo>@<sha>:<path>`)
2. **Core mechanism / protocol / state machine:** `<end-to-end flow>` (`<repo>@<sha>:<path>`)
3. **Edge cases & failure recovery:** `<reconnects, timeouts, auth/trust, fallback>` (`<repo>@<sha>:<path>`)

### Translation to `zeronium` (Checked Against `docs/zeronium/`)
- **Adopt / adapt:** `<concrete patterns, UX flows, or state transitions worth bringing over>`
- **Leave behind:** `<assumptions tied to the source stack or conflicting with docs/zeronium/differences.md>`
- **Where it maps in `zeronium`:** `<specific crates, apps/zgx modules, or docs>`
- **Alternative worth considering:** `<briefly note if another project/crate/protocol solves this differently>`
```

---

## Template B — Multi-Source Solution Discovery ("What are the options for Y?")

```markdown
## Solution Comparison: `<problem / feature>`

- **`zeronium` baseline (`docs/zeronium/`):** `<what already exists in zeronium + relevant invariants from docs/zeronium/differences.md>`
- **Sources consulted:** `<catalog repos + external OSS repos / crates / RFCs inspected, with SHAs or versions>`

### Candidate Approaches

| Option | Origin / Reference | Reuse Mode | Strengths | Trade-Offs / Risks | Fit with `docs/zeronium/` |
| --- | --- | --- | --- | --- | --- |
| A: `<name>` | `<repo@sha / crate>` | `Reuse crate` / `Adapt pattern` / `Hybrid` | `<pros>` | `<cons>` | `High` / `Medium` / `Low` |
| B: `<name>` | `<repo@sha / crate>` | `...` | `<pros>` | `<cons>` | `...` |
| C: `<name>` | `<repo@sha / crate>` | `...` | `<pros>` | `<cons>` | `...` |

### Recommendation
- **Recommended direction:** `<Option X (or hybrid of X + Y)>` — `<why it wins for zeronium>`
- **What we avoid reinventing:** `<specific libraries/protocols/patterns reused>`
- **Next steps & doc updates:** `<concrete implementation steps + updates to docs/zeronium/features.md / differences.md / comparisons/>`
```

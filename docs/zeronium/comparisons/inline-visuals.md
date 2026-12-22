# Inline Charts & Visual Replies

- **Date researched:** 2026-12-22
- **Source:** [`pingdotgg/t3code`](https://github.com/pingdotgg/t3code) at `d690956b` (MIT, © 2026 T3 Tools Inc.)
- **Question:** T3 Code shows charts in a reply, like an hourly bar chart with red event lines, labels above the plot, day labels under the bars, and peaks cut off at a cap. How does it work, and what should zeronium do to match it?
- **Outcome:** Keep zeronium's native `show_visual`. Add chart `groups`/`marks`/`rules` and cut-off bars, plus T3's "chart data with a trend or comparison" prompt rule (`DIV-026`).

## How T3 Code does it

It uses an agent tool pair. It does not detect tables in markdown, and it doesn't render the chart as an image.

| Piece | Where | What it does |
| --- | --- | --- |
| `html_preview` | `apps/server/src/mcp/toolkits/html/tools.ts` | Takes a full HTML document (a file path or inline, ≤ 512 KB). It renders the page in T3's bundled headless Chromium and returns a PNG, `contentHeight` and the console output, so the agent can check its page. |
| `html_render` | same file; constants in `packages/shared/src/htmlRender.ts` | *"Show a finished HTML page (chart, diagram, mockup) inline in this thread, above your final reply. Do not announce or restate the page."* It takes a `title` and a `height` (80–2000, copied from the preview's `contentHeight`). The page becomes a thread attachment shown in a sandboxed frame. |
| Prompt rule | `packages/provider-core/src/server/orchestrationInstructions.ts:57` | *"Answer data with a trend or comparison with a chart and show any visual asked for here: pass an HTML file or inline HTML to `html_preview`, then `html_render`. A screenshot file or text reply doesn't show it. Never start a server for it."* |
| Theme/layout contract | `HTML_RENDER_THEME_GUIDE`, `HTML_RENDER_LAYOUT_GUIDE` | Pages use T3's CSS variables (`--chart-1…6`, `--border`, `--muted`, …). The page has no background, outer card, banner or side padding, and a fluid width (728 px desktop, ~360 px phone). Charts get fixed pixel heights, and `vh` is rejected. |
| Evals | `evals/mcp-tool-use/cases/visual-preview.ndjson` | Check that the agent previews and then renders, never serves the page locally or opens it in a browser tab, and doesn't guess the height. |

The red lines, dotted day separators and "peaks above 80 are cut off" caption are not chart features. The agent wrote them into that page's HTML.

## zeronium before this change

`show_visual` already followed the same pattern: shown above the final reply, not to be restated, checked by running it before it's shown. The difference is the format. A visual is a sandboxed Luau script that zeronium draws natively on desktop (`apps/zgx/ui/ds/chart.luau`) and on iOS (`crates/mobile/src/visual/chart.rs`), with theme tokens instead of CSS variables. `ui.chart` covered plain bar, line, area and scatter charts. It had no event lines, no grouped axis labels and no cut-off cue. Drawing those by hand with `ui.canvas` took about 70 lines of pixel math and lost the built-in hover readout. The prompt only listed what `show_visual` is for; it didn't tell agents to chart data unprompted.

## What we adopted and what we left out

- **Adopted:** T3's prompt rule, adapted in `crates/mcp/src/jsonrpc.rs`: *"When an answer has data with a trend or a comparison, show it as a chart …; a markdown table or a screenshot file is not a chart."*
- **Adopted as chart features (DIV-026):**
  - `groups = { { label = "Tue 08", span = 24 }, … }` labels runs of categories once each, with dotted lines between them. The hover readout still names the single category.
  - `marks = { { x = 84 | "Fri 12:00", label, color } }` draws labelled vertical event lines. The labels sit in a strip above the plot and flip to the other side, or are dropped, rather than overlap.
  - `rules = { { y, label, color } }` draws labelled dashed lines at a value, and widens the axis to include it.
  - With a fixed `max`/`min`, bars past it end in a broken cap and lines ride the edge.
  - The desktop chart always reserves its legend/readout row, as iOS does, so the readout works for single unnamed series too.
- **Left out:** an HTML/webview renderer. zgx draws with the GPU and has no browser engine, and iOS draws visuals from Rust paint lists under the energy policy (`DIV-012`). Hosting HTML would mean shipping a webview on both platforms and bypassing native theming. The native chart now covers what the T3 example needed, and `ui.canvas` remains for anything bespoke.
- **Possible later:** something like T3's eval cases, checking that agents call `show_visual` for trend data and don't paste markdown tables.

-- Isolated visual-audit and interaction fixture for claim-to-tool-call citations.
-- Uses a realistic multi-paragraph reply plus a long document excerpt to verify:
-- 1. Only the hovered quote span highlights (never the whole sentence).
-- 2. The floating card anchors directly under the hovered quote, floating OVER
--    the paragraphs below it without pushing or reflowing content.
-- 3. Large excerpts stay bounded and scrollable inside the card, and the card
--    closes cleanly once the pointer leaves.

ui.theme.strict("warn")
local ds = require("@ds")
local Activity = require("@ds/activity")
local Markdown = require("@ds/markdown")
ds.setup()

local dark = ui.shared("audit.dark", true)

local CITATIONS_P1 = {
	{
		id = "c-retry",
		partId = "p1",
		start = 25,
		["end"] = 33,
		anchor = "retry.ts",
		toolId = "tool-edit-retry",
		status = "supported",
		source = "deterministic",
		kind = "edit",
		label = "Edited retry.ts",
		added = 3,
		removed = 2,
		language = "ts",
		clippedTop = true,
		clippedBottom = false,
		lines = {
			{ text = "    if (res.ok) return res", kind = "remove" },
			{ text = "  for (let i = 0; i < 3; i++) {", kind = "add" },
			{ text = "    const res = await fetch(url)", kind = "add" },
			{ text = "    if (res.ok || res.status < 500 && res.status !== 429) return res", kind = "add" },
			{ text = '    await sleep(backoffMs(i, res.headers.get("retry-after")))', kind = "add" },
		},
		target = { kind = "file", path = "src/retry.ts", line = 42, endLine = 47 },
	},
	{
		id = "c-queue",
		partId = "p1",
		start = 62,
		["end"] = 70,
		anchor = "queue.ts",
		toolId = "tool-edit-queue",
		status = "supported",
		source = "deterministic",
		kind = "edit",
		label = "Edited queue.ts",
		added = 2,
		removed = 1,
		language = "ts",
		clippedTop = true,
		clippedBottom = false,
		lines = {
			{ text = "  return base * Math.pow(2, attempt)", kind = "remove" },
			{ text = "  const cap = Math.min(30_000, base * 2 ** attempt)", kind = "add" },
			{ text = "  return Math.round(cap * (0.5 + Math.random() * 0.5))", kind = "add" },
		},
		target = { kind = "file", path = "src/queue.ts", line = 18, endLine = 21 },
	},
}

local CITATIONS_P2 = {
	{
		id = "c-tests",
		partId = "p2",
		start = 4,
		["end"] = 9,
		anchor = "1,842",
		toolId = "tool-exec-tests",
		status = "supported",
		source = "deterministic",
		kind = "exec",
		label = "Run test suite",
		meta = "4s",
		command = "pnpm test --run",
		clippedTop = false,
		clippedBottom = false,
		lines = {
			{ text = "Test Files  48 passed (48)", kind = "context" },
			{ text = "Tests       1,842 passed (1,842)", kind = "match", highlightStart = 12, highlightEnd = 17 },
		},
		target = { kind = "toolOutput" },
	},
	{
		id = "c-bench",
		partId = "p2",
		start = 47,
		["end"] = 51,
		anchor = "18ms",
		toolId = "tool-exec-bench",
		status = "supported",
		source = "deterministic",
		kind = "exec",
		label = "Benchmark load latency",
		meta = "3s",
		command = "node scripts/bench.mjs --load",
		clippedTop = false,
		clippedBottom = false,
		lines = {
			{ text = "50,000 requests, 0 errors, 0 timeouts", kind = "context" },
			{ text = "p50  4ms    p95  11ms    p99  18ms", kind = "match", highlightStart = 30, highlightEnd = 34 },
		},
		target = { kind = "toolOutput" },
	},
}

local CITATIONS_P3 = {
	{
		id = "c-stripe",
		partId = "p3",
		start = 30,
		["end"] = 39,
		anchor = "100 req/s",
		toolId = "tool-web-stripe",
		status = "supported",
		source = "attributed",
		kind = "webPage",
		label = "docs.stripe.com",
		meta = "Rate limits",
		clippedTop = false,
		clippedBottom = true,
		quote = "For most APIs, Stripe allows up to 100 read operations per second and 100 write operations per second in live mode.",
		lines = {
			{ text = "For most APIs, Stripe allows up to 100 read operations per second", kind = "match", highlightStart = 35, highlightEnd = 65 },
			{ text = "and 100 write operations per second in live mode, with burst headroom", kind = "context" },
			{ text = "automatically throttled via HTTP 429 and Retry-After headers.", kind = "context" },
		},
		target = {
			kind = "webPage",
			url = "https://docs.stripe.com/rate-limits",
			title = "Rate limits",
		},
	},
	{
		id = "c-msa",
		partId = "p3",
		start = 59,
		["end"] = 80,
		anchor = "30-day written notice",
		toolId = "tool-doc-msa",
		status = "supported",
		source = "attributed",
		kind = "document",
		label = "Read msa-2026.pdf",
		meta = "p. 12",
		clippedTop = true,
		clippedBottom = true,
		quote = "Either party may terminate this Agreement upon thirty (30) days' prior written notice delivered to the designated legal contact.",
		lines = {
			{ text = "Section 9.2 Termination for Convenience", kind = "context" },
			{ text = "Either party may terminate this Agreement upon thirty (30) days' prior", kind = "match", highlightStart = 47, highlightEnd = 70 },
			{ text = "written notice delivered to the designated legal contact, provided all", kind = "match", highlightStart = 0, highlightEnd = 14 },
			{ text = "accrued usage fees through the effective termination date are settled.", kind = "context" },
			{ text = "Section 9.3 Post-Termination Data Export", kind = "context" },
			{ text = "Upon receipt of notice, Provider shall preserve workspace exports for", kind = "context" },
			{ text = "fourteen (14) calendar days in standard JSON archive format so the", kind = "context" },
			{ text = "Customer can complete an orderly migration without service disruption.", kind = "context" },
			{ text = "Section 9.4 Survival of Confidentiality Obligations", kind = "context" },
			{ text = "Confidentiality, indemnification, and limitation of liability clauses", kind = "context" },
			{ text = "shall remain in full force for three (3) years following termination.", kind = "context" },
			{ text = "Any pending work orders automatically wind down at the notice cutoff.", kind = "context" },
		},
		target = {
			kind = "document",
			path = "docs/contracts/msa-2026.pdf",
			page = 12,
			heading = "Section 9.2 Termination for Convenience",
		},
	},
}

local ALL_CITATIONS: { [string]: any } = {}
for _, c in CITATIONS_P1 do
	ALL_CITATIONS[c.id] = c
end
for _, c in CITATIONS_P2 do
	ALL_CITATIONS[c.id] = c
end
for _, c in CITATIONS_P3 do
	ALL_CITATIONS[c.id] = c
end

local TOOLS = {
	{ id = "tool-edit-retry", kind = "edit", verb = "Edited", target = "src/retry.ts", stats = "+3 -2" },
	{ id = "tool-edit-queue", kind = "edit", verb = "Edited", target = "src/queue.ts", stats = "+2 -1" },
	{ id = "tool-exec-tests", kind = "command", verb = "Ran", target = "pnpm test --run", output = "Test Files  48 passed (48)\nTests       1,842 passed (1,842)" },
	{ id = "tool-exec-bench", kind = "command", verb = "Ran", target = "node scripts/bench.mjs --load", output = "50,000 requests, 0 errors, 0 timeouts\np50  4ms    p95  11ms    p99  18ms" },
	{ id = "tool-web-stripe", kind = "web", verb = "Fetched", target = "https://docs.stripe.com/rate-limits" },
	{ id = "tool-doc-msa", kind = "read", verb = "Read", target = "docs/contracts/msa-2026.pdf" },
}

local PROSE_P1 = "Fixed the retry storm in retry.ts and capped jitter backoff in queue.ts so transient upstream 503 responses no longer amplify worker retries across the cluster."
local PROSE_P2 = "All 1,842 tests pass, and p99 latency dropped to 18ms under sustained load with zero timeouts across the replay harness."
local PROSE_P3 = "Traffic stays within Stripe's 100 req/s limit and honors the 30-day written notice requirement documented in the master services agreement."

local last_opened = ui.state("citations_fixture_opened", "")
local reveal_req = ui.state("activity_reveal_request", nil :: { group: string?, tool: string, seq: number }?)
local reveal_seq = 0

local function on_open_citation(c: any)
	last_opened:set(c.id or "")
	if c.target and c.target.kind == "toolOutput" then
		reveal_seq += 1
		reveal_req:set({ tool = c.toolId, seq = reveal_seq })
	end
end

local function preview_anchor(x: number, y: number, w: number): any
	return {
		x = x,
		y = y,
		w = w,
		h = 24,
		node_x = 64,
		node_y = y,
		node_w = 620,
		node_h = 48,
	}
end

ui.command {
	id = "hover_clear",
	title = "Clear citation hover",
	run = function()
		ds.CitationCard._reset()
	end,
}

ui.command {
	id = "hover_retry",
	title = "Show retry.ts edit card",
	run = function()
		ds.CitationCard.hover(ALL_CITATIONS["c-retry"], preview_anchor(232, 86, 56), on_open_citation)
	end,
}

ui.command {
	id = "hover_bench",
	title = "Show bench exec card",
	run = function()
		ds.CitationCard.hover(ALL_CITATIONS["c-bench"], preview_anchor(408, 150, 38), on_open_citation)
	end,
}

ui.command {
	id = "hover_stripe",
	title = "Show Stripe web quote card",
	run = function()
		ds.CitationCard.hover(ALL_CITATIONS["c-stripe"], preview_anchor(274, 214, 72), on_open_citation)
	end,
}

ui.command {
	id = "hover_msa",
	title = "Show MSA PDF quote card",
	run = function()
		ds.CitationCard.hover(ALL_CITATIONS["c-msa"], preview_anchor(446, 214, 154), on_open_citation)
	end,
}

return ui.overlay {
	id = "citations-fixture",
	w_full = true,
	h_full = true,
	theme = function()
		return if dark:get() then "zeronium-dark" else "zeronium-light"
	end,
	bg = "$background",
	ui.column {
		id = "citations-stage",
		w_full = true,
		h_full = true,
		px = ui.raw(64, "centered editorial stage margin"),
		pt = ui.raw(40, "stage top breathing room"),
		pb = ui.raw(40, "stage bottom breathing room"),
		items = "start",
		ui.column {
			id = "citations-reply",
			w_full = true,
			max_w = ui.raw(640, "transcript reply measure"),
			gap = "$space.4",
			Activity {
				key = "fixture-activity",
				live = function(): boolean
					return false
				end,
				summary = function(): string
					return "Worked"
				end,
				tools = function(): { any }
					return TOOLS
				end,
			},
			ui.column {
				id = "citations-prose-1",
				w_full = true,
				Markdown {
					text = PROSE_P1,
					citations = CITATIONS_P1,
					on_open_citation = on_open_citation,
				},
			},
			ui.column {
				id = "citations-prose-2",
				w_full = true,
				Markdown {
					text = PROSE_P2,
					citations = CITATIONS_P2,
					on_open_citation = on_open_citation,
				},
			},
			ui.column {
				id = "citations-prose-3",
				w_full = true,
				Markdown {
					text = PROSE_P3,
					citations = CITATIONS_P3,
					on_open_citation = on_open_citation,
				},
			},
		},
	},
	ds.CitationCard.Host {},
}

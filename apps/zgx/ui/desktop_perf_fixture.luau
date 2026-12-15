ui.theme.strict("warn")
local ds = require("@ds")
ds.setup()
require("@app/screens/language")

local Activity = require("@ds/activity")
local Math = require("@ds/math")
local Syntax = require("@ds/syntax")
local Source = require("@ds/math_source")
local Find = require("@app/screens/chat/find")
local MarkdownFind = require("@ds/markdown_find")

local result = ui.shared("perf.result", "")
local math_calls = ui.shared("perf.math_calls", 0)
local math_path_calls = ui.shared("perf.math_path_calls", 0)
local mode = ui.state("perf_mode", "idle")
local tool_count = ui.state("perf_tool_count", 4)

-- Instrument Math.lay_out with a counting wrapper for the math mount test.
local stub = Math :: any
local real_stub_laid: { [string]: any } = {}
stub.lay_out = function(tex: string, display: boolean?): any
	local face = Math.face:get()
	math_calls:set(math_calls:peek() + 1)
	local key = `{face}:{tostring(display == true)}:{tex}`
	local hit = real_stub_laid[key]
	if hit then
		return hit
	end
	local w = #tex * 0.4 + (if face == "stix" then 1 else 0)
	local laid = { w = w, ascent = 1, descent = 0.3, left = 0, path = { 0, 0, 0, 1, w, 0, 1, w, 1, 1, 0, 1, 4 } }
	real_stub_laid[key] = laid
	return laid
end

-- Reference uncached line-by-line lexing using Syntax.highlighter directly.
local function ref_lines(text: string, lang: string): { { { text: string, color: string } } }
	local h = Syntax.highlighter(lang)
	local out = {}
	local state: any = 0
	for line in string.gmatch(if string.sub(text, -1) == "\n" then text else text .. "\n", "(.-)\r?\n") do
		if h then
			local spans
			spans, state = h(line, state)
			local runs = {}
			local n = #line
			local cur = 0
			for _, s in spans do
				if s[2] < s[1] or s[2] < 1 or s[1] > n then
					continue
				end
				local lo = math.max(s[1] - 1, cur)
				local hi = math.min(s[2], n)
				if lo > cur then
					table.insert(runs, { text = string.sub(line, cur + 1, lo), color = "$zeronium.syntax.text" })
					cur = lo
				end
				if hi > cur then
					table.insert(runs, { text = string.sub(line, cur + 1, hi), color = s[3] })
					cur = hi
				end
			end
			if cur < n then
				table.insert(runs, { text = string.sub(line, cur + 1), color = "$zeronium.syntax.text" })
			end
			table.insert(out, runs)
		else
			table.insert(out, if line == "" then {} else { { text = line, color = "$zeronium.syntax.text" } })
		end
	end
	return out
end

local function same_lines(a: any, b: any): boolean
	if #a ~= #b then
		return false
	end
	for i = 1, #a do
		local la, lb = a[i], b[i]
		if #la ~= #lb then
			return false
		end
		for j = 1, #la do
			if la[j].text ~= lb[j].text or la[j].color ~= lb[j].color then
				return false
			end
		end
	end
	return true
end

ui.command {
	id = "check_syntax_streaming",
	title = "Verify incremental Syntax.lines matches uncached reference across languages",
	run = function()
		local samples = {
			{
				lang = "rust",
				text = "/* block\ncomment\n*/\nfn main() {\n    let s = \"hello\";\n    println!(\"{s}\");\n}\n",
			},
			{
				lang = "python",
				text = "def f(x):\n    \"\"\"doc\n    still doc\n    \"\"\"\n    return x + 1",
			},
			{
				lang = "shell",
				text = "cat <<EOF\nhello $USER\nEOF\necho done\n",
			},
			{
				lang = "luau",
				text = "--[[\nmulti\ncomment\n]]\nlocal x = 42\r\nreturn x\r\n",
			},
			{
				lang = "html",
				text = "<!--\ncomment\n-->\n<script>\nconst a = 1;\n</script>\n<div>ok</div>",
			},
		}
		for _, sample in samples do
			local text = sample.text
			for at = 1, #text, 3 do
				local partial = string.sub(text, 1, at)
				local got = Syntax.lines(partial, sample.lang)
				local want = ref_lines(partial, sample.lang)
				if not same_lines(got, want) then
					result:set(`syntax mismatch for {sample.lang} at {at}`)
					return
				end
			end
			-- Exact match cache hit + last-line edit check.
			local full = Syntax.lines(text, sample.lang)
			if Syntax.lines(text, sample.lang) ~= full then
				result:set(`exact cache miss for {sample.lang}`)
				return
			end
			local edited = text .. "\nlet edited = 1"
			if not same_lines(Syntax.lines(edited, sample.lang), ref_lines(edited, sample.lang)) then
				result:set(`edited tail mismatch for {sample.lang}`)
				return
			end
		end
		result:set("ok")
	end,
}

ui.command {
	id = "check_math_source_distant",
	title = "Verify math_source distant avoids false positives while preserving true multiline HTML & defs",
	run = function()
		local safe_cases = {
			"<T> is a generic type.\n\nSecond paragraph with $x^2$.\n\nThird paragraph.",
			"- <Vec<String>> in a list.\n\nSecond paragraph.\n\nThird paragraph.",
			"<https://example.com> autolink.\n\nSecond paragraph.\n\nThird paragraph.",
			"<div>inline div block</div>\n\nSecond paragraph with $a+b$.\n\nThird paragraph.",
			"<!-- single line comment -->\n\nSecond paragraph.\n\nThird paragraph.",
		}
		for idx, text in safe_cases do
			local st = Source.scan()
			for at = 5, #text, 7 do
				local part = string.sub(text, 1, math.min(at, #text))
				Source.feed(st, part)
				if Source.since(st, 0) ~= Source.prepare(part) then
					result:set(`safe case {idx} output mismatch at {at}`)
					return
				end
			end
			Source.feed(st, text)
			if st.whole then
				result:set(`safe case {idx} falsely set st.whole = true`)
				return
			end
			if st.cut <= 0 then
				result:set(`safe case {idx} failed to advance cut`)
				return
			end
		end

		local whole_cases = {
			"See [ref] above.\n\nParagraph two.\n\n[ref]: https://example.com\n",
			"<!--\n\ncommented $x^2$\n-->\n\nAfter.\n",
			"<pre>\n\nliteral $x^2$\n</pre>\n\nAfter.\n",
		}
		for idx, text in whole_cases do
			local st = Source.scan()
			for at = 4, #text, 6 do
				local part = string.sub(text, 1, math.min(at, #text))
				Source.feed(st, part)
				if Source.since(st, 0) ~= Source.prepare(part) then
					result:set(`whole case {idx} output mismatch at {at}`)
					return
				end
			end
			Source.feed(st, text)
			if not st.whole then
				result:set(`whole case {idx} did not set st.whole = true`)
				return
			end
		end
		result:set("ok")
	end,
}

local find_msgs = ui.state("perf_find_msgs", {} :: { any })
local bound_find = Find.bind("perf.find", find_msgs, function(): boolean
	return true
end, "perf-find")

ui.command {
	id = "check_find_cases",
	title = "Verify find pre-filter soundness on tricky markdown and bounded cache rotation",
	run = function()
		local list: { any } = {
			{ id = "m1", role = "assistant", text = "A **hel**lo bold split word." },
			{ id = "m2", role = "assistant", text = "Soft\nbreak phrase here." },
			{ id = "m3", role = "assistant", text = "Entity a &amp; b check." },
			{ id = "m4", role = "assistant", text = "Link [foo](https://example.com/path) bar next." },
			{ id = "m5", role = "assistant", text = "Escaped star a\\*b test." },
			{ id = "m6", role = "assistant", text = "Plain unmatched paragraph without target." },
		}
		for i = 1, 280 do
			table.insert(list, {
				id = `bulk-{i}`,
				role = "assistant",
				text = `Message number {i} discussing alpha beta gamma {if i == 275 then "needle_tail" else "filler"}.`,
			})
		end
		find_msgs:set(list)
		bound_find.open()

		local cases = {
			{ q = "hello", want = 1 },
			{ q = "soft break", want = 1 },
			{ q = "a & b", want = 1 },
			{ q = "foo bar", want = 1 },
			{ q = "a*b", want = 1 },
			{ q = "needle_tail", want = 1 },
			{ q = "message number", want = 280 },
			{ q = "zzz_never_matches", want = 0 },
		}
		for _, c in cases do
			bound_find.query:set(c.q)
			local matches = bound_find.matches:get()
			if #matches ~= c.want then
				result:set(`find '{c.q}': got {#matches}, want {c.want}`)
				return
			end
		end
		-- Verify closing and reopening still finds exact matches after cache clear.
		bound_find.close()
		bound_find.open()
		bound_find.query:set("needle_tail")
		if #bound_find.matches:get() ~= 1 then
			result:set("find after reopen failed")
			return
		end
		bound_find.close()
		result:set("ok")
	end,
}

ui.command {
	id = "mode_activity_small",
	title = "Mount 4-tool activity group",
	run = function()
		tool_count:set(4)
		mode:set("activity")
	end,
}

ui.command {
	id = "mode_activity_large",
	title = "Mount 40-tool activity group",
	run = function()
		tool_count:set(40)
		mode:set("activity")
	end,
}

ui.command {
	id = "mode_math",
	title = "Mount math formula",
	run = function()
		math_calls:set(0)
		Math.face:set("fira")
		mode:set("math")
	end,
}

ui.command {
	id = "math_face_stix",
	title = "Switch math face to stix",
	run = function()
		Math.face:set("stix")
	end,
}

local function make_tools(n: number): { Activity.Tool }
	local out: { Activity.Tool } = {}
	for i = 1, n do
		table.insert(out, {
			id = `tool-{n}-{i}`,
			kind = "exec",
			verb = "Ran",
			target = `cmd_{i}`,
			call = `echo cmd_{i}`,
			output = `out_{i}`,
		})
	end
	return out
end

return ui.column {
	id = "perf-root",
	w_full = true,
	h_full = true,
	p = "$space.4",
	ui.presence(function(): string
		return `{mode:get()}:{tool_count:get()}`
	end, function(sig: string): Node
		local kind = string.match(sig, "^([^:]+)")
		if kind == "activity" then
			local n = tool_count:peek()
			local tools = make_tools(n)
			return ui.scroll {
				w_full = true,
				grow = 1,
				Activity {
					key = `perf-act-{n}`,
					live = function(): boolean
						return true
					end,
					tools = function(): { Activity.Tool }
						return tools
					end,
				},
			}
		elseif kind == "math" then
			return ui.column {
				w_full = true,
				gap = "$space.2",
				Math.Math { tex = "\\frac{a}{b}", display = true },
			}
		end
		return ui.div { id = "perf-idle" }
	end),
}

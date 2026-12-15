local lex = require("@self/lex")
local code = require("@self/code")
local markup = require("@self/markup")

export type Span = lex.Span
export type Highlighter = lex.Highlighter
export type Run = { text: string, color: string }
type Comment = { line: string?, block: { string }? }
type Language = { id: string, name: string }

local M = {}

local highlighters: { [string]: Highlighter } = {}
for id, h in code do
	highlighters[id] = h
end
highlighters.shell = markup.shell
highlighters.css = markup.css
highlighters.yaml = markup.yaml
highlighters.diff = markup.diff
highlighters.html = markup.html(code.javascript)

local ALIASES: { [string]: string } = {
	rs = "rust",
	ts = "typescript",
	mts = "typescript",
	cts = "typescript",
	js = "javascript",
	mjs = "javascript",
	cjs = "javascript",
	node = "javascript",
	lua = "lua",
	py = "python",
	pyi = "python",
	pyw = "python",
	python3 = "python",
	golang = "go",
	kt = "kotlin",
	kts = "kotlin",
	cs = "csharp",
	["c#"] = "csharp",
	h = "c",
	objc = "c",
	m = "c",
	cc = "cpp",
	cxx = "cpp",
	hpp = "cpp",
	hh = "cpp",
	hxx = "cpp",
	["c++"] = "cpp",
	mm = "cpp",
	ino = "cpp",
	rb = "ruby",
	jsonc = "json",
	json5 = "json",
	jsonl = "json",
	geojson = "json",
	ipynb = "json",
	webmanifest = "json",
	yml = "yaml",
	md = "markdown",
	mdx = "markdown",
	markdown = "markdown",
	sh = "shell",
	bash = "shell",
	zsh = "shell",
	ksh = "shell",
	fish = "shell",
	console = "shell",
	shellsession = "shell",
	env = "shell",
	dockerfile = "shell",
	docker = "shell",
	make = "shell",
	makefile = "shell",
	htm = "html",
	xhtml = "html",
	xml = "html",
	svg = "html",
	plist = "html",
	vue = "html",
	svelte = "html",
	scss = "css",
	sass = "css",
	less = "css",
	patch = "diff",
	frag = "wgsl",
	zon = "zig",
}

local NAMES: { [string]: string } = {
	dockerfile = "shell",
	containerfile = "shell",
	makefile = "shell",
	gnumakefile = "shell",
	justfile = "shell",
	[".bashrc"] = "shell",
	[".zshrc"] = "shell",
	[".profile"] = "shell",
	[".bash_profile"] = "shell",
	[".zprofile"] = "shell",
	[".env"] = "shell",
	[".envrc"] = "shell",
	["cargo.lock"] = "toml",
	["pipfile"] = "toml",
	[".luaurc"] = "json",
	[".prettierrc"] = "json",
	[".eslintrc"] = "json",
	["tsconfig.json"] = "json",
}

local NAMES_SHOWN: { [string]: string } = {
	rust = "Rust",
	typescript = "TypeScript",
	tsx = "TSX",
	javascript = "JavaScript",
	jsx = "JSX",
	luau = "Luau",
	lua = "Lua",
	python = "Python",
	go = "Go",
	swift = "Swift",
	kotlin = "Kotlin",
	java = "Java",
	csharp = "C#",
	c = "C",
	cpp = "C++",
	ruby = "Ruby",
	json = "JSON",
	toml = "TOML",
	yaml = "YAML",
	markdown = "Markdown",
	shell = "Shell",
	html = "HTML",
	css = "CSS",
	sql = "SQL",
	wgsl = "WGSL",
	zig = "Zig",
	odin = "Odin",
	diff = "Diff",
}

local COMMENTS: { [string]: Comment } = {}
do
	local slashes: Comment = { line = "//", block = { "/*", "*/" } }
	for _, id in { "rust", "typescript", "tsx", "javascript", "jsx", "go", "swift", "kotlin", "java", "csharp", "c", "cpp", "wgsl", "odin" } do
		COMMENTS[id] = slashes
	end
	COMMENTS.zig = { line = "//" }
	local hash: Comment = { line = "#" }
	for _, id in { "python", "ruby", "shell", "toml", "yaml" } do
		COMMENTS[id] = hash
	end
	COMMENTS.luau = { line = "--", block = { "--[[", "]]" } }
	COMMENTS.lua = COMMENTS.luau
	COMMENTS.sql = { line = "--", block = { "/*", "*/" } }
	COMMENTS.css = { block = { "/*", "*/" } }
	COMMENTS.html = { block = { "<!--", "-->" } }
	COMMENTS.markdown = COMMENTS.html
	COMMENTS.json = { line = "//", block = { "/*", "*/" } }
end

local function canonical(name: string?): string?
	if not name or name == "" then
		return nil
	end
	local l = string.lower(name)
	if highlighters[l] or l == "markdown" then
		return l
	end
	return ALIASES[l]
end

local md = markup.markdown(function(lang: string): Highlighter?
	local id = canonical(lang)
	return if id then highlighters[id] else nil
end)
highlighters.markdown = md

function M.language(path: string): string?
	local name = string.lower(string.match(path, "([^/\\]+)$") or path)
	local named = NAMES[name]
	if named then
		return named
	end
	local ext = string.match(name, "%.([^%.]+)$")
	if not ext then
		return nil
	end
	return canonical(ext)
end

local numbers: { [string]: number } = {}
local named: { string } = {}

local function number_of(state: any): number
	if state == 0 or state == nil then
		return 0
	end
	local n = numbers[state]
	if not n then
		table.insert(named, state)
		n = #named
		numbers[state] = n
	end
	return n
end

local function state_of(n: any): any
	if type(n) == "number" then
		return if n == 0 then 0 else named[n] or 0
	end
	return n or 0
end

local public: { [string]: Highlighter } = {}
for id, h in highlighters do
	public[id] = function(line: string, state: any): ({ Span }, any)
		local spans, st = h(line, state_of(state))
		return spans, number_of(st)
	end
end

function M.highlighter(language: string?): Highlighter?
	local id = canonical(language)
	return if id then public[id] else nil
end

function M.state(n: number): any
	return state_of(n)
end

function M.name(language: string?): string
	local id = canonical(language)
	return if id then NAMES_SHOWN[id] or id else "Plain Text"
end

function M.comment(language: string?): Comment?
	local id = canonical(language)
	return if id then COMMENTS[id] else nil
end

function M.languages(): { Language }
	local out: { Language } = {}
	for id, name in NAMES_SHOWN do
		table.insert(out, { id = id, name = name })
	end
	table.sort(out, function(a: Language, b: Language): boolean
		return a.name < b.name
	end)
	return out
end

local TEXT = lex.C.text

local function utf8_floor(s: string, pos: number): number
	local n = #s
	if pos <= 0 then
		return 0
	end
	if pos >= n then
		return n
	end
	local i = pos
	while i > 0 do
		local b = string.byte(s, i + 1)
		if not b or bit32.band(b, 0xC0) ~= 0x80 then
			break
		end
		i -= 1
	end
	return i
end

local function utf8_ceil(s: string, pos: number): number
	local n = #s
	if pos <= 0 then
		return 0
	end
	if pos >= n then
		return n
	end
	local i = pos
	while i < n do
		local b = string.byte(s, i + 1)
		if not b or bit32.band(b, 0xC0) ~= 0x80 then
			break
		end
		i += 1
	end
	return i
end

local function runs(line: string, spans: { Span }): { Run }
	local out: { Run } = {}
	local n = #line
	local cur = 0
	for _, s in spans do
		if s[2] < s[1] or s[2] < 1 or s[1] > n then
			continue
		end
		local lo = math.max(utf8_floor(line, s[1] - 1), cur)
		local hi = utf8_ceil(line, math.min(s[2], n))
		if lo > cur then
			table.insert(out, { text = string.sub(line, cur + 1, lo), color = TEXT })
			cur = lo
		end
		if hi > cur then
			table.insert(out, { text = string.sub(line, cur + 1, hi), color = s[3] })
			cur = hi
		end
	end
	if cur < n then
		table.insert(out, { text = string.sub(line, cur + 1), color = TEXT })
	end
	return out
end

type LinesEntry = {
	text: string,
	settled_end: number,
	settled_count: number,
	settled_state: any,
	lines: { { Run } },
}

local LINES_PER_LANG = 8
local LINES_MAX_LANGS = 24
local lines_cache: { [string]: { LinesEntry } } = {}
local lines_langs = 0

local function lex_range(text: string, from: number, h: Highlighter?, state: any, out: { { Run } }): (number, number, any)
	local n = #text
	local settled_end = from - 1
	local settled_count = #out
	local settled_state = state
	if from > n then
		if from == 1 then
			-- Empty string produces one empty line to match original M.lines("") behavior.
			if h then
				local spans
				spans, state = h("", state)
				table.insert(out, runs("", spans))
			else
				table.insert(out, {} :: { Run })
			end
		end
		return settled_end, settled_count, settled_state
	end
	local at = from
	while at <= n do
		local nl = string.find(text, "\n", at, true)
		local line_end = if nl then nl - 1 else n
		if line_end >= at and string.byte(text, line_end) == 13 then
			line_end -= 1
		end
		local line = string.sub(text, at, line_end)
		if h then
			local spans
			spans, state = h(line, state)
			table.insert(out, runs(line, spans))
		elseif line == "" then
			table.insert(out, {} :: { Run })
		else
			table.insert(out, { { text = line, color = TEXT } })
		end
		if nl then
			settled_end = nl
			settled_count = #out
			settled_state = state
			at = nl + 1
		else
			break
		end
	end
	return settled_end, settled_count, settled_state
end

function M.lines(text: string, language: string?): { { Run } }
	local id = canonical(language)
	local h = if id then highlighters[id] else nil
	local cache_key = id or ""
	local bucket = lines_cache[cache_key]
	local best: LinesEntry? = nil
	local best_idx = 0
	if bucket then
		for idx, entry in bucket do
			if entry.text == text then
				if idx > 1 then
					table.remove(bucket, idx)
					table.insert(bucket, 1, entry)
				end
				return entry.lines
			end
			if entry.settled_end > 0 and #text > entry.settled_end then
				local matched = false
				local prev_len = #entry.text
				if #text >= prev_len and string.sub(text, 1, prev_len) == entry.text then
					matched = true
				elseif string.sub(text, 1, entry.settled_end) == string.sub(entry.text, 1, entry.settled_end) then
					matched = true
				end
				if matched and (best == nil or entry.settled_end > (best :: LinesEntry).settled_end) then
					best = entry
					best_idx = idx
				end
			end
		end
	end
	local out: { { Run } }
	local from = 1
	local state: any = 0
	if best then
		local b = best :: LinesEntry
		out = table.create(b.settled_count + 4) :: { { Run } }
		table.move(b.lines, 1, b.settled_count, 1, out)
		from = b.settled_end + 1
		state = b.settled_state
	else
		out = {}
	end
	local settled_end, settled_count, settled_state = lex_range(text, from, h, state, out)
	if not bucket then
		if lines_langs >= LINES_MAX_LANGS then
			table.clear(lines_cache)
			lines_langs = 0
		end
		bucket = {}
		lines_cache[cache_key] = bucket
		lines_langs += 1
	end
	local list = bucket :: { LinesEntry }
	if best and best_idx > 0 then
		-- Streaming growth updates the matched slot in place so settled prefixes never evict sibling code blocks.
		local b = best :: LinesEntry
		b.text = text
		b.settled_end = settled_end
		b.settled_count = settled_count
		b.settled_state = settled_state
		b.lines = out
		if best_idx > 1 then
			table.remove(list, best_idx)
			table.insert(list, 1, b)
		end
	else
		table.insert(list, 1, {
			text = text,
			settled_end = settled_end,
			settled_count = settled_count,
			settled_state = settled_state,
			lines = out,
		})
		if #list > LINES_PER_LANG then
			table.remove(list)
		end
	end
	return out
end

return M

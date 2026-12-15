-- Find in a chat (⌘F on the chat page): a bar over the conversation, the editor's (ds/code_editor's find row): a field with its tally, ↑ and ↓, and Close.

local ds = require("@ds")
local locale = require("@ds/locale")
local MarkdownFind = require("@ds/markdown_find")
local store = require("@app/screens/chat/store")
local route = require("@app/screens/shell/route")

export type Match = { key: string, block: number, k: number, row: number }

type SourceEntry = { key: string, text: string, breaks: boolean?, low: string? }

local PARSED_MAX = 256
local FOLDED_MAX = 512

local function may_match(src: SourceEntry, q: string): boolean
	local raw = src.text
	if #raw == 0 then
		return false
	end
	local low = src.low
	if low == nil then
		low = string.lower(raw)
		src.low = low
	end
	local hay = low :: string
	if string.find(hay, q, 1, true) ~= nil then
		return true
	end
	-- HTML entities (&amp;, &#..., etc.) can synthesize characters absent from raw text.
	if string.find(hay, "&", 1, true) ~= nil then
		return true
	end
	-- Non-ASCII queries could match task-list checkboxes (☐ / ☑) rendered from [ ] / [x].
	if string.find(q, "[\128-\255]") ~= nil
		and (string.find(hay, "[ ]", 1, true) ~= nil or string.find(hay, "[x]", 1, true) ~= nil)
	then
		return true
	end
	local has_space = string.find(q, " ", 1, true) ~= nil
	local has_nl = has_space and string.find(hay, "\n", 1, true) ~= nil
	local has_fmt = string.find(hay, "[*_~`\\]", 1) ~= nil
	local has_link = string.find(hay, "](", 1, true) ~= nil
	if not has_nl and not has_fmt and not has_link then
		return false
	end
	-- Every ASCII alphanumeric character in q must appear in hay in order (without & entities).
	local at = 1
	for i = 1, #q do
		local b = string.byte(q, i)
		if (b >= 97 and b <= 122) or (b >= 48 and b <= 57) then
			local found = string.find(hay, string.sub(q, i, i), at, true)
			if not found then
				return false
			end
			at = found + 1
		end
	end
	if string.find(q, "[*_~`\\]", 1) ~= nil and string.find(hay, "\\", 1, true) ~= nil then
		return true
	end
	local norm = hay
	if has_link then
		norm = string.gsub(norm, "%[([^%]\n]*)%]%([^%)\n]*%)", "%1")
	end
	if has_fmt then
		norm = string.gsub(norm, "[*_~`\\]", "")
	end
	if has_nl then
		norm = string.gsub(norm, "\r?\n", " ")
	end
	return string.find(norm, q, 1, true) ~= nil
end

local function bind(name: string, messages: any, can_open: () -> boolean, bar_id: string): any
	local M: any = {}

	M.shown = ui.shared(`{name}.shown`, false)
	M.query = ui.shared(`{name}.query`, "")
	M.at = ui.shared(`{name}.at`, 0)
	local focus = ui.shared(`{name}.focus`, 0)

	local parsed_now: { [string]: { text: string, blocks: { MarkdownBlock } } } = {}
	local parsed_old: { [string]: { text: string, blocks: { MarkdownBlock } } } = {}
	local parsed_count = 0

	local folded_now: { [string]: { runs: any, list: { SourceEntry } } } = {}
	local folded_old: { [string]: { runs: any, list: { SourceEntry } } } = {}
	local folded_count = 0

	local low_cache: { [string]: { text: string, low: string } } = {}
	local low_count = 0

	local function clear_caches()
		table.clear(parsed_now)
		table.clear(parsed_old)
		parsed_count = 0
		table.clear(folded_now)
		table.clear(folded_old)
		folded_count = 0
		table.clear(low_cache)
		low_count = 0
	end

	local function lowered_of(key: string, text: string): string
		local hit = low_cache[key]
		if hit and hit.text == text then
			return hit.low
		end
		if low_count >= FOLDED_MAX then
			table.clear(low_cache)
			low_count = 0
		end
		local low = string.lower(text)
		low_cache[key] = { text = text, low = low }
		low_count += 1
		return low
	end

	local function sources(m: any): { SourceEntry }
		if m.role == "user" then
			local text = m.text or ""
			local key = `{m.id}:u`
			return { { key = key, text = text, breaks = true, low = lowered_of(key, text) } }
		end
		if m.role ~= "assistant" then
			return {}
		end
		local blocks = m.blocks
		if blocks == nil and m.runs ~= nil then
			local id = m.id
			local hit = folded_now[id]
			if not hit then
				hit = folded_old[id]
				if hit and hit.runs == m.runs then
					if folded_count >= FOLDED_MAX then
						folded_now, folded_old, folded_count = {}, folded_now, 0
					end
					folded_now[id] = hit
					folded_count += 1
				else
					hit = nil
				end
			end
			if hit and hit.runs == m.runs then
				return hit.list
			end
			local ok, list = pcall(ui.call_sync, "chat.reply_blocks", id)
			local out: { SourceEntry } = {}
			if ok and type(list) == "table" then
				for _, b in list do
					if b.kind == "text" and b.text then
						local key = `{id}:{b.id}`
						table.insert(out, { key = key, text = b.text, low = string.lower(b.text) })
					end
				end
			end
			if folded_count >= FOLDED_MAX then
				folded_now, folded_old, folded_count = {}, folded_now, 0
			end
			folded_now[id] = { runs = m.runs, list = out }
			folded_count += 1
			return out
		end
		if blocks then
			local out: { SourceEntry } = {}
			for _, b in blocks do
				if b.kind == "text" and b.text then
					local key = `{m.id}:{b.id}`
					table.insert(out, { key = key, text = b.text, low = lowered_of(key, b.text) })
				end
			end
			return out
		end
		local text = m.text or ""
		local key = `{m.id}:r`
		return { { key = key, text = text, low = lowered_of(key, text) } }
	end

	local function blocks_of(key: string, text: string, breaks: boolean?): { MarkdownBlock }
		local hit = parsed_now[key]
		if hit and hit.text == text then
			return hit.blocks
		end
		local old = parsed_old[key]
		if old and old.text == text then
			if parsed_count >= PARSED_MAX then
				parsed_now, parsed_old, parsed_count = {}, parsed_now, 0
			end
			parsed_now[key] = old
			parsed_count += 1
			return old.blocks
		end
		local list = MarkdownFind.parse(text, breaks)
		if parsed_now[key] == nil then
			if parsed_count >= PARSED_MAX then
				parsed_now, parsed_old, parsed_count = {}, parsed_now, 0
			end
			parsed_count += 1
		end
		parsed_now[key] = { text = text, blocks = list }
		return list
	end

	-- Drop search caches when closing find or switching conversations so memory never accumulates.
	local function session_id(s: any): string?
		return if type(s) == "table" then s.id else nil
	end
	local last_session = session_id(route.session:peek())
	ui.effect(function()
		local sid = session_id(route.session:get())
		if sid ~= last_session then
			last_session = sid
			clear_caches()
		end
	end)
	ui.effect(function()
		if not M.shown:get() then
			clear_caches()
		end
	end)

	M.matches = ui.computed(function(): { Match }
		local out: { Match } = {}
		local q = string.lower(M.query:get())
		if not M.shown:get() or q == "" then
			return out
		end
		for row = 1, messages:len() do
			local m = messages:at(row)
			for _, src in sources(m) do
				if may_match(src, q) then
					for n, b in blocks_of(src.key, src.text, src.breaks) do
						for k = 1, MarkdownFind.count(b, q) do
							table.insert(out, { key = src.key, block = n, k = k, row = row })
						end
					end
				end
			end
		end
		return out
	end)

	ui.effect(function()
		local list = M.matches:get()
		local at = M.at:peek()
		if #list == 0 then
			if at ~= 0 then
				M.at:set(0)
			end
		elseif at < 1 or at > #list then
			M.at:set(#list)
		end
	end)
	local last_query = M.query:peek()
	ui.effect(function()
		local q = M.query:get()
		if q ~= last_query then
			last_query = q
			local n = #M.matches:peek()
			M.at:set(n)
		end
	end)

	function M.current(): Match?
		local at = M.at:get()
		return M.matches:get()[at]
	end

	function M.step(by: number)
		local n = #M.matches:peek()
		if n == 0 then
			return
		end
		local at = M.at:peek()
		M.at:set((at - 1 + by) % n + 1)
	end

	function M.open(): boolean
		if not can_open() then
			return false
		end
		M.shown:set(true)
		focus:set(focus:peek() + 1)
		return true
	end

	function M.close()
		M.shown:set(false)
	end

	function M.marks(): any
		return {
			query = function(): string
				return if M.shown:get() then M.query:get() else ""
			end,
			current = function(): Match?
				return if M.shown:get() then M.current() else nil
			end,
		}
	end

	local function tally(): string
		if M.query:get() == "" then
			return ""
		end
		local n = #M.matches:get()
		if n == 0 then
			return locale.s("chat.find.no_results")
		end
		return locale.s("chat.find.tally", { at = M.at:get(), n = n })
	end

	local function none(): boolean
		return #M.matches:get() == 0
	end

	local function glyph(label: string, icon: string, run: () -> (), disabled: (() -> boolean)?): Node
		return ds.IconButton { icon = icon :: any, label = ui.t(label), tooltip = locale.s(label), size = "sm", tooltip_side = "bottom", disabled = disabled, on_click = run }
	end

	function M.Bar(): Node
		local input = ui.ref()
		ui.effect(function()
			if focus:get() > 0 and M.shown:peek() then
				ui.after(0, function()
					local el = input:peek()
					if el then
						el:focus()
					end
				end)
			end
		end)
		return ui.show(
			function(): boolean
				return M.shown:get()
			end,
			ui.row {
				id = bar_id,
				role = "toolbar",
				label = ui.t("chat.find.toolbar"),
				absolute = true,
				top = 8,
				right = 16,
				w = 380,
				p = "$space.1",
				gap = "$space.1",
				items = "center",
				rounded = "$radius.lg",
				bg = "$surface.overlay",
				border = 1,
				border_color = "$border.subtle",
				shadow = "$shadow.lg",
				ui.div {
					w = "$zeronium.icon_button.sm",
					shrink = 0,
					items = "center",
					justify = "center",
					color = "$text.tertiary",
					ds.Icon { name = "search" :: any, size = 14 },
				},
				ds.TextField {
					input_ref = input,
					value = M.query,
					name = ui.t("chat.find.find") :: any,
					placeholder = function(): string
						return locale.s("chat.find.find")
					end,
					size = "sm",
					grow = 1,
					select_on_focus = true,
					trailing = ui.row {
						pr = "$space.1",
						ds.FadeText {
							tally,
							literal = true,
							max_w = 120,
							tabular = true,
							text_size = "$font.size.xs",
							color = "$text.tertiary",
						},
					},
					on_key = function(e: any): boolean?
						local k = string.lower(e.key)
						if k == "enter" then
							M.step(if e.shift then -1 else 1)
							return true
						elseif k == "arrowdown" then
							M.step(1)
							return true
						elseif k == "arrowup" then
							M.step(-1)
							return true
						elseif k == "escape" then
							M.close()
							return true
						end
						return nil
					end,
				},
				glyph("chat.find.previous", "arrow-up", function()
					M.step(-1)
				end, none),
				glyph("chat.find.next", "arrow-down", function()
					M.step(1)
				end, none),
				glyph("common.close", "close", M.close),
			}
		)
	end

	return M
end

local M = bind("chat.find", store.messages, function(): boolean
	return route.session:peek() ~= nil
end, "chat-find")
M.bind = bind

return M

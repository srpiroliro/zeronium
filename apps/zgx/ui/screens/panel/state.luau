-- The panel's tabs, per session, kept here (module states, made as the module loads) so they outlive the panel's views: switching sessions, a reload of the script

local M = {}

export type Kind = "files" | "terminal" | "plugin" | "browser" | "side_chat" | "subagent"
export type Tab = {
	id: string,
	kind: Kind,
	path: string?,
	url: string?,
	n: number?,
	terminal: string?,
	device: string?,
	command: string?,
	claim: string?,
	run: { [string]: any }?,
	plugin: string?,
	plugin_kind: string?,
	title: string?,
	icon: string?,
	data: any?,
	chat: string?,
}
export type Session = { tabs: { Tab }, active: string?, visited: { string } }

M.sessions = ui.state("panel_sessions", {} :: { [string]: Session })
local next_id = ui.state("panel_next_id", 1)

local EMPTY: Session = { tabs = {}, visited = {} }

M.NO_PROJECT = "no-project"
local LOOSE = `{M.NO_PROJECT}:`
local DRAFT = "draft:"

-- A new chat outside any project has a panel per device, as the sidebar groups such chats: this
-- device's is `no-project`, another's `no-project:<device>`, so its tabs work on that device.
function M.no_project_key(device: string?, here: string?): string
	return if device == nil or device == "" or device == here then M.NO_PROJECT else `{LOOSE}{device}`
end

function M.no_project_device(key: string?): string?
	if key and #key > #LOOSE and string.sub(key, 1, #LOOSE) == LOOSE then
		return string.sub(key, #LOOSE + 1)
	end
	return nil
end

function M.is_no_project(key: string?): boolean
	return key == M.NO_PROJECT or M.no_project_device(key) ~= nil
end

function M.draft_key(id: string): string
	return `{DRAFT}{id}`
end

function M.is_draft(key: string?): boolean
	return key ~= nil and #key > #DRAFT and string.sub(key, 1, #DRAFT) == DRAFT
end

function M.draft_id(key: string?): string?
	if M.is_draft(key) then
		return string.sub(key :: string, #DRAFT + 1)
	end
	return nil
end

function M.key(session: any, project: any, page: any?, draft: any?): string?
	if type(page) == "table" and type(page.plugin) == "string" and type(page.id) == "string" then
		return `page:{page.plugin}/{page.id}`
	end
	if type(session) == "string" then
		return `chat:{session}`
	elseif type(session) == "table" and session.id then
		return `chat:{session.id}`
	elseif type(draft) == "string" and draft ~= "" then
		return M.draft_key(draft)
	elseif type(project) == "string" then
		return `project:{project}`
	elseif type(project) == "table" and project.id then
		return `project:{project.id}`
	end
	return nil
end

function M.of(key: string?): Session
	if not key then
		return EMPTY
	end
	return M.sessions:get()[key] or EMPTY
end

local function peek(key: string): Session
	return M.sessions:peek()[key] or EMPTY
end

local function write(key: string, s: Session)
	M.sessions:set_key(key, s)
end

local function copy(s: Session): Session
	return { tabs = table.clone(s.tabs), active = s.active, visited = table.clone(s.visited) }
end

local function visit(s: Session, id: string?)
	if not id then
		return
	end
	local i = table.find(s.visited, id)
	if i then
		table.remove(s.visited, i)
	end
	table.insert(s.visited, 1, id)
end

local focusers: { [string]: () -> () } = {}
local wanted: { [string]: number } = {}
local asks = 0
local WANT_MS = 10000

function M.want_keys(key: string, id: string?)
	if not id then
		return
	end
	local tab = M.find(key, id)
	if not tab or tab.kind ~= "terminal" then
		return
	end
	local k = `{key}\0{id}`
	asks += 1
	local mine = asks
	wanted[k] = mine
	ui.after(0, function()
		local focus = focusers[k]
		if focus and wanted[k] == mine then
			wanted[k] = nil
			focus()
		end
	end)
	ui.after(WANT_MS, function()
		if wanted[k] == mine then
			wanted[k] = nil
		end
	end)
end

function M.focuser(key: string, id: string, focus: () -> ()): () -> ()
	local k = `{key}\0{id}`
	focusers[k] = focus
	if wanted[k] then
		wanted[k] = nil
		ui.after(0, focus)
	end
	return function()
		if focusers[k] == focus then
			focusers[k] = nil
		end
	end
end

function M.open(key: string, kind: Kind, extra: { [string]: any }?): string
	local s = copy(peek(key))
	local n = next_id:peek()
	next_id:set(n + 1)
	local id = `tab{n}`
	local tab: Tab = { id = id, kind = kind, path = if extra then extra.path else nil }
	if kind == "plugin" and extra then
		tab.plugin, tab.plugin_kind = extra.plugin, extra.plugin_kind
		tab.title, tab.icon, tab.data = extra.title, extra.icon, extra.data
	end
	if kind == "browser" and extra then
		tab.url = extra.url
	end
	if (kind == "side_chat" or kind == "subagent") and extra then
		tab.chat, tab.title, tab.data = extra.chat, extra.title, extra.data
	end
	if kind == "terminal" and extra then
		tab.title, tab.run = extra.title, extra.run
	end
	if kind == "terminal" then
		local count = 0
		for _, t in s.tabs do
			if t.kind == "terminal" then
				count = math.max(count, t.n or 0)
			end
		end
		tab.n = count + 1
	end
	table.insert(s.tabs, tab)
	s.active = id
	visit(s, id)
	write(key, s)
	M.want_keys(key, id)
	return id
end

function M.activate(key: string, id: string?)
	local s = copy(peek(key))
	if s.active == id then
		M.want_keys(key, id)
		return
	end
	s.active = id
	visit(s, id)
	ui.batch(function()
		write(key, s)
	end)
	M.want_keys(key, id)
end

function M.find(key: string, id: string): Tab?
	for _, t in peek(key).tabs do
		if t.id == id then
			return t
		end
	end
	return nil
end

function M.close(key: string, id: string)
	local s = copy(peek(key))
	local at = nil
	for i, t in s.tabs do
		if t.id == id then
			at = i
			break
		end
	end
	if not at then
		return
	end
	table.remove(s.tabs, at)
	local v = table.find(s.visited, id)
	if v then
		table.remove(s.visited, v)
	end
	local was_active = s.active == id
	ui.batch(function()
		if was_active then
			local next_active: string? = nil
			for _, seen in s.visited do
				for _, t in s.tabs do
					if t.id == seen then
						next_active = seen
						break
					end
				end
				if next_active then
					break
				end
			end
			s.active = next_active or (if s.tabs[1] then s.tabs[1].id else nil)
			write(key, s)
		else
			write(key, s)
		end
	end)
	if was_active then
		M.want_keys(key, s.active)
	end
end

function M.set_terminal(key: string, id: string, terminal: string?, device: string?, command: string?, claim: string?)
	local s = copy(peek(key))
	for i, t in s.tabs do
		if t.id == id then
			local next_tab = table.clone(t)
			next_tab.terminal = terminal
			next_tab.device = device
			next_tab.command = command
			next_tab.claim = claim
			s.tabs[i] = next_tab
		end
	end
	write(key, s)
end

function M.set_url(key: string, id: string, url: string?)
	local s = copy(peek(key))
	for i, t in s.tabs do
		if t.id == id and t.url ~= url then
			local next_tab = table.clone(t)
			next_tab.url = url
			s.tabs[i] = next_tab
			write(key, s)
		end
	end
end

function M.move(key: string, id: string, to: number)
	local s = copy(peek(key))
	local from = nil
	for i, t in s.tabs do
		if t.id == id then
			from = i
			break
		end
	end
	if not from then
		return
	end
	local tab = s.tabs[from]
	table.remove(s.tabs, from)
	table.insert(s.tabs, math.clamp(to, 1, #s.tabs + 1), tab)
	write(key, s)
end

local function count_terminals(s: Session?): number
	if not s then
		return 0
	end
	local n = 0
	for _, t in s.tabs do
		if t.kind == "terminal" then
			n += 1
		end
	end
	return n
end

function M.terminal_count(key: string?): number
	if not key then
		return 0
	end
	return count_terminals(M.sessions:get()[key])
end

function M.peek_terminal_count(key: string?): number
	if not key then
		return 0
	end
	return count_terminals(M.sessions:peek()[key])
end

local prev_terminal_counts: { [string]: number } = {}
M.terminal_counts = ui.computed(function(): { [string]: number }
	local counts: { [string]: number } = {}
	for k, s in M.sessions:get() do
		local n = count_terminals(s)
		if n > 0 then
			counts[k] = n
		end
	end
	local same = true
	for k, v in counts do
		if prev_terminal_counts[k] ~= v then
			same = false
			break
		end
	end
	if same then
		for k in prev_terminal_counts do
			if counts[k] == nil then
				same = false
				break
			end
		end
	end
	if same then
		return prev_terminal_counts
	end
	prev_terminal_counts = counts
	return counts
end)

function M.migrate(from: string, to: string)
	if from == to then
		return
	end
	local src = M.sessions:peek()[from]
	if not src then
		return
	end
	local dst = M.sessions:peek()[to]
	local merged: Session
	if dst and #dst.tabs > 0 then
		merged = copy(dst)
		for _, t in src.tabs do
			table.insert(merged.tabs, t)
		end
		for _, id in src.visited do
			if not table.find(merged.visited, id) then
				table.insert(merged.visited, id)
			end
		end
		if not merged.active then
			merged.active = src.active
		end
	else
		merged = copy(src)
	end
	local moved_wanted: { [string]: number } = {}
	local prefix = `{from}\0`
	for k, v in wanted do
		if string.sub(k, 1, #prefix) == prefix then
			moved_wanted[`{to}\0{string.sub(k, #prefix + 1)}`] = v
			wanted[k] = nil
		end
	end
	for k, v in moved_wanted do
		wanted[k] = v
	end
	ui.batch(function()
		M.sessions:set_key(to, merged)
		M.sessions:set_key(from, nil)
	end)
end

function M.clear(key: string)
	if M.sessions:peek()[key] ~= nil then
		M.sessions:set_key(key, nil)
	end
end

return M

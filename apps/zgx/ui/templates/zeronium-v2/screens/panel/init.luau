local ds = require("@ds")
local control = require("@ds/control")
local token = require("@ds/token")
local motion = require("@ds/motion")
local Icon = require("@ds/icon")
local FileIcon = require("@ds/file_icons")
local FadeText = require("@ds/fade_text")
local ContextMenu = require("@ds/context_menu")
local IconButton = require("@ds/icon_button").IconButton
local state = require("@app/screens/panel/state")
local sessions = require("@account/sessions")
require("@app/screens/panel/lanes_seen")
local Files = require("@app/screens/files")
local FilePaths = require("@app/screens/files/paths")
local shell_view: any = nil
do
	local ok, found = pcall(function()
		return (require :: any)("@app/screens/shell/view")
	end)
	if ok then
		shell_view = found
	end
end
local shell_fit: any = nil
do
	local ok, found = pcall(function()
		return (require :: any)("@app/screens/shell/fit")
	end)
	if ok then
		shell_fit = found
	end
end
local drafts: any = nil
do
	local ok, found = pcall(function()
		return (require :: any)("@app/screens/chat/drafts")
	end)
	if ok then
		drafts = found
	end
end

type TerminalModule = {
	title: (tab: state.Tab) -> string?,
	closing: (tab: state.Tab, done: (busy: boolean) -> ()) -> (),
	close: (tab: state.Tab) -> (),
	Terminal: (props: { key: string, tab: string, project: any?, session: any?, device: any? }) -> Node,
}
local Terminal: TerminalModule? = nil
do
	local ok, found = pcall(function(): TerminalModule
		return (require :: any)("@app/screens/panel/terminal")
	end)
	if ok then
		Terminal = found
	else
		print(`zeronium-zgx: the panel's terminals didn't load: {found}`)
	end
end

type LaneModule = { Tab: (props: { tab: any }) -> Node, title: (tab: any) -> string, icon: (tab: any) -> string }
local Lanes: LaneModule? = nil
local lanes_card: any = nil
do
	local ok, found = pcall(function(): LaneModule
		return (require :: any)("@app/screens/chat/lane_tab")
	end)
	if ok then
		Lanes = found
		lanes_card = (require :: any)("@app/screens/chat/lanes")
	else
		print(`zeronium-zgx: the panel's side chats didn't load: {found}`)
	end
end

type BrowserModule = {
	title: (tab: state.Tab) -> string?,
	icon: (tab: state.Tab) -> string?,
	has_keyboard: (tab: state.Tab) -> boolean,
	open_find: (tab: state.Tab) -> (),
	highlight_quote: ((tab_id: string, url: string?, quote: string) -> ())?,
	close: (tab: state.Tab) -> (),
	Browser: (props: { key: string, tab: string, project: any?, session: any?, open_url: ((url: string) -> ())? }) -> Node,
}
local Browser: BrowserModule? = nil
do
	local ok, found = pcall(function(): BrowserModule
		return (require :: any)("@app/screens/panel/browser")
	end)
	if ok then
		Browser = found
	else
		print(`zeronium-zgx: the panel's browser didn't load: {found}`)
	end
end

type HomeModule = { Page: (props: any) -> Node, key: (e: any) -> boolean }
local Home: HomeModule? = nil
do
	local ok, found = pcall(function(): HomeModule
		return (require :: any)("@app/screens/panel/home")
	end)
	if ok then
		Home = found
	else
		print(`zeronium-zgx: the panel's home didn't load: {found}`)
	end
end

type Tab = state.Tab

local M = {}

function M.home_key(e: any): boolean
	return Home ~= nil and Home.key(e)
end

local strip_offset_now = ui.state("panel_strip_offset", 0)
local strip_offsets = ui.state("panel_strip_offsets", {} :: { [string]: number })

local focus_in: string? = nil
local claimed = false
local closer: ((id: string) -> ())? = nil
local shown_key: (() -> string?)? = nil
local is_shown: (() -> boolean)? = nil

local function terminal_focused(k: string): boolean
	local s = state.of(k)
	local tab = if s.active then state.find(k, s.active) else nil
	if not tab or tab.kind ~= "terminal" then
		return false
	end
	local ok, term = pcall(function(): any
		return (require :: any)("@app/screens/panel/terminal_api").term(tab.id)
	end)
	if not ok or not term then
		return false
	end
	local ok2, focused = pcall(function(): any
		return term.focused
	end)
	return ok2 and focused == true
end

function M.focus_moved()
	if not claimed then
		focus_in = nil
	end
	claimed = false
end

local pressed_in = false
function M.press_moved()
	if not pressed_in then
		focus_in = nil
	end
	pressed_in = false
end

local draft_wired = false

local function shell_route(): any?
	local ok, route = pcall(function(): any
		return (require :: any)("@app/screens/shell/route")
	end)
	return if ok then route else nil
end

local function route_key(): string?
	local route = shell_route()
	if not route then
		return nil
	end
	local chat = if route.chat then route.chat:peek() else nil
	local session = (if route.session then route.session:peek() else nil) or (if chat and chat.name == "session" then chat.session else nil)
	local project = if route.project then route.project:peek() else nil
	local page = if route.page then route.page:peek() else nil
	local draft = if route.draft then route.draft:peek() else nil
	local k = state.key(session, project, page, draft)
	if k then
		return k
	end
	if chat and chat.name == "home" then
		local device = if route.new_chat_device then route.new_chat_device:peek() else nil
		return state.no_project_key(device, sessions.here:peek())
	end
	return nil
end

local function promote_new_chat(from_key: string?): string?
	if not draft_wired or not drafts then
		return nil
	end
	local route = shell_route()
	if not route or not route.chat then
		return nil
	end
	local c = route.chat:peek()
	if c.name ~= "home" or c.draft ~= nil then
		return nil
	end
	local p = if route.project then route.project:peek() else nil
	local proj_id = if p then p.id else nil
	local dev_id = if p then p.device else ((if route.new_chat_device then route.new_chat_device:peek() else nil) or sessions.here:peek())
	local branch = if route.new_chat_branch then route.new_chat_branch:peek() else nil
	local checkout = if route.new_chat_checkout then route.new_chat_checkout:peek() else nil
	local ok_sh, chat_shared = pcall(function(): any
		return (require :: any)("@app/screens/chat/shared")
	end)
	local defaults = ui.persist("chat_new_defaults", {} :: any):peek()
	local new_id = drafts.new_id()
	local now_ts = os.time()
	drafts.upsert({
		id = new_id,
		project = proj_id,
		device = dev_id,
		checkout = checkout or (if type(defaults) == "table" then defaults.checkout else nil),
		branch = branch,
		model = if type(defaults) == "table" then defaults.model else nil,
		effort = if type(defaults) == "table" then defaults.effort else nil,
		fast = if type(defaults) == "table" then defaults.fast == true else false,
		options = if type(defaults) == "table" and type(defaults.options) == "table" then table.clone(defaults.options) else {},
		access = if type(defaults) == "table" and type(defaults.access) == "string" then defaults.access else "full",
		plan = if type(defaults) == "table" then defaults.plan == true else false,
		text = "",
		atoms = {},
		cargo = {},
		quotes = {},
		created = now_ts,
		updated = now_ts,
	}, false)
	local dst = state.draft_key(new_id)
	if from_key and from_key ~= dst then
		state.migrate(from_key, dst)
	end
	if ok_sh and chat_shared and chat_shared.rekey then
		chat_shared.rekey("", new_id)
	end
	if shell_view and shell_view.set_files_for then
		shell_view.set_files_for(dst, true)
		shell_view.clear_panel("home")
	end
	if shell_fit and shell_fit.migrate_panel then
		shell_fit.migrate_panel("home", dst)
	end
	if route.keep_keys then
		route.keep_keys()
	end
	route.replace_draft(new_id)
	if shell_fit and shell_fit.record then
		shell_fit.record("right")
	end
	return dst
end

local function dispose_tab(tab: Tab)
	if tab.kind == "terminal" and Terminal and Terminal.close then
		Terminal.close(tab)
	elseif tab.kind == "browser" and Browser then
		Browser.close(tab)
	elseif (tab.kind == "side_chat" or tab.kind == "subagent") and lanes_card then
		lanes_card.watch(tab.id, nil)
	elseif tab.kind == "files" then
		Files.close_tab(tab.id)
	end
end

function M.close_all(key: string)
	local list = table.clone(state.of(key).tabs)
	state.clear(key)
	for _, tab in list do
		dispose_tab(tab)
	end
end

function M.draft_busy(draft_id: string, done: (boolean) -> ())
	local k = state.draft_key(draft_id)
	local terms: { Tab } = {}
	for _, t in state.of(k).tabs do
		if t.kind == "terminal" then
			table.insert(terms, t)
		end
	end
	if #terms == 0 or not Terminal or not Terminal.closing then
		done(false)
		return
	end
	local left = #terms
	local finished = false
	for _, t in terms do
		Terminal.closing(t, function(busy: boolean)
			if finished then
				return
			end
			if busy then
				finished = true
				done(true)
				return
			end
			left -= 1
			if left == 0 then
				finished = true
				done(false)
			end
		end)
	end
end

local function panel_open(): boolean
	local files = if shell_view then shell_view.files else nil
	return files ~= nil and files:peek() == true
end

local function set_panel(on: boolean)
	local set_files = (if shell_view then shell_view.set_files else nil) :: ((boolean) -> ())?
	if set_files then
		set_files(on)
	end
end

local function toggle_kind(kind: state.Kind): boolean
	local k = route_key() or (if shown_key then shown_key() else nil)
	if not k then
		return false
	end
	if kind == "terminal" then
		local promoted = promote_new_chat(k)
		if promoted then
			state.open(promoted, "terminal")
			return true
		end
	end
	local s = state.of(k)
	local active = if s.active then state.find(k, s.active) else nil
	if panel_open() and active and active.kind == kind then
		set_panel(false)
		return true
	end
	local first: string? = nil
	for _, t in s.tabs do
		if t.kind == kind then
			first = t.id
			break
		end
	end
	if first then
		state.activate(k, first)
	else
		state.open(k, kind)
	end
	set_panel(true)
	return true
end

local function show_kind(kind: state.Kind): boolean
	local k = route_key() or (if shown_key then shown_key() else nil)
	if not k then
		return false
	end
	local s = state.of(k)
	local active = if s.active then state.find(k, s.active) else nil
	if panel_open() and active and active.kind == kind then
		return true
	end
	return toggle_kind(kind)
end

function M.show_files(): boolean
	return show_kind("files")
end

function M.show_terminal(): boolean
	local k = route_key() or (if shown_key then shown_key() else nil)
	if not k then
		return false
	end
	local promoted = promote_new_chat(k)
	if promoted then
		state.open(promoted, "terminal")
		return true
	end
	state.open(k, "terminal")
	set_panel(true)
	return true
end

-- The panel open on its home, with no tab in front: a bot project's setup page.
function M.show_home(): boolean
	local k = route_key() or (if shown_key then shown_key() else nil)
	if not k then
		return false
	end
	state.activate(k, nil)
	set_panel(true)
	return true
end

function M.toggle_files(): boolean
	return toggle_kind("files")
end

function M.toggle_terminal(): boolean
	return toggle_kind("terminal")
end

function M.step_tab(by: number): boolean
	local k = if shown_key then shown_key() else nil
	if not k or (focus_in ~= k and not terminal_focused(k)) then
		return false
	end
	local s = state.of(k)
	local n = #s.tabs
	if n == 0 then
		return false
	end
	local at = 0
	for i, t in s.tabs do
		if t.id == s.active then
			at = i
		end
	end
	local to = ((at - 1 + by) % n) + 1
	state.activate(k, s.tabs[to].id)
	return true
end

function M.find_in_browser(): boolean
	local k = if shown_key then shown_key() else nil
	if not k or not Browser then
		return false
	end
	local s = state.of(k)
	local tab = if s.active then state.find(k, s.active) else nil
	if not tab or tab.kind ~= "browser" then
		return false
	end
	if focus_in ~= k and not Browser.has_keyboard(tab) then
		return false
	end
	Browser.open_find(tab)
	return true
end

function M.close_active_tab(): boolean
	local k = if shown_key then shown_key() else nil
	local close_tab = closer
	if not k or not close_tab or (is_shown and not is_shown()) then
		return false
	end
	local active = state.of(k).active
	if not active then
		return false
	end
	close_tab(active)
	return true
end

function M.close_focused_tab(): boolean
	local k = if shown_key then shown_key() else nil
	if not k or (focus_in ~= k and not terminal_focused(k)) then
		return false
	end
	return M.close_active_tab()
end

local CHIP_H = 26
local LABEL_MAX = 140
local SLOT = 18
local BAND_H = 38
local STRIP_START = "$space.2"
local TOGGLE_ROOM = 34
local STRIP_FADE = 36
local SLIDE: Motion = { duration = 150, ease = "out(3)" }
local CONTROL = ds.island.metrics().control

local read = control.value :: (v: any) -> any
local base_name = require("@app/screens/files/paths").base_name

function M.tab_with_file(key: string, path: string, except: string?): string?
	for _, t in state.of(key).tabs do
		if t.kind == "files" and t.id ~= except then
			local shown = Files.tab_file(t.id)
			if (shown or t.path) == path then
				return t.id
			end
		end
	end
	return nil
end

function M.open_file(session: any, path: string, project: any?, at: any?)
	local k = state.key(session, project)
	if not k then
		return
	end
	local other = M.tab_with_file(k, path)
	local s = state.of(k)
	local active = if s.active then state.find(k, s.active) else nil
	local shown: string
	if other then
		state.activate(k, other)
		shown = other
	elseif active and active.kind == "files" and Files.show_in_tab(active.id, path) then
		shown = active.id
	else
		shown = state.open(k, "files", { path = path })
	end
	if at ~= nil and Files.show_line then
		Files.show_line(shown, path, at)
	end
	local set_files = (if shell_view then shell_view.set_files else nil) :: ((boolean) -> ())?
	if set_files then
		set_files(true)
	end
end

function M.open_url(session: any, url: string?, project: any?, page: any?, opts: { quote: string? }?): boolean
	local k = state.key(session, project, page)
	if not k then
		return false
	end
	local found: string? = nil
	if url then
		for _, t in state.of(k).tabs do
			if t.kind == "browser" and t.url == url then
				found = t.id
			end
		end
	end
	local tab_id: string
	if found then
		state.activate(k, found)
		tab_id = found
	else
		tab_id = state.open(k, "browser", { url = url })
	end
	if opts and type(opts.quote) == "string" and opts.quote ~= "" and Browser and Browser.highlight_quote then
		Browser.highlight_quote(tab_id, url, opts.quote)
	end
	local set_files = (if shell_view then shell_view.set_files else nil) :: ((boolean) -> ())?
	if set_files then
		set_files(true)
	end
	return true
end

function M.open_plugin_tab(session: any, tab: { [string]: any })
	local page = tab.page
	if type(page) == "table" and page.plugin ~= tab.plugin then
		return
	end
	local k = state.key(session, nil, page)
	if not k then
		return
	end
	local key = if type(tab.data) == "table" then tab.data.key else nil
	local found: string? = nil
	for _, t in state.of(k).tabs do
		if t.kind == "plugin" and t.plugin == tab.plugin and t.plugin_kind == tab.kind then
			local same = if key ~= nil then type(t.data) == "table" and t.data.key == key else t.title == tab.title
			if same then
				found = t.id
			end
		end
	end
	if found then
		state.activate(k, found)
	else
		state.open(k, "plugin", { plugin = tab.plugin, plugin_kind = tab.kind, title = tab.title, icon = tab.icon, data = tab.data })
	end
	local set_files = (if shell_view then shell_view.set_files else nil) :: ((boolean) -> ())?
	if set_files then
		set_files(true)
	end
end

function M.open_lane_tab(session: string, lane: { kind: string, id: string, title: string, data: any? })
	local k = state.key(session, nil)
	if not k then
		return
	end
	local found: string? = nil
	for _, t in state.of(k).tabs do
		if t.kind == lane.kind and t.chat == lane.id then
			found = t.id
		end
	end
	if found then
		state.activate(k, found)
	else
		state.open(k, lane.kind :: any, { chat = lane.id, title = lane.title, data = lane.data })
	end
	local set_files = (if shell_view then shell_view.set_files else nil) :: ((boolean) -> ())?
	if set_files then
		set_files(true)
	end
end
if lanes_card then
	lanes_card.opener = M.open_lane_tab
end

function M.tab_menu(tab: Tab): { any }
	if tab.kind ~= "side_chat" or not tab.chat or not lanes_card then
		return {}
	end
	if lanes_card.unsent:peek()[tab.chat] ~= nil or lanes_card.forks:peek()[tab.chat] ~= nil then
		return {}
	end
	local sidebar: any = (require :: any)("@app/screens/shell/boundary").load("@app/screens/shell/sidebar")
	local more = if sidebar and sidebar.session_menu then sidebar.session_menu(tab.chat) else nil
	return more or {}
end

local function title_of(tab: Tab): (string, boolean)
	if (tab.kind == "side_chat" or tab.kind == "subagent") and Lanes then
		return Lanes.title(tab), false
	end
	if tab.kind == "plugin" then
		return tab.title or ui.t("panel.tab.plugin"):get(), false
	end
	if tab.kind == "browser" then
		local t = if Browser then Browser.title(tab) else nil
		return if t and t ~= "" then t else ui.t("panel.tab.browser"):get(), false
	end
	if tab.kind == "files" then
		local path, dirty = Files.tab_file(tab.id)
		return if path then base_name(path) else ui.t("panel.tab.files"):get(), dirty
	end
	if tab.title and tab.title ~= "" then
		return tab.title, false
	end
	if Terminal and Terminal.title then
		local t = Terminal.title(tab)
		if t and t ~= "" then
			return t, false
		end
	end
	return ui.t("panel.tab.terminal", { n = tab.n or 1 }):get(), false
end

export type Props = { project: any?, session: any?, page: any?, device: any?, draft: any?, visible: (() -> boolean)?, left: (() -> number)?, hold: (() -> number)?, on_last_closed: (() -> ())?, docked: (() -> boolean)?, [any]: any }

local STRIP_START_PT = (ui.theme.get("space.2") :: number?) or 8

M.Panel = ui.component(function(props: Props): Node
	local project, session, page, device, draft = props.project, props.session, props.page, props.device, props.draft
	local left_of = props.left
	local hold = props.hold
	local wired_route: any = nil
	if project == nil and session == nil then
		local route = require("@app/screens/shell/route") :: any
		wired_route = route
		project, session, page, device, draft = route.project, route.session, route.page, route.new_chat_device, route.draft
	elseif draft ~= nil then
		wired_route = shell_route()
	end
	if draft ~= nil then
		draft_wired = true
	end
	local key = ui.computed(function(): string?
		local s = read(session)
		if s == nil and wired_route and wired_route.chat then
			local c = wired_route.chat:get()
			if c.name == "session" and c.session then
				s = c.session
			end
		end
		return state.key(s, read(project), read(page), read(draft))
	end)
	local function tabs(): { Tab }
		return state.of(key:get()).tabs
	end
	local tab_list = ui.computed(function(): { Tab }
		local raw = tabs()
		if #raw <= 1 then
			return raw
		end
		local seen: { [string]: boolean } = {}
		local dup = false
		for _, t in raw do
			if seen[t.id] then
				dup = true
				break
			end
			seen[t.id] = true
		end
		if not dup then
			return raw
		end
		table.clear(seen)
		local out: { Tab } = {}
		for _, t in raw do
			if not seen[t.id] then
				seen[t.id] = true
				table.insert(out, t)
			end
		end
		return out
	end)
	local function active(): string?
		return state.of(key:get()).active
	end

	local asking = ui.use_state(false)
	local asked = ui.use_state(nil :: { key: string, id: string, title: string, why: string }?)
	ui.effect(function()
		if not asking:get() and asked:peek() then
			asked:set(nil)
		end
	end)
	local function close_now(k: string, id: string)
		local tab = state.find(k, id)
		state.close(k, id)
		if tab then
			dispose_tab(tab)
		end
		local draft_id = state.draft_id(k)
		if draft_id and drafts and state.peek_terminal_count(k) == 0 then
			local d = drafts.peek(draft_id)
			local route_mod = shell_route()
			local viewing = route_mod ~= nil and route_mod.draft ~= nil and route_mod.draft:peek() == draft_id
			local sh_ok, chat_shared = pcall(function(): any
				return (require :: any)("@app/screens/chat/shared")
			end)
			local has_content = false
			if viewing and sh_ok and chat_shared then
				has_content = drafts.has_content(chat_shared.text:peek(), chat_shared.cargo:peek())
			elseif d then
				has_content = drafts.has_content(d.text, d.cargo)
			end
			if not has_content then
				local tabs_left = #state.of(k).tabs > 0
				if tabs_left and d then
					local back_key = if d.project then `project:{d.project}` else state.no_project_key(d.device, sessions.here:peek())
					state.migrate(k, back_key)
					if viewing and shell_view and shell_view.set_files_for then
						shell_view.set_files_for("home", true)
					end
				else
					state.clear(k)
					if viewing and shell_view and shell_view.set_files_for then
						shell_view.set_files_for("home", false)
					end
				end
				if shell_view and shell_view.clear_panel then
					shell_view.clear_panel(k)
				end
				if shell_fit and shell_fit.clear_panel then
					shell_fit.clear_panel(k)
				end
				ui.batch(function()
					drafts.remove(draft_id)
					if sh_ok and chat_shared then
						if viewing and chat_shared.rekey then
							chat_shared.rekey(draft_id, "")
						elseif not viewing and chat_shared.drop_draft then
							chat_shared.drop_draft(draft_id)
						end
					end
					if viewing and route_mod and route_mod.replace_home then
						route_mod.replace_home()
					end
				end)
				return
			end
		end
		local close_with_last = require("@app/screens/settings/prefs").close_panel_with_last_tab:peek() == true
		if tab and close_with_last and #state.of(k).tabs == 0 then
			local on_last = props.on_last_closed
			if on_last then
				on_last()
			else
				local set_files = (if shell_view then shell_view.set_files else nil) :: ((boolean) -> ())?
				if set_files then
					set_files(false)
				end
			end
		end
	end
	local function close(id: string)
		local k = key:peek()
		if not k then
			return
		end
		local tab = state.find(k, id)
		if not tab then
			return
		end
		local title, dirty = title_of(tab)
		if dirty then
			asked:set({ key = k, id = id, title = title, why = "unsaved" })
			asking:set(true)
		elseif tab.kind == "terminal" and Terminal and Terminal.closing then
			Terminal.closing(tab, function(busy: boolean)
				if busy then
					asked:set({ key = k, id = id, title = title, why = "running" })
					asking:set(true)
				else
					close_now(k, id)
				end
			end)
		else
			close_now(k, id)
		end
	end
	local function close_many(ids: { string })
		for _, id in ids do
			close(id)
		end
	end

	local chip_refs: { [string]: any } = {}

	local function chip(tab: Tab, _i: number): Node
		local id = tab.id
		local hovered = ui.use_state(false)
		local ref = ui.ref()
		chip_refs[id] = ref
		local function is_active(): boolean
			return active() == id
		end
		local function title(): string
			local t = title_of(tab)
			return t
		end
		local function dirty(): boolean
			local _, d = title_of(tab)
			return d
		end
		local function make_icon(): Node
			return if tab.kind == "terminal"
			then Icon { name = "terminal", size = 14 }
			elseif tab.kind == "browser" then ui.presence(function(): string
					return if Browser then Browser.icon(tab) or "" else ""
				end, function(path: string): Node
					if path == "" then
						return Icon { name = "global", size = 14 }
					end
					return ui.image { src = path, w = 14, h = 14, fit = "contain", rounded = "$radius.sm" }
				end)
			elseif tab.kind == "plugin" then Icon { name = (tab.icon or "widget") :: any, size = 14 }
			elseif (tab.kind == "side_chat" or tab.kind == "subagent") and Lanes then Icon { name = Lanes.icon(tab) :: any, size = 14 }
			else ui.presence(function(): string
				if tab.kind == "files" then
					local path = Files.tab_file(tab.id)
					return if path then base_name(path) else ""
				end
				return title()
			end, function(name: string): Node
				if name == "" then
					return Icon { name = "folder-with-files", size = 14 }
				end
				return FileIcon { name = name, size = 14 }
			end)
		end
		local icon = make_icon()
		local dragging = ui.use_state(false)
		local function others(side: string?): { string }
			local out: { string } = {}
			local list = tabs()
			local me = 0
			for i, t in list do
				if t.id == id then
					me = i
				end
			end
			for i, t in list do
				if t.id ~= id and (side == nil or (side == "left" and i < me) or (side == "right" and i > me)) then
					table.insert(out, t.id)
				end
			end
			return out
		end
		return ContextMenu {
			label = ui.t("panel.tab.actions"),
			ring = "$radius.md",
			shrink = 0,
			items = function(): { any }
				local entries: { any } = {
					{ label = ui.t("panel.tab.close"):get(), icon = "close", shortcut = "cmd+w", on_select = function()
						close(id)
					end },
					{ label = ui.t("panel.tab.close_others"):get(), on_select = function()
						close_many(others(nil))
					end },
					{ label = ui.t("panel.tab.close_left"):get(), on_select = function()
						close_many(others("left"))
					end },
					{ label = ui.t("panel.tab.close_right"):get(), on_select = function()
						close_many(others("right"))
					end },
				}
				local more = M.tab_menu(tab)
				if #more > 0 then
					table.insert(entries, { separator = true })
					for _, e in more do
						table.insert(entries, e)
					end
				end
				return entries
			end,
			ui.row {
				id = `panel-tab-{id}`,
				ref = ref,
				class = if tab.kind == "files" then "panel-tab file-tab" else "panel-tab",
				provide = if tab.kind == "files"
					then {
						panel = id,
						file = ui.computed(function(): string?
							return token.file(Files.tab_file(id) or tab.path)
						end),
					}
					else { panel = id },
				role = "tab",
				label = title,
				selected = is_active,
				h = CHIP_H,
				shrink = 0,
				pl = "$space.3",
				pr = "$space.1",
				gap = "$zeronium.space.tight",
				items = "center",
				rounded = "$radius.lg",
				cursor = "pointer",
				bg = function(): string
					if is_active() then
						return "$zeronium.selected.flat.bg"
					end
					return if hovered:get() then "$hover" else "#00000000"
				end,
				color = function(): string
					return if is_active() or hovered:get() then "$text.primary" else "$text.secondary"
				end,
				on_hover = function(inside: boolean)
					hovered:set(inside)
				end,
				on_click = function()
					local k = key:peek()
					if k then
						state.activate(k, id)
					end
				end,
				on_aux_click = function(e)
					if e.button == "middle" then
						close(id)
					end
				end,
				on_drag = function(): any
					dragging:set(true)
					local payload: any = { panel_tab = id }
					if tab.kind == "files" then
						local path = Files.tab_file(id) or tab.path
						if path then
							local target = FilePaths.target_of(project, session)
							payload.paths = { path }
							payload.root = if target then target.root else nil
						end
					elseif tab.kind == "side_chat" and tab.chat and lanes_card
						and lanes_card.unsent:peek()[tab.chat] == nil and lanes_card.forks:peek()[tab.chat] == nil then
						payload.session = tab.chat
					end
					return payload
				end,
				drag_preview = function()
					local card: { [any]: any } = {
						h = CHIP_H,
						pl = "$space.3",
						pr = "$space.3",
						gap = "$zeronium.space.tight",
						items = "center",
						rounded = "$radius.lg",
						color = "$text.primary",
						ui.div { y = 0.5, shrink = 0, make_icon() },
						FadeText {
							title,
							max_w = LABEL_MAX,
							text_size = "$font.size.sm",
							weight = "$font.weight.medium",
						},
					}
					require("@ds/glass").style(card, "menu")
					return ui.row(card)
				end,
				on_drag_end = function()
					dragging:set(false)
				end,
				opacity = function(): number
					return if dragging:get() then 0.4 else 1
				end,
				drop_when = function(payload: any): boolean
					return type(payload) == "table" and payload.panel_tab ~= nil and payload.panel_tab ~= id
				end,
				on_drag_over = function(payload: any, e)
					local k = key:peek()
					if not k then
						return
					end
					local from, here = nil, nil
					for i, t in tabs() do
						if t.id == payload.panel_tab then
							from = i
						elseif t.id == id then
							here = i
						end
					end
					if not from or not here then
						return
					end
					local past_middle = e.local_x > e.w / 2
					if (from < here and past_middle) or (from > here and not past_middle) then
						state.move(k, payload.panel_tab, here)
					end
				end,
				on_drop = function(_payload: any) end,
				ui.div { y = 0.5, shrink = 0, icon },
				FadeText {
					title,
					max_w = LABEL_MAX,
					text_size = "$font.size.sm",
					weight = "$font.weight.medium",
				},
				ui.row {
					w = SLOT,
					h = SLOT,
					shrink = 0,
					items = "center",
					justify = "center",
					ui.show(function(): boolean
						return hovered:get()
					end, IconButton {
						label = ui.t("panel.tab.close"),
						-- zgx-lint: allow(untracked-get)
						tooltip = ui.t("panel.tab.close_tooltip", { key = ui.shortcut_text("cmd+w") }):get(),
						tooltip_side = "bottom",
						size = "sm",
						tone = "quiet",
						w = SLOT,
						h = SLOT,
						rounded = "$radius.sm",
						on_click = function()
							close(id)
						end,
						Icon { name = "close", size = 12 },
					}),
					ui.show(function(): boolean
						return dirty() and not hovered:get()
					end, ui.div {
						role = "img",
						label = ui.t("panel.tab.unsaved"),
						w = 6,
						h = 6,
						rounded = "$radius.full",
						bg = "$accent",
					}),
				},
			},
		}
	end

	local strip_offset = strip_offset_now
	local strip_for = key:peek()
	local strip_wanted: number? = strip_offset:peek()
	ui.effect(function()
		local k = key:get()
		if k ~= strip_for then
			strip_for = k
			strip_wanted = if k then strip_offsets:peek()[k] or 0 else 0
			strip_offset:set(strip_wanted :: number)
		end
	end)
	ui.effect(function()
		local v = strip_offset:get()
		local k = key:peek()
		if k and strip_offsets:peek()[k] ~= v then
			strip_offsets:set_key(k, v)
		end
	end)
	local strip_ref = ui.ref()
	local strip_content = ui.ref()
	ui.effect(function()
		local a = active()
		local list = tabs()
		local _ = strip_content.width
		local view = strip_ref.width or 0
		if not a or view <= 0 then
			return
		end
		for _, t in list do
			local r = chip_refs[t.id]
			if not r or (r.width or 0) <= 0 then
				return
			end
		end
		if strip_wanted then
			local w = strip_wanted
			strip_wanted = nil
			strip_offset:set(w)
			return
		end
		local left = 0
		local gap = (ui.theme.get("zeronium.space.hair") :: number?) or 2
		for i, t in list do
			local r = chip_refs[t.id]
			local w = if r then r.width or 0 else 0
			if t.id ~= a then
				left += w + gap
			else
				local right = left + w
				local off = strip_offset:peek()
				if left < off then
					strip_offset:set(left)
				elseif i == #list then
					strip_offset:set(1e6)
				elseif right > off + view then
					strip_offset:set(right - view)
				end
				return
			end
		end
	end)
	local function new_tab_button(): Node
		return IconButton {
			label = ui.t("panel.strip.new_tab"),
			tooltip_side = "bottom",
			size = "sm",
			tone = "quiet",
			w = CHIP_H,
			h = CHIP_H,
			rounded = "$radius.lg",
			on_click = function()
				local k = key:peek()
				if k then
					state.activate(k, nil)
				end
			end,
			Icon { name = "plus", size = 14 },
		}
	end
	local pinned_now = false
	local new_pinned = ui.computed(function(): boolean
		local list = tabs()
		if #list == 0 then
			pinned_now = false
			return false
		end
		local view = strip_ref.width or 0
		if view <= 0 then
			pinned_now = false
			return false
		end
		local gap = (ui.theme.get("zeronium.space.hair") :: number?) or 2
		local one = (ui.theme.get("space.1") :: number?) or 4
		local w = 0
		for _, t in list do
			local r = chip_refs[t.id]
			w += (if r then r.width or 0 else 0) + gap
		end
		local room = view + (if pinned_now then CHIP_H + one else 0)
		local threshold = if pinned_now then -2 else 0.5
		pinned_now = w + CHIP_H > room + threshold
		return pinned_now
	end)
	local strip = ui.row {
		id = "panel-strip",
		role = "tablist",
		label = ui.t("panel.strip.label"),
		w_full = true,
		h = BAND_H,
		shrink = 0,
		pt = function(): any
			local line = ds.TitleBar.middle()
			return if line * 2 >= BAND_H then ui.raw(line * 2 - BAND_H, "the title bar's line") else 0
		end,
		pb = function(): any
			local line = ds.TitleBar.middle()
			return if line * 2 < BAND_H then ui.raw(BAND_H - line * 2, "the title bar's line") else 0
		end,
		x = hold,
		pl = if left_of
			then function(): number
				local left = left_of() + (if hold then hold() else 0)
				return ui.raw(math.max(STRIP_START_PT, ds.TitleBar.controls_end() - left), "clear of the title bar's controls, as its edge moves")
			end
			else STRIP_START,
		pr = function(): number
			return ui.raw(TOGGLE_ROOM - 10 + ds.TitleBar.actions_right(), "the title bar's panel toggle, and the window's buttons, stand over the strip's end")
		end,
		items = "center",
		window_drag = true,
		ui.scroll_x {
			ref = strip_ref,
			offset = strip_offset,
			grow = 1,
			min_w = 0,
			h = CHIP_H,
			fade_x = { STRIP_FADE, STRIP_FADE },
			fade_overflow = true,
			ui.row {
				ref = strip_content,
				gap = "$zeronium.space.hair",
				items = "center",
				ui.each(tab_list, chip, {
					key = function(t: Tab): string
						return t.id
					end,
					direction = "row",
					gap = "$zeronium.space.hair",
					animate = motion.layout(SLIDE),
				}),
				ui.show(function(): boolean
					return #tabs() > 0 and not new_pinned:get()
				end, new_tab_button()),
				ui.row { hook = "panel.strip", items = "center", gap = "$space.1" },
			},
		},
		ui.show(new_pinned, ui.div { shrink = 0, ml = "$space.1", new_tab_button() }),
		if shell_view and shell_view.toggle_expanded
			then ui.div {
				shrink = 0,
				ml = "$space.1",
				ui.presence(function(): string
					return if shell_view.expanded:get() then "collapse" else "expand"
				end, function(which: string): Node
					local name = if which == "collapse" then ui.t("panel.strip.collapse") else ui.t("panel.strip.expand")
					return IconButton {
						id = "panel-expand",
						label = name,
						tooltip_side = "bottom",
						w = CONTROL,
						h = CONTROL,
						on_click = function()
							shell_view.toggle_expanded()
						end,
						Icon { name = if which == "collapse" then "collapse-arrows" else "expand-arrows", size = 16 },
					}
				end),
			}
			else nil,
	}

	local function open_kind(kind: state.Kind)
		local k = key:peek()
		if not k then
			return
		end
		if kind == "terminal" then
			local promoted = promote_new_chat(k)
			if promoted then
				state.open(promoted, "terminal")
				return
			end
		end
		state.open(k, kind)
	end
	local function empty_page(k: string, visible: () -> boolean): Node
		if not Home then
			return ds.EmptyState {
				icon = "split-columns",
				size = "sm",
				fill = true,
				title = ui.t("panel.nothing.title") :: any,
				body = ui.t("panel.nothing.body") :: any,
			}
		end
		local sid = if string.sub(k, 1, 5) == "chat:" then string.sub(k, 6) else nil
		return Home.Page {
			key = k,
			session = sid,
			showing = visible,
			open_kind = function(kind: string)
				open_kind(kind :: state.Kind)
			end,
			open_plugin_tab = function(session_id: string, tab: { [string]: any })
				M.open_plugin_tab(session_id, tab)
			end,
			open_action = function(title: string, run: { [string]: any })
				state.open(k, "terminal", { title = title, run = run })
			end,
			new_side_chat = if lanes_card then lanes_card.new_side_chat else nil,
			fork = if lanes_card then lanes_card.fork else nil,
			side = if lanes_card then lanes_card.side else nil,
			subagents = if lanes_card then lanes_card.subagents else nil,
			open_side = if lanes_card
				then function(session_id: string, child: any)
					lanes_card.open(session_id, { kind = "side_chat", id = child.id, title = child.title })
				end
				else nil,
			open_subagent = if lanes_card then lanes_card.open_subagent else nil,
			open_url = function(session_id: string, url: string)
				M.open_url(session_id, url)
			end,
		}
	end

	local function body(k: string, tab: Tab): Node
		if (tab.kind == "side_chat" or tab.kind == "subagent") and Lanes then
			return Lanes.Tab { tab = tab }
		end
		if tab.kind == "plugin" then
			local plugin = tab.plugin or ""
			return ui.column {
				grow = 1,
				w_full = true,
				provide = { tab = { kind = tab.plugin_kind, title = tab.title, data = tab.data } },
				ui.column {
					class = `plugin-tab plugin-{plugin}`,
					grow = 1,
					w_full = true,
					ds.EmptyState {
						icon = "widget",
						size = "sm",
						fill = true,
						title = (tab.title or ui.t("panel.tab.plugin")) :: any,
						body = ui.t("panel.plugin_off") :: any,
					},
				},
			}
		end
		if tab.kind == "browser" then
			if Browser then
				return Browser.Browser {
					key = k,
					tab = tab.id,
					project = project,
					session = session,
					open_url = function(url: string)
						state.open(k, "browser", { url = url })
					end,
				}
			end
			return ds.EmptyState {
				icon = "global",
				size = "sm",
				fill = true,
				title = ui.t("panel.broken.browser.title") :: any,
				body = ui.t("panel.broken.browser.body") :: any,
			}
		end
		if tab.kind == "files" then
			return Files.Tab {
				project = project,
				session = session,
				view = tab.id,
				initial = tab.path,
				escape_hint = ui.t("panel.escape_hint"):get(),
				open_elsewhere = function(path: string): boolean
					local other = M.tab_with_file(k, path, tab.id)
					if other then
						state.activate(k, other)
						return true
					end
					return false
				end,
				on_open_in_new_tab = function(path: string)
					local other = M.tab_with_file(k, path)
					if other then
						state.activate(k, other)
					else
						state.open(k, "files", { path = path })
					end
				end,
			}
		end
		if Terminal then
			return Terminal.Terminal { key = k, tab = tab.id, project = project, session = session, device = device }
		end
		return ds.EmptyState {
			icon = "terminal",
			size = "sm",
			fill = true,
			title = ui.t("panel.broken.terminals.title") :: any,
			body = ui.t("panel.broken.terminals.body") :: any,
		}
	end

	local own = ui.ref()
	local measured: { width: number? }? = nil
	local files = if shell_view then shell_view.files else nil
	local function showing(): boolean
		if files and files:get() == true then
			return true
		end
		local w = if measured then measured.width else nil
		return w == nil or w > 0.5
	end
	local function closed(): boolean
		return not showing()
	end

	local content = ui.presence(function(): string
		local k = key:get()
		if not k then
			return "none"
		end
		local a = active()
		if a then
			return `{k}\0{a}`
		end
		if closed() then
			return "shut"
		end
		return `{k}\0empty`
	end, function(which: string): Node
		local k = key:peek()
		if which == "shut" then
			return ui.div {}
		end
		if which == "none" or not k then
			return ds.EmptyState {
				icon = "split-columns",
				size = "sm",
				fill = true,
				title = ui.t("panel.nothing.title") :: any,
				body = ui.t("panel.nothing.body") :: any,
			}
		end
		local a = state.of(k).active
		local tab = if a then state.find(k, a) else nil
		if not tab then
			return empty_page(k, showing)
		end
		local ok, built = pcall(body, k, tab)
		if ok then
			return built
		end
		print(`zeronium-zgx: a panel tab didn't build: {built}`)
		return ds.EmptyState {
			icon = "danger-triangle",
			size = "sm",
			fill = true,
			title = ui.t("panel.broken.tab.title") :: any,
			body = ui.t("panel.broken.tab.body") :: any,
		}
	end, { w_full = true, grow = 1, min_h = 0, hidden = closed })

	local question = ui.div {
		hook = false,
		ds.Dialog {
			open = asking,
			title = ui.t("panel.close_question.title") :: any,
			tone = "danger",
			confirm = {
				label = ui.t("common.close") :: any,
				on_click = function()
					local a = asked:peek()
					if a then
						close_now(a.key, a.id)
					end
				end,
			},
			ui.text {
				function(): string
					local a = asked:get()
					if not a then
						return ""
					end
					if a.why == "running" then
						return ui.t("panel.close_question.running", { title = a.title }):get()
					end
					return ui.t("panel.close_question.unsaved", { title = a.title }):get()
				end,
				literal = true,
				wrap = true,
				text_size = "$font.size.md",
				color = "$text.secondary",
			},
		},
	}

	local box: { [any]: any } = {}
	for k, v in props do
		if k ~= "project" and k ~= "session" and k ~= "page" and k ~= "device" and k ~= "draft" and k ~= "visible" and k ~= "left" and k ~= "hold" and k ~= "on_last_closed" and k ~= "docked" and k ~= "children" then
			box[k] = v
		end
	end
	box.id = box.id or "panel"
	box.hook = "panel"
	if box.w == nil and box.w_full == nil then
		box.w_full = true
	end
	if box.h == nil and box.h_full == nil and box.grow == nil then
		box.h_full = true
	end
	box.min_h = 0
	closer = close
	is_shown = props.visible
	shown_key = function(): string?
		return key:peek()
	end
	box.on_focus = function()
		focus_in = key:peek()
		claimed = true
	end
	box.on_press = function()
		pressed_in = true
	end
	ui.on_cleanup(function()
		if closer == close then
			closer, shown_key, focus_in, is_shown = nil, nil, nil, nil
		end
	end)
	box.on_key = function(e): boolean?
		local k = key:peek()
		if not k then
			return nil
		end
		local s = state.of(k)
		if e.key == "Escape" and not (e.cmd or e.ctrl or e.alt or e.shift) and s.active then
			local r = chip_refs[s.active]
			local el = if r then r:peek() else nil
			if el and el:focus() then
				return true
			end
			return nil
		end
		if e.cmd and not e.shift and not e.alt and string.lower(e.key) == "w" then
			if s.active then
				close(s.active)
				return true
			end
			return nil
		end
		if e.ctrl and string.lower(e.key) == "tab" and #s.tabs > 0 then
			local at = 0
			for i, t in s.tabs do
				if t.id == s.active then
					at = i
				end
			end
			local n = #s.tabs
			local to = if e.shift then (if at <= 1 then n else at - 1) else (at % n) + 1
			state.activate(k, s.tabs[to].id)
			return true
		end
		return nil
	end
	box.ref = box.ref or own
	measured = box.ref
	box[#box + 1] = ui.column { w_full = true, shrink = 0, hidden = closed, strip }
	box[#box + 1] = content
	box[#box + 1] = question
	return ui.column(box)
end)

return M

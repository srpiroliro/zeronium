-- The main window's sidebar: the design system's (ds.Sidebar) on the engine's sessions (@account/sessions).

local ds = require("@ds")
local sessions = require("@account/sessions")
local project_calls = require("@account/projects")
local project_default = require("@app/screens/shell/project_default")
local project_editor_used = ui.state("shell_project_editor_used", false)
local function project_editor(): any
	return require("@app/screens/shell/project_editor")
end
local status = require("@ds/status")
local route = require("@app/screens/shell/route")
local view = require("@app/screens/shell/view")
local fit = require("@app/screens/shell/fit")
local motion = require("@ds/motion")
local boundary = require("@app/screens/shell/boundary")
local control = require("@ds/control")
local locale = require("@ds/locale")
local ds_session_row = require("@ds/session_row")
local activity = require("@app/screens/shell/activity")
local drafts = require("@app/screens/chat/drafts")
local chat_shared = require("@app/screens/chat/shared")
local panel_state = require("@app/screens/panel/state")

export type Props = {
	collapsed: State<boolean>,
	limit: (() -> number)?,
	direct: (() -> boolean)?,
	island: boolean?,
	top: (number | () -> number)?,
	card: boolean?,
}

local shared = {
	compact = ui.persist("shell_sidebar_compact", true),
	organize = ui.persist("shell_sidebar_organize", { "project" } :: any),
	sort = ui.persist("shell_sidebar_sort", "updated"),
	width = ui.persist("shell_sidebar_width", fit.SIDEBAR_DEFAULT),
	details = {
		branch = ui.persist("shell_sidebar_show_branch", true),
		pr = ui.persist("shell_sidebar_show_pr", true),
		harness = ui.persist("shell_sidebar_show_harness", true),
		project_icon = ui.persist("shell_sidebar_show_project_icon", true),
		location = ui.persist("shell_sidebar_show_location", true),
		archived = ui.persist("shell_sidebar_show_archived", false),
		project_filter = ui.persist("shell_sidebar_show_project_filter", false),
		empty_projects = ui.persist("shell_sidebar_show_empty_projects", false),
		keep_active = ui.persist("shell_sidebar_keep_active", true),
	},
	expanded = ui.state("shell_sidebar_expanded", {} :: { [string]: boolean }),
	project = ui.persist("shell_sidebar_project", nil :: string?),
	-- What the foot's picker shows: nil for everything, or `device:<id>`.
	scope = ui.persist("shell_sidebar_scope", nil :: string?),
	places = ui.state("shell_places", { pinned = {}, sections = {} } :: sessions.Places),
	selected = ui.state("shell_selected", nil :: string?),
	marked = ui.state("shell_sidebar_marked", {} :: { [string]: boolean }),
	offset = ui.state("shell_sidebar_offset", 0),
	folded = ui.persist("shell_sidebar_folded", {} :: { [string]: boolean }),
}

local function same(a: any, b: any): boolean
	if type(a) ~= "table" or type(b) ~= "table" then
		return a == b
	end
	for k, v in a do
		if not same(v, b[k]) then
			return false
		end
	end
	for k in b do
		if a[k] == nil then
			return false
		end
	end
	return true
end

local function plain(p: sessions.Places): sessions.Places
	local sections = {}
	for _, s in p.sections do
		table.insert(sections, { id = s.id, name = s.name, sessions = table.clone(s.sessions) })
	end
	return { pinned = table.clone(p.pinned), sections = sections }
end

local heard: sessions.Places? = nil
local sent: sessions.Places? = nil
local sent_at = 0
local ANSWER_MS = 5000
ui.effect(function()
	local theirs = plain(sessions.places:get())
	if heard and same(theirs, heard) then
		return
	end
	heard = theirs
	if sent then
		if same(theirs, sent) then
			sent = nil
		elseif ui.now() - sent_at < ANSWER_MS then
			return
		else
			sent = nil
		end
	end
	if not same(theirs, plain(shared.places:peek())) then
		shared.places:set(theirs)
	end
end)
local last_placed: sessions.Places? = nil
ui.effect(function()
	local mine = plain(shared.places:get())
	if sessions.now:peek().state ~= "ready" then
		return
	end
	if (heard and same(mine, heard)) or (last_placed and same(mine, last_placed)) then
		return
	end
	sent, sent_at, last_placed = mine, ui.now(), mine
	sessions.place(mine)
end)
ui.effect(function()
	local sections = sessions.places:get().sections
	local mine = shared.folded:peek()
	local next: { [string]: boolean }? = nil
	for _, s in sections do
		local folded = s.collapsed == true
		if (mine[s.id] == true) ~= folded then
			next = next or table.clone(mine)
			;(next :: any)[s.id] = if folded then true else nil
		end
	end
	if next then
		shared.folded:set(next)
	end
end)
ui.effect(function()
	local mine = shared.folded:get()
	for _, s in sessions.now:peek().places.sections do
		local folded = mine[s.id] == true
		if folded ~= (s.collapsed == true) then
			sessions.collapse(s.id, folded)
		end
	end
end)
ui.effect(function()
	local psecs = sessions.profiles:get()
	local mine = shared.folded:peek()
	local next: { [string]: boolean }? = nil
	for _, p in psecs do
		local k = `psec:{p.id}`
		local folded = p.collapsed == true
		if (mine[k] == true) ~= folded then
			next = next or table.clone(mine)
			;(next :: any)[k] = if folded then true else nil
		end
	end
	if next then
		shared.folded:set(next)
	end
end)
local made = false
ui.effect(function()
	local id = shared.selected:get()
	if not made then
		made = true
		return
	end
	if not id then
		return
	end
	local cur = route.chat:peek()
	if drafts.is_draft(id) then
		if id ~= cur.draft then
			route.open_draft(id)
		end
	elseif id ~= cur.session then
		route.open_session(id)
	end
end)
ui.effect(function()
	local c = route.chat:get()
	local s = c.session or c.draft
	if shared.selected:peek() ~= s then
		shared.selected:set(s)
	end
end)

local settled = false
ui.effect(function()
	route.current:get()
	if settled and next(shared.marked:peek()) ~= nil then
		shared.marked:set({})
	end
	settled = true
end)

local function devices(): ({ [string]: string }, string?)
	local names: { [string]: string } = {}
	local here: string? = nil
	local here_id = sessions.here:get()
	for _, d in sessions.devices:get() do
		names[d.id] = d.name
		if d.here or d.id == here_id then
			here = d.name
		end
	end
	return names, here
end

-- Every project in the sidebar is one environment: one device's folder (a space). Clones of a
-- repository on other devices are projects of their own, named with their device, and nothing
-- inside a project is split by device. Chats outside any project are grouped the same way: this
-- device's under "Chats", each other device's under a "Chats" of its own.
local NO_PROJECT = "none"
local function loose_of(device: string?, here: string?): string
	return if device == nil or here == nil or device == here then NO_PROJECT else `{NO_PROJECT}:{device}`
end
local function loose_device(id: string?): string?
	return if id then string.match(id, `^{NO_PROJECT}:(.+)$`) else nil
end
local function scoped(kind: string, v: string?): string?
	return if type(v) == "string" then string.match(v, `^{kind}:(.+)$`) else nil
end
-- The environment (device) the sidebar shows, from the foot's picker, or nil for all of them.
-- A device that's no longer known (or a legacy `profile:` scope) shows all again; before any
-- device has arrived, the choice holds.
local function only_device(): string?
	local id = scoped("device", shared.scope:get())
	if not id then
		return nil
	end
	local list = sessions.devices:get()
	if #list == 0 then
		return id
	end
	for _, d in list do
		if d.id == id then
			return id
		end
	end
	return nil
end
-- Project sections shown at the top of the sidebar (above unsectioned Projects), synced across
-- every paired device via `sessions.profiles`.
local project_sections = ui.computed(function(): { ds.SidebarProjectSection }
	local out: { ds.SidebarProjectSection } = {}
	for _, p in sessions.profiles:get() do
		local ic = p.icon
		local hue = (ic and ic.hue) or project_default.hue_of(p.id)
		table.insert(out, {
			id = p.id,
			name = p.name,
			projects = p.projects,
			collapsed = p.collapsed == true,
			icon = {
				emoji = if ic then ic.emoji else nil,
				icon = if ic then ic.icon else nil,
				hue = hue,
			},
		})
	end
	return out
end)
local sectioned_projects = ui.computed(function(): { [string]: string }
	local map: { [string]: string } = {}
	for _, p in sessions.profiles:get() do
		for _, space in p.projects do
			if not map[space] then
				map[space] = p.id
			end
		end
	end
	return map
end)
-- The device a sidebar group lives on: a project's, or the one its projectless chats ran on.
local function group_device(id: string, device_of: { [string]: string }): string?
	if id == NO_PROJECT then
		return sessions.here:get()
	end
	return loose_device(id) or device_of[id]
end
local function elsewhere(device: string?): string?
	local here = sessions.here:get()
	if device == nil or here == nil or device == here then
		return nil
	end
	local names = devices()
	return names[device] or locale.s("shell.sidebar.unknown_device")
end
local asks = ui.shared("chat.asks", {} :: { [string]: string })
local ASKED: { [string]: string } = { approval = "approval", question = "input" }
local function asked_under(c: sessions.Chat, asked: { [string]: string }): string?
	if next(asked) == nil then
		return nil
	end
	local found: string? = nil
	for _, child in sessions.children(c.id) do
		local ask = asked[child.id]
		if child.child_kind == "subagent" and ask then
			if ask == "approval" then
				return "approval"
			elseif c.status == nil or c.status == "done" or c.status == "waiting" then
				found = "input"
			end
		end
	end
	return found
end

local KNOWN = { working = true, waiting = true, input = true, approval = true, failed = true, done = true, woke = true, idle = true }
local filter = ui.shared("sidebar.filter", nil :: any)
local filter_by = ui.shared("sidebar.filter_by", nil :: any)
type Narrow = { statuses: { [string]: boolean }, words: { string }, by: string }
local narrow = ui.computed(function(): Narrow?
	local f = filter:get()
	if type(f) ~= "table" or type(f.statuses) ~= "table" then
		return nil
	end
	local statuses: { [string]: boolean } = {}
	local words: { string } = {}
	for _, w in f.statuses do
		if type(w) == "string" and KNOWN[w] and not statuses[w] then
			statuses[w] = true
			table.insert(words, w)
		end
	end
	if #words == 0 then
		return nil
	end
	local named = filter_by:get()
	local by = if type(named) == "string" and named ~= "" then string.sub(named, 1, 40) else locale.s("shell.sidebar.filter.a_plugin")
	return { statuses = statuses, words = words, by = by }
end)
local function say(word: string): string
	return locale.s(`shell.sidebar.filter.state.{word}`)
end

local function only_project(): string?
	if not shared.details.project_filter:get() then
		return nil
	end
	local id = shared.project:get()
	if not id then
		return nil
	end
	local dev = only_device()
	for _, p in sessions.projects:get() do
		if p.id == id then
			return if dev and p.device ~= dev then nil else id
		end
	end
	return nil
end
ui.effect(function()
	if not shared.details.project_filter:get() and shared.project:peek() ~= nil then
		shared.project:set(nil)
	end
end)

local made_rows: { [string]: { [string]: any } } = {}
local function kept(row: { [string]: any }): { [string]: any }
	local was = made_rows[row.id]
	if was then
		local same = true
		for k, v in row do
			if was[k] ~= v then
				same = false
				break
			end
		end
		if same then
			for k in was do
				if row[k] == nil then
					same = false
					break
				end
			end
		end
		if same then
			return was
		end
	end
	made_rows[row.id] = row
	return row
end

type Groups = { list: { ds.SidebarProject }, of: { [string]: string } }
local groups = ui.computed(function(): Groups
	local now = sessions.now:get()
	local out: Groups = { list = {}, of = {} }
	for _, p in now.projects do
		out.of[p.id] = p.id
		local l = route.look(p.id) or { hue = route.hue(p.id), seed = route.seed(p.id) }
		-- A bot project wears the bot mark until the person gives it a look of its own.
		local bot = p.kind == "bot" and not l.src and not l.emoji
		table.insert(out.list, { id = p.id, name = p.name, device = elsewhere(p.device), hue = l.hue, seed = l.seed, src = l.src, emoji = l.emoji, icon = if bot then "bot" else nil, sectionable = true, sessions = {} })
	end
	local chats = locale.s("shell.sidebar.chats")
	table.insert(out.list, { id = NO_PROJECT, name = chats, icon = "side-chat", sessions = {} })
	local listed: { [string]: boolean } = {}
	for _, list in { now.chats, now.archived or {} } do
		for _, c in list do
			local id = loose_of(c.device, now.here)
			if id ~= NO_PROJECT and not listed[id] and not (c.project and out.of[c.project]) then
				listed[id] = true
				table.insert(out.list, { id = id, name = chats, device = elsewhere(c.device), icon = "side-chat", sessions = {} })
			end
		end
	end
	for _, d in drafts.list() do
		local id = loose_of(d.device, now.here)
		if id ~= NO_PROJECT and not listed[id] and not (d.project and out.of[d.project]) then
			listed[id] = true
			table.insert(out.list, { id = id, name = chats, device = elsewhere(d.device), icon = "side-chat", sessions = {} })
		end
	end
	return out
end)

local shelf = ui.computed(function(): { any }
	local names = devices()
	local here = sessions.here:get()
	local of = groups:get().of
	local dev = only_device()
	local device_of: { [string]: string } = {}
	if dev then
		for _, p in sessions.projects:get() do
			device_of[p.id] = p.device
		end
	end
	local out = {}
	for _, c in sessions.archived:get() do
		local project = (c.project and of[c.project]) or loose_of(c.device, here)
		if dev and group_device(project, device_of) ~= dev then
			continue
		end
		table.insert(out, {
			id = c.id,
			title = c.title,
			time = c.updated,
			created = c.created,
			agent = c.agent,
			harness = c.harness,
			agent_icon = c.agent_icon,
			device = names[c.device] or locale.s("shell.sidebar.unknown_device"),
			branch = c.branch,
			project = project,
		})
	end
	return out
end)

local function same_projects(a: { ds.SidebarProject }?, b: { ds.SidebarProject }): boolean
	if not a or #a ~= #b then
		return false
	end
	for i = 1, #b do
		local pa, pb = a[i], b[i]
		if
			pa.id ~= pb.id
			or pa.name ~= pb.name
			or pa.device ~= pb.device
			or pa.hue ~= pb.hue
			or pa.seed ~= pb.seed
			or pa.src ~= pb.src
			or pa.emoji ~= pb.emoji
			or pa.icon ~= pb.icon
			or pa.empty ~= pb.empty
			or pa.unused ~= pb.unused
			or pa.sectionable ~= pb.sectionable
			or #pa.sessions ~= #pb.sessions
		then
			return false
		end
		for j = 1, #pb.sessions do
			if pa.sessions[j] ~= pb.sessions[j] then
				return false
			end
		end
	end
	return true
end

local prev_projects: { ds.SidebarProject }? = nil
local projects = ui.computed(function(): { ds.SidebarProject }
	local now = sessions.now:get()
	local asked = asks:get()
	local terms = panel_state.terminal_counts:get()
	local only = narrow:get()
	local just = only_project()
	local dev = only_device()
	local in_sec = sectioned_projects:get()
	local names = devices()
	local out: { ds.SidebarProject } = {}
	local by: { [string]: ds.SidebarProject } = {}
	local made: { [string]: ds.SidebarProject } = {}
	local all = groups:get()
	-- A project's device, by its id.
	local device_of: { [string]: string } = {}
	for _, p in now.projects do
		device_of[p.id] = p.device
	end
	-- Groups the foot's picker leaves out, with their chats: those on another device than the
	-- environment chosen.
	local away: { [any]: boolean } = {}
	for _, g in all.list do
		local group = table.clone(g)
		group.sessions = {}
		made[g.id] = group
		if dev and group_device(g.id, device_of) ~= dev then
			away[group] = true
		elseif g.id ~= NO_PROJECT and not loose_device(g.id) then
			table.insert(out, group)
		end
	end
	for id, group in all.of do
		by[id] = made[group]
	end
	local loose = made[NO_PROJECT]
	local just_group = if just then by[just] else nil
	local all_drafts = drafts.list()
	local listed: { [any]: boolean } = {}
	for _, c in now.chats do
		local group = if c.project then by[c.project] else nil
		if group then
			listed[group] = true
		end
	end
	for _, d in all_drafts do
		local group = if d.project then by[d.project] else nil
		if group then
			listed[group] = true
		end
	end
	-- A project named like one in use on another device stays shown, chats or not: the same
	-- project on each environment is always there to start a chat in.
	local in_use: { [string]: { [string]: boolean } } = {}
	for group in listed do
		local name = string.lower(group.name)
		in_use[name] = in_use[name] or {}
		in_use[name][device_of[group.id] or ""] = true
	end
	local function twin_in_use(group: ds.SidebarProject): boolean
		local mine = device_of[group.id] or ""
		for device in in_use[string.lower(group.name)] or {} do
			if device ~= mine then
				return true
			end
		end
		return false
	end
	local archived: { [any]: boolean } = {}
	for _, c in now.archived or {} do
		local group = if c.project then by[c.project] else nil
		if group then
			archived[group] = true
			if not listed[group] and group ~= just_group and not in_sec[group.id] and not twin_in_use(group) then
				group.empty = true
			end
		end
	end
	-- Projects placed in a custom section stay shown, chats or not: the person put each one there.
	for _, group in out do
		if not listed[group] and not archived[group] and group ~= just_group and not in_sec[group.id] and not twin_in_use(group) then
			group.unused = true
		end
	end
	local act = activity.on:get()
	for _, d in all_drafts do
		if just and not (just_group and d.project and by[d.project] == just_group) then
			continue
		end
		local group = (d.project and by[d.project]) or made[loose_of(d.device, now.here)] or loose
		if away[group] then
			continue
		end
		if only and not only.statuses["idle"] then
			continue
		end
		local dev_id = d.device or now.here
		table.insert(group.sessions, kept({
			id = d.id,
			title = drafts.preview(d),
			draft = true,
			time = d.updated,
			rank = if act then 1e12 + (d.updated or 0) else nil,
			created = d.created,
			device = (if dev_id then names[dev_id] else nil) or locale.s("shell.sidebar.unknown_device"),
			branch = d.branch,
			terminals = terms[panel_state.draft_key(d.id)] or 0,
		}) :: any)
	end
	for _, c in now.chats do
		if just and not (just_group and c.project and by[c.project] == just_group) then
			continue
		end
		local group = (c.project and by[c.project]) or made[loose_of(c.device, now.here)] or loose
		if away[group] then
			continue
		end
		local status = ASKED[asked[c.id] or ""] or asked_under(c, asked) or c.status
		if act and c.woke and (status == nil or status == "done") then
			status = "woke"
		end
		if only and not only.statuses[status or "idle"] then
			continue
		end
		local on_shelf = activity.shelf(c, status)
		local rank = if act then activity.rank(c, on_shelf) else nil
		table.insert(group.sessions, kept({
			id = c.id,
			title = c.title,
			status = status :: any,
			time = if on_shelf == "asleep" and c.sleep_until then activity.wakes_in(c.sleep_until) else c.updated,
			shelf = on_shelf,
			rank = rank,
			created = c.created,
			agent = c.agent :: any,
			device = names[c.device] or locale.s("shell.sidebar.unknown_device"),
			branch = c.branch,
			subagents = (c.running_subagents or 0) + (c.working_side_chats or 0),
			terminals = terms[`chat:{c.id}`] or 0,
		}) :: any)
	end
	for _, g in all.list do
		local group = made[g.id]
		if (g.id == NO_PROJECT or loose_device(g.id)) and #group.sessions > 0 and not away[group] then
			table.insert(out, group)
		end
	end
	local result = out
	if only then
		local filtered: { ds.SidebarProject } = {}
		for _, g in out do
			if #g.sessions > 0 then
				table.insert(filtered, g)
			end
		end
		result = filtered
	end
	if same_projects(prev_projects, result) then
		return prev_projects :: { ds.SidebarProject }
	end
	prev_projects = result
	return result
end)

local ALL = "::all"
local function project_filter(): Node
	local chosen = ui.computed(function(): string
		return only_project() or ALL
	end)
	local value = {
		get = function(_): string
			return chosen:get()
		end,
		peek = function(_): string
			return chosen:peek()
		end,
		set = function(_, v: string)
			shared.project:set(if v == ALL then nil else v)
		end,
	}
	return ui.show(
		function(): boolean
			return shared.details.project_filter:get()
		end,
		ui.div {
			id = "sidebar-project-filter",
			w_full = true,
			shrink = 0,
			ds.Dropdown {
				value = value :: any,
				icon = "folder",
				search = function(): string
					return locale.s("shell.sidebar.project_filter.search")
				end,
				actions = {
					{
						label = ui.t("shell.sidebar.project_filter.new_project") :: any,
						icon = "plus",
						on_click = function()
							local add: any = boundary.load("@app/screens/shell/add_project")
							if add then
								add.open()
							end
						end,
					},
				},
				items = function(): { any }
					local out: { any } = { { value = ALL, label = locale.s("shell.sidebar.project_filter.all_projects"), icon = "folder-with-files" } }
					local dev = only_device()
					for _, p in sessions.projects:get() do
						if dev and p.device ~= dev then
							continue
						end
						local l = route.look(p.id) or { hue = route.hue(p.id) }
						table.insert(out, { value = p.id, label = p.name, hint = elsewhere(p.device), hue = l.hue, src = l.src, emoji = l.emoji, project = p.id })
					end
					return out
				end,
			},
		}
	)
end

local function filter_notice(): Node
	local function says(): string
		local only = narrow:get()
		if not only then
			return ""
		end
		local names: { string } = {}
		for _, w in only.words do
			table.insert(names, say(w))
		end
		local list = if #names == 1
			then names[1]
			else locale.s("shell.sidebar.filter.list_last", {
				rest = table.concat(names, locale.s("shell.sidebar.filter.list_sep"), 1, #names - 1),
				last = names[#names],
			})
		return locale.s("shell.sidebar.filter.notice", { by = only.by, list = list })
	end
	return ui.show(
		function(): boolean
			return narrow:get() ~= nil
		end,
		ui.row {
			id = "sidebar-filter",
			w_full = true,
			shrink = 0,
			px = "$space.2",
			gap = "$space.2",
			items = "start",
			ui.text { says, grow = 1, min_w = 0, wrap = true, text_size = "$font.size.xs", color = "$text.tertiary" },
			ds.Link {
				ui.t("shell.sidebar.filter.show_all") :: any,
				tone = "quiet",
				size = "sm",
				on_click = function()
					filter:set(nil)
				end,
			},
		}
	)
end

-- The foot's picker (the sidebar's and the settings nav's): All, then this device and each other
-- computer (a phone runs no chats of its own); and a way to the Devices settings.
local ALL_SCOPES = "::all"
local chosen_scope = ui.computed(function(): string
	local dev = only_device()
	return if dev then `device:{dev}` else ALL_SCOPES
end)
local function section_editor_view(): any
	return require("@app/screens/shell/section_editor")
end
local section_editor_used = ui.state("shell_section_editor_used", false)
local psec_deleting = ui.state("shell_psec_deleting_id", nil :: string?)
local psec_delete_open = ui.state("shell_psec_delete_open", false)
local function edit_project_section(id: string?, initial_projects: { string }?, start: { [string]: any }?)
	section_editor_used:set(true)
	section_editor_view().open(id, initial_projects, start)
end
local function ask_delete_project_section(id: string)
	psec_deleting:set(id)
	psec_delete_open:set(true)
end
local environment = {
	value = {
		get = function(_): string
			return chosen_scope:get()
		end,
		peek = function(_): string
			return chosen_scope:peek()
		end,
		set = function(_, v: string)
			shared.scope:set(if v == ALL_SCOPES then nil else v)
		end,
	} :: any,
	items = function(): { any }
		local out: { any } = { { value = ALL_SCOPES, label = locale.s("shell.sidebar.environment.all"), icon = "widget", group = "all" } }
		for _, d in sessions.computers(sessions.devices:get(), true) do
			table.insert(out, {
				value = `device:{d.id}`,
				label = d.name,
				icon = "monitor",
				tag = if d.here then locale.s("shell.sidebar.environment.this_device") else nil,
				presence = if d.here or d.online then "online" else "offline",
				group = "devices",
			})
		end
		return out
	end,
	actions = {
		{
			label = ui.t("shell.sidebar.environment.manage") :: any,
			icon = "settings",
			on_click = function()
				route.settings("devices")
			end,
		},
	},
	label = function(): string
		return locale.s("shell.sidebar.environment.label")
	end,
}
-- Where a new chat with no place of its own starts: on the environment chosen in the foot's picker.
route.narrowed_place(function(): route.Narrowed?
	local dev = scoped("device", shared.scope:peek())
	return if dev then { device = dev } else nil
end)

local star: () -> Node
local CONNECTION: { [string]: string } = {
	unsaved = "shell.sidebar.connection.unsaved",
	offline = "shell.sidebar.connection.offline",
	reconnecting = "shell.sidebar.connection.reconnecting",
}
local function connection(): string?
	local c: any = sessions.connection:get()
	return if type(c) == "string" and CONNECTION[c] then c else nil
end
local function connection_line(): Node
	return ui.show(
		function(): boolean
			return connection() ~= nil
		end,
		ui.row {
			id = "connection-line",
			w_full = true,
			shrink = 0,
			px = "$space.2",
			pb = "$space.2",
			gap = "$zeronium.space.tight",
			items = "center",
			ui.row {
				shrink = 0,
				w = 12,
				items = "center",
				ui.presence(function(): string
					return if connection() == "reconnecting" then "ring" else "dot"
				end, function(glyph: string): Node
					if glyph == "ring" then
						return ui.div { shrink = 0, status.StatusIcon { kind = "connecting", size = 10 } }
					end
					return ui.div { shrink = 0, w = 5, h = 5, rounded = "$radius.full", bg = "$warning" }
				end),
			},
			ds.FadeText {
				function(): string
					local key = CONNECTION[connection() or ""]
					return if key then locale.s(key) else ""
				end,
				grow = 1,
				text_size = "$font.size.xs",
				color = "$text.tertiary",
			},
		}
	)
end

local function foot_notes(): Node
	local app_h = ui.use_state(0)
	local notice_h = ui.use_state(0)
	local function measured(height: any): (size: { w: number, h: number }) -> ()
		return function(size)
			if math.abs(height:peek() - size.h) >= 0.5 then
				height:set(size.h)
			end
		end
	end
	return ui.column {
		w_full = true,
		shrink = 0,
		connection_line(),
		-- Zeronium's own update (a new GitHub release, DIV-032): restart here, or update other devices.
		ui.div {
			w_full = true,
			on_resize = measured(app_h),
			boundary.screen(boundary.named("shell.boundary.screen.app_update_notice"), "@app/screens/shell/updates", function(updates): Node
				return updates.Notice()
			end, { pass = true }),
		},
		ui.div {
			w_full = true,
			mt = function(): any
				return if app_h:get() > 0 and notice_h:get() > 0 then "$zeronium.list.gap" else 0
			end,
			on_resize = measured(notice_h),
			boundary.screen(boundary.named("shell.boundary.screen.update_notice"), "@app/screens/engine/update", function(update): Node
				return update.Notice()
			end, { pass = true }),
		},
		ui.div {
			w_full = true,
			mt = function(): any
				return if app_h:get() + notice_h:get() > 0 then "$zeronium.list.gap" else 0
			end,
			star(),
		},
	}
end

local REPO = "https://github.com/srpiroliro/zeronium"
local starred = ui.persist("shell_star_banner_dismissed", false)
function star(): Node
	local function away()
		starred:set(true)
	end
	return ui.show(
		function(): boolean
			return not starred:get()
		end,
		ui.row {
			id = "star-banner",
			role = "link",
			label = ui.t("shell.sidebar.star"),
			w_full = true,
			h = ui.raw(30, "a sidebar row's height (ds/sidebar's SLOT)"),
			shrink = 0,
			pl = "$space.2",
			pr = "$space.1",
			gap = "$zeronium.space.tight",
			items = "center",
			rounded = "$radius.lg",
			bg = "$zeronium.tone.accent.wash",
			hover = { bg = "$zeronium.tone.accent.edge" },
			color = "$zeronium.tone.accent.ink",
			cursor = "pointer",
			on_click = function()
				ui.invoke("open_url", REPO)
				away()
			end,
			context_menu = require("@ds/links").outside_menu(function(): string
				return REPO
			end, function()
				ui.invoke("open_url", REPO)
				away()
			end),
			ui.div { shrink = 0, y = 0.5, ds.Icon { name = "star-bold", size = 12 } },
			ui.text { ui.t("shell.sidebar.star"), grow = 1, min_w = 0, text_size = "$font.size.xs", weight = "$font.weight.medium" },
			ui.div {
				theme = { zeronium = { icon_button = { radius = control.nest("$radius.lg", "$space.1") } } },
				ds.IconButton { icon = "close", label = ui.t("common.dismiss"), tooltip = locale.s("common.dismiss"), size = "sm", tone = "quiet", on_click = away },
			},
		}
	)
end

local renaming = ui.state("shell_renaming", nil :: string?)
local rename_open = ui.state("shell_rename_open", false)
local renaming_row = ui.state("shell_renaming_row", nil :: string?)
local deleting = ui.state("shell_deleting_ids", {} :: { string })
local delete_open = ui.state("shell_delete_open", false)
local delete_of = ui.state("shell_delete_of", 1)
local delete_subagents = ui.state("shell_delete_subagents", 0)
local delete_sides = ui.state("shell_delete_sides", 0)
local sleep_custom = ui.state("shell_sleep_custom_ids", {} :: { string })
local sleep_custom_at = ui.state("shell_sleep_custom_at", nil :: number?)
local sleep_custom_open = ui.state("shell_sleep_custom_open", false)
local new_title = ui.state("shell_rename_title", "")

local function chat(id: string): sessions.Chat?
	local now = sessions.now:peek()
	for _, c in now.chats do
		if c.id == id then
			return c
		end
	end
	for _, list in (now :: any).children or {} do
		for _, c in list do
			if c.id == id then
				return c :: any
			end
		end
	end
	return nil
end

local function is_side(id: string): boolean
	for _, c in sessions.now:peek().chats do
		if c.id == id then
			return false
		end
	end
	return chat(id) ~= nil
end

local function put(ids: { string }, where: string?)
	local p = plain(shared.places:peek())
	local function after(list: { string }, here: boolean): { string }
		local out: { string } = {}
		for _, id in list do
			if here or not table.find(ids, id) then
				table.insert(out, id)
			end
		end
		for _, id in if here then ids else {} do
			if not table.find(out, id) then
				table.insert(out, id)
			end
		end
		return out
	end
	p.pinned = after(p.pinned, where == "pinned")
	for _, s in p.sections do
		s.sessions = after(s.sessions, where == s.id)
	end
	shared.places:set(p)
end
local function all_in(ids: { string }, list: { string }): boolean
	for _, id in ids do
		if not table.find(list, id) then
			return false
		end
	end
	return true
end

local M = {}

M.environment = environment
M.account = {
	on_settings = function()
		local c = route.current:peek()
		if c.name == "settings" then
			route.leave_settings()
		else
			route.settings()
		end
	end,
	settings_open = function(): boolean
		return route.current:get().name == "settings"
	end,
}


M.options = shared
local sidebar_view = ui.shared("sidebar.view", {} :: { [string]: any })
ui.effect(function()
	local v = shared.organize:get()
	if type(v) ~= "table" then
		shared.organize:set(ds_session_row.levels(v))
	end
end)
ui.effect(function()
	local details: { [string]: any } = {}
	for name, st in shared.details :: any do
		details[name] = (st :: any):get()
	end
	local v = {
		compact = shared.compact:get(),
		organize = ds_session_row.levels(shared.organize:get()),
		sort = shared.sort:get(),
		details = details,
	}
	if not same(v, sidebar_view:peek()) then
		sidebar_view:set(v)
	end
end)
M.order = ui.state("shell_sidebar_order", {} :: { string })
local held = ui.modifiers
local mac = string.find(ui.shortcut_text("cmd"), "⌘", 1, true) ~= nil
local primary = if mac then held.meta else held.control
local other = if mac then held.control else held.meta
local pressed = ui.state("shell_jump_hints_pressed", false)
ui.effect(function()
	local _ = { held.meta:get(), held.shift:get(), held.control:get(), held.alt:get() }
	if pressed:peek() then
		pressed:set(false)
	end
end)
function M.key_pressed(digit: boolean?)
	if primary:peek() and not digit and not pressed:peek() then
		pressed:set(true)
	end
end
M.jump_hints = ui.state("shell_jump_hints", false)
ui.effect(function()
	local alone = primary:get() and not (held.shift:get() or other:get() or held.alt:get())
	local show = alone
		and not pressed:get()
		and ui.window.active:get() ~= false
		and not view.palette:get()
	if not show then
		if M.jump_hints:peek() then
			M.jump_hints:set(false)
		end
		return
	end
	if not M.jump_hints:peek() then
		M.jump_hints:set(true)
	end
end)
export type Card = { id: string, x: number, y: number, w: number, h: number }
M.card = ui.state("shell_session_card", nil :: Card?)
fit.sidebar_width(function(): number
	return shared.width:get()
end)

function M.archive(id: string)
	if route.current:peek().session == id then
		route.new_chat()
	end
	sessions.archive(id)
end

local discard_draft_open = ui.state("sidebar_discard_draft_open", false)
local discard_draft_id = ui.state("sidebar_discard_draft_id", nil :: string?)

local function finish_discard_draft(id: string)
	local k = panel_state.draft_key(id)
	local panel: any = boundary.load("@app/screens/panel")
	if panel and panel.close_all then
		panel.close_all(k)
	else
		panel_state.clear(k)
	end
	view.clear_panel(k)
	fit.clear_panel(k)
	local was_open = route.current:peek().draft == id
	local removed = drafts.remove(id)
	chat_shared.drop_draft(id)
	if was_open then
		ui.batch(function()
			chat_shared.clear_current()
			route.replace_home()
		end)
	end
	if removed and drafts.has_content(removed.text, removed.cargo) then
		ds.toast.show {
			title = locale.s("shell.sidebar.draft_discarded"),
			tone = "neutral",
			action = {
				label = locale.s("common.undo"),
				run = function()
					drafts.restore(removed)
					route.open_draft(removed.id)
				end,
			},
		}
	end
end

function M.discard_draft(id: string)
	if not drafts.peek(id) then
		return
	end
	local k = panel_state.draft_key(id)
	if panel_state.peek_terminal_count(k) > 0 then
		local panel: any = boundary.load("@app/screens/panel")
		if panel and panel.draft_busy then
			panel.draft_busy(id, function(busy: boolean)
				if not drafts.peek(id) then
					return
				end
				if busy then
					discard_draft_id:set(id)
					discard_draft_open:set(true)
				else
					finish_discard_draft(id)
				end
			end)
			return
		end
	end
	finish_discard_draft(id)
end

local function discard_draft_dialog(): Node
	local function body(): string
		local id = discard_draft_id:get()
		local d = if id then drafts.peek(id) else nil
		local title = if d then drafts.preview(d) else locale.s("shell.sidebar.draft.title")
		return locale.s("shell.sidebar.draft.discard_running_body", { title = title })
	end
	return ds.Dialog {
		open = discard_draft_open,
		title = ui.t("shell.sidebar.draft.discard_running_title") :: any,
		tone = "danger",
		size = "sm",
		confirm = {
			label = ui.t("shell.sidebar.draft.discard") :: any,
			on_click = function()
				local id = discard_draft_id:peek()
				discard_draft_id:set(nil)
				if id then
					finish_discard_draft(id)
				end
			end,
		},
		ui.text { body, w_full = true, wrap = true, text_size = "$font.size.md", line_height = 20, color = "$text.secondary" },
	}
end

local function copy(text: string?, what: string)
	if text then
		ui.clipboard.write(text)
		ds.toast.show { title = locale.s("shell.sidebar.copied", { what = what }), tone = "success" }
	end
end
local function encoded(v: string): string
	return (string.gsub(v, "[^%w%-_%.~]", function(c: string): string
		return string.format("%%%02X", string.byte(c))
	end))
end

M.pin = function(id: string)
	local pinned = table.find(shared.places:peek().pinned, id) ~= nil
	put({ id }, if pinned then nil else "pinned")
end

local function sections_menu(ids: { string }): { any }
	local into: { any } = { { heading = locale.s("shell.sidebar.menu.sections") } }
	for _, s in shared.places:peek().sections do
		local here = all_in(ids, s.sessions)
		table.insert(into, {
			label = s.name,
			icon = "folder",
			checked = function(): boolean
				return here
			end,
			on_select = function()
				put(ids, if here then nil else s.id)
			end,
		})
	end
	table.insert(into, { separator = true })
	table.insert(into, {
		label = locale.s("shell.sidebar.menu.new_section"),
		icon = "plus",
		on_select = function()
			local sid = `section-{os.time()}-{math.random(1, 1e6)}`
			local now = plain(shared.places:peek())
			table.insert(now.sections, { id = sid, name = locale.s("shell.sidebar.menu.new_section"), sessions = {} })
			shared.places:set(now)
			put(ids, sid)
		end,
	})
	return into
end
local function copies_menu(c: sessions.Chat): { any }
	local copies: { any } = {
		{
			label = locale.s("shell.sidebar.menu.path"),
			icon = "folder",
			disabled = if c.cwd then nil else locale.s("shell.sidebar.menu.no_folder"),
			on_select = function()
				copy(c.cwd, locale.s("shell.sidebar.menu.path"))
			end,
		},
	}
	table.insert(copies, {
		label = locale.s("shell.sidebar.menu.zeronium_link"),
		icon = "arrow-up-right",
		on_select = function()
			sessions.link(c.id):after(function(link: any)
				copy(if type(link) == "string" then link else nil, locale.s("shell.sidebar.menu.zeronium_link"))
			end, function()
				ds.toast.show { title = locale.s("shell.sidebar.menu.link_not_ready"), tone = "danger" }
			end)
		end,
	})
	if c.harness == "codex" and c.harness_session then
		table.insert(copies, {
			label = locale.s("shell.sidebar.menu.codex_link"),
			icon = "arrow-up-right",
			on_select = function()
				copy(`codex://threads/{encoded(c.harness_session :: string)}`, locale.s("shell.sidebar.menu.codex_link"))
			end,
		})
	end
	if c.harness_session then
		table.insert(copies, {
			label = locale.s("shell.sidebar.menu.harness_session_id"),
			icon = "document",
			on_select = function()
				copy(c.harness_session, locale.s("shell.sidebar.menu.harness_session_id"))
			end,
		})
	end
	table.insert(copies, {
		label = locale.s("shell.sidebar.menu.session_id"),
		icon = "document",
		on_select = function()
			copy(c.id, locale.s("shell.sidebar.menu.session_id"))
		end,
	})
	return copies
end
local function sleep_entry(chats: { sessions.Chat }): any
	local ids: { string } = {}
	local awake = false
	for _, c in chats do
		table.insert(ids, c.id)
		awake = awake or not c.sleep_until
	end
	if not awake then
		return {
			label = locale.s("shell.activity.wake"),
			icon = "sun",
			on_select = function()
				for _, id in ids do
					activity.wake(id)
				end
			end,
		}
	end
	local times: { any } = {}
	for _, p in activity.presets() do
		table.insert(times, {
			label = locale.s("shell.activity.sleep.choice", { name = p.label, when = p.detail }),
			on_select = function()
				for _, id in ids do
					activity.sleep(id, p.until_at)
				end
			end,
		})
	end
	table.insert(times, { separator = true })
	table.insert(times, {
		label = locale.s("shell.activity.sleep.custom"),
		on_select = function()
			local d = os.date("*t") :: any
			sleep_custom:set(ids)
			sleep_custom_at:set(activity.local_time({ year = d.year, month = d.month, day = d.day + 1, hour = 9, min = 0, sec = 0 }))
			sleep_custom_open:set(true)
		end,
	})
	return { label = locale.s("shell.activity.sleep.title"), icon = "moon", submenu = times }
end
local function stop_waiting_entry(chats: { sessions.Chat }): any
	local waiting: { string } = {}
	for _, c in chats do
		if c.status == "waiting" then
			for _, w in c.waiting or {} do
				if w.kind == "process" then
					table.insert(waiting, c.id)
					break
				end
			end
		end
	end
	if #waiting == 0 then
		return false
	end
	return {
		label = locale.s("shell.activity.stop_waiting"),
		icon = "close-circle",
		on_select = function()
			for _, id in waiting do
				sessions.stop_waiting(id):after(function() end, function()
					ds.toast.show { title = locale.s("shell.activity.stop_waiting_failed"), tone = "danger" }
				end)
			end
		end,
	}
end
local function stop_delegated_entry(chats: { sessions.Chat }): any
	local waiting: { string } = {}
	for _, c in chats do
		if c.status == "waiting" then
			for _, w in c.waiting or {} do
				if w.kind == "chat" then
					table.insert(waiting, c.id)
					break
				end
			end
		end
	end
	if #waiting == 0 then
		return false
	end
	return {
		label = locale.s("shell.activity.stop_delegated"),
		icon = "stop",
		on_select = function()
			for _, id in waiting do
				sessions.stop(id):after(function() end, function()
					ds.toast.show { title = locale.s("shell.activity.stop_delegated_failed"), tone = "danger" }
				end)
			end
		end,
	}
end
local function ask_delete(ids: { string })
	local subagents, sides, left = 0, 0, #ids
	local function heard(with: any)
		subagents += tonumber(with and with.subagents) or 0
		sides += tonumber(with and with.sides) or 0
		left -= 1
		if left == 0 then
			delete_subagents:set(subagents)
			delete_sides:set(sides)
			deleting:set(ids)
			delete_of:set(#ids)
			delete_open:set(true)
		end
	end
	for _, id in ids do
		sessions.deleted_with(id):after(heard, function()
			heard(nil)
		end)
	end
end

local function menu_of(wanted: { string }): { any }?
	if #wanted == 1 and drafts.is_draft(wanted[1]) then
		local d = drafts.peek(wanted[1])
		if not d then
			return nil
		end
		local entries: { any } = {}
		if type(d.text) == "string" and string.find(d.text, "%S") ~= nil then
			table.insert(entries, {
				label = locale.s("shell.sidebar.menu.copy_message"),
				icon = "copy",
				on_select = function()
					copy(d.text, locale.s("shell.sidebar.menu.copy_message"))
				end,
			})
		end
		table.insert(entries, {
			label = locale.s("shell.sidebar.menu.discard_draft"),
			icon = "trash-bin-minimalistic",
			danger = true,
			on_select = function()
				M.discard_draft(d.id)
			end,
		})
		return entries
	end
	local ids: { string } = {}
	local chats: { sessions.Chat } = {}
	local busy = 0
	for _, id in wanted do
		local c = chat(id)
		if c then
			table.insert(ids, id)
			table.insert(chats, c)
			busy += if c.status == "working" or c.status == "waiting" then 1 else 0
		end
	end
	if #ids == 0 then
		return nil
	end
	local one = if #ids == 1 then chats[1] else nil
	local side = one ~= nil and is_side(one.id)
	local pinned = all_in(ids, shared.places:peek().pinned)
	local all: { any } = {
		one ~= nil and {
			label = locale.s("common.rename"),
			icon = "pen",
			on_select = function()
				M.rename(ids[1])
			end,
		},
		not side and {
			label = locale.s(if pinned then "shell.sidebar.menu.unpin" else "shell.sidebar.menu.pin"),
			icon = "pin",
			shortcut = if one then "cmd+shift+p" else nil,
			on_select = function()
				put(ids, if pinned then nil else "pinned")
			end,
		},
		one ~= nil and {
			label = locale.s("common.copy"),
			icon = "copy",
			submenu = copies_menu(one),
		},
		not side and not activity.on:peek() and {
			label = locale.s("shell.sidebar.menu.move_to"),
			icon = "folder-with-files",
			submenu = sections_menu(ids),
		},
		not side and activity.on:peek() and sleep_entry(chats),
		stop_waiting_entry(chats),
		stop_delegated_entry(chats),
		{ separator = true },
		{
			label = locale.s("common.archive"),
			icon = "archive-minimalistic",
			disabled = if busy == 0
				then nil
				elseif one then locale.s("shell.sidebar.menu.archive_working")
				else locale.s("shell.sidebar.menu.archive_working_some", { n = busy }),
			on_select = function()
				for _, id in ids do
					M.archive(id)
				end
			end,
		},
		{
			label = locale.s("shell.sidebar.menu.delete"),
			icon = "trash-bin-minimalistic",
			danger = true,
			on_select = function()
				ask_delete(ids)
			end,
		},
	}
	local entries: { any } = {}
	for _, e in all do
		if e then
			table.insert(entries, e)
		end
	end
	local menus: { extend: ((entries: { any }, kind: string, context: { [string]: any }) -> { any })? }? =
		boundary.load("@app/screens/plugins/menus")
	local extend = menus and menus.extend
	if extend and one then
		return extend(entries, "session", { id = one.id })
	end
	return entries
end
local function menu(id: string): { any }?
	return menu_of({ id })
end

M.session_menu = menu

local project_acting = ui.state("shell_project_acting", nil :: string?)
local project_remove_open = ui.state("shell_project_remove_open", false)
local function project_of(id: string?): sessions.Project?
	for _, p in sessions.projects:get() do
		if p.id == id then
			return p
		end
	end
	return nil
end
local function project_menu(id: string): { any }?
	local p = project_of(id)
	if not p then
		return nil
	end
	local items: { any } = {}
	if p.kind == "bot" then
		table.insert(items, {
			label = locale.s("bots.menu.settings"),
			icon = "bot",
			on_select = function()
				M.bot_settings(id)
			end,
		})
	end
	table.insert(items, {
		label = locale.s("shell.sidebar.menu.edit_project"),
		icon = "pen",
		on_select = function()
			M.edit_project(id)
		end,
	})
	-- Which sidebar section holds this project, plus a way to remove it or start a new section.
	local sec_entries: { any } = {}
	local current_sec = sectioned_projects:peek()[id]
	for _, sec in sessions.profiles:peek() do
		local sid = sec.id
		local function here(): boolean
			return sectioned_projects:get()[id] == sid
		end
		table.insert(sec_entries, {
			label = sec.name,
			checked = here,
			on_select = function()
				sessions.change_profile({
					action = "assign",
					spaceId = id,
					profileId = if here() then nil else sid,
				})
			end,
		})
	end
	if current_sec then
		table.insert(sec_entries, { separator = true })
		table.insert(sec_entries, {
			label = locale.s("shell.sidebar.menu.remove_from_section"),
			icon = "close",
			on_select = function()
				sessions.change_profile({ action = "assign", spaceId = id, profileId = nil })
			end,
		})
	end
	if #sec_entries > 0 then
		table.insert(sec_entries, { separator = true })
	end
	table.insert(sec_entries, {
		label = locale.s("shell.sidebar.menu.new_project_section"),
		icon = "plus",
		on_select = function()
			edit_project_section(nil, { id })
		end,
	})
	table.insert(items, { label = locale.s("shell.sidebar.menu.move_to_section"), icon = "folder-with-files", submenu = sec_entries })
	table.insert(items, {
		label = locale.s("shell.sidebar.menu.remove"),
		icon = "trash-bin-minimalistic",
		danger = true,
		on_select = function()
			project_acting:set(id)
			project_remove_open:set(true)
		end,
	})
	return items
end
local function project_dialogs(): Node
	local function removing(): string
		local id = project_acting:get()
		local p = project_of(id)
		local name = if p then p.name else locale.s("shell.sidebar.project.this_project")
		local n = 0
		for _, c in sessions.now:get().chats do
			if c.project == id then
				n += 1
			end
		end
		local device = locale.s("shell.sidebar.project.its_device")
		for _, d in sessions.devices:get() do
			if p and d.id == p.device then
				device = d.name
			end
		end
		return locale.s("shell.sidebar.project.removing", { name = name, n = n, device = device })
	end
	return ui.column {
		ui.presence(function(): string?
			return if project_editor_used:get() then "editor" else nil
		end, function(): Node
			return project_editor().Dialog()
		end),
		ui.presence(function(): string?
			return if section_editor_used:get() then "section" else nil
		end, function(): Node
			return section_editor_view().Dialog {}
		end),
		ds.Dialog {
			open = psec_delete_open,
			tone = "danger",
			size = "sm",
			title = function(): string
				local target = psec_deleting:get()
				local found = ""
				for _, p in sessions.profiles:get() do
					if p.id == target then
						found = p.name
						break
					end
				end
				return locale.s("shell.sidebar.section_editor.delete_title", { name = found })
			end,
			body = ui.t("shell.sidebar.section_editor.delete_body") :: any,
			confirm = {
				label = ui.t("common.delete") :: any,
				on_click = function()
					local target = psec_deleting:peek()
					psec_deleting:set(nil)
					if target then
						sessions.change_profile({ action = "delete", id = target })
					end
				end,
			},
		},
		ds.Dialog {
			open = project_remove_open,
			title = ui.t("shell.sidebar.project.remove_title") :: any,
			tone = "danger",
			size = "sm",
			confirm = {
				label = ui.t("common.remove") :: any,
				on_click = function()
					local id = project_acting:peek()
					project_acting:set(nil)
					if not id then
						return
					end
					local shown = route.session:peek()
					if route.chat:peek().project == id or (shown and shown.project == id) then
						route.new_chat()
					end
					local panel: any = boundary.load("@app/screens/panel")
					for _, d in drafts.list() do
						if d.project == id then
							local dk = panel_state.draft_key(d.id)
							if panel and panel.close_all then
								panel.close_all(dk)
							else
								panel_state.clear(dk)
							end
							view.clear_panel(dk)
							fit.clear_panel(dk)
						end
					end
					drafts.remove_for_project(id)
					project_calls.delete(id):after(function() end, function(err: any)
						ds.toast.show { title = locale.s("shell.sidebar.project.couldnt_remove"), body = if type(err) == "string" then err else nil, tone = "danger" }
					end)
				end,
			},
			ui.text { removing, w_full = true, wrap = true, text_size = "$font.size.md", line_height = 20, color = "$text.secondary" },
		},
	}
end

local function title_of(c: sessions.Chat?): string
	return if c and c.title ~= "" then (string.gsub(c.title, "%s+", " ")) else locale.s("shell.sidebar.session.new_session")
end
local function delete_dialog(): Node
	local function says(): string
		local first, of = deleting:get()[1], delete_of:get()
		local will = if of == 1
			then locale.s("shell.sidebar.session.will_delete", { title = title_of(if first then chat(first) else nil) })
			else locale.s("shell.sidebar.session.will_delete_some", { n = of })
		local subagents, sides = delete_subagents:get(), delete_sides:get()
		local also = if subagents > 0 and sides > 0
			then locale.s("shell.sidebar.session.also_deletes_both", { of = of, subagents = subagents, sides = sides })
			elseif subagents > 0 then locale.s("shell.sidebar.session.also_deletes_subagents", { of = of, n = subagents })
			elseif sides > 0 then locale.s("shell.sidebar.session.also_deletes_side", { of = of, n = sides })
			else nil
		if not also then
			return will
		end
		return locale.s("shell.sidebar.session.will_delete_with", { will = will, also = also })
	end
	return ds.Dialog {
		open = delete_open,
		title = function(): string
			local of = delete_of:get()
			return if of == 1 then locale.s("shell.sidebar.session.delete_title") else locale.s("shell.sidebar.session.delete_title_some", { n = of })
		end,
		tone = "danger",
		size = "sm",
		confirm = {
			label = ui.t("common.delete") :: any,
			on_click = function()
				local ids = deleting:peek()
				deleting:set({})
				for _, id in ids do
					local title = title_of(chat(id))
					if route.current:peek().session == id then
						route.new_chat()
					end
					sessions.delete(id):after(function() end, function(err: any)
						ds.toast.show {
							title = locale.s("shell.sidebar.session.couldnt_delete", { title = title }),
							body = if type(err) == "string" and err ~= "" then err else nil,
							tone = "warning",
						}
					end)
				end
			end,
		},
		ui.text { says, w_full = true, wrap = true, text_size = "$font.size.md", line_height = 20, color = "$text.secondary" },
	}
end

local function sleep_dialog(): Node
	return ds.Dialog {
		open = sleep_custom_open,
		title = ui.t("shell.activity.sleep.custom_title") :: any,
		body = function(): string
			local at = sleep_custom_at:get()
			if not at then
				return ""
			end
			return locale.s("shell.activity.sleep.until_when", {
				day = locale.weekday(at),
				date = locale.month_day(at),
				time = locale.clock(at),
			})
		end,
		size = "sm",
		confirm = {
			label = ui.t("shell.activity.sleep.title") :: any,
			on_click = function()
				local ids, at = sleep_custom:peek(), sleep_custom_at:peek()
				sleep_custom:set({})
				sleep_custom_open:set(false)
				if at and at > os.time() then
					for _, id in ids do
						activity.sleep(id, at)
					end
				end
			end,
		},
		build = function(): Node
			return ds.DatePicker {
				id = "sleep-custom",
				value = sleep_custom_at,
				min = function(): number
					return os.time() + 60
				end,
				label = ui.t("shell.activity.sleep.custom_title") :: any,
			}
		end,
	}
end

local function rename_dialog(): Node
	local function done()
		local id = renaming:peek()
		local title = string.match(new_title:peek(), "^%s*(.-)%s*$") or ""
		renaming:set(nil)
		rename_open:set(false)
		if id and title ~= "" then
			sessions.rename(id, string.sub(title, 1, 200))
		end
	end
	return ds.Dialog {
		open = rename_open,
		title = ui.t("shell.sidebar.session.rename_title") :: any,
		size = "sm",
		confirm = { label = ui.t("common.rename") :: any, on_click = done },
		ds.TextField { value = new_title, label = ui.t("shell.sidebar.session.name"), placeholder = function(): string
			return locale.s("shell.sidebar.session.name_placeholder")
		end, select_on_focus = true, w_full = true },
	}
end

M.Sidebar = ui.component(function(props: Props): Node
	if not props.island then
		M.card:set(nil)
	end
	local card = not props.island and props.card ~= false
	local bar = ds.Sidebar {
		compact = shared.compact,
		organize = shared.organize :: any,
		sort = shared.sort :: any,
		details = shared.details,
		places = shared.places :: any,
		width = shared.width,
		default_width = fit.SIDEBAR_DEFAULT,
		shown = if card then view.sidebar_shown else nil,
		before = if card then 5 else nil,
		on_reset = function()
			view.seam_reset:set(view.seam_reset:peek() + 1)
		end,
		collapsed = props.collapsed,
		limit = props.limit,
		direct = props.direct,
		loading = function(): boolean
			return sessions.state:get() ~= "ready"
		end,
		island = props.island,
		selected = shared.selected,
		projects = projects,
		here = function(): string?
			local _, here = devices()
			return here
		end :: any,
		environment = environment,
		top = props.top,
		card = card,
		on_new = function(project: string?, _device: string?)
			if project == NO_PROJECT then
				route.new_chat(NO_PROJECT, sessions.here:peek())
			elseif loose_device(project) then
				route.new_chat(NO_PROJECT, loose_device(project))
			else
				route.new_chat(project)
			end
		end,
		on_archive = M.archive,
		on_discard = M.discard_draft,
		archived = shelf,
		known = function(): { ds.SidebarProject }
			return groups:get().list
		end :: any,
		activity = activity.on,
		on_activity_settings = function()
			route.settings("activity")
		end,
		on_unarchive = function(id: string)
			sessions.unarchive(id)
		end,
		pages = ui.shared("plugins.pages", {} :: { any }),
		on_page = function(page: any)
			route.plugin_page(page.plugin, page.id)
		end,
		on_search = function()
			view.palette:set(true)
		end,
		on_settings = M.account.on_settings,
		settings_open = M.account.settings_open,
		menu = menu,
		marked = if props.island then nil else shared.marked,
		menu_many = menu_of,
		project_menu = project_menu,
		project_sections = project_sections,
		on_new_project_section = function()
			edit_project_section(nil)
		end,
		on_edit_project_section = function(id: string)
			edit_project_section(id)
		end,
		on_delete_project_section = function(id: string)
			ask_delete_project_section(id)
		end,
		on_toggle_project_section = function(id: string, collapsed: boolean)
			sessions.change_profile({ action = "collapse", id = id, collapsed = collapsed })
		end,
		on_move_project_section = function(id: string, after: string?, before: string?)
			sessions.change_profile({ action = "move", id = id, after = after, before = before })
		end,
		on_assign_project = function(project_id: string, section_id: string?, after: string?, before: string?)
			sessions.change_profile({ action = "assign", spaceId = project_id, profileId = section_id, after = after, before = before })
		end,
		narrowed = function(): boolean
			return narrow:get() ~= nil or only_device() ~= nil
		end,
		notice = if props.island
			then nil
			else ui.column { w_full = true, gap = "$zeronium.list.gap", project_filter(), filter_notice() },
		tip = if props.island then nil else foot_notes(),
		offset = if props.island then nil else shared.offset,
		folded = if props.island then nil else shared.folded,
		expanded = if props.island then nil else shared.expanded,
		order =if props.island then nil else M.order,
		jump_hints = if props.island
			then nil
			else function(): boolean
				return M.jump_hints:get()
			end,
		renaming_session = if props.island then nil else renaming_row,
		on_card = if props.island
			then nil
			else function(c: Card?)
				M.card:set(c)
			end,
		on_hover_session = function(id: string, over: boolean)
			if over then
				route.hover_prefetch(id)
			else
				route.cancel_hover_prefetch(id)
			end
		end,
		on_rename = function(id: string, title: string)
			sessions.rename(id, string.sub(title, 1, 200))
		end,
	}
	if props.island then
		return bar
	end
	local holder: { [any]: any } = {
		id = "shell-sidebar",
		hook = "shell.sidebar",
		h_full = true,
		shrink = 0,
		relative = true,
		pl = if card
			then function(): number
				local shown = view.sidebar_shown:get()
				return ui.raw(math.min(5, shown), "the window's gap before its card")
			end
			else nil,
	}
	if card then
		table.insert(holder, ui.div {
			absolute = true,
			left = 0,
			top = 0,
			w = ui.raw(5, "the window's gap"),
			h = function(): number
				return ui.raw(ds.TitleBar.bar_height(), "the top bar")
			end,
			window_drag = true,
		})
	end
	table.insert(holder, bar)
	table.insert(holder, rename_dialog())
	table.insert(holder, delete_dialog())
	table.insert(holder, discard_draft_dialog())
	table.insert(holder, sleep_dialog())
	table.insert(holder, project_dialogs())
	return ui.div(holder)
end)

function M.edit_project(id: string, start: { [string]: any }?, also: { string }?)
	project_editor().open(id, start, also)
	project_editor_used:set(true)
end

function M.edit_project_section(id: string?, initial_projects: { string }?, start: { [string]: any }?)
	edit_project_section(id, initial_projects, start)
end

-- A bot project's setup: its new-chat page, with the panel open on its home.
function M.bot_settings(id: string)
	local here = route.project:peek()
	if not (here and here.id == id) then
		route.new_chat(id)
	end
	local panel: any = require("@app/screens/shell/boundary").load("@app/screens/panel")
	if panel and panel.show_home then
		panel.show_home()
	end
end

function M.rename(id: string)
	if table.find(M.order:peek(), id) then
		renaming_row:set(id)
		return
	end
	local c = chat(id)
	if c then
		new_title:set(c.title)
		renaming:set(id)
		rename_open:set(true)
	end
end
M.width = shared.width

return setmetatable(M, {
	__call = function(_, props: Props): Node
		return M.Sidebar(props)
	end,
})

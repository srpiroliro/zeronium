--!strict
-- A profile's editor: its name and its projects. A profile is a named group of projects the
-- sidebar can show alone (the foot's picker); it's kept by the engine and shared with the
-- person's other devices. New, edited and deleted here; projects also come and go from a
-- project's menu (Profiles).

local ds = require("@ds")
local locale = require("@ds/locale")
local sessions = require("@account/sessions")

local M = {}

-- Rows shown at once: a search narrows the rest.
local SHOWN = 200

M.shown = ui.state("shell_profile_editor_open", false)
local editing = ui.state("shell_profile_editor_id", nil :: string?)
local name = ui.state("shell_profile_editor_name", "")
local chosen = ui.state("shell_profile_editor_chosen", {} :: { [string]: boolean })
local query = ui.state("shell_profile_editor_query", "")
local problem = ui.state("shell_profile_editor_problem", nil :: string?)
local deleting = ui.state("shell_profile_editor_deleting", false)
local picked: ((id: string?) -> ())? = nil

local function trim(s: string?): string
	return string.match(s or "", "^%s*(.-)%s*$") or ""
end

local function profile(id: string?): sessions.Profile?
	for _, p in sessions.profiles:peek() do
		if p.id == id then
			return p
		end
	end
	return nil
end

-- A new profile (with `projects` in it already), or the profile `id`. `pick` hears the profile
-- made, or nil once it's deleted, so the sidebar can show it or let it go.
function M.open(id: string?, projects: { string }?, pick: ((id: string?) -> ())?)
	local p = profile(id)
	local on: { [string]: boolean } = {}
	for _, space in (if p then p.projects else projects) or {} do
		on[space] = true
	end
	editing:set(if p then p.id else nil)
	name:set(if p then p.name else "")
	chosen:set(on)
	query:set("")
	problem:set(nil)
	picked = pick
	M.shown:set(true)
end

type Row = { id: string, name: string, where: string? }

local rows = ui.computed(function(): { Row }
	local names: { [string]: string } = {}
	local here = sessions.here:get()
	for _, d in sessions.devices:get() do
		names[d.id] = d.name
	end
	local out: { Row } = {}
	for _, p in sessions.projects:get() do
		local away = p.device ~= here and here ~= nil
		table.insert(out, { id = p.id, name = p.name, where = if away then names[p.device] or locale.s("shell.sidebar.unknown_device") else nil })
	end
	table.sort(out, function(a: Row, b: Row): boolean
		local x, y = string.lower(a.name), string.lower(b.name)
		if x ~= y then
			return x < y
		end
		return a.id < b.id
	end)
	return out
end)

local found = ui.computed(function(): { Row }
	local q = string.lower(trim(query:get()))
	if q == "" then
		return rows:get()
	end
	local out: { Row } = {}
	for _, r in rows:get() do
		if string.find(string.lower(r.name), q, 1, true) or (r.where and string.find(string.lower(r.where), q, 1, true)) then
			table.insert(out, r)
		end
	end
	return out
end)

local shown_rows = ui.computed(function(): { Row }
	local all = found:get()
	if #all <= SHOWN then
		return all
	end
	return table.move(all, 1, SHOWN, 1, {})
end)

local function members(): { string }
	local out: { string } = {}
	for space, on in chosen:peek() do
		if on then
			table.insert(out, space)
		end
	end
	table.sort(out)
	return out
end

-- False when this app can't keep profiles: the editor says so and stays open.
local function kept(change: sessions.ProfileChange): boolean
	if sessions.change_profile(change) then
		return true
	end
	problem:set(locale.s("shell.sidebar.profile.outdated"))
	return false
end

local function save()
	local n = trim(name:peek())
	if n == "" then
		problem:set(locale.s("shell.sidebar.profile.need_name"))
		return
	end
	n = string.sub(n, 1, 120)
	problem:set(nil)
	local id = editing:peek()
	local was = profile(id)
	if not was then
		local made = `profile-{os.time()}-{math.random(1, 1e6)}`
		if not kept({ action = "create", id = made, name = n, spaceIds = members() }) then
			return
		end
		M.shown:set(false)
		if picked then
			picked(made)
		end
		return
	end
	if was.name ~= n and not kept({ action = "rename", id = was.id, name = n }) then
		return
	end
	local now = chosen:peek()
	for _, space in table.clone(was.projects) do
		if not now[space] and not kept({ action = "remove", id = was.id, spaceId = space }) then
			return
		end
	end
	for _, space in members() do
		if not table.find(was.projects, space) and not kept({ action = "add", id = was.id, spaceId = space }) then
			return
		end
	end
	M.shown:set(false)
end

local function delete()
	local id = editing:peek()
	if not id or not kept({ action = "delete", id = id }) then
		return
	end
	M.shown:set(false)
	if picked then
		picked(nil)
	end
end

local function project_row(_r: Row, _i: State<number>, r: State<Row>): Node
	return ds.Checkbox {
		value = function(): boolean
			return chosen:get()[r:get().id] == true
		end,
		on_change = function(on: boolean)
			chosen:set_key(r:peek().id, if on then true else nil)
		end,
		label = function(): string
			local it = r:get()
			return if it.where then `{it.name} · {it.where}` else it.name
		end,
	}
end

-- Every project the search shows, on or off at once.
local function all_shown(): Node
	local function count(): (number, number)
		local on, n = 0, 0
		local mine = chosen:get()
		for _, r in found:get() do
			n += 1
			if mine[r.id] then
				on += 1
			end
		end
		return on, n
	end
	return ds.Checkbox {
		value = function(): boolean
			local on, n = count()
			return n > 0 and on == n
		end,
		mixed = function(): boolean
			local on, n = count()
			return on > 0 and on < n
		end,
		on_change = function(on: boolean)
			local next = table.clone(chosen:peek())
			for _, r in found:peek() do
				next[r.id] = if on then true else nil
			end
			chosen:set(next)
		end,
		label = function(): string
			return locale.s("shell.sidebar.profile.all_shown", { n = #found:get() })
		end,
	}
end

local function hint(text: () -> string, id: string?): Node
	return ui.text { text, id = id, wrap = true, w_full = true, text_size = "$font.size.sm", color = "$text.tertiary" }
end

local View = ui.component(function(): Node
	return ui.column {
		ds.Dialog {
			open = M.shown,
			size = "md",
			title = function(): string
				return locale.s(if editing:get() then "shell.sidebar.profile.edit_title" else "shell.sidebar.profile.new_title")
			end,
			confirm = {
				label = function(): string
					return locale.s(if editing:get() then "shell.sidebar.profile.save" else "shell.sidebar.profile.create")
				end,
				keep_open = true,
				on_click = save,
			},
			ui.column {
				id = "profile-editor",
				w_full = true,
				gap = "$space.4",
				hint(function(): string
					return locale.s("shell.sidebar.profile.about")
				end),
				ds.TextField {
					value = name,
					label = ui.t("shell.sidebar.profile.name"),
					placeholder = ui.t("shell.sidebar.profile.name_placeholder"),
					w_full = true,
					autofocus = true,
					-- Enter saves; leaving the field for the projects mustn't (`on_commit` would).
					on_key = function(e: any): boolean?
						if e.key == "Enter" and not (e.shift or e.cmd or e.alt or e.ctrl) then
							save()
							return true
						end
						return nil
					end,
				},
				ui.column {
					w_full = true,
					gap = "$space.2",
					ui.text {
						function(): string
							local n = 0
							for _, on in chosen:get() do
								if on then
									n += 1
								end
							end
							return locale.s("shell.sidebar.profile.projects", { n = n })
						end,
						text_size = "$font.size.sm",
						weight = "$font.weight.medium",
						color = "$text.secondary",
					},
					ds.SearchField {
						id = "profile-editor-search",
						value = query,
						name = locale.s("shell.sidebar.profile.search"),
						placeholder = locale.s("shell.sidebar.profile.search"),
						w_full = true,
					},
					ui.show(function(): boolean
						return #found:get() > 1
					end, all_shown()),
					ui.scroll {
						id = "profile-editor-projects",
						w_full = true,
						-- As tall as its rows (a checkbox and the gap after it), up to about ten.
						h = function(): number
							local n = #shown_rows:get()
							return ui.raw(math.clamp(n * 26 - 8, 0, 280), "its rows, then it scrolls")
						end,
						fade = { 8, 8 },
						fade_overflow = true,
						ui.column {
							w_full = true,
							ui.each(shown_rows, project_row, {
								key = function(r: Row): string
									return r.id
								end,
								w_full = true,
								gap = "$space.2",
							}),
						},
					},
					ui.show(function(): boolean
						return #found:get() == 0
					end, hint(function(): string
						return locale.s("shell.sidebar.profile.none_found")
					end)),
					ui.show(function(): boolean
						return #found:get() > SHOWN
					end, hint(function(): string
						return locale.s("shell.sidebar.profile.more", { n = #found:get() - SHOWN })
					end)),
				},
				ui.show(function(): boolean
					return problem:get() ~= nil
				end, ui.text {
					function(): string
						return problem:get() or ""
					end,
					id = "profile-editor-problem",
					literal = true,
					wrap = true,
					text_size = "$font.size.sm",
					color = "$danger",
				}),
				ui.show(function(): boolean
					return editing:get() ~= nil
				end, ui.row {
					w_full = true,
					ds.Button {
						ui.t("shell.sidebar.profile.delete") :: any,
						tone = "ghost",
						size = "sm",
						on_click = function()
							deleting:set(true)
						end,
					},
				}),
			},
		},
		ds.Dialog {
			open = deleting,
			tone = "danger",
			size = "sm",
			title = function(): string
				local p = profile(editing:get())
				return locale.s("shell.sidebar.profile.delete_title", { name = if p then p.name else "" })
			end,
			body = ui.t("shell.sidebar.profile.delete_body") :: any,
			confirm = {
				label = ui.t("common.delete") :: any,
				on_click = delete,
			},
		},
	}
end)

M.Dialog = View

return M

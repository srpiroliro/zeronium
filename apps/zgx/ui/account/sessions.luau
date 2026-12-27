local M = {}

export type Chat = {
	id: string,
	title: string,
	project: string?,
	device: string,
	branch: string?,
	cwd: string?,
	status: string?,
	updated: number,
	created: number,
	harness: string?,
	agent: string?,
	model: string?,
	harness_session: string?,
	running_subagents: number?,
	side_chats: number?,
	working_side_chats: number?,
	waiting: { WaitingOn }?,
	waiting_since: number?,
	sleep_until: number?,
	woke: number?,
	turn: string?,
	turn_fresh: boolean?,
}
export type WaitingOn = { id: string, kind: string, label: string, chat: string?, device: string?, harness_name: string?, since: number? }
export type Child = {
	id: string,
	parent: string,
	title: string,
	device: string,
	status: string?,
	updated: number,
	created: number,
	harness: string?,
	agent: string?,
	child_kind: string?,
	harness_name: string?,
	model: string?,
	since: number?,
}
export type ProjectIcon = { emoji: string?, image: string?, hue: string? }
export type Project = { id: string, name: string, device: string, path: string, git: boolean, github: string?, repository: string?, created: number?, icon: ProjectIcon?, kind: string? }
export type Device = { id: string, name: string, platform: string, here: boolean, online: boolean?, seen: number?, version: string? }
export type Section = { id: string, name: string, sessions: { string }, collapsed: boolean? }
-- A sidebar project section: a named, collapsible, reorderable group of projects with a
-- customizable round icon, shared across devices (stored on the `profiles` registry rows).
export type ProjectSectionIcon = { emoji: string?, icon: string?, hue: string? }
export type Profile = { id: string, name: string, projects: { string }, collapsed: boolean?, icon: ProjectSectionIcon? }
export type Places = { pinned: { string }, sections: { Section }, profiles: { Profile }? }
export type Now = {
	state: string,
	here: string?,
	devices: { Device },
	projects: { Project },
	chats: { Chat },
	archived: { Chat },
	children: { [string]: { Child } }?,
	places: Places,
	places_ready: boolean,
	connection: string?,
}

M.now = ui.shared("sessions", {
	state = "loading",
	devices = {},
	projects = {},
	chats = {},
	archived = {},
	places = { pinned = {}, sections = {} },
	places_ready = false,
} :: Now)

M.projects = ui.computed(function(): { Project }
	return M.now:get().projects
end)
M.devices = ui.computed(function(): { Device }
	return M.now:get().devices
end)
M.places = ui.computed(function(): Places
	return M.now:get().places
end)
M.profiles = ui.computed(function(): { Profile }
	local places = M.now:get().places
	return if places then places.profiles or {} else {}
end)
M.here = ui.computed(function(): string?
	return M.now:get().here
end)
M.state = ui.computed(function(): string
	return M.now:get().state
end)
M.archived = ui.computed(function(): { Chat }
	return M.now:get().archived or {}
end)
M.connection = ui.computed(function(): string?
	return M.now:get().connection
end)

local function quietly(): (any) -> ()
	return function() end
end

function M.create(req: { [string]: any }): any
	return ui.call("sessions.create", req)
end

function M.fork(source: string, parent: string?, id: string?): any
	return ui.call("sessions.fork", { source = source, parent = parent, id = id })
end

function M.children(id: string?): { Child }
	if id == nil then
		return {}
	end
	return (M.now:get().children or {})[id] or {}
end

function M.ran_on(c: { [string]: any }): string?
	local now = M.now:get()
	local home: string? = nil
	if c.parent then
		for _, p in now.chats do
			if p.id == c.parent then
				home = p.device
				break
			end
		end
	end
	local said: { string } = {}
	if c.harness_name and c.harness_name ~= "" then
		table.insert(said, c.harness_name)
	end
	for _, d in now.devices or {} do
		if d.id == c.device then
			local away = if home then home ~= d.id else not d.here
			if away and d.name and d.name ~= "" then
				table.insert(said, d.name)
			end
			break
		end
	end
	return if #said > 0 then table.concat(said, " · ") else nil
end

function M.archive(id: string)
	ui.call("sessions.archive", id):after(function() end, quietly())
end

function M.unarchive(id: string)
	ui.call("sessions.unarchive", id):after(function() end, quietly())
end

function M.rename(id: string, title: string)
	ui.call("sessions.rename", { id = id, title = title }):after(function() end, quietly())
end

function M.rename_project(id: string, name: string)
	ui.call("sessions.rename_project", { id = id, name = name }):after(function() end, quietly())
end

function M.set_project_icon(id: string, icon: ProjectIcon?): any
	local i = icon or {}
	return ui.call("sessions.set_project_icon", { id = id, emoji = i.emoji, image = i.image, hue = i.hue })
end

function M.rename_device(id: string, name: string): any
	return ui.call("sessions.rename_device", { id = id, name = name })
end

function M.remove_device(id: string): any
	return ui.call("sessions.remove_device", id)
end

function M.rename_project_or_say(id: string, name: string): any
	return ui.call("sessions.rename_project", { id = id, name = name })
end

function M.link(id: string): any
	return ui.call("sessions.link", id)
end
function M.delete(id: string): any
	return ui.call("sessions.delete", id)
end

function M.deleted_with(id: string): any
	return ui.call("sessions.deleted_with", id)
end

function M.collapse(id: string, folded: boolean)
	ui.invoke("sessions.collapse", { id = id, collapsed = folded })
end

function M.seen(id: string)
	ui.invoke("sessions.seen", id)
end

function M.sleep(id: string, until_at: number?): any
	return ui.call("sessions.sleep", { id = id, ["until"] = until_at })
end

function M.stop(id: string): any
	return ui.call("chat.interrupt", id)
end

function M.stop_waiting(id: string): any
	return ui.call("chat.stop_waiting", id)
end

function M.place(places: Places)
	ui.invoke("sessions.places", places)
end

export type ProfileChange = {
	action: "create" | "rename" | "set_icon" | "collapse" | "delete" | "add" | "remove" | "move" | "assign",
	id: string?,
	name: string?,
	icon: ProjectSectionIcon?,
	collapsed: boolean?,
	spaceId: string?,
	spaceIds: { string }?,
	profileId: string?,
	after: string?,
	before: string?,
}

local function insert_index(ids: { string }, after: string?, before: string?): number
	if before then
		local i = table.find(ids, before)
		if i then
			return i
		end
	end
	if after then
		local i = table.find(ids, after)
		if i then
			return i + 1
		end
	end
	return #ids + 1
end

local function clone_icon(icon: ProjectSectionIcon?): ProjectSectionIcon?
	if not icon then
		return nil
	end
	local out: ProjectSectionIcon = {
		emoji = if icon.emoji and icon.emoji ~= "" then icon.emoji else nil,
		icon = if icon.icon and icon.icon ~= "" then icon.icon else nil,
		hue = if icon.hue and icon.hue ~= "" then icon.hue else nil,
	}
	return if out.emoji or out.icon or out.hue then out else nil
end

-- A project section's change, shown at once; the engine keeps it and shares it with the other
-- devices. False, with nothing changed, when this app predates `sessions.profile`.
function M.change_profile(change: ProfileChange): boolean
	local now = M.now:peek()
	local was: Places = now.places or { pinned = {}, sections = {} }
	local list: { Profile } = {}
	for _, p in was.profiles or {} do
		table.insert(list, {
			id = p.id,
			name = p.name,
			projects = table.clone(p.projects),
			collapsed = p.collapsed == true,
			icon = clone_icon(p.icon),
		})
	end
	local at: number? = nil
	if change.id then
		for i, p in list do
			if p.id == change.id then
				at = i
				break
			end
		end
	end
	if change.action == "create" and change.id then
		if not at then
			local space_ids = table.clone(change.spaceIds or {})
			if #space_ids > 0 then
				for _, existing in list do
					for _, space in space_ids do
						local idx = table.find(existing.projects, space)
						if idx then
							table.remove(existing.projects, idx)
						end
					end
				end
			end
			table.insert(list, {
				id = change.id,
				name = change.name or "",
				projects = space_ids,
				collapsed = false,
				icon = clone_icon(change.icon),
			})
		end
	elseif change.action == "assign" and change.spaceId then
		local space = change.spaceId
		local target = change.profileId
		local target_exists = target == nil
		if target then
			for _, p in list do
				if p.id == target then
					target_exists = true
					break
				end
			end
		end
		if target_exists then
			for _, p in list do
				local idx = table.find(p.projects, space)
				if idx then
					table.remove(p.projects, idx)
				end
				if target and p.id == target then
					local pos = insert_index(p.projects, change.after, change.before)
					table.insert(p.projects, pos, space)
					p.collapsed = false
				end
			end
		end
	elseif at then
		local p = list[at]
		local space = change.spaceId
		if change.action == "rename" and change.name then
			p.name = change.name
		elseif change.action == "set_icon" then
			p.icon = clone_icon(change.icon)
		elseif change.action == "collapse" then
			p.collapsed = change.collapsed == true
		elseif change.action == "delete" then
			table.remove(list, at)
		elseif change.action == "add" and space and not table.find(p.projects, space) then
			table.insert(p.projects, space)
		elseif change.action == "remove" and space then
			local i = table.find(p.projects, space)
			if i then
				table.remove(p.projects, i)
			end
		elseif change.action == "move" then
			local moved = table.remove(list, at)
			if moved then
				local ids: { string } = {}
				for _, other in list do
					table.insert(ids, other.id)
				end
				table.insert(list, insert_index(ids, change.after, change.before), moved)
			end
		end
	end
	local places = table.clone(was)
	places.profiles = list
	local next = table.clone(now)
	next.places = places
	M.now:set(next)
	if not pcall(ui.invoke, "sessions.profile", change) then
		M.now:set(now)
		return false
	end
	return true
end

function M.computers(devices: { Device }?, computers_only: boolean?): { Device }
	local out: { Device } = {}
	for _, d in devices or {} do
		local phone = d.platform == "ios"
		if not (computers_only and phone) then
			table.insert(out, if d.here then 1 else #out + 1, d)
		end
	end
	return out
end

return M

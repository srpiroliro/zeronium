-- Where a new chat works: the device, project, checkout mode, and branch.

local sessions = require("@account/sessions")
local route = require("@app/screens/shell/route")
local store = require("@app/screens/chat/store")

local M = {}

M.NO_PROJECT = "none"
local ONLINE_WINDOW = 70

M.remembered = ui.persist("chat_where", {
	device = nil :: string?,
	projects = {} :: { [string]: string },
})

export type Choices = {
	device: State<string?>,
	project: State<string?>,
	checkout: State<string?>,
	branch: State<string?>,
	active: () -> boolean,
	slot: string?,
	remember: boolean?,
	keep_branch: (() -> boolean)?,
}

export type Plan = {
	project: string?,
	device: string?,
	branch: string?,
	cwd: string?,
	worktree: boolean,
}

local function ago(seconds: number): string
	local s = math.max(0, math.floor(seconds))
	local function near(unit: number): number
		return math.max(1, math.floor(s / unit + 0.5))
	end
	if s < 60 then
		return ui.t("chat.where.ago.just_now"):get()
	elseif s < 3570 then
		return ui.t("chat.where.ago.minutes", { n = near(60) }):get()
	elseif s < 84600 then
		return ui.t("chat.where.ago.hours", { n = near(3600) }):get()
	end
	return ui.t("chat.where.ago.days", { n = near(86400) }):get()
end

type Refs = { key: string, state: "idle" | "loading" | "ready" | "error" | "away", list: { store.Ref } }

function M.bind(c: Choices)
	local clock = ui.state("chat_where_clock", ui.now() / 1000)
	ui.effect(function()
		if not c.active() then
			return
		end
		clock:set(ui.now() / 1000)
		ui.every(15000, function()
			clock:set(ui.now() / 1000)
		end)
	end)
	local function online(d: sessions.Device): boolean
		if d.here then
			return true
		end
		if d.seen then
			return clock:get() - d.seen <= ONLINE_WINDOW
		end
		return d.online == true
	end

	local function computers(): { sessions.Device }
		return sessions.computers(sessions.devices:get())
	end
	local function device_row(id: string?): sessions.Device?
		for _, d in computers() do
			if d.id == id then
				return d
			end
		end
		return nil
	end
	local function project_row(id: string?): sessions.Project?
		if id == nil or id == M.NO_PROJECT then
			return nil
		end
		for _, p in sessions.projects:get() do
			if p.id == id then
				return p
			end
		end
		return nil
	end
	local function on_device(device: string?): { sessions.Project }
		local out = {}
		for _, p in sessions.projects:get() do
			if p.device == device then
				table.insert(out, p)
			end
		end
		return out
	end

	local devices = ui.computed(function(): { any }
		local out = {}
		for _, d in computers() do
			local up = online(d)
			table.insert(out, {
				value = d.id,
				label = d.name,
				you = d.here or nil,
				offline = not up or nil,
				disabled = not up or nil,
				description = if up
					then nil
					elseif d.seen then ui.t("chat.where.device.offline_seen", { ago = ago(clock:get() - d.seen) }):get()
					else ui.t("chat.where.device.offline"):get(),
			})
		end
		return out
	end)

	local function choice_of(p: sessions.Project): { [string]: any }
		local l = route.look(p.id) or { hue = route.hue(p.id), seed = route.seed(p.id) }
		return { value = p.id, label = p.name, hue = l.hue, seed = l.seed, src = l.src, emoji = l.emoji, project = p.id, plain = not p.git or nil }
	end
	local projects = ui.computed(function(): { any }
		local out = {}
		local chosen = c.project:get()
		local device = c.device:get()
		for _, p in on_device(device) do
			table.insert(out, choice_of(p))
		end
		-- The other devices' projects wait for a search, so one whose device slipped the mind still
		-- turns up there. Each names its device; picking one moves the chat to it, unless it's out of reach.
		for _, d in computers() do
			if d.id ~= device then
				local up = online(d)
				for _, p in on_device(d.id) do
					local row = choice_of(p)
					row.when_searched = true
					row.tag = d.name
					row.warn = not up or nil
					row.disabled = not up or nil
					table.insert(out, row)
				end
			end
		end
		if chosen and chosen ~= M.NO_PROJECT then
			local found = false
			for _, p in out do
				if p.value == chosen then
					found = true
				end
			end
			if not found then
				local p = project_row(chosen)
				table.insert(out, {
					value = chosen,
					label = if p then p.name else ui.t("chat.where.project.missing"):get(),
					warn = true,
					disabled = true,
					description = if p then ui.t("chat.where.project.elsewhere"):get() else ui.t("chat.where.project.gone"):get(),
				})
			end
		end
		return out
	end)

	ui.effect(function()
		if not c.active() then
			return
		end
		local p = project_row(c.project:get())
		if p and p.device ~= c.device:peek() and device_row(p.device) then
			c.device:set(p.device)
		end
	end)
	ui.effect(function()
		if not c.active() then
			return
		end
		local d = c.device:get()
		if d and device_row(d) then
			return
		end
		local last = M.remembered:peek().device
		local pick = if last and device_row(last) then last else sessions.here:get()
		if pick and pick ~= d then
			c.device:set(pick)
		end
	end)
	local device_was: string? = c.device:peek()
	ui.effect(function()
		local d = c.device:get()
		if not c.active() or d == device_was then
			device_was = d
			return
		end
		device_was = d
		local chosen = c.project:peek()
		local here = on_device(d)
		local function there(id: string?): boolean
			if id == M.NO_PROJECT then
				return true
			end
			for _, p in here do
				if p.id == id then
					return true
				end
			end
			return false
		end
		if chosen ~= nil and there(chosen) then
			return
		end
		local last = if d then M.remembered:peek().projects[d] else nil
		local pick = if last and there(last) then last elseif here[1] then here[1].id else M.NO_PROJECT
		c.project:set(pick)
	end)
	ui.effect(function()
		local d = c.device:get()
		if not c.active() or c.project:get() ~= nil or not d or sessions.state:get() ~= "ready" then
			return
		end
		local here = on_device(d)
		local last = M.remembered:peek().projects[d]
		local pick = M.NO_PROJECT
		if last == M.NO_PROJECT then
			pick = last
		elseif last then
			for _, p in here do
				if p.id == last then
					pick = last
				end
			end
		end
		if pick == M.NO_PROJECT and last ~= M.NO_PROJECT and here[1] then
			pick = here[1].id
		end
		c.project:set(pick)
	end)
	ui.effect(function()
		if not c.active() or c.remember == false then
			return
		end
		local d, p = c.device:get(), c.project:get()
		if not d or sessions.state:get() ~= "ready" then
			return
		end
		local r = M.remembered:peek()
		if not device_row(d) then
			return
		end
		local projects = r.projects
		local keep_project = p ~= nil and (p == M.NO_PROJECT or project_row(p) ~= nil)
		if r.device == d and (not keep_project or projects[d] == p) then
			return
		end
		local next = table.clone(projects)
		if keep_project then
			next[d] = p :: string
		end
		M.remembered:set { device = d, projects = next }
	end)

	local refs = ui.state(if c.slot then `chat_where_refs.{c.slot}` else "chat_where_refs", { key = "", state = "idle", list = {} } :: Refs)
	local project_was: string? = c.project:peek()
	local asked: string? = nil
	ui.effect(function()
		local id = c.project:get()
		if not c.active() then
			return
		end
		if id ~= project_was then
			local moved = project_was ~= nil
			project_was = id
			local keep = c.keep_branch ~= nil and c.keep_branch()
			if moved and not keep and c.branch:peek() ~= nil then
				c.branch:set(nil)
			end
		end
		local p = project_row(id)
		if not p or not p.git then
			if refs:peek().key ~= "" then
				refs:set { key = "", state = "idle", list = {} }
			end
			return
		end
		local d = device_row(p.device)
		local key = `{p.id}|{p.device}|{p.path}`
		if d and not online(d) then
			if refs:peek().key ~= key or refs:peek().state ~= "away" then
				refs:set { key = key, state = "away", list = {} }
			end
			return
		end
		local was = refs:peek()
		if was.key == key and (was.state == "ready" or was.state == "error" or (was.state == "loading" and asked == key)) then
			return
		end
		asked = key
		refs:set { key = key, state = "loading", list = if was.key == key then was.list else {} }
		local here = sessions.now:peek().here
		local ok, answer = pcall(store.refs, p.path, if p.device ~= here then p.device else nil)
		if not ok or answer == nil then
			refs:set { key = key, state = "error", list = {} }
			return
		end
		answer:after(function(list: any)
			if refs:peek().key == key then
				refs:set { key = key, state = "ready", list = list or {} }
			end
		end, function()
			if refs:peek().key == key then
				refs:set { key = key, state = "error", list = {} }
			end
		end)
	end)
	ui.effect(function()
		local r = refs:get()
		if not c.active() or r.state ~= "ready" or #r.list == 0 then
			return
		end
		local chosen = c.branch:peek()
		for _, ref in r.list do
			if ref.name == chosen then
				return
			end
		end
		local pick = r.list[1]
		for _, ref in r.list do
			if ref.current then
				pick = ref
			end
		end
		c.branch:set(pick.name)
	end)

	local branches = ui.computed(function(): { any }
		local out = {}
		local seen: { [string]: boolean } = {}
		for _, ref in refs:get().list do
			if type(ref) == "table" and ref.name ~= nil and not seen[ref.name] then
				seen[ref.name] = true
				table.insert(out, {
					value = ref.name,
					label = ref.name,
					icon = "git-branch",
					tag = if ref.current
						then ui.t("chat.where.branch.current"):get()
						elseif ref.worktree then ui.t("chat.where.branch.worktree"):get()
						else nil,
				})
			end
		end
		return out
	end)
	local function branches_empty(query: string): any
		local r = refs:peek()
		if query ~= "" then
			return { title = ui.t("chat.where.branches_empty.no_matches"), hint = ui.t("chat.where.branches_empty.no_matches_hint", { query = query }) }
		elseif r.state == "loading" then
			return { title = ui.t("chat.where.branches_empty.loading") }
		elseif r.state == "away" then
			return { title = ui.t("chat.where.branches_empty.offline"), hint = ui.t("chat.where.branches_empty.offline_hint") }
		elseif r.state == "error" then
			return { title = ui.t("chat.where.branches_empty.error"), hint = ui.t("chat.where.branches_empty.error_hint") }
		end
		return { title = ui.t("chat.where.branches_empty.none"), hint = ui.t("chat.where.branches_empty.none_hint") }
	end

	local blocked = ui.computed(function(): string?
		if not c.active() then
			return nil
		end
		local id = c.project:get()
		if id and id ~= M.NO_PROJECT then
			local p = project_row(id)
			if not p then
				return ui.t("chat.where.blocked.project_gone"):get()
			end
		end
		return nil
	end)
	local function plan(): Plan
		local p = project_row(c.project:peek())
		if not p then
			return { project = nil, device = c.device:peek(), branch = nil, cwd = nil, worktree = false }
		end
		local name = c.branch:peek()
		if c.checkout:peek() == "worktree" and p.git then
			return { project = p.id, device = p.device, branch = name, cwd = p.path, worktree = true }
		end
		for _, ref in refs:peek().list do
			if ref.name == name and ref.worktree then
				return { project = p.id, device = p.device, branch = name, cwd = ref.worktree, worktree = false }
			end
		end
		return { project = p.id, device = p.device, branch = name, cwd = p.path, worktree = false }
	end

	return {
		devices = devices,
		projects = projects,
		branches = branches,
		branches_empty = branches_empty,
		blocked = blocked,
		plan = plan,
		refs = refs,
	}
end

return M

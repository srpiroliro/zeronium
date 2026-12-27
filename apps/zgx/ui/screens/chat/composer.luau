-- The window's one composer, wired: it travels between a new chat (lifted to a little over the page's middle, opened out, its menus below) and a session (docked a

local ds = require("@ds")
local Draft = require("@ds/draft_text")
local Dictation = require("@app/screens/chat/dictation")
local motion = require("@ds/motion")
local Placement = require("@app/screens/chat/composer_place")
local T = require("@ds/transcript")
local prefs = require("@app/screens/settings/prefs")
local store = require("@app/screens/chat/store")
local lanes = require("@app/screens/chat/lanes")
local route = require("@app/screens/shell/route")
local shell_view = require("@app/screens/shell/view")
local shell_fit = require("@app/screens/shell/fit")
local panel_state = require("@app/screens/panel/state")
local art = require("@app/screens/shell/art")
local shared = require("@app/screens/chat/shared")
local drafts = require("@app/screens/chat/drafts")
local sessions = require("@account/sessions")
local LinkNotice = require("@app/screens/chat/link_notice")
local Where = require("@app/screens/chat/where")
local Warm = require("@app/screens/chat/warm")
local DropOverlay = require("@ds/drop_overlay")
local Asks = require("@app/screens/chat/asks")
local Invocations = require("@app/screens/chat/invocations")
local ZeroniumCommands = require("@app/screens/chat/zeronium_commands")
local Appshots = require("@app/screens/chat/appshots")
local Carried = require("@app/screens/chat/carried")
local ComposerAtoms = require("@ds/composer_atoms")
local Completions = require("@app/screens/chat/completions")
local ChatContext = require("@app/screens/chat/context")

local DOCK: SpringOptions = { stiffness = 730, damping = 54 }
-- A new chat's headline before it is measured: its question and the line under it.
local HEADLINE_H = 78
local Dock = require("@app/screens/chat/dock")
local FOOT = Dock.GAP

local defaults = ui.persist("chat_new_defaults", {
	model = nil :: string?,
	effort = nil :: string?,
	fast = false,
	options = nil :: { [string]: string }?,
	access = "full" :: string?,
	plan = false,
	checkout = "worktree" :: string?,
	device = nil :: string?,
	project = nil :: string?,
	branch = nil :: string?,
})
local NONE: { [string]: any } = { fast = false, options = {}, plan = false }

local plugin_default_seen = ui.persist("chat_new_defaults_plugin", 0)

local FIELDS = { "model", "effort", "fast", "options", "access", "plan" }
local WHERE = { "checkout", "device", "project", "branch" }
local DRAFTED: { [string]: boolean } = { model = true, effort = true, fast = true, options = true }
local function default_of(models: { any }, harness: string?): any
	local first = nil
	for _, m in models do
		local h = harness or m.harness
		harness = h
		if m.harness == h then
			if m.default then
				return m
			end
			first = first or m
		end
	end
	return first
end
local function equal(a: any, b: any): boolean
	if type(a) == "table" or type(b) == "table" then
		local x: { [string]: any } = if type(a) == "table" then a else {}
		local y: { [string]: any } = if type(b) == "table" then b else {}
		for k, v in x do
			if y[k] ~= v then
				return false
			end
		end
		for k, v in y do
			if x[k] ~= v then
				return false
			end
		end
		return true
	end
	return a == b
end
local function same_pick(a: { [string]: any }?, b: { [string]: any }?): boolean
	if a == nil or b == nil then
		return a == b
	end
	for k in DRAFTED do
		if not equal(a[k], b[k]) then
			return false
		end
	end
	return true
end
local TRAY = ui.state("chat_tray", nil :: ("todos" | "tasks" | "queue")?)

local function Composer(): Node
	local session_id = ui.computed(function(): string?
		local now = route.current:get()
		return if now.name == "session" then now.session else nil
	end)
	local draft_id = ui.computed(function(): string?
		local now = route.current:get()
		return if now.name == "home" then now.draft else nil
	end)
	local composer_key = ui.computed(function(): string
		return session_id:get() or draft_id:get() or ""
	end)
	local function new_chat(): boolean
		return session_id:get() == nil
	end
	local slide_to: string? = nil
	local rekeying: string? = nil
	local suppress_focus_once = false
	local skip_settings_once = false
	local preserved_branch: { project: string?, branch: string? }? = nil
	local form_new = ui.state("chat_composer_form_new", session_id:peek() == nil)
	form_new:set(session_id:peek() == nil)
	local snap = ui.state("chat_composer_snap", 0)
	local place_snap = ui.state("chat_composer_place_snap", true)
	local model_open = ui.state("chat_model_open", false)
	local function shown_new(): boolean
		return form_new:get()
	end
	local function open(): store.Session?
		local s = store.session:get()
		local id = session_id:get()
		if s and id and s.id == id and s.state == "ready" then
			return s
		end
		return nil
	end

	local model = ui.state("chat_model", nil :: string?)
	local effort = ui.state("chat_effort", nil :: string?)
	local fast = ui.state("chat_fast", false)
	local options = ui.state("chat_options", {} :: { [string]: string })
	local access = ui.state("chat_access", "full" :: string?)
	local plan = ui.state("chat_plan", false)
	local device = ui.state("chat_device", nil :: string?)
	local checkout = ui.state("chat_checkout", "worktree" :: string?)
	local branch = ui.state("chat_branch", nil :: string?)
	local project = ui.state("chat_project", nil :: string?)
	local locals: { [string]: State<any> } =
		{ model = model, effort = effort, fast = fast, options = options, access = access, plan = plan }

	local applied: { [string]: any } = {}
	local was = ui.state("chat_composer_was", "?" :: string?)
	ui.effect(function()
		local id = session_id:get()
		local did = draft_id:get()
		local key = id or did or ""
		local s = open()
		local taken_rekey = shared.take_rekey(key)
		if (rekeying ~= nil and rekeying == key) or taken_rekey then
			rekeying = nil
			if was:peek() ~= key then
				was:set(key)
			end
			return
		end
		ui.batch(function()
			if id == nil then
				if was:peek() ~= key then
					local saved_draft = if did then drafts.peek(did) else nil
					if saved_draft then
						skip_settings_once = true
						local d = defaults:peek()
						for _, k in FIELDS do
							local v = (saved_draft :: any)[k]
							if v == nil then
								v = (d :: any)[k]
							end
							if v == nil then
								v = NONE[k]
							end
							if not equal(locals[k]:peek(), v) then
								locals[k]:set(v)
							end
						end
						local target_project = saved_draft.project or Where.NO_PROJECT
						preserved_branch = if saved_draft.branch ~= nil then { project = target_project, branch = saved_draft.branch } else nil
						checkout:set(saved_draft.checkout or d.checkout)
						branch:set(saved_draft.branch)
						device:set(saved_draft.device or d.device)
						project:set(target_project)
					else
						local d = defaults:peek()
						for _, k in FIELDS do
							local v = (d :: any)[k]
							if v == nil then
								v = NONE[k]
							end
							if not equal(locals[k]:peek(), v) then
								locals[k]:set(v)
							end
						end
						preserved_branch = nil
						checkout:set(d.checkout)
						branch:set(d.branch)
						device:set(route.take_device() or d.device)
						local asked = route.take_project()
						project:set(if asked then asked.project elseif d.project ~= nil then d.project else route.current:peek().project)
					end
				end
			elseif s then
				local all_picks = shared.picks:peek()
				local raw_pick = all_picks[id]
				if raw_pick then
					local any_kept = false
					for k in DRAFTED do
						local pv = raw_pick[k]
						if pv ~= nil then
							local own = (s :: any)[k]
							if not equal(own, pv) and not (pv == false and own == nil) then
								any_kept = true
								break
							end
						end
					end
					if not any_kept then
						local next = table.clone(all_picks)
						next[id] = nil
						shared.picks:set(next)
						raw_pick = nil
					end
				end
				local pick = raw_pick or {}
				for _, k in FIELDS do
					local v = (s :: any)[k]
					if DRAFTED[k] and pick[k] ~= nil then
						v = pick[k]
					end
					if v ~= nil and not equal(locals[k]:peek(), v) then
						locals[k]:set(v)
					elseif v == nil and (k == "model" or k == "effort") and locals[k]:peek() ~= nil then
						locals[k]:set(nil)
					end
					applied[k] = if v ~= nil then v else locals[k]:peek()
				end
				if s.device and device:peek() ~= s.device then
					device:set(s.device)
				end
				if s.project and project:peek() ~= s.project then
					project:set(s.project)
				end
			end
		end)
		if was:peek() ~= key then
			was:set(key)
		end
	end)
	local plugin_default = ui.shared("plugins.new_chat_model", nil :: any)
	ui.effect(function()
		local asked = plugin_default:get()
		if type(asked) ~= "table" or type(asked.model) ~= "string" then
			return
		end
		local seq = tonumber(asked.seq) or 0
		if seq <= plugin_default_seen:peek() then
			return
		end
		plugin_default_seen:set(seq)
		local d = table.clone(defaults:peek()) :: any
		d.model = asked.model
		d.effort = asked.effort
		defaults:set(d)
		if session_id:peek() == nil then
			ui.batch(function()
				locals.model:set(asked.model)
				if asked.effort ~= nil then
					locals.effort:set(asked.effort)
				end
			end)
		end
	end)
	ui.effect(function()
		local pick = route.project_pick:get()
		if pick == nil or session_id:peek() ~= nil or draft_id:peek() ~= nil or was:peek() ~= "" then
			return
		end
		local asked = route.take_project()
		if asked and project:peek() ~= asked.project then
			project:set(asked.project)
		end
	end)
	ui.effect(function()
		local pick = route.device_pick:get()
		if pick == nil or session_id:peek() ~= nil or draft_id:peek() ~= nil or was:peek() ~= "" then
			return
		end
		local d = route.take_device()
		ui.batch(function()
			local p = route.current:peek().project
			if project:peek() ~= p then
				project:set(p)
			end
			if d and device:peek() ~= d then
				device:set(d)
			end
		end)
	end)
	ui.effect(function()
		local picked: { [string]: any } = {}
		for _, k in FIELDS do
			picked[k] = locals[k]:get()
		end
		local where: { [string]: any } = {
			checkout = checkout:get(),
			device = device:get(),
			project = project:get(),
			branch = branch:get(),
		}
		local id = session_id:peek()
		if id == nil then
			local did = draft_id:peek()
			local key = did or ""
			if was:peek() ~= key then
				return
			end
			if skip_settings_once then
				skip_settings_once = false
				return
			end
			if did and drafts.peek(did) ~= nil then
				drafts.patch(did, {
					model = picked.model,
					effort = picked.effort,
					fast = picked.fast,
					options = if type(picked.options) == "table" then table.clone(picked.options) else {},
					access = picked.access,
					plan = picked.plan,
					checkout = where.checkout,
					device = where.device,
					project = where.project,
					branch = where.branch,
				}, true)
			end
			local d = table.clone(defaults:peek()) :: any
			local changed = false
			for _, k in FIELDS do
				local v = picked[k]
				if not equal(d[k], v) then
					d[k] = v
					changed = true
				end
			end
			for _, k in WHERE do
				if d[k] ~= where[k] then
					d[k] = where[k]
					changed = true
				end
			end
			if changed then
				defaults:set(d)
			end
			return
		end
		local s = store.session:peek()
		if not s or s.id ~= id or s.state ~= "ready" then
			return
		end
		local pick: { [string]: any } = {}
		local picking = false
		for k in DRAFTED do
			local v = picked[k]
			local own = (s :: any)[k]
			if v ~= nil and not equal(own, v) and not (v == false and own == nil) then
				pick[k] = v
				picking = true
			end
		end
		local all = shared.picks:peek()
		local was_pick = all[id]
		local same = (was_pick == nil) == not picking
		if same and was_pick then
			for k in DRAFTED do
				if not equal(was_pick[k], pick[k]) then
					same = false
				end
			end
		end
		if not same then
			local next = table.clone(all)
			next[id] = if picking then pick else nil
			shared.picks:set(next)
		end
		local patch: { [string]: any } = {}
		local any_change = false
		for k, v in picked do
			if not DRAFTED[k] and v ~= nil and applied[k] ~= v and (s :: any)[k] ~= v then
				patch[k] = v
				applied[k] = v
				any_change = true
			end
		end
		if any_change then
			if patch.model then
				for _, m in store.catalog:peek().models do
					if m.value == patch.model then
						patch.harness = m.harness
						break
					end
				end
			end
			store.configure(id, patch)
		end
	end)

	local catalog_device = ui.state("chat_catalog_device", nil :: string?)
	local function run_device(): string?
		local d = device:get()
		if d == nil and session_id:get() == nil then
			local p = route.project:get()
			d = if p then p.device else nil
		end
		return d
	end
	local function shows_catalog_of(d: string?): boolean
		local shown = (store.catalog:get() :: any).device
		return shown == d or (shown == nil and (d == nil or d == sessions.now:get().here))
	end
	ui.effect(function()
		local d = run_device()
		if d ~= catalog_device:peek() then
			catalog_device:set(d)
			store.catalog_on(d)
		end
	end)
	ui.effect(function()
		local cat = store.catalog:get()
		if session_id:get() ~= nil then
			return
		end
		local d = run_device()
		if d == Where.CLOUD then
			if (cat :: any).device ~= Where.CLOUD then
				return
			end
		elseif (cat :: any).complete ~= true or not shows_catalog_of(d) then
			return
		end
		local picked = model:peek()
		for _, m in cat.models do
			if m.value == picked then
				return
			end
		end
		local first = default_of(cat.models)
		if first then
			model:set(first.value)
			if first.effort then
				effort:set(first.effort)
			end
		end
	end)
	local where = Where.bind {
		device = device,
		project = project,
		checkout = checkout,
		branch = branch,
		active = new_chat,
		keep_branch = function(): boolean
			local keep = preserved_branch
			preserved_branch = nil
			return keep ~= nil and keep.project == project:peek() and keep.branch == branch:peek()
		end,
	}
	local warm = Warm.bind {
		session = function(): string?
			return session_id:get()
		end,
		text = shared.text,
		owner = shared.owner,
		request = function(): any?
			if not new_chat() then
				return nil
			end
			local req = {
				model = model:get(),
				effort = effort:get(),
				fast = fast:get(),
				options = options:get(),
				access = access:get(),
				plan = plan:get(),
			}
			device:get()
			project:get()
			checkout:get()
			branch:get()
			if where.blocked:peek() then
				return nil
			end
			local p = where.plan()
			if p.worktree then
				return nil
			end
			local here = (sessions.now:peek() :: any).here
			if p.device ~= nil and p.device ~= here then
				return nil
			end
			for _, m in store.catalog:get().models do
				if m.value == req.model then
					(req :: any).harness = m.harness
					break
				end
			end
			if (req :: any).harness == nil then
				return nil
			end
			(req :: any).cwd = p.cwd;
			(req :: any).device = p.device
			return req
		end,
	}
	ui.effect(function()
		if new_chat() then
			local id = project:get()
			if route.new_chat_project:peek() ~= id then
				route.new_chat_project:set(id)
			end
		end
	end)
	ui.effect(function()
		if new_chat() then
			local d = device:get()
			if route.new_chat_device:peek() ~= d then
				route.new_chat_device:set(d)
			end
		end
	end)
	ui.effect(function()
		if new_chat() then
			local co = checkout:get()
			if route.new_chat_checkout:peek() ~= co then
				route.new_chat_checkout:set(co)
			end
		end
	end)
	ui.effect(function()
		if new_chat() then
			local br = branch:get()
			if route.new_chat_branch:peek() ~= br then
				route.new_chat_branch:set(br)
			end
		end
	end)

	local running = ui.computed(function(): boolean
		local s = open()
		return s ~= nil and s.running == true
	end)
	local own_notice = ui.state("chat_own_notice", nil :: any)
	local function foot_lane(id: string?): string?
		local lane = string.match(shared.at_foot:peek(), "^lane%.(.+)$")
		return if lane and id and lane == `split-{id}` then lane else nil
	end
	local asks = Asks.bind {
		id = function(): string?
			return session_id:peek()
		end,
		name = function(): string?
			local lane = foot_lane(session_id:peek())
			return if lane then `lane.{lane}` else nil
		end,
		session = open,
		chosen = shared.chosen,
		asked = ui.state("chat_asked_by", nil :: any),
		say = function(tone: string, key: string)
			own_notice:set { tone = tone, key = key, dismissable = true }
		end,
	}
	local ask, queue = asks.ask, asks.queue
	local tasks = ui.computed(function(): { any }
		local out: { any } = {}
		local shown = store.session:get()
		local id = session_id:get()
		if shown and id and shown.id == id then
			out = lanes.tasks(id)
		end
		local first_ended = #out + 1
		for i, t in out do
			if t.ended then
				first_ended = i
				break
			end
		end
		for _, t in asks.tasks:get() do
			table.insert(out, first_ended, t)
			first_ended += 1
		end
		return out
	end)
	local notice_for = ui.state("chat_notice_for", "?")
	ui.effect(function()
		local id = session_id:get() or ""
		if notice_for:peek() ~= id then
			notice_for:set(id)
			own_notice:set(nil)
		end
	end)
	local notice = ui.computed(function(): any
		local mine = own_notice:get()
		if mine then
			if mine.key then
				local said = table.clone(mine)
				said.text = ui.t(mine.key):get()
				return said
			end
			return mine
		end
		local why = where.blocked:get()
		if why then
			return { tone = "warning", text = why }
		end
		local s = open()
		if s and s.notice then
			return s.notice
		end
		local host_unreachable, host = false, nil
		if s and s.device and s.device ~= sessions.here:get() then
			for _, d in sessions.devices:get() or {} do
				if d.id == s.device then
					host_unreachable, host = d.online == false, d.name
					break
				end
			end
		end
		local intent = Draft.has_text(shared.text) or #shared.cargo:get() > 0 or #queue:get() > 0
		return LinkNotice.of {
			connection = sessions.connection:get(),
			host_unreachable = host_unreachable,
			host = host,
			intent = intent,
		}
	end)

	local looked_up = ui.state("chat_catalog_asked", false)
	ui.on_mount(function()
		if store.catalog:peek().state ~= "ready" and not looked_up:peek() then
			looked_up:set(true)
			store.load_catalog()
		end
	end)
	ui.effect(function()
		local c = store.catalog:get()
		if session_id:get() == nil and c.state == "ready" and model:get() == nil and #c.models > 0 then
			local first = default_of(c.models)
			model:set(first.value)
			effort:set(first.effort)
		end
	end)

	local function agent(): string?
		return Completions.agent_of(model:get(), if session_id:get() then open() else nil)
	end
	local function invocation_target(): Invocations.Target?
		local id = session_id:get()
		if id then
			local s = store.session:get()
			return { chat = id, device = if s and s.id == id then s.device else nil }
		end
		local p = route.project:get()
		if not p then
			return nil
		end
		local target: Invocations.Target = { space = p.id :: string, device = p.device :: string? }
		return target
	end
	local completions = Completions.bind {
		key = "chat",
		text = shared.text,
		agent = agent,
		target = invocation_target,
		files = function(): any
			local id = session_id:peek()
			if id then
				local s = store.session:peek()
				return { chat = id, device = if s and s.id == id then s.device else nil }
			end
			local p = route.project:peek()
			return if p then { space = p.id, device = p.device } else nil
		end,
		in_chat = function(): boolean
			return session_id:get() ~= nil
		end,
		run = function(name: string)
			ZeroniumCommands.run(name, session_id:peek())
		end,
		cargo = function(): { any }
			return shared.cargo:get()
		end,
		chat = function(): string?
			return session_id:get()
		end,
	}

	local editing = ui.state("chat_editing", nil :: { item: string, aside: string, aside_cargo: { any }?, aside_atoms: { any }? }?)
	local edits = Asks.queue_edits {
		id = function(): string?
			return session_id:peek()
		end,
		text = shared.text,
		atoms = shared.atoms,
		editing = editing,
		focus = function()
			shared.focus:add(1)
		end,
		say = function(tone: string, key: string)
			own_notice:set { tone = tone, key = key, dismissable = true }
		end,
		cargo = function(): { any }
			return shared.cargo:peek()
		end,
		set_cargo = function(list: { any })
			shared.cargo:set(list)
		end,
	}
	local end_edit = edits.finish
	ui.effect(function()
		local key = composer_key:get()
		if shared.showing() == key then
			return
		end
		if editing:peek() then
			end_edit("cancel")
		end
		shared.show(key)
	end)

	local arrived = ui.state("chat_composer_arrived", "?")
	ui.effect(function()
		local now = route.current:get()
		local pane = route.chat:get().session
		local chat = now.name == "session" or now.name == "home"
		local proj = if now.name == "home" then now.project or "" else ""
		local at = `{now.name}|{now.session or ""}|{now.draft or ""}|{proj}|{pane or ""}`
		if arrived:peek() == at then
			return
		end
		if suppress_focus_once then
			suppress_focus_once = false
			arrived:set(at)
			return
		end
		if route.take_keys_kept() or not chat then
			arrived:set(at)
			return
		end
		ui.after(0, function()
			if arrived:peek() == at then
				return
			end
			arrived:set(at)
			shared.focus:add(1)
		end)
	end)

	-- Auto-create a draft chat as soon as the user writes or attaches something on the welcome
	-- screen, keep it synced as they edit, and remove it automatically if they clear everything.
	local draft_sync_at = -math.huge
	local draft_sync_cancel: (() -> ())? = nil
	local function sync_draft_now(did: string)
		if draft_sync_cancel then
			draft_sync_cancel()
			draft_sync_cancel = nil
		end
		if shared.showing() ~= did or drafts.peek(did) == nil or drafts.is_sending(did) then
			return
		end
		local raw = shared.text:peek()
		local cargo_list = shared.cargo:peek()
		if not drafts.has_content(raw, cargo_list) then
			return
		end
		draft_sync_at = ui.now()
		drafts.patch(did, {
			text = raw,
			atoms = ComposerAtoms.live(shared.atoms),
			cargo = cargo_list,
			quotes = shared.quotes:peek(),
			updated = os.time(),
		}, false)
	end
	ui.on_cleanup(function()
		if draft_sync_cancel then
			draft_sync_cancel()
			draft_sync_cancel = nil
		end
	end)
	ui.effect(function()
		if session_id:get() ~= nil then
			return
		end
		local did = draft_id:get()
		local key = did or ""
		if shared.owner() ~= key then
			return
		end
		if did ~= nil and drafts.is_sending(did) then
			return
		end
		local text_now = shared.text:get()
		shared.atoms:len()
		local cargo_now = shared.cargo:get()
		shared.quotes:get()
		local has = drafts.has_content(text_now, cargo_now)
		if did == nil then
			if not has then
				return
			end
			local new_id = drafts.new_id()
			local now_ts = os.time()
			local p = project:peek() or route.current:peek().project
			if p == Where.NO_PROJECT then
				p = nil
			end
			local d_dev = device:peek() or sessions.here:peek()
			draft_sync_at = ui.now()
			drafts.upsert({
				id = new_id,
				project = p,
				device = d_dev,
				checkout = checkout:peek(),
				branch = branch:peek(),
				model = model:peek(),
				effort = effort:peek(),
				fast = fast:peek(),
				options = if type(options:peek()) == "table" then table.clone(options:peek()) else {},
				access = access:peek(),
				plan = plan:peek(),
				text = text_now,
				atoms = ComposerAtoms.live(shared.atoms),
				cargo = cargo_now,
				quotes = shared.quotes:peek(),
				created = now_ts,
				updated = now_ts,
			}, true)
			rekeying = new_id
			suppress_focus_once = true
			ui.batch(function()
				shared.rekey("", new_id)
				route.replace_draft(new_id)
			end)
			return
		end
		if not has then
			if draft_sync_cancel then
				draft_sync_cancel()
				draft_sync_cancel = nil
			end
			if panel_state.peek_terminal_count(panel_state.draft_key(did)) > 0 then
				drafts.patch(did, {
					text = "",
					atoms = {},
					cargo = {},
					quotes = {},
					updated = os.time(),
				}, false)
				return
			end
			rekeying = ""
			suppress_focus_once = true
			ui.batch(function()
				drafts.remove(did)
				shared.rekey(did, "")
				route.replace_home()
			end)
			return
		end
		local cur_draft = drafts.peek(did)
		if not cur_draft then
			return
		end
		local cargo_changed = #(cur_draft.cargo or {}) ~= #cargo_now
		local wait = 250 - (ui.now() - draft_sync_at)
		if cargo_changed or wait <= 0 then
			sync_draft_now(did)
			if cargo_changed then
				drafts.flush()
			end
		elseif not draft_sync_cancel then
			local target_id = did
			draft_sync_cancel = ui.after(wait, function()
				draft_sync_cancel = nil
				sync_draft_now(target_id)
			end)
		end
	end)

	local function send(text: string)
		if editing:peek() then
			end_edit("commit")
			return
		end
		local zeronium = completions.command_of(shared.text:peek())
		if zeronium then
			ui.batch(function()
				shared.text:set("")
				shared.atoms:set({})
			end)
			ZeroniumCommands.run(zeronium, session_id:peek())
			return
		end
		-- An empty box with chips that write nothing (one still being captured, a chat link that
		-- can't be made) would reach the agent as an empty message: keep the draft and say so.
		local ahead = Carried.pack(shared.cargo:peek(), text, text)
		if not Carried.sends_something(Invocations.encode(if ahead.typed ~= "" then ahead.typed else text), ahead) then
			own_notice:set { tone = "warning", key = "chat.composer.nothing_to_send", dismissable = true }
			return
		end
		if session_id:peek() == nil and where.blocked:peek() then
			return
		end
		local typed, carried, raw_draft, raw_atoms = shared.take()
		local pack = Carried.pack(carried, typed, text)
		local attachments = pack.attachments
		local words = Carried.settle(Invocations.encode(if pack.typed ~= "" then pack.typed else text), carried)
		local text_out = Carried.text(words, pack)
		local id = session_id:peek()
		own_notice:set(nil)
		if id then
			local pick = shared.picks:peek()[id]
			local req: { [string]: any } = { session = id, text = text_out, attachments = attachments, appshots = Appshots.of_cargo(carried) }
			if pick then
				for k, v in pick do
					req[k] = v
				end
				if pick.model then
					for _, m in store.catalog:peek().models do
						if m.value == pick.model then
							req.harness = m.harness
							break
						end
					end
					if not req.harness then
						req.harness = string.match(pick.model, "^([^/]+)/")
					end
				end
			end
			local function deliver(message_id: string?)
				local queued = message_id == nil
				req.message_id = message_id
				store.send(req :: any):after(function()
					if not queued and (req.model or req.effort or req.fast ~= nil or req.options) then
						local all = table.clone(shared.picks:peek())
						if same_pick(all[id], pick) then
							all[id] = nil
							shared.picks:set(all)
						end
					end
				end, function(e: any)
					own_notice:set { tone = "danger", key = "chat.composer.didnt_send", dismissable = true }
					if shared.text:peek() == "" then
						ComposerAtoms.apply(shared.text, shared.atoms, if #raw_atoms > 0 then raw_draft else text_out, raw_atoms)
					end
					shared.restore_cargo_of(id, carried)
				end)
			end
			if running:peek() then
				deliver(nil)
				return
			end
			local mid = store.new_id()
			local catalog = store.catalog:peek()
			local from_h = T.session_harness(catalog, store.session:peek())
			local sw = T.switch_row(catalog, from_h, req.harness, mid)
			local lane = foot_lane(id)
			local lists = { store.messages }
			if lane then
				table.insert(lists, lanes.view(lane).messages)
			end
			T.send(function()
				for _, list in lists do
					if list:index_of("id", mid) == nil then
						if sw and list:len() > 0 then
							local tail = list:at(list:len())
							if (not tail or tail.role ~= "switch") and list:index_of("id", sw.id) == nil then
								list:push(sw)
							end
						end
						list:push {
							id = mid,
							role = "user",
							text = words,
							attachments = Carried.shown(pack),
							waiting = "sending",
						}
					end
				end
				deliver(mid)
			end, mid, if lane then `lane.{lane}` else nil)
			return
		end
		local req: store.Request = {
			text = text_out,
			attachments = attachments,
			appshots = Appshots.of_cargo(carried),
			project = project:peek(),
			device = device:peek(),
			checkout = checkout:peek(),
			branch = branch:peek(),
			model = model:peek(),
			effort = effort:peek(),
			fast = fast:peek(),
			options = options:peek(),
			access = access:peek(),
			plan = plan:peek(),
		}
		for _, m in store.catalog:peek().models do
			if m.value == req.model then
				req.harness = m.harness
				break
			end
		end
		if where.blocked:peek() then
			return
		end
		local sending_draft = draft_id:peek()
		local removed_draft = drafts.begin_send(sending_draft)
		local plan = where.plan()
		local failed = function(why: string?)
			own_notice:set { tone = "danger", text = why, key = if why then nil else "chat.composer.didnt_start", dismissable = true }
			if removed_draft then
				drafts.restore(removed_draft)
			end
			drafts.end_send(sending_draft)
			if shared.text:peek() == "" then
				ComposerAtoms.apply(shared.text, shared.atoms, if #raw_atoms > 0 then raw_draft else text_out, raw_atoms)
			end
			if #carried > 0 then
				shared.restore_cargo_of(shared.showing(), carried)
			end
		end
		own_notice:set { key = "chat.composer.starting", spinner = true }
		req.project = plan.project
		req.device = plan.device
		req.branch = plan.branch
		local warmed = warm.take()
		sessions
			.create({
				id = warmed,
				project = plan.project,
				device = if plan.project then nil else plan.device,
				branch = plan.branch,
				cwd = if plan.worktree then nil else plan.cwd,
			})
			:after(function(made: any)
				local id = made
				if type(id) ~= "string" then
					if warmed then
						store.unwarm(warmed)
					end
					failed()
					return
				end
				req.session = id
				req.fresh = true
				req.message_id = store.new_id()
				T.sent_here(req.message_id :: string)
				req.cwd = plan.cwd
				req.worktree = plan.worktree
				own_notice:set(nil)
				ui.batch(function()
					if sending_draft then
						local from_panel = panel_state.draft_key(sending_draft)
						local to_panel = `chat:{id}`
						panel_state.migrate(from_panel, to_panel)
						shell_view.migrate_panel(from_panel, to_panel)
						shell_fit.migrate_panel(from_panel, to_panel)
						shared.drop_draft(sending_draft)
					end
					store.open(id)
					slide_to = id
					route.open_session(id, sending_draft ~= nil)
					drafts.end_send(sending_draft)
				end)
				store.send(req):after(function() end, function(_e: any)
					-- The new chat is open now: give the draft back there, as a send in an
					-- existing chat does, so the words are never only in a failed row. The notice is
					-- the new chat's, so the switch to it doesn't clear it.
					notice_for:set(id)
					own_notice:set { tone = "danger", key = "chat.composer.didnt_send", dismissable = true }
					local draft = if #raw_atoms > 0 then raw_draft else text_out
					if shared.showing() == id then
						if shared.text:peek() == "" then
							ComposerAtoms.apply(shared.text, shared.atoms, draft, raw_atoms)
						end
					elseif shared.peek_text_of(id) == "" then
						shared.set_draft_of(id, "text", draft)
						shared.set_draft_of(id, "atoms", raw_atoms)
					end
					shared.restore_cargo_of(id, carried)
				end)
			end, function()
				if warmed then
					store.unwarm(warmed)
				end
				failed()
			end)
	end

	local live_branch = ui.state("chat_live_branch", { key = "", name = nil :: string? })
	ui.effect(function()
		local s = open()
		if not s or not s.cwd then
			return
		end
		local key = `{s.id}|{s.cwd}|{if s.running then "run" else "idle"}`
		if live_branch:peek().key == key then
			return
		end
		local cwd, id = s.cwd, s.id
		local known = if live_branch:peek().key:sub(1, #id + 1) == `{id}|` then live_branch:peek().name else nil
		live_branch:set { key = key, name = known or (s :: any).branch }
		local here = sessions.now:peek().here
		local ok, answer = pcall(store.refs, cwd, if s.device ~= here then s.device else nil)
		if not ok or answer == nil then
			return
		end
		answer:after(function(list: any)
			if live_branch:peek().key ~= key then
				return
			end
			for _, ref in list or {} do
				if ref.current then
					live_branch:set { key = key, name = ref.name }
					break
				end
			end
		end, function() end)
	end)
	local accounts = shared.model_accounts(run_device)
	local branch_fixed_state = ui.computed(function(): ds.ComposerFixed?
		local s = open()
		if not s then
			return nil
		end
		local path: string?, project: string? = nil, nil
		if s.project then
			for _, p in sessions.projects:get() do
				if p.id == s.project then
					path, project = p.path, p.name
					break
				end
			end
		end
		local lb = live_branch:get()
		local name = if lb.key:sub(1, #s.id + 1) == `{s.id}|` then lb.name else (s :: any).branch
		local dev = (s :: any).device
		local on: string? = nil
		if dev then
			for _, d in sessions.devices:get() do
				if d.id == dev then
					on = d.name
					break
				end
			end
		end
		local look = if project and s.project then route.look(s.project) else nil
		return {
			device = on,
			name = name,
			worktree = path ~= nil and s.cwd ~= nil and s.cwd ~= path,
			project = project,
			hue = if project and s.project then (if look then look.hue else route.hue(s.project)) else nil,
			seed = if project and s.project then (if look then look.seed else route.seed(s.project)) else nil,
			src = if look then look.src else nil,
			emoji = if look then look.emoji else nil,
		}
	end)
	local function branch_fixed(): ds.ComposerFixed?
		return branch_fixed_state:get()
	end

	local dictation = Dictation.bind(shared.text, function(): string
		return `{session_id:get() or ""}|{if editing:get() then editing:get().item else ""}|{route.current:get().name}`
	end, function(): boolean
		return asks.question:get() ~= nil or asks.approval:get() ~= nil or asks.secret:get() ~= nil or route.current:get().name == "settings" or route.current:get().name == "plugin"
	end, "main")

	local function new_project()
		local add: any = require("@app/screens/shell/boundary").load("@app/screens/shell/add_project")
		if add then
			add.open()
		end
	end
	-- A new chat's headline shows its project, device and checkout over the composer, while the page has room above it; short of room, they stay in the composer's toolbar.
	local page = ui.ref()
	local page_h = ui.state("chat_page_h", 0)
	local headline_h = ui.state("chat_headline_h", HEADLINE_H)
	local hold = ui.state("chat_composer_hold", 0)
	local composer_sizes = ui.state("chat_composer_sizes", nil :: ds.ComposerSizes?)
	local rest_tall = ui.computed(function(): number?
		local sizes = composer_sizes:get()
		return if sizes then sizes.rest else nil
	end)
	local function presented_height(): number
		local sizes = composer_sizes:get()
		return if sizes then sizes.presented else shared.dock_h:get()
	end
	local function page_height(): number
		local h = page.height or 0
		return if h > 0 then h else page_h:get()
	end
	-- How far a new chat's composer sits from the page's middle, at a given lift from it.
	local function new_at_with(hero: number): number
		local tall = presented_height()
		if tall <= 0 then
			tall = shared.dock_h:get()
		end
		local rest = rest_tall:get() or tall
		return Placement.new_offset(page.height or 0, rest, tall, FOOT, hero) + hold:get()
	end
	local function new_at(): number
		return new_at_with(Dock.hero_offset())
	end
	local function headline_below(): number
		return (ui.theme.get("zeronium.composer.headline.below") :: number?) or 20
	end
	local function headline_room(): number
		return headline_h:get() + headline_below()
	end
	-- Whether the headline's top would clear the title strip, the composer moved down to make room for it.
	local headline_fits = ui.computed(function(): boolean
		local room = headline_room()
		return page_height() / 2 + new_at_with(Dock.hero_offset_with(room)) - room >= Dock.TITLE_H
	end)
	local function headline_shown(): boolean
		return shown_new() and route.current:get().name == "home" and not route.needs_project:get() and headline_fits:get()
	end
	ui.effect(function()
		local room = if headline_shown() then headline_room() else 0
		if math.abs(Dock.headline_room:peek() - room) >= 0.5 then
			Dock.headline_room:set(room)
		end
	end)
	ui.on_cleanup(function()
		Dock.headline_room:set(0)
	end)
	local function composer(): Node
		return ds.Composer {
			dictation = dictation,
			on_sizes = function(sizes: ds.ComposerSizes)
				composer_sizes:set(sizes)
				if sizes.context == snap:peek() and sizes.ready and not sizes.settling then
					place_snap:set(false)
				end
				if math.abs(shared.dock_h:peek() - sizes.presented) > 0.01 then
					shared.dock_h:set(sizes.presented)
				end
				if math.abs(shared.dock_target:peek() - sizes.target) > 0.01 then
					shared.dock_target:set(sizes.target)
				end
			end,
			keep = "chat",
			toolbar_id = "composer-toolbar",
			open_model = shared.open_model,
			model_open = model_open,
			tray = TRAY,
			aside = function(): number?
				return shared.pill_width_of("jump", shared.at_foot:get()):get()
			end,
			on_pill_width = shared.pill_teller("waiting", "window"),
			value = shared.text,
			atoms = shared.atoms,
			placeholder = ui.t("chat.composer.placeholder"),
			expanded = shown_new,
			snap = snap,
			menus_below = shown_new,
			running = running,
			access = access,
			access_auto = function(): boolean
				return store.offers_auto(model:get())
			end,
			plan = plan,
			model = model,
			effort = effort,
			fast = fast,
			options = options,
			harnesses = function(): { ds.Harness }
				return store.catalog:get().harnesses
			end,
			models_loading = function(): boolean
				return store.catalog:get().complete ~= true
			end,
			model_label = function(): string?
				local s = open()
				if s and s.model == model:get() then
					return s.model_label
				end
				return nil
			end,
			default_model = function(): string?
				local s = open()
				if not s or s.model ~= nil or s.harness == nil then
					return nil
				end
				local m = default_of(store.catalog:get().models, s.harness)
				return m and m.value
			end,
			models = function(): { ds.Model }
				return store.catalog:get().models
			end,
			accounts = accounts.accounts,
			account_group = accounts.account_group,
			on_account = accounts.on_account,
			on_accounts_open = accounts.on_accounts_open,
			usage = function(): ds.ComposerUsage?
				local s = open()
				if not s or (s.context_tokens == nil and s.context_window == nil) then
					return nil
				end
				return { tokens = s.context_tokens, window = s.context_window }
			end,
			context_panel = ChatContext.panel(open, function(id: string): string?
				for _, h in store.catalog:peek().harnesses do
					if h.id == id then
						return h.label
					end
				end
				return nil
			end),
			over_art = function(): boolean
				return shown_new() and art.showing:get()
			end,
			project = project,
			projects = where.projects,
			place_apart = shown_new,
			place_shown = function(): boolean
				return not headline_shown()
			end,
			on_new_project = new_project,
			device = device,
			devices = where.devices,
			checkout = checkout,
			branch = branch,
			branches = where.branches,
			branches_empty = where.branches_empty,
			branch_fixed = branch_fixed,
			cargo = shared.cargo,
			on_remove_cargo = shared.remove_cargo,
			cargo_chip = Carried.chip_spec,
			on_attach = function()
				ui.open_files({ title = ui.t("chat.composer.attach_files"):get(), multiple = true }):after(function(files: any)
					if files and #files > 0 then
						shared.drop_files(files)
					end
				end, function() end)
			end,
			on_files = function(files: { any })
				shared.dropping:set({})
				shared.drop_files(files)
			end,
			on_paste_image = function(): boolean
				store.paste_image():after(function(path: string?)
					if type(path) == "string" and path ~= "" then
						shared.attach_pasted_image(path)
					end
				end, function() end)
				return true
			end,
			drop_overlay = false,
			on_send = send,
			on_stop = function()
				local id = session_id:peek()
				if id then
					store.interrupt(id)
				end
			end,
			send_with = function(): string
				return prefs.send_with:get()
			end,
			on_escape = store.escape,
			queue = queue,
			can_steer = function(): boolean
				local s = open()
				return running:get() and s ~= nil and s.steers == true
			end,
			turn_running = function(): boolean
				return running:get()
			end,
			on_queue_send = asks.on_queue_send,
			on_queue_edit = edits.on_queue_edit,
			on_queue_save = edits.on_queue_save,
			on_queue_cancel = edits.on_queue_cancel,
			on_queue_remove = asks.on_queue_remove,
			on_queue_reorder = asks.on_queue_reorder,
			todos = asks.todos,
			tasks = tasks,
			on_open_task = function(ref: string)
				local id = session_id:peek()
				if id then
					lanes.open_task(id, ref)
				end
			end,
			on_answer_task = function(ref: string, answer: string)
				local id = session_id:peek()
				if id then
					lanes.answer_task(id, ref, answer, function()
						own_notice:set { tone = "danger", key = "chat.delegates.failed", dismissable = true }
					end)
				end
			end,
			on_stop_task = function(task: string)
				local id = session_id:peek()
				if not id then
					return
				end
				local child = lanes.child_of(task)
				if child then
					sessions.stop(child):after(function() end, function()
						own_notice:set { tone = "danger", key = "chat.delegates.stop_failed", dismissable = true }
					end)
					return
				end
				store.stop_task(id, task):after(function() end, function()
					own_notice:set { tone = "danger", key = "chat.composer.couldnt_stop_task", dismissable = true }
				end)
			end,
			question = asks.question,
			chosen = asks.chosen,
			on_pick = asks.on_pick,
			on_answer = asks.on_answer,
			on_close_question = asks.on_close_question,
			on_back = asks.on_back,
			approval = asks.approval,
			secret = asks.secret,
			on_save_secret = asks.on_save_secret,
			on_decline_secret = asks.on_decline_secret,
			can_always = asks.can_always,
			on_approve = asks.on_approve,
			on_deny = asks.on_deny,
			notice = notice,
			on_dismiss_notice = function()
				own_notice:set(nil)
			end,
			disabled = function(): boolean
				local s = store.session:get()
				local id = session_id:get()
				return id ~= nil and s ~= nil and s.id == id and (s.state == "missing" or s.state == "offline")
			end,
			focus = shared.focus,
			mentions = completions.lists,
			on_mention = completions.on_mention,
			mention_enabled = completions.enabled,
			mention_empty = completions.empty,
			mention_sections = completions.sections,
			draft_key = function(): any
				return session_id:get() or draft_id:get() or ""
			end,
		}
	end

	local composer_zone = shared.drop_zone("composer")
	local counted = false
	ui.on_mount(function()
		if not counted then
			counted = true
			shared.composer_mounted()
		end
	end)
	ui.on_cleanup(function()
		if counted then
			counted = false
			shared.composer_gone()
		end
	end)
	local function target_y(): number
		if not new_chat() then
			return 0
		end
		local h = page.height or 0
		if h <= 0 then
			h = page_h:get()
		end
		local tall = presented_height()
		if tall <= 0 then
			tall = shared.dock_h:get()
		end
		local rest = rest_tall:get() or tall
		return Placement.dock_offset(h, rest, tall, FOOT, Dock.hero_offset())
	end
	local GLIDE = { duration = 260, ease = "out(3)" }
	local place = ui.state("chat_composer_place", 0)
	local was_new: boolean? = nil
	local held_tall: number? = nil
	local gliding, holding: any = nil, nil
	local glide_goal: number? = nil
	local function cancel_glide()
		if gliding then gliding:cancel(); gliding = nil end
		glide_goal = nil
	end
	local function cancel_hold()
		if holding then holding:cancel(); holding = nil end
	end
	local function glide_to(y: number)
		local immediate = motion.reduced() or place_snap:get()
		if not immediate and gliding and glide_goal == y then return end
		cancel_glide()
		if immediate or math.abs(place:peek() - y) < 0.5 then
			place:set(y)
			return
		end
		glide_goal = y
		gliding = anime.animate(place, { value = y, duration = GLIDE.duration, ease = GLIDE.ease })
	end
	ui.on_cleanup(function()
		cancel_glide()
		cancel_hold()
	end)
	ui.effect(function()
		local y = target_y()
		local nc = new_chat()
		local switched = was_new ~= nil and nc ~= was_new
		was_new = nc
		local sent = switched and not nc and slide_to ~= nil
		if switched and nc then
			slide_to = nil
		end
		if switched and not sent then
			ui.batch(function()
				place_snap:set(true)
				form_new:set(nc)
				snap:set(snap:peek() + 1)
			end)
		elseif sent then
			ui.batch(function()
				place_snap:set(false)
				form_new:set(nc)
			end)
		else
			form_new:set(nc)
		end
		if nc then
			cancel_glide()
			place:set(y)
			local tall = presented_height()
			if model_open:get() then
				cancel_hold()
				held_tall = held_tall or tall
				hold:set(held_tall - tall)
			elseif held_tall then
				held_tall = nil
				cancel_hold()
				if motion.reduced() then hold:set(0)
				else holding = anime.animate(hold, { value = 0, duration = GLIDE.duration, ease = GLIDE.ease }) end
			end
			return
		end
		cancel_hold()
		held_tall = nil
		hold:set(0)
		glide_to(y)
	end)
	local chat_was: string? = route.chat:peek().session
	ui.effect(function()
		local now = route.chat:get().session
		if now ~= chat_was then
			chat_was = now
			if slide_to ~= nil and now == slide_to then
				place_snap:set(false)
				return
			end
			slide_to = nil
			ui.batch(function()
				place_snap:set(true)
				snap:set(snap:peek() + 1)
			end)
		end
	end)
	return ui.overlay {
		ref = page,
		opacity = function(): number
			return if route.current:get().name == "plugin" then 0 else 1
		end,
		on_resize = function(size: { w: number, h: number })
			if size.h >= 1 and math.abs(page_h:peek() - size.h) >= 1 then
				page_h:set(size.h)
			end
		end,
		absolute = true,
		left = 0,
		right = 0,
		top = 0,
		bottom = 0,
		pointer_events = "none",
		ui.row {
			id = "chat-headline",
			absolute = true,
			pointer_events = "none",
			left = 0,
			right = 0,
			bottom = "50%",
			px = Dock.SIDES,
			justify = "center",
			y = function(): number
				return new_at() - headline_below()
			end,
			ui.presence(function(): string?
				return if headline_shown() then "new" else nil
			end, function(): Node
				return ui.div {
					w_full = true,
					on_resize = function(size: { w: number, h: number })
						if size.h >= 1 and math.abs(headline_h:peek() - size.h) >= 1 then
							headline_h:set(size.h)
						end
					end,
					ds.ComposerHeadline {
						project = project,
						projects = where.projects,
						on_new_project = new_project,
						device = device,
						devices = where.devices,
						checkout = checkout,
						branch = branch,
						branches = where.branches,
						branches_empty = where.branches_empty,
					},
				}
			end, {
				w_full = true,
				pointer_events = "none",
				max_w = function(): number
					return prefs.conversation_width:get()
				end,
				enter = { opacity = { 0, 1 }, duration = 220, ease = "out(3)" },
				exit = { opacity = 0, duration = 140 },
			}),
		},
		ui.row {
			absolute = true,
			pointer_events = "none",
			left = 0,
			right = 0,
			top = function(): any
				return if new_chat() then "50%" else nil
			end,
			bottom = function(): any
				return if new_chat() then nil else FOOT
			end,
			px = require("@app/screens/chat/dock").SIDES,
			justify = "center",
			id = "chat-composer-dock",
			y = function(): number
				if not new_chat() then
					return place:get()
				end
				return new_at()
			end,
			ui.div {
				id = "chat-composer",
				hook = "chat.composer",
				provide = { session = session_id },
				w_full = true,
				pointer_events = "auto",
				max_w = ui.spring(
					ui.computed(function(): number
						return prefs.conversation_width:get()
					end),
					DOCK
				),

				on_file_hover = composer_zone.on_file_hover,
				on_file_drop = composer_zone.on_file_drop,
				drop_when = composer_zone.drop_when,
				on_drag_over = composer_zone.on_drag_over,
				on_drag_leave = composer_zone.on_drag_leave,
				on_hover = composer_zone.on_hover,
				on_drop = composer_zone.on_drop,
				ui.show(function(): boolean
					return not route.needs_project:get() and route.current:get().name ~= "plugin"
				end, composer()),
			},
		},
		DropOverlay { shown = shared.carrying, id = "chat-drop" },
		DropOverlay { shown = shared.carrying_session, id = "chat-drop-mention", label = ui.t("chat.composer.drop_to_mention") :: any },
	}
end

return Composer

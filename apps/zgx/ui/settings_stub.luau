local host = require("@app/screens/settings/host")

local M = {}

local calls = ui.state("settings_stub_calls", {} :: { string })
local voice = ui.state("settings_stub_voice", { cohere = "absent", supported = true } :: any)
local refuse = ui.state("settings_stub_refuse", false)

local function log(entry: string)
	calls:push(entry)
end

local function settled(value: any, word: string?): any
	local p = { done = true, value = if word then nil else value, error = if word then { message = word } else nil }
	function p.after(self: any, ok: ((any) -> ())?, bad: ((any) -> ())?)
		if word then
			if bad then
				bad({ message = word })
			end
		elseif ok then
			ok(value)
		end
	end
	return p
end

local function change(value: any): any
	if refuse:peek() then
		refuse:set(false)
		return settled(nil, "refused")
	end
	return settled(value)
end

local engine: { [string]: any } = {
	GetCommitCredit = { enabled = false },
	GetWorktreeSettings = {
		settings = { useCustomDirectory = false },
		defaultDirectory = "~/.zeronium/worktrees",
		effectiveDirectory = "~/.zeronium/worktrees",
	},
	GetTitleSettings = {},
	GetNativeSubagents = { switchable = { "claude-code" }, off = {} },
	GetCodeMode = { supported = { "codex", "muse" }, enabled = {} },
	GetZeroniumMcpOnly = { supported = { "claude-code", "codex", "pi" }, on = {} },
	GetZeroniumTools = {
		tools = {
			{ name = "show_visual", group = "chat", summary = "Show an interactive Luau visual (chart, table, dashboard, diagram, 2D canvas, 3D scene, or GPU shader) inline in this chat above your final reply; call before writing that reply and don't restate it there." },
			{ name = "show_image", group = "chat", summary = "Show an image file inline in this chat, above your final reply." },
			{ name = "ask_user", group = "chat", summary = "Ask the person one or more interactive questions in this chat's composer." },
			{ name = "create_chat", group = "chats", summary = "Delegate work to a child of your chat." },
			{ name = "run_command", group = "devices", summary = "Run a shell command on this device or on any other of the person's online devices." },
			{ name = "use_theme", group = "themes", summary = "Wear a theme." },
		},
		off = { "use_theme" },
	},
	GetBackgroundSettings = { keepRunningAfterQuit = true },
}
local banners = { desktop = true, background_only = true, agent_updates = true }

local answers: { [string]: (arg: any) -> any } = {
	["dictation.call"] = function(arg: any)
		local v = voice:peek()
		return settled(if arg.op == "status"
			then {
				supported = v.supported,
				models = {
					{ id = "parakeet-ultra-q8", name = "Parakeet Ultra", size = 740363168, memory = 1150000000, installed = true, present = true, marks = { "nvidia", "moondream" }, languages = table.create(25, "") },
					{ id = "cohere-transcribe-q5", name = "Cohere Transcribe", size = 1796963840, memory = 2800000000, installed = v.cohere == "installed", present = v.cohere ~= "absent", slow = true, marks = { "cohere" }, languages = table.create(14, "") },
				},
			}
			elseif arg.op == "inputs" then {}
			else nil)
	end,
	["account.photo_size"] = function()
		return settled({ w = 1200, h = 800 })
	end,
	["account.photo_file"] = function()
		return settled("assets/favicons/zeronium.png")
	end,
	["settings.engine"] = function(arg: any)
		local m = arg.method
		if string.sub(m, 1, 3) == "Set" then
			local r = change(nil)
			if r.error then
				return r
			end
			local get = if m == "SetZeroniumTool" then "GetZeroniumTools" else "Get" .. string.sub(m, 4)
			if m == "SetZeroniumMcpOnly" or m == "SetCodeMode" or m == "SetNativeSubagents" then
				log(`settings.engine:{m}:{arg.params.harness}:{arg.params.targetDeviceId or ""}`)
			end
			if m == "SetCommitCredit" then
				engine[get] = { enabled = arg.params.enabled }
			elseif m == "SetWorktreeSettings" then
				local w = table.clone(engine[get])
				w.settings = arg.params
				engine[get] = w
			elseif m == "SetTitleSettings" or m == "SetBackgroundSettings" then
				engine[get] = arg.params
			elseif m == "SetZeroniumMcpOnly" then
				local cur = engine[get]
				local on = table.clone(cur.on)
				local idx = table.find(on, arg.params.harness)
				if arg.params.enabled and not idx then
					table.insert(on, arg.params.harness)
				elseif not arg.params.enabled and idx then
					table.remove(on, idx)
				end
				engine[get] = { supported = cur.supported, on = on }
			elseif m == "SetZeroniumTool" then
				log(`settings.engine:{m}:{arg.params.name}:{arg.params.enabled}:{arg.params.targetDeviceId or ""}`)
				local cur = engine[get]
				local off = table.clone(cur.off)
				local idx = table.find(off, arg.params.name)
				if arg.params.enabled and idx then
					table.remove(off, idx)
				elseif not arg.params.enabled and not idx then
					table.insert(off, arg.params.name)
				end
				engine[get] = { tools = cur.tools, off = off }
			elseif m == "SetCodeMode" then
				local cur = engine[get]
				local enabled = table.clone(cur.enabled)
				local idx = table.find(enabled, arg.params.harness)
				if arg.params.enabled and not idx then
					table.insert(enabled, arg.params.harness)
				elseif not arg.params.enabled and idx then
					table.remove(enabled, idx)
				end
				engine[get] = { supported = cur.supported, enabled = enabled }
			end
			return settled(engine[get])
		end
		return settled(engine[m])
	end,
	["notifications.get"] = function()
		if refuse:peek() then
			refuse:set(false)
			return settled(nil, "failed")
		end
		return settled(table.clone(banners))
	end,
	["notifications.set"] = function(arg: any)
		local r = change(nil)
		if not r.error then
			for k, v in arg do
				banners[k] = v
			end
		end
		return r
	end,
	["agents.update"] = function()
		return settled(nil)
	end,
	["agents.set_update_policy"] = function()
		return settled(nil)
	end,
	["fonts.list"] = function()
		return settled({
			{ family = "Fira Code", mono = true },
			{ family = "Inter", mono = false },
			{ family = "JetBrains Mono", mono = true },
			{ family = "Noto Serif", mono = false },
		})
	end,
	["wallpaper.keep"] = function(arg: any)
		local name = string.match(arg.path, "[^/]+$") or arg.path
		return settled({ path = arg.path, name = name, w = 512, h = 512 })
	end,
}

local function detail(arg: any): string
	if type(arg) == "string" then
		return arg
	elseif type(arg) == "table" then
		return arg.id or arg.method or arg.name or arg.path or ""
	end
	return ""
end

local stub = host :: any
stub.call = function(name: string, arg: any?): any
	log(if detail(arg) ~= "" then `{name}:{detail(arg)}` else name)
	local answer = answers[name]
	return if answer then answer(arg) else settled(nil)
end
stub.invoke = function(name: string, arg: any?)
	log(if detail(arg) ~= "" then `{name}:{detail(arg)}` else name)
end
stub.open_files = function(_opts: any): any
	log("open_files")
	return settled({ { path = "assets/favicons/zeronium.png", name = "zeronium.png", size = 1, type = "image/png" } })
end

local agents = require("@account/agents")
local function agents_of(target: string?): any
	local name = if target then "Codex" else "Claude Code"
	local id = if target then "codex" else "claude-code"
	return {
		state = "ready",
		target = target,
		list = {
			{
				id = id,
				name = name,
				mark = if target then "openai" else "claude",
				installed = true,
				can_install = true,
				enabled = true,
				version = "1.0.0",
				installing = false,
				login = "idle",
				accounts = {},
			},
		},
	}
end
local agent_stub = agents :: any
agent_stub.load = function()
	log("agents.load")
	agents.now:set(agents_of(agents.now:peek().target))
end
agent_stub.target = function(device: string?)
	log(`agents.target:{device or ""}`)
	agents.now:set(agents_of(device))
end
local function set_login(id: string, login: string, account: any?)
	local now = table.clone(agents.now:peek())
	local list = {}
	for _, a in now.list do
		local one = table.clone(a)
		if one.id == id then
			one.login = login
			if account then
				one.accounts = { account }
			end
		end
		table.insert(list, one)
	end
	now.list = list
	agents.now:set(now)
end
agent_stub.add_key = function(id: string, provider: string, _key: string, name: string?): any
	log(if name then `agents.add_key:{id}:{provider}:{name}` else `agents.add_key:{id}:{provider}`)
	local p = {}
	function p.after(_self: any, ok: ((any) -> ())?, _bad: ((any) -> ())?)
		if ok then
			ok(nil)
		end
	end
	return p
end
agent_stub.sign_in_to = function(id: string, provider: string)
	log(`agents.sign_in_to:{id}:{provider}`)
end
agent_stub.sign_in = function(id: string)
	log(`agents.sign_in:{id}`)
	set_login(id, "code")
end
agent_stub.cancel = function(id: string)
	log(`agents.cancel:{id}`)
	set_login(id, "idle")
end
agent_stub.complete = function(id: string, code: string)
	log(`agents.complete:{id}:{code}`)
	set_login(id, "idle", { id = "acc_1", email = "ada@example.net", plan = "Max", session = 0.2, week = 0.4, active = true })
end

local sessions_stub = require("@account/sessions") :: any
sessions_stub.rename_device = function(id: string, name: string): any
	log(`sessions.rename_device:{id}:{name}`)
	return change(nil)
end

ui.command {
	id = "settings_stub.open_account",
	title = "Open Settings' old Account page",
	run = function()
		require("@app/screens/shell/route").settings("account")
	end,
}
local window_theme = ui.state("settings_stub_window_theme", {} :: { [string]: any })
ui.command {
	id = "settings_stub.read_theme",
	title = "Read the window's theme",
	run = function()
		local t = require("@ds/look").window_theme() or {}
		window_theme:set({
			accent = t.accent,
			keyword = t["zeronium.syntax.keyword"],
			body = t["font.size.md"],
			window = t["zeronium.window"],
			sans = t["font.sans"],
			mono = t["font.mono"],
			secondary = t["text.secondary"],
			tertiary = t["text.tertiary"],
			page_bg = t["zeronium.inset.bg"],
			page_edge = t["zeronium.inset.edge"],
			working_dot = t["zeronium.status.dot.working"],
			working = t["zeronium.status.working"],
			find = t["zeronium.editor.match"],
			file_token = t["zeronium.composer.token.file"],
			marker = t["zeronium.prose.marker"],
			link = require("@ds/look").accented_ink(nil)(),
			accented_ink = ui.theme.get("zeronium.accented.ink"),
			accent_ink = ui.theme.get("accent"),
		})
	end,
}
ui.command {
	id = "settings_stub.refuse_next",
	title = "Refuse the next change",
	run = function()
		refuse:set(true)
	end,
}

require("./registry_stub")

return M

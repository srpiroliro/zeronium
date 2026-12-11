-- Visual-audit fixture for bot projects: the panel's bot page (each section, a set-up
-- bot and a new one) and the New bot project dialog, with the host calls
-- (account/bots) answered from here, so `scripts/ui-snap.sh bots` can snapshot and
-- layout-check them headlessly.

ui.theme.strict("warn")
local ds = require("@ds")
ds.setup()

local sessions = require("@account/sessions")
local bots = require("@account/bots")
local mcp = require("@account/mcp")
local Bot = require("@app/screens/panel/bot")
local NewBot = require("@app/screens/shell/new_bot")

local dark = ui.shared("audit.dark", true)

local function ok(value: any): any
	return {
		after = function(_self: any, on_ok: ((any) -> ())?, _on_err: ((any) -> ())?)
			if on_ok then
				on_ok(value)
			end
		end,
	}
end

local MEMORY = table.concat({
	"# Memory",
	"",
	"- [Short replies](preferences.md) — prefers replies under 120 words",
	"- [Refund window](decisions.md) — 45 days since Nov 1",
	"- [Dana](people.md) — ops lead; approves refunds over $500",
	"",
}, "\n")

local function server(id: string, name: string, account: string?, status: string, attached: boolean): bots.Server
	return { id = id, name = name, agent_name = id, account = account, status = status, enabled = status ~= "disabled", attached = attached }
end

local SET_UP: bots.Profile = {
	space = "bot-acme",
	device = "dev-local",
	name = "Acme Support",
	kind = "bot",
	instructions = "# Acme Support\n\nYou answer customer email for Acme.\nKeep replies short and friendly; sign as \"Acme team\".\nCite knowledge/refunds.md for anything about refunds.\nNever promise delivery dates.\n",
	skills = {
		{ name = "refund-reply", description = "Drafts a refund answer that cites the policy." },
		{ name = "triage", description = "Sorts incoming tickets by urgency and topic." },
		{ name = "weekly-report", description = "Writes Friday's summary from the week's chats." },
	},
	knowledge = {
		{ path = "clients/acme-contacts.md", bytes = 1210, modified_ms = 1 },
		{ path = "faq.md", bytes = 6400, modified_ms = 1 },
		{ path = "pricing-2026.pdf", bytes = 348160, modified_ms = 1 },
		{ path = "refunds.md", bytes = 2048, modified_ms = 1 },
	},
	memory = {
		{ path = "MEMORY.md", bytes = 220, modified_ms = 1 },
		{ path = "decisions.md", bytes = 300, modified_ms = 1 },
		{ path = "people.md", bytes = 180, modified_ms = 1 },
		{ path = "preferences.md", bytes = 140, modified_ms = 1 },
	},
	memory_index = MEMORY,
	mcp = {
		server("gmail", "Gmail", "Work", "connected", true),
		server("slack", "Slack", "Acme", "connected", true),
		server("linear", "Linear", "Personal", "connected", false),
		server("notion", "Notion", nil, "needsAuth", false),
	},
}

local FRESH: bots.Profile = {
	space = "bot-new",
	device = "dev-local",
	name = "Research",
	kind = "bot",
	instructions = "# Research\n\nYou are the assistant for \"Research\".\n",
	skills = {},
	knowledge = {},
	memory = { { path = "MEMORY.md", bytes = 90, modified_ms = 1 } },
	memory_index = "# Memory\n\nOne line per note in this folder: `- [Title](note.md) — what it says`.\n",
	mcp = {
		server("gmail", "Gmail", "Work", "connected", false),
		server("slack", "Slack", "Acme", "connected", false),
	},
}

local LIBRARY = {
	skills = {
		{ name = "meeting-notes", description = "Turns a transcript into decisions and to-dos." },
		{ name = "summarize", description = "Summarizes long threads into five bullets." },
		{ name = "triage", description = "Sorts incoming tickets by urgency and topic." },
	},
}

local function profile_of(space: string): bots.Profile
	return if space == FRESH.space then FRESH else SET_UP
end

local b = bots :: any
b.profile = function(space: string, _device: string?, skill: string?): any
	local p = table.clone(profile_of(space))
	if skill then
		p.skill = { name = skill, description = "Sorts incoming tickets by urgency and topic.", body = "1. Read the ticket.\n2. Tag it urgent, normal or low.\n3. Name its topic.\n" }
	end
	return ok(p)
end
b.update = function(space: string): any
	return ok(profile_of(space))
end
b.create = function(): any
	return ok(SET_UP)
end
b.library = function(): any
	return ok(LIBRARY)
end
b.library_update = function(): any
	return ok(LIBRARY)
end
b.pick_files = function(): any
	return ok({})
end

local function project(p: bots.Profile): sessions.Project
	return { id = p.space, name = p.name, device = p.device, path = `/home/me/.zeronium/projects/{p.space}`, git = false, kind = "bot" }
end

sessions.now:set {
	state = "ready",
	here = "dev-local",
	devices = { { id = "dev-local", name = "This computer", platform = "linux", here = true, online = true } },
	projects = { project(SET_UP), project(FRESH) },
	chats = {},
	archived = {},
	places = { pinned = {}, sections = {} },
	places_ready = true,
}

mcp.now:set({
	loaded = true,
	storage = "local",
	presets = {},
	servers = {
		{ id = "gmail", name = "Gmail", transport = "http", args = {}, envKeys = {}, authKind = "oauth", headerKeys = {}, enabled = true, storage = "local", status = "connected", accountLabel = "Work", agentName = "gmail_work", scopes = {}, updatedAt = 1 },
		{ id = "slack", name = "Slack", transport = "http", args = {}, envKeys = {}, authKind = "oauth", headerKeys = {}, enabled = true, storage = "local", status = "connected", accountLabel = "Acme", agentName = "slack", scopes = {}, updatedAt = 1 },
		{ id = "linear", name = "Linear", transport = "http", args = {}, envKeys = {}, authKind = "oauth", headerKeys = {}, enabled = true, storage = "local", status = "connected", accountLabel = "Personal", agentName = "linear", scopes = {}, updatedAt = 1 },
	},
	requests = {},
} :: any)

local which = ui.state("bots_fixture_which", "set_up")

ui.command {
	id = "bots.fresh",
	title = "A bot just made",
	run = function()
		which:set("fresh")
	end,
}
ui.command {
	id = "bots.new",
	title = "New bot project",
	run = function()
		NewBot.open()
	end,
}

return ui.overlay {
	id = "bots-fixture",
	w_full = true,
	h_full = true,
	theme = function()
		return if dark:get() then "zeronium-dark" else "zeronium-light"
	end,
	bg = "$background",
	ui.scroll {
		w_full = true,
		h_full = true,
		ui.column {
			id = "panel-bot",
			w_full = true,
			px = "$space.4",
			py = "$space.5",
			ui.switch(function(): string
				return which:get()
			end, {
				set_up = Bot.Page { project = project(SET_UP) },
				fresh = Bot.Page { project = project(FRESH) },
			}),
		},
	},
	NewBot(),
	require("@ds/menu_at").Host {},
	ds.toast.Host {},
}

-- The composer's context panel with a chat's worth of MCP servers and skills.
-- States: ctx_dark, ctx_level ("normal" | "full" | "none"), ctx_card (the panel alone),
-- ctx_offset (list scroll), ctx_mode ("demand": servers via the zeronium CLI,
-- "direct": tools in context), ctx_answer ("ready" | "loading" | "failed").
ui.theme.strict("warn")
local ds = require("@ds")
local Composer = require("@ds/composer")
local ContextPanel = require("@ds/context_panel")
ds.setup()

local dark = ui.state("ctx_dark", ui.shared("audit.dark", true):peek() ~= false)
local level = ui.state("ctx_level", "normal")
local card = ui.state("ctx_card", false)
local mode = ui.state("ctx_mode", "demand")
local answer = ui.state("ctx_answer", "ready")

local LEVELS: { [string]: Composer.Usage } = {
	normal = { tokens = 408389, window = 1000000 },
	full = { tokens = 871200, window = 1000000 },
	none = { window = 200000 },
}
local usage = ui.computed(function(): Composer.Usage?
	return LEVELS[level:get()]
end)

ui.effect(function()
	ui.theme.follow_system(false)
	ui.theme.current:set(if dark:get() then "zeronium-dark" else "zeronium-light")
end)

local function servers(d: ContextPanel.Delivery): { ContextPanel.Server }
	return {
		{ id = "linear", name = "Linear", account = "Work", preset = "linear", source = "settings", state = "ready", delivery = d, tools = 23 },
		{ id = "seatbox", name = "Seatbox", source = "settings", state = "ready", delivery = d, tools = 19 },
		{ id = "sentry", name = "Sentry", preset = "sentry", source = "settings", state = "off", delivery = "none" },
		{ id = "linear-2", name = "Linear", account = "Personal", preset = "linear", source = "settings", state = "needsSignIn", delivery = "none" },
		{ id = "plugin:browser", name = "browser", source = "plugin", state = "ready", delivery = "inContext" },
	}
end

local SKILLS: { ContextPanel.Skill } = {
	{ name = "prior-art-research", scope = "project", source = ".agents/skills", description = "Investigate how other ADEs and open-source projects solve a problem before building it." },
	{ name = "upstream-sync", scope = "project", source = ".agents/skills", description = "Analyze, triage and selectively integrate upstream changes from zeronsh/zeron." },
	{ name = "release-notes", scope = "personal", source = "~/.claude/skills", description = "Draft release notes from merged pull requests since the last tag." },
	{ name = "seatbox", scope = "personal", source = "~/.claude/skills", description = "Drive isolated virtual desktops over Tailscale with project locking." },
	{ name = "git:commit", scope = "personal", source = "~/.claude/commands", description = "Write a commit message for the staged changes." },
	{ name = "pstack:code-review", scope = "plugin", source = "pstack", description = "Review the current diff for correctness bugs at a chosen effort level." },
	{ name = "pstack:simplify", scope = "plugin", source = "pstack", description = "Review changed code for reuse, simplification and efficiency." },
	{ name = "dataviz:charts", scope = "plugin", source = "dataviz", description = "Charts, dashboards and data visualizations that read as one system." },
}

local panel: ContextPanel.Props = {
	usage = function(): Composer.Usage?
		return usage:get()
	end,
	agent = function(): string?
		return "Claude Code · Opus 5.5"
	end,
	harness_name = function(): string?
		return "Claude Code"
	end,
	context = function(): ContextPanel.Context?
		if answer:get() ~= "ready" then
			return nil
		end
		local direct = mode:get() == "direct"
		return {
			harness = "claude-code",
			zeronium = if direct then "inContext" else "onDemand",
			servers = servers(if direct then "inContext" else "onDemand"),
			skills = SKILLS,
			harnessServersHidden = true,
		}
	end,
	loading = function(): boolean
		return answer:get() == "loading"
	end,
	error = function(): string?
		return if answer:get() == "failed" then "empire is offline" else nil
	end,
	on_load = function() end,
	on_manage_servers = function() end,
	max_h = 470,
	offset = ui.state("ctx_offset", 0),
}

local HARNESSES: { ds.Harness } = { { id = "claude", label = "Claude", mark = "claude" } }
local MODELS: { ds.Model } = { { value = "opus", label = "Opus 5.5", harness = "claude" } }

return ui.column {
	w_full = true,
	h_full = true,
	relative = true,
	overflow = "hidden",
	theme = function(): string
		return if dark:get() then "zeronium-dark" else "zeronium-light"
	end,
	bg = function(): any
		return ui.raw(if dark:get() then "#111113" else "#f4f4f5", "the fixture's backdrop")
	end,
	items = "center",
	justify = "end",
	require("@ds/menu_at").Host {},
	ui.show(function(): boolean
		return card:get()
	end, ui.column {
		id = "ctx-card-shot",
		p = "$space.6",
		absolute = true,
		top = 0,
		left = 0,
		right = 0,
		items = "center",
		ContextPanel.Card(panel),
	}),
	ui.column {
		id = "ctx-stage",
		w = 760,
		pb = "$space.6",
		ds.Composer {
			value = ui.state("ctx_draft", ""),
			expanded = true,
			access = ui.state("ctx_access", "full" :: string?),
			plan = ui.state("ctx_plan", false),
			model = ui.state("ctx_model", "opus" :: string?),
			effort = ui.state("ctx_effort", "high" :: string?),
			harnesses = HARNESSES,
			models = MODELS,
			project = ui.state("ctx_project", "zeronium" :: string?),
			projects = { { value = "zeronium", label = "zeronium", hue = "violet" } },
			branch = ui.state("ctx_branch", "zeronium/gentle-cedar" :: string?),
			branches = { { value = "zeronium/gentle-cedar", label = "zeronium/gentle-cedar" } },
			branch_fixed = function(): Composer.Fixed?
				return { device = "empire", project = "zeronium", hue = "violet", name = "zeronium/gentle-cedar", worktree = true }
			end,
			usage = function(): Composer.Usage?
				return usage:get()
			end,
			context_panel = panel,
		},
	},
}

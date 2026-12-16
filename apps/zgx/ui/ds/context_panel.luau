-- The composer's context panel: what this chat's agent carries in its context
-- window. How full it is, the MCP servers Zeronium gives it (and whether their
-- tools sit in context or are fetched on demand), and the skills its harness
-- found. Display only: the device that runs the chat answers (`GetChatContext`).
local locale = require("@self/locale")
local glass = require("@self/glass")
local progress = require("@self/progress")
local context_usage = require("@self/context_usage")
local Icon = require("@self/icon")
local SearchField = require("@self/search_field")
local Tile = require("@self/tile")
local Badge = require("@self/badge")
local FadeText = require("@self/fade_text")

export type Usage = context_usage.Usage

-- How tools reach the agent: every definition sent with each message, only
-- names until it asks (the `zeronium` CLI), or not at all.
export type Delivery = "inContext" | "onDemand" | "none"
export type ServerState = "ready" | "off" | "needsSignIn" | "error" | "notAttached"
export type Server = {
	id: string,
	name: string,
	account: string?,
	-- The preset it was made from (`linear`…), for its logo.
	preset: string?,
	source: ("settings" | "plugin")?,
	state: ServerState,
	delivery: Delivery,
	-- How many tools it offers, when the device has listed them.
	tools: number?,
}
export type SkillScope = "project" | "personal" | "plugin"
export type Skill = {
	name: string,
	description: string,
	scope: SkillScope,
	-- The folder it came from: `.agents/skills`, `~/.claude/skills`, a plugin's name.
	source: string,
}
-- `GetChatContext`'s answer.
export type Context = {
	harness: string,
	zeronium: Delivery,
	servers: { Server },
	skills: { Skill },
	harnessServersHidden: boolean?,
}

export type Props = {
	-- The composer fills this in from its own `usage` when it hosts the panel.
	usage: (() -> Usage?)?,
	-- "Claude Code · Opus 5.5": who reported the numbers.
	agent: (() -> string?)?,
	-- The harness's name, for the note about servers in its own settings.
	harness_name: (() -> string?)?,
	-- nil until the chat's device has answered.
	context: () -> Context?,
	loading: (() -> boolean)?,
	-- Why the chat's device couldn't answer.
	error: (() -> string?)?,
	-- Ask the chat's device again (the panel calls it when it opens, too).
	on_load: (() -> ())?,
	on_manage_servers: (() -> ())?,
	-- The height of the scrolling list of servers and skills.
	max_h: number?,
	-- The list's scroll position, when the caller wants to hold or set it.
	offset: State<number>?,
}

local W = 440
local SCOPES: { SkillScope } = { "project", "personal", "plugin" }
-- Presets with a logo in `assets/icons/mcp/` (as Settings → MCP).
local LOGOS: { [string]: boolean } = {
	linear = true,
	notion = true,
	sentry = true,
	atlassian = true,
	stripe = true,
	supabase = true,
	vercel = true,
	cloudflare = true,
	posthog = true,
}
local HUES = { "violet", "blue", "teal", "amber", "rose", "indigo", "emerald", "orange" }

local M = {}
M.W = W

local function percent(f: number): string
	return locale.s("ds.composer.context.percent", { n = math.floor(f * 100 + 0.5) })
end

local function tone(f: number): progress.Tone
	return if f >= 0.9 then "danger" elseif f >= 0.75 then "warning" else "accent"
end

local function caption(text: string | Message | () -> string, props: { [any]: any }?): Node
	local p: { [any]: any } = {
		text,
		literal = true,
		text_size = "$font.size.sm",
		line_height = "$font.line.sm",
		color = "$text.tertiary",
	}
	for k, v in props or {} do
		p[k] = v
	end
	return ui.text(p)
end

local function usage_of(props: Props): Usage?
	return if props.usage then props.usage() else nil
end

---------------------------------------------------------------- the meter

local function Meter(props: Props): Node
	local function fraction(): number?
		return context_usage.fraction(usage_of(props))
	end
	local function known(): boolean
		return fraction() ~= nil
	end
	local function u(): Usage
		return usage_of(props) or {}
	end
	return ui.column {
		id = "context-panel-meter",
		w_full = true,
		px = "$space.4",
		pt = "$space.4",
		pb = "$space.3",
		gap = "$space.2",
		shrink = 0,
		ui.row {
			w_full = true,
			items = "center",
			gap = "$space.2",
			ui.text {
				locale.t("ds.context_panel.title"),
				grow = 1,
				text_size = "$font.size.md",
				weight = "$font.weight.semibold",
				color = "$text.primary",
			},
			ui.show(function(): boolean
				return props.agent ~= nil and props.agent() ~= nil
			end, FadeText {
				function(): string
					return if props.agent then props.agent() or "" else ""
				end,
				max_w = 220,
				text_size = "$font.size.sm",
				color = "$text.tertiary",
			}),
		},
		ui.show(known, ui.column {
			w_full = true,
			gap = "$space.2",
			ui.row {
				w_full = true,
				items = "end",
				gap = "$space.2",
				ui.text {
					function(): string
						return percent(fraction() or 0)
					end,
					id = "context-panel-percent",
					tabular = true,
					text_size = "$font.size.xxl",
					line_height = "$font.line.xxl",
					weight = "$font.weight.semibold",
					color = function(): string
						local f = fraction() or 0
						return if f >= 0.75 then context_usage.ink(f) else "$text.primary"
					end,
				},
				ui.text {
					locale.t("ds.context_panel.used"),
					pb = ui.raw(3, "sits the words on the big number's baseline"),
					text_size = "$font.size.sm",
					color = "$text.secondary",
					grow = 1,
				},
				ui.text {
					function(): string
						local x = u()
						return locale.s("ds.context_panel.left", {
							n = context_usage.grouped(math.max((x.window or 0) - (x.tokens or 0), 0)),
							p = percent(1 - (fraction() or 0)),
						})
					end,
					id = "context-panel-left",
					pb = ui.raw(3, "sits the words on the big number's baseline"),
					tabular = true,
					text_size = "$font.size.sm",
					color = "$text.secondary",
				},
			},
			progress.ProgressBar {
				value = fraction,
				size = "regular",
				w_full = true,
				label = locale.t("ds.composer.context.heading"),
				tone = function(): progress.Tone
					return tone(fraction() or 0)
				end,
			},
			caption(function(): string
				local x = u()
				return locale.s("ds.context_panel.of", {
					used = context_usage.grouped(x.tokens or 0),
					window = context_usage.grouped(x.window or 0),
				})
			end, { id = "context-panel-of", tabular = true }),
		}),
		ui.show(function(): boolean
			return not known()
		end, caption(function(): string
			return (context_usage.lines(usage_of(props)))
		end)),
	}
end

---------------------------------------------------------------- section chrome

local function Section(props: {
	id: string,
	title: Message,
	count: () -> string,
	hint: Message | () -> string,
	[number]: Child,
}): Node
	local col: { [any]: any } = {
		id = props.id,
		w_full = true,
		gap = "$space.1",
		pt = "$space.3",
		pb = "$space.2",
		shrink = 0,
		ui.row {
			w_full = true,
			px = "$space.4",
			items = "center",
			gap = "$space.2",
			ui.text {
				props.title,
				grow = 1,
				text_size = "$font.size.xs",
				weight = "$font.weight.semibold",
				color = "$text.secondary",
				letter_spacing = 0.4,
			},
			ui.text {
				props.count,
				tabular = true,
				text_size = "$font.size.xs",
				color = "$text.tertiary",
			},
		},
		ui.div { px = "$space.4", pb = "$space.1", w_full = true, caption(props.hint, { wrap = true, w_full = true }) },
	}
	for _, c in ipairs(props :: any) do
		table.insert(col, c)
	end
	return ui.column(col)
end

local function row_frame(props: { [any]: any }): { [any]: any }
	props.w_full = true
	props.px = "$space.2"
	props.py = "$space.1"
	props.min_h = 44
	props.gap = "$space.3"
	props.items = "center"
	props.rounded = "$zeronium.menu.row_radius"
	return props
end

local function delivery_badge(d: () -> Delivery): Node
	return ui.div {
		shrink = 0,
		ui.show(function(): boolean
			return d() == "inContext"
		end, Badge.Badge {
			locale.t("ds.context_panel.in_context"),
			size = "sm",
			tone = "accent",
			tooltip = locale.t("ds.context_panel.in_context_tip"),
		}),
		ui.show(function(): boolean
			return d() == "onDemand"
		end, Badge.Badge {
			locale.t("ds.context_panel.on_demand"),
			size = "sm",
			tone = "neutral",
			tooltip = locale.t("ds.context_panel.on_demand_tip"),
		}),
	}
end

---------------------------------------------------------------- servers

local function logo(s: Server, builtin: boolean?): Node
	if builtin then
		return Tile { label = "Zeronium", hue = "violet", size = 28 }
	end
	if s.preset and LOGOS[s.preset] then
		return ui.column {
			w = 28,
			h = 28,
			shrink = 0,
			rounded = "$radius.md",
			items = "center",
			justify = "center",
			bg = "$zeronium.mark.bg",
			border = 1,
			border_color = "$zeronium.mark.border",
			ui.svg { src = `assets/icons/mcp/{s.preset}.svg`, w = 16, h = 16, shrink = 0 },
		}
	end
	local sum = 0
	for i = 1, #s.name do
		sum += string.byte(s.name, i)
	end
	return Tile { label = s.name, hue = HUES[sum % #HUES + 1], size = 28 }
end

local STATE_WORD: { [string]: string } = {
	off = "ds.context_panel.state.off",
	needsSignIn = "ds.context_panel.state.needs_sign_in",
	error = "ds.context_panel.state.error",
	notAttached = "ds.context_panel.state.not_attached",
}

function M.server_detail(s: Server, builtin: boolean?): string
	local bits: { string } = {}
	if builtin then
		table.insert(bits, locale.s("ds.context_panel.builtin"))
	elseif s.source == "plugin" then
		table.insert(bits, locale.s("ds.context_panel.from_plugin"))
	end
	if s.account and s.account ~= "" then
		table.insert(bits, s.account)
	end
	local word = STATE_WORD[s.state]
	if word then
		table.insert(bits, locale.s(word))
	elseif s.tools then
		table.insert(bits, locale.s(if s.tools == 1 then "ds.context_panel.tool" else "ds.context_panel.tools", { n = s.tools }))
	end
	return table.concat(bits, " · ")
end

local ServerRow = ui.component(function(props: { server: State<Server>, builtin: boolean? }): Node
	local server = props.server
	local function ready(): boolean
		return server:get().state == "ready"
	end
	return ui.row(row_frame {
		class = "context-panel-server",
		ui.div {
			shrink = 0,
			opacity = function(): number
				return if ready() then 1 else 0.5
			end,
			logo(server:peek(), props.builtin),
		},
		ui.column {
			grow = 1,
			min_w = 0,
			gap = "$zeronium.space.hair",
			FadeText {
				function(): string
					return server:get().name
				end,
				text_size = "$font.size.md",
				weight = "$font.weight.medium",
				color = function(): string
					return if ready() then "$text.primary" else "$text.secondary"
				end,
			},
			ui.text {
				function(): string
					return M.server_detail(server:get(), props.builtin)
				end,
				literal = true,
				tabular = true,
				truncate = true,
				text_size = "$font.size.sm",
				color = function(): string
					local st = server:get().state
					return if st == "needsSignIn" or st == "error" then "$zeronium.tone.warning.ink" else "$text.tertiary"
				end,
			},
		},
		delivery_badge(function(): Delivery
			return server:get().delivery
		end),
	})
end)

-- Zeronium's own tools, then every server the chat's device knows.
local function server_list(c: Context?): { Server }
	if not c then
		return {}
	end
	local out: { Server } = {}
	if c.zeronium ~= "none" then
		table.insert(out, { id = "\0zeronium", name = "Zeronium", state = "ready", delivery = c.zeronium })
	end
	for _, s in c.servers or {} do
		table.insert(out, s)
	end
	return out
end

function M.servers_hint(c: Context?): string
	local demand, direct = false, false
	for _, s in (if c then c.servers else nil) or {} do
		if s.state == "ready" and s.source ~= "plugin" then
			demand = demand or s.delivery == "onDemand"
			direct = direct or s.delivery == "inContext"
		end
	end
	if demand then
		return locale.s("ds.context_panel.servers_hint_demand")
	elseif direct then
		return locale.s("ds.context_panel.servers_hint_direct")
	elseif c and c.zeronium == "onDemand" then
		return locale.s("ds.context_panel.servers_hint_demand")
	end
	return locale.s("ds.context_panel.servers_hint_direct")
end

local function Servers(props: Props): Node
	local list = ui.computed(function(): { Server }
		return server_list(props.context())
	end)
	return Section {
		id = "context-panel-servers",
		title = locale.t("ds.context_panel.servers"),
		hint = function(): string
			return M.servers_hint(props.context())
		end,
		count = function(): string
			local ready, all = 0, 0
			for _, s in list:get() do
				if s.id ~= "\0zeronium" then
					all += 1
					if s.state == "ready" then
						ready += 1
					end
				end
			end
			return locale.s("ds.context_panel.servers_count", { ready = ready, all = all })
		end,
		ui.show(function(): boolean
			local c = props.context()
			return c ~= nil and #(c.servers or {}) == 0
		end, ui.div { px = "$space.4", pb = "$space.1", caption(locale.t("ds.context_panel.no_servers")) }),
		ui.each(list, function(s: Server, _i: State<number>, st: State<Server>): Node
			return ServerRow { server = st, builtin = s.id == "\0zeronium" }
		end, {
			key = function(s: Server): string
				return s.id
			end,
			w_full = true,
			px = "$space.2",
			gap = 0,
		}),
	}
end

---------------------------------------------------------------- skills

local function SkillRow(skill: State<Skill>): Node
	return ui.column {
		class = "context-panel-skill",
		w_full = true,
		px = "$space.2",
		py = "$space.1",
		min_h = 40,
		justify = "center",
		gap = "$zeronium.space.hair",
		FadeText {
			function(): string
				return skill:get().name
			end,
			font = "$font.mono",
			text_size = "$font.size.sm",
			weight = "$font.weight.medium",
			color = "$text.primary",
		},
		ui.text {
			function(): string
				local s = skill:get()
				return if s.description ~= "" then s.description else locale.s("ds.context_panel.no_description")
			end,
			literal = true,
			truncate = true,
			text_size = "$font.size.sm",
			color = "$text.tertiary",
		},
	}
end

local function matches(s: Skill, q: string): boolean
	if q == "" then
		return true
	end
	q = string.lower(q)
	return string.find(string.lower(s.name), q, 1, true) ~= nil or string.find(string.lower(s.description), q, 1, true) ~= nil
end

type Group = { key: string, scope: SkillScope, source: string, skills: { Skill } }

-- Skills by where they live (project, personal, plugins), a group per folder.
function M.skill_groups(skills: { Skill }, q: string): { Group }
	local out: { Group } = {}
	local by: { [string]: Group } = {}
	for _, scope in SCOPES do
		for _, s in skills do
			if s.scope == scope and matches(s, q) then
				local key = `{scope}\0{s.source}`
				local g = by[key]
				if not g then
					g = { key = key, scope = scope, source = s.source, skills = {} }
					by[key] = g
					table.insert(out, g)
				end
				table.insert(g.skills, s)
			end
		end
	end
	return out
end

local function Skills(props: Props, query: State<string>): Node
	local all = ui.computed(function(): { Skill }
		local c = props.context()
		return if c then c.skills or {} else {}
	end)
	local groups = ui.computed(function(): { Group }
		return M.skill_groups(all:get(), query:get())
	end)
	local function shown(): number
		local n = 0
		for _, g in groups:get() do
			n += #g.skills
		end
		return n
	end
	return Section {
		id = "context-panel-skills",
		title = locale.t("ds.context_panel.skills"),
		hint = locale.t("ds.context_panel.skills_hint"),
		count = function(): string
			return locale.s("ds.context_panel.skills_count", { n = #all:get() })
		end,
		ui.show(function(): boolean
			return #all:get() > 6
		end, ui.div {
			w_full = true,
			px = "$space.4",
			pt = "$space.1",
			pb = "$space.1",
			SearchField {
				value = query,
				placeholder = locale.t("ds.context_panel.search_skills"),
				size = "sm",
				w_full = true,
				results = shown,
			},
		}),
		ui.show(function(): boolean
			return props.context() ~= nil and #all:get() == 0
		end, ui.div { px = "$space.4", py = "$space.1", caption(locale.t("ds.context_panel.no_skills")) }),
		ui.show(function(): boolean
			return #all:get() > 0 and shown() == 0
		end, ui.div {
			px = "$space.4",
			py = "$space.2",
			caption(function(): string
				return locale.s("ds.context_panel.no_match", { q = query:get() })
			end),
		}),
		ui.each(groups, function(_g: Group, _i: State<number>, g: State<Group>): Node
			local list = ui.computed(function(): { Skill }
				return g:get().skills
			end)
			return ui.column {
				class = "context-panel-skill-group",
				w_full = true,
				gap = 0,
				ui.row {
					w_full = true,
					px = "$space.4",
					pt = "$space.2",
					pb = "$space.1",
					gap = "$space.2",
					items = "center",
					ui.text {
						function(): string
							return locale.s(`ds.context_panel.scope.{g:get().scope}`)
						end,
						shrink = 0,
						text_size = "$font.size.xs",
						weight = "$font.weight.medium",
						color = "$text.secondary",
					},
					FadeText {
						function(): string
							return g:get().source
						end,
						font = "$font.mono",
						grow = 1,
						text_size = "$font.size.xs",
						color = "$text.tertiary",
					},
				},
				ui.each(list, function(_s: Skill, _j: State<number>, s: State<Skill>): Node
					return SkillRow(s)
				end, {
					key = function(s: Skill): string
						return s.name
					end,
					w_full = true,
					px = "$space.2",
					gap = 0,
				}),
			}
		end, {
			key = function(g: Group): string
				return g.key
			end,
			w_full = true,
			gap = 0,
		}),
	}
end

---------------------------------------------------------------- waiting / failed

local function Waiting(props: Props): Node
	return ui.column {
		id = "context-panel-waiting",
		w_full = true,
		px = "$space.4",
		py = "$space.4",
		gap = "$space.2",
		ui.show(function(): boolean
			return props.error == nil or props.error() == nil
		end, caption(locale.t("ds.context_panel.loading"))),
		ui.show(function(): boolean
			return props.error ~= nil and props.error() ~= nil
		end, ui.column {
			w_full = true,
			gap = "$space.2",
			ui.text {
				locale.t("ds.context_panel.failed"),
				text_size = "$font.size.sm",
				weight = "$font.weight.medium",
				color = "$text.primary",
			},
			caption(function(): string
				return if props.error then props.error() or "" else ""
			end, { wrap = true, w_full = true }),
			ui.row {
				id = "context-panel-retry",
				self = "start",
				h = 26,
				px = "$space.3",
				items = "center",
				rounded = "$radius.md",
				border = 1,
				border_color = "$border",
				cursor = "pointer",
				hover = { bg = "$hover" },
				role = "button",
				label = locale.t("ds.context_panel.retry"),
				on_click = function()
					if props.on_load then
						props.on_load()
					end
				end,
				ui.text { locale.t("ds.context_panel.retry"), text_size = "$font.size.sm", weight = "$font.weight.medium", color = "$text.primary" },
			},
		}),
	}
end

---------------------------------------------------------------- footer

local function Footer(props: Props): Node
	local function hidden(): boolean
		local c = props.context()
		return c ~= nil and c.harnessServersHidden == true
	end
	return ui.row {
		id = "context-panel-footer",
		w_full = true,
		shrink = 0,
		min_h = 40,
		pl = "$space.4",
		pr = "$space.2",
		py = "$space.1",
		gap = "$space.2",
		items = "center",
		ui.row {
			grow = 1,
			min_w = 0,
			gap = "$space.2",
			items = "center",
			ui.show(hidden, ui.div { shrink = 0, color = "$text.tertiary", Icon { name = "info-circle", size = 14 } }),
			ui.show(hidden, ui.text {
				function(): string
					local name = if props.harness_name then props.harness_name() else nil
					return locale.s("ds.context_panel.harness_servers", { agent = name or locale.s("ds.context_panel.the_agent") })
				end,
				id = "context-panel-hidden-note",
				grow = 1,
				min_w = 0,
				wrap = true,
				text_size = "$font.size.xs",
				line_height = "$font.line.xs",
				color = "$text.tertiary",
			}),
		},
		if props.on_manage_servers
			then ui.row {
				id = "context-panel-manage",
				shrink = 0,
				h = 24,
				px = "$space.2",
				items = "center",
				rounded = "$radius.md",
				cursor = "pointer",
				hover = { bg = "$hover" },
				role = "button",
				label = locale.t("ds.context_panel.manage"),
				on_click = props.on_manage_servers,
				ui.text { locale.t("ds.context_panel.manage"), text_size = "$font.size.sm", weight = "$font.weight.medium", color = "$text.secondary" },
			}
			else nil,
	}
end

---------------------------------------------------------------- the panel

M.Body = ui.component(function(props: Props): Node
	local query = ui.use_state("")
	-- Ask the chat's device each time the panel opens: servers and skills change.
	local load = props.on_load
	if load then
		ui.after(0, load)
	end
	return ui.column {
		id = "context-panel",
		w = W,
		gap = 0,
		Meter(props),
		ui.div { h = 1, w_full = true, shrink = 0, bg = "$border.subtle" },
		-- A steady height: the panel doesn't jump as the skill filter narrows the list.
		ui.scroll {
			w_full = true,
			h = props.max_h or 420,
			overscroll = "contain",
			fade = { 12, 16 },
			fade_overflow = true,
			offset = props.offset,
			ui.column {
				w_full = true,
				gap = 0,
				ui.show(function(): boolean
					return props.context() == nil
				end, Waiting(props)),
				ui.show(function(): boolean
					return props.context() ~= nil
				end, ui.column {
					w_full = true,
					gap = 0,
					Servers(props),
					ui.div { h = 1, mx = "$space.4", shrink = 0, bg = "$border.subtle" },
					Skills(props, query),
				}),
			},
		},
		ui.div { h = 1, w_full = true, shrink = 0, bg = "$border.subtle" },
		Footer(props),
	}
end)

-- The panel as a standalone surface (fixtures, and anywhere it isn't a popover).
function M.Card(props: Props): Node
	return ui.column(glass.style({ w = W, p = 0, gap = 0, overflow = "hidden", M.Body(props) }, "menu"))
end

-- Anchored to the composer's context ring.
function M.Popover(props: Props & { open: State<boolean>, anchor: Node, placement: any? }): Node
	return ui.popover(glass.style({
		open = props.open,
		anchor = props.anchor,
		label = locale.t("ds.context_panel.title"),
		placement = props.placement or { side = "top", align = "end", offset = 8 },
		w = W,
		p = 0,
		gap = 0,
		overflow = "hidden",
		build = function(): Node
			return M.Body(props)
		end,
	}, "menu"))
end

return M

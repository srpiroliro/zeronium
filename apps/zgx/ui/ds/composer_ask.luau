local Icon = require("@self/icon")
local IconButton = require("@self/icon_button").IconButton
local Badge = require("@self/badge").Badge
local control = require("@self/control")
local SelectionMenu = require("@self/selection_menu")
local locale = require("@self/locale")
local Button = require("@self/button")
local TextField = require("@self/text_field")

local M = {}

export type Option = { value: string, label: string, detail: string? }
export type Question = {
	header: string?,
	text: string,
	options: { Option },
	multi: boolean?,
	prefill: string?,
	page: number?,
	pages: number?,
}
export type QuestionProps = {
	question: Question,
	chosen: State<{ [string]: boolean }>,
	custom_active: (() -> boolean)?,
	on_pick: ((value: string) -> ())?,
	on_submit: (() -> ())?,
	on_close: (() -> ())?,
	closes_on_escape: (() -> boolean)?,
}

export type Approval = {
	title: string,
	command: string?,
	cwd: string?,
	detail: string?,
}
export type ApprovalProps = { approval: Approval }

export type SecretField = { name: string, label: string, placeholder: string?, visible: boolean?, optional: boolean? }
export type Secret = {
	label: string,
	reason: string,
	url: string?,
	lifetime: "temporary" | "forever",
	fields: { SecretField },
}
export type SecretProps = {
	secret: Secret,
	-- Calls `done` with nil once saved, or with the reason it wasn't.
	on_save: ((values: { [string]: string }, done: (err: string?) -> ()) -> ())?,
	on_decline: (() -> ())?,
	on_open_url: ((url: string) -> ())?,
}

local function head(kind: string | () -> string, page: string?, on_close: (() -> ())?, close_hint: (() -> string)?): Node
	return ui.row {
		h = 28,
		items = "center",
		gap = "$space.2",
		ui.text {
			function(): string
				return string.upper(if type(kind) == "function" then kind() else kind)
			end,
			text_size = "$font.size.xs",
			line_height = "$font.line.xs",
			weight = "$font.weight.medium",
			letter_spacing = 0.6,
			color = "$text.tertiary",
		},
		if page then Badge { page, size = "sm", tabular = true } else nil,
		ui.div { grow = 1 },
		if on_close
			then IconButton {
				icon = "close",
				label = locale.t("ds.composer_ask.close"),
				tooltip = if close_hint then close_hint() else locale.s("ds.composer_ask.close"),
				size = "sm",
				tone = "quiet",
				mr = ui.raw(-4, "the ×'s glyph sits on the text's edge, its box past it"),
				on_click = on_close,
			}
			else nil,
	}
end

local function key(n: number): Node
	return ui.div {
		w = "$zeronium.composer.option.key",
		h = "$zeronium.composer.option.key",
		shrink = 0,
		items = "center",
		justify = "center",
		rounded = "$zeronium.composer.option.key_radius",
		bg = "$zeronium.secondary.bg",
		ui.text {
			tostring(n),
			text_size = "$font.size.xs",
			weight = "$font.weight.medium",
			tabular = true,
			color = "$text.secondary",
		},
	}
end

M.Question = ui.component(function(props: QuestionProps): Node
	local q = props.question
	local chosen = props.chosen
	local function picked(v: string): boolean
		if not q.multi and props.custom_active and props.custom_active() then
			return false
		end
		return chosen:get()[v] == true
	end
	local rows: { Node } = {}
	for i, o in q.options do
		local function on(): boolean
			return picked(o.value)
		end
		table.insert(
			rows,
			ui.row {
				mx = ui.raw(-8, "the row's wash hangs a step past the text's edge"),
				pl = "$space.2",
				pr = "$space.2",
				py = "$zeronium.space.tight",
				gap = "$zeronium.space.snug",
				items = "center",
				rounded = "$zeronium.composer.option.radius",
				role = if q.multi then "checkbox" else "radio",
				checked = on,
				label = o.label,
				focusable = true,
				cursor = "pointer",
				bg = "#00000000",
				border = 1,
				border_over = true,
				border_color = function()
					return if on() then "$zeronium.composer.option.ring" else "#00000000"
				end,
				hover = { bg = "$hover" },
				active = { bg = "$pressed" },
				focus = control.ring,
				on_click = function()
					if props.on_pick then
						props.on_pick(o.value)
					end
				end,
				on_key = function(e)
					if e.key == " " then
						if props.on_pick then
							props.on_pick(o.value)
						end
						return true
					end
					if e.key == "Enter" then
						if q.multi and props.on_submit then
							if not picked(o.value) and props.on_pick then
								props.on_pick(o.value)
							end
							props.on_submit()
						elseif props.on_pick then
							props.on_pick(o.value)
						end
						return true
					end
					return false
				end,
				if i <= 9 then key(i) else ui.div { w = "$zeronium.composer.option.key", shrink = 0 },
				ui.column {
					grow = 1,
					min_w = 0,
					gap = 0,
					ui.text {
						o.label,
						literal = true,
						wrap = true,
						text_size = "$font.size.md",
						line_height = "$font.line.md",
						weight = "$font.weight.medium",
						color = "$text.primary",
					},
					if o.detail
						then ui.text {
							o.detail,
							literal = true,
							wrap = true,
							text_size = "$font.size.sm",
							line_height = "$font.line.sm",
							color = "$text.tertiary",
						}
						else nil,
				},
				ui.div {
					w = 14,
					shrink = 0,
					items = "center",
					color = "$accent",
					ui.show(on, Icon { name = "check", size = 14 }),
				},
			}
		)
	end
	local page = if q.pages and q.pages > 1 then `{q.page or 1}/{q.pages}` else nil
	return ui.column {
		hook = false,
		w_full = true,
		px = "$space.4",
		pt = "$space.2",
		gap = "$space.1",
		head(q.header or function(): string
			return locale.s("ds.composer_ask.question")
		end, page, props.on_close, if props.closes_on_escape
			then function()
				return locale.s(if (props.closes_on_escape :: () -> boolean)() then "ds.composer_ask.close_esc" else "ds.composer_ask.close")
			end
			else nil),
		ui.column {
			pb = "$space.2",
			gap = "$zeronium.space.hair",
			ui.text {
				q.text,
				literal = true,
				wrap = true,
				text_size = "$font.size.lg",
				line_height = "$font.line.lg",
				weight = "$font.weight.medium",
				color = "$text.primary",
			},
			if q.multi
				then ui.text { locale.t("ds.composer_ask.multi"), text_size = "$font.size.sm", line_height = "$font.line.sm", color = "$text.tertiary" }
				else nil,
		},
		if #rows > 0
			then ui.column { w_full = true, gap = "$zeronium.space.hair", role = if q.multi then "group" else "radiogroup", label = q.text, table.unpack(rows) }
			else nil,
	}
end)

M.Approval = ui.component(function(props: ApprovalProps): Node
	local a = props.approval
	return ui.column {
		hook = false,
		w_full = true,
		px = "$space.4",
		pt = "$space.2",
		gap = "$space.1",
		head(function(): string
			return locale.s("ds.composer_ask.approval")
		end, nil, nil, nil),
		ui.column {
			pb = "$space.2",
			gap = "$space.2",
			ui.text {
				a.title,
				literal = true,
				wrap = true,
				text_size = "$font.size.lg",
				line_height = "$font.line.lg",
				weight = "$font.weight.medium",
				color = "$text.primary",
			},
			if a.command
				then ui.column {
					w_full = true,
					px = "$space.3",
					py = "$space.2",
					rounded = "$zeronium.composer.chip.radius",
					bg = "$zeronium.code.wash",
					border = 1,
					border_color = "$zeronium.prose.code.edge",
					SelectionMenu { w_full = true, ui.text {
						a.command,
						literal = true,
						wrap = true,
						font = "$font.mono",
						text_size = "$zeronium.prose.code.size",
						line_height = "$zeronium.prose.code.line",
						color = "$text.primary",
					} },
				}
				else nil,
			ui.row {
				gap = "$space.2",
				items = "center",
				if a.cwd
					then ui.text { a.cwd, literal = true, truncate = true, shrink = 1, min_w = 0, font = "$font.mono", text_size = "$font.size.xs", color = "$text.tertiary" }
					else nil,
				if a.detail
					then ui.text { a.detail, literal = true, wrap = true, grow = 1, min_w = 0, text_size = "$font.size.sm", line_height = "$font.line.sm", color = "$text.secondary" }
					else nil,
			},
		},
	}
end)

-- A `request_secret` card: one input per value, masked unless the agent marked it visible.
-- The values go straight to the chat's device by the holder's `on_save`, never as an answer.
M.Secret = ui.component(function(props: SecretProps): Node
	local s = props.secret
	local values: { State<string> } = {}
	for _ in s.fields do
		table.insert(values, ui.use_state(""))
	end
	local saving = ui.use_state(false)
	local failure = ui.use_state(nil :: string?)
	local function ready(): boolean
		local any = false
		for i, f in s.fields do
			local filled = string.find(values[i]:get(), "%S") ~= nil
			if filled then
				any = true
			elseif not f.optional then
				return false
			end
		end
		return any and not saving:get()
	end
	local function save()
		if not ready() or not props.on_save then
			return
		end
		local out: { [string]: string } = {}
		for i, f in s.fields do
			local v = values[i]:peek()
			if string.find(v, "%S") then
				out[f.name] = v
			end
		end
		saving:set(true)
		failure:set(nil)
		props.on_save(out, function(err: string?)
			saving:set(false)
			if err then
				failure:set(err)
			else
				for _, v in values do
					v:set("")
				end
			end
		end)
	end
	local inputs: { Node } = {}
	for i, f in s.fields do
		table.insert(
			inputs,
			TextField {
				value = values[i],
				label = if f.optional then locale.t("ds.composer_ask.secret_optional", { label = f.label }) else f.label,
				placeholder = f.placeholder,
				password = not f.visible,
				size = "sm",
				w_full = true,
				autofocus = i == 1,
				on_key = function(e: any): boolean?
					if e.key == "Enter" and not e.shift then
						save()
						return true
					end
					return false
				end,
			}
		)
	end
	return ui.column {
		hook = false,
		w_full = true,
		px = "$space.4",
		pt = "$space.2",
		pb = "$space.3",
		gap = "$space.1",
		head(function(): string
			return locale.s("ds.composer_ask.secret")
		end, nil, props.on_decline, nil),
		ui.column {
			pb = "$space.2",
			gap = "$zeronium.space.hair",
			ui.text {
				s.label,
				literal = true,
				wrap = true,
				text_size = "$font.size.lg",
				line_height = "$font.line.lg",
				weight = "$font.weight.medium",
				color = "$text.primary",
			},
			ui.text {
				s.reason,
				literal = true,
				wrap = true,
				text_size = "$font.size.sm",
				line_height = "$font.line.sm",
				color = "$text.secondary",
			},
		},
		if s.url
			then ui.row {
				pb = "$space.2",
				Button {
					size = "sm",
					tone = "secondary",
					label = locale.t("ds.composer_ask.secret_open", { url = s.url }),
					on_click = function()
						if props.on_open_url then
							props.on_open_url(s.url :: string)
						end
					end,
					Icon { name = "arrow-up-right", size = 12 },
					ui.text { locale.t("ds.composer_ask.secret_open_link") },
				},
			}
			else nil,
		ui.column { w_full = true, gap = "$space.2", table.unpack(inputs) },
		ui.row {
			pt = "$space.2",
			gap = "$space.2",
			items = "center",
			ui.column {
				grow = 1,
				min_w = 0,
				gap = 0,
				ui.row {
					gap = "$space.1",
					items = "center",
					color = "$text.tertiary",
					Icon { name = "shield-check", size = 12 },
					ui.text {
						locale.t("ds.composer_ask.secret_private"),
						wrap = true,
						shrink = 1,
						min_w = 0,
						text_size = "$font.size.xs",
						line_height = "$font.line.xs",
						color = "$text.tertiary",
					},
				},
				ui.text {
					locale.t(if s.lifetime == "forever" then "ds.composer_ask.secret_forever" else "ds.composer_ask.secret_temporary"),
					wrap = true,
					text_size = "$font.size.xs",
					line_height = "$font.line.xs",
					color = "$text.tertiary",
				},
			},
			Button { locale.t("ds.composer_ask.secret_decline"), size = "sm", tone = "ghost", on_click = props.on_decline },
			Button {
				size = "sm",
				shape = "pill",
				label = locale.t("ds.composer_ask.secret_save"),
				busy = saving,
				disabled = function(): boolean
					return not ready()
				end,
				on_click = save,
				ui.text { locale.t("ds.composer_ask.secret_save") },
			},
		},
		ui.show(function(): boolean
			return failure:get() ~= nil
		end, ui.text {
			function(): string
				return failure:get() or ""
			end,
			literal = true,
			wrap = true,
			pt = "$space.1",
			text_size = "$font.size.sm",
			line_height = "$font.line.sm",
			color = "$zeronium.destructive.text",
		}),
	}
end)

return M

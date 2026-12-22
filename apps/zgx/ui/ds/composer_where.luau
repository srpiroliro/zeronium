-- Where a new chat works, as choices: its device, its project and its checkout. The composer's toolbar and a new chat's headline pick from the same lists.

local Dropdown = require("@self/dropdown")
local Icon = require("@self/icon")
local FadeText = require("@self/fade_text")
local Tile = require("@self/tile")
local Menu = require("@self/menu")
local locale = require("@self/locale")

local M = {}

export type Choice = Dropdown.Item
export type Device = {
	value: string,
	label: string,
	you: boolean?,
	offline: boolean?,
	description: string?,
	disabled: boolean?,
}
export type Project = {
	value: string,
	label: string,
	hue: string?,
	-- What draws the project's tile as the sidebar does: the key of its pattern, and the project it is.
	seed: string?,
	project: string?,
	src: string?,
	emoji: string?,
	warn: boolean?,
	disabled: boolean?,
	description: string?,
	plain: boolean?,
	-- Another device's project: its device's name at the row's end, listed only once a search finds it.
	tag: string?,
	when_searched: boolean?,
}
export type Devices = { Device } | State<{ Device }> | () -> { Device }
export type Projects = { Project } | State<{ Project }> | () -> { Project }

M.NO_PROJECT = "none"

function M.worded(t: { [string]: any }, words: { [string]: string }): any
	local out = table.clone(t)
	for field, key in words do
		out[field] = locale.s(key)
	end
	return out
end

function M.list_of(given: any): any
	if type(given) == "function" then
		local call: () -> any = given
		return call()
	elseif type(given) == "userdata" then
		local state: State<any> = given
		return state:get()
	end
	return given or {}
end

function M.checkouts(): { Choice }
	return {
		M.worded({ value = "local", icon = "folder" }, {
			label = "ds.composer.checkout.local",
			description = "ds.composer.checkout.local_hint",
		}),
		M.worded({ value = "worktree", icon = "worktree" }, {
			label = "ds.composer.checkout.worktree",
			description = "ds.composer.checkout.worktree_hint",
		}),
	}
end

function M.choice_mark(current: () -> Choice, ink: string?): Node
	return ui.presence(function(): string
		local c = current()
		return if c.hue or c.src or c.emoji then "tile" else "icon"
	end, function(kind: string): Node
		if kind == "tile" then
			return Tile {
				label = function(): string?
					return current().label
				end,
				hue = function(): string?
					return current().hue
				end,
				seed = function(): string?
					return (current() :: any).seed
				end,
				src = function(): string?
					return current().src
				end,
				emoji = function(): string?
					return current().emoji
				end,
				project = function(): string?
					return (current() :: any).project
				end,
				size = 18,
			}
		end
		return Menu.glyph(function(): Icon.Name
			return current().icon or "monitor"
		end, ink)
	end)
end

function M.chosen_of(
	value: State<string?>,
	choices: { Choice } | () -> { Choice },
	fallback: number | () -> number,
	unlisted: ({ Choice } | () -> { Choice })?
): () -> Choice
	local current_state = ui.computed(function(): Choice
		local v = value:get()
		local listed = M.list_of(choices) :: { Choice }
		for _, c in listed do
			if c.value == v then
				return c
			end
		end
		if unlisted then
			for _, c in M.list_of(unlisted) :: { Choice } do
				if c.value == v then
					return c
				end
			end
		end
		local at: number = if type(fallback) == "function" then fallback() else fallback
		return listed[at] or listed[1] or { value = "", label = "" }
	end)
	return function(): Choice
		return current_state:get()
	end
end

-- A menu row that opens a list of its own to the side: the device, the project or the checkout.
function M.submenu(
	corridor: Menu.Corridor,
	label: Message,
	value: State<string?>,
	choices: { Choice } | () -> { Choice },
	fallback: number | () -> number,
	search: string?,
	actions: { Dropdown.Action }?,
	unlisted: ({ Choice } | () -> { Choice })?,
	on_choose: ((v: string) -> ())?
): Node
	local current = M.chosen_of(value, choices, fallback, unlisted)
	return Dropdown {
		corridor = corridor,
		on_choose = on_choose,
		value = value,
		items = choices,
		actions = actions,
		label = label :: any,
		search = search or false,
		width = 260,
		submenu = true,
		placement = { side = "right", align = "start", offset = 7 },
		trigger = function(menu: Dropdown.Menu): Node
			return ui.menu_item(Menu.look {
				label = label,
				bg = function()
					return if menu.open:get() then "$hover" else "#00000000"
				end,
				on_mount = menu.on_mount,
				on_click = menu.on_click,
				on_hover = menu.on_hover,
				on_pointer_move = menu.on_pointer_move,
				M.choice_mark(current),
				FadeText {
					function()
						return current().label
					end,
					text_size = "$font.size.md",
					color = "$text.primary",
					grow = 1,
				},
				ui.show(function()
					return current().warn == true
				end, ui.div {
					self = "center",
					shrink = 0,
					color = "$warning",
					Icon { name = "wifi-off", size = 12 },
				}),
				Menu.chevron(),
			})
		end,
	}
end

function M.device_choices(devices: Devices): () -> { Choice }
	local choices_state = ui.computed(function(): { Choice }
		local out: { Choice } = {}
		for _, d in M.list_of(devices) :: { Device } do
			table.insert(out, {
				value = d.value,
				label = d.label,
				icon = "monitor",
				tag = if d.you then locale.s("ds.composer.device.you") else nil,
				warn = d.offline,
				description = d.description,
				disabled = d.disabled,
			})
		end
		return out
	end)
	return function(): { Choice }
		return choices_state:get()
	end
end

function M.project_choices(projects: Projects): () -> { Choice }
	local choices_state = ui.computed(function(): { Choice }
		local out: { Choice } = {}
		for _, p in M.list_of(projects) :: { Project } do
			local icon: Icon.Name? = if p.hue or p.src or p.emoji then nil else "folder"
			table.insert(out, {
				value = p.value,
				label = p.label,
				hue = p.hue,
				seed = p.seed,
				project = p.project,
				src = p.src,
				emoji = p.emoji,
				icon = icon,
				warn = p.warn,
				disabled = p.disabled,
				description = p.description,
				tag = p.tag,
				when_searched = p.when_searched,
			})
		end
		return out
	end)
	return function(): { Choice }
		return choices_state:get()
	end
end

function M.project_actions(project: State<string?>, on_new_project: (() -> ())?): { Dropdown.Action }
	return {
		M.worded({
			icon = "close",
			on_click = function()
				project:set(M.NO_PROJECT)
			end,
		}, { label = "ds.composer.project.none_action" }),
		M.worded({ icon = "plus", on_click = on_new_project }, { label = "ds.composer.project.new" }),
	}
end

function M.no_project(): { Choice }
	return { M.worded({ value = M.NO_PROJECT, icon = "folder" }, { label = "ds.composer.project.none" }) }
end

-- Whether the chosen project is a plain folder, with no git: it has no checkout and no branches.
function M.plain(project: State<string?>?, projects: Projects?): boolean
	if not project or not projects then
		return false
	end
	local v = project:get()
	for _, pr in M.list_of(projects) :: { Project } do
		if pr.value == v then
			return pr.plain == true
		end
	end
	return false
end

return M

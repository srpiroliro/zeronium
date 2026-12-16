-- A new chat's headline over the composer: what to build, in which project (its name opens the project menu), and, on a quieter line under it, the device and the checkout the chat runs in. With no project it asks what to work on and offers a project on that line.

local Dropdown = require("@self/dropdown")
local Icon = require("@self/icon")
local FadeText = require("@self/fade_text")
local Tile = require("@self/tile")
local Menu = require("@self/menu")
local locale = require("@self/locale")
local where = require("@self/composer_where")

export type Props = {
	project: State<string?>,
	projects: where.Projects,
	on_new_project: (() -> ())?,
	device: State<string?>?,
	devices: where.Devices?,
	checkout: State<string?>?,
	branch: State<string?>?,
	branches: ({ Dropdown.Item } | State<{ Dropdown.Item }> | () -> { Dropdown.Item })?,
	branches_empty: ((query: string) -> Dropdown.Empty)?,
	id: string?,
}

local SIZE, LINE = "$zeronium.composer.headline.size", "$zeronium.composer.headline.line"
local NAME_MAX, DEVICE_MAX, BRANCH_MAX = 360, 160, 200
local CHIP_H, TITLE_H, TILE = 28, 44, 26
local MARK = "\u{1}"

-- The question around the project's name, as the language words it: the text before it and after it, and whether a space parts each from the name.
local function halves(): (string, string, boolean, boolean)
	local whole = locale.s("ds.composer.headline.build_in", { project = MARK })
	local at = string.find(whole, MARK, 1, true)
	if not at then
		return whole, "", true, false
	end
	local before, after = string.sub(whole, 1, at - 1), string.sub(whole, at + #MARK)
	local spaced_before, spaced_after = string.find(before, "%s$") ~= nil, string.find(after, "^%s") ~= nil
	return (string.gsub(before, "%s+$", "")), (string.gsub(after, "^%s+", "")), spaced_before, spaced_after
end

local function chevron(size: number): Node
	return ui.div { shrink = 0, color = "$text.tertiary", aria_hidden = true, Icon { name = "alt-arrow-down", size = size } }
end

-- A quiet chip on the line under the question.
local function chip(menu: Dropdown.Menu, label: Message, id: string, children: { Child }): Node
	local button: { [any]: any } = {
		id = id,
		label = label :: any,
		h = CHIP_H,
		px = "$space.2",
		gap = "$space.1",
		items = "center",
		min_w = 0,
		rounded = "$radius.lg",
		text_size = "$font.size.sm",
		weight = "$font.weight.medium",
		color = "$text.secondary",
		bg = function(): string
			return if menu.open:get() then "$hover" else "#00000000"
		end,
		hover = { bg = "$hover", color = "$text.primary" },
		active = { bg = "$pressed", color = "$text.primary" },
		on_click = menu.toggle,
	}
	for _, c in children do
		table.insert(button, c)
	end
	table.insert(button, chevron(12))
	return ui.button(button :: any)
end

return ui.component(function(props: Props): Node
	local project = props.project
	local choices = where.project_choices(props.projects)
	local current = where.chosen_of(project, choices, 1, where.no_project)
	local function in_project(): boolean
		return project:get() ~= where.NO_PROJECT and current().value ~= ""
	end
	local function project_menu(trigger: (menu: Dropdown.Menu) -> Node): Node
		return Dropdown {
			value = project,
			label = locale.t("ds.composer.project.label") :: any,
			search = locale.s("ds.composer.project.search"),
			items = choices,
			actions = where.project_actions(project, props.on_new_project),
			width = 260,
			trigger = trigger,
		}
	end

	-- The project as the question's subject: its tile, its name, and the menu's chevron.
	local function named(): Node
		return project_menu(function(menu: Dropdown.Menu): Node
			return ui.button {
				id = "composer-project-chip",
				label = locale.t("ds.composer.project.label") :: any,
				h = TITLE_H,
				pl = "$space.2",
				pr = "$space.1",
				gap = "$space.2",
				items = "center",
				min_w = 0,
				shrink = 1,
				rounded = "$radius.xl",
				color = "$text.primary",
				bg = function(): string
					return if menu.open:get() then "$hover" else "#00000000"
				end,
				hover = { bg = "$hover" },
				active = { bg = "$pressed" },
				on_click = menu.toggle,
				ui.presence(function(): string
					local c = current()
					return if c.hue or c.src or c.emoji then "tile" else "folder"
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
							size = TILE,
						}
					end
					return Icon { name = "folder", size = 22 }
				end, { shrink = 0, items = "center", justify = "center", id = "composer-pick-project-lead" }),
				FadeText {
					function(): string
						return current().label
					end,
					roll = true,
					id = "composer-pick-project",
					text_size = SIZE,
					line_height = LINE,
					weight = "$font.weight.semibold",
					max_w = NAME_MAX,
					shrink = 1,
					fade = 24,
				},
				ui.show(function(): boolean
					return current().warn == true
				end, ui.div { shrink = 0, color = "$warning", Icon { name = "wifi-off", size = 16 } }),
				chevron(18),
			}
		end)
	end

	local function words(text: () -> string, gap: (() -> number)?, heading: boolean?): Node
		return ui.text {
			text,
			literal = true,
			heading = if heading then 1 else nil,
			text_size = SIZE,
			line_height = LINE,
			weight = "$font.weight.regular",
			color = "$text.primary",
			shrink = 0,
			ml = if gap then gap :: any else nil,
		}
	end
	local question = ui.presence(function(): string
		return if in_project() then "in" else "none"
	end, function(kind: string): Node
		if kind == "none" then
			return ui.row {
				items = "center",
				justify = "center",
				min_w = 0,
				words(function(): string
					return locale.s("ds.composer.headline.work_on")
				end, nil, true),
			}
		end
		return ui.row {
			items = "center",
			justify = "center",
			flex_wrap = true,
			min_w = 0,
			words(function(): string
				local before = halves()
				return before
			end, nil, true),
			-- The name and the words after it stay on one line.
			ui.row {
				items = "center",
				min_w = 0,
				shrink = 1,
				ui.div {
					min_w = 0,
					shrink = 1,
					ml = function(): any
						local _, _, spaced = halves()
						return if spaced then "$space.1" else 0
					end :: any,
					mr = function(): any
						local _, _, _, spaced = halves()
						return if spaced then "$zeronium.space.tight" else "$zeronium.space.hair"
					end :: any,
					named(),
				},
				words(function(): string
					local _, after = halves()
					return after
				end),
			},
		}
	end, { w_full = true, min_h = TITLE_H, items = "center", justify = "center", min_w = 0 })

	-- The line under it: the device, then the checkout and branch the chat starts on.
	local line: { Child } = {}
	local devices, device = props.devices, props.device
	local function has_devices(): boolean
		return devices ~= nil and #(where.list_of(devices) :: { where.Device }) > 0
	end
	local device_chip: Node? = nil
	if devices and device then
		local device_list = where.device_choices(devices)
		local chosen_device = where.chosen_of(device, device_list, 1)
		device_chip = ui.show(has_devices, Dropdown {
			value = device,
			label = locale.t("ds.composer.device.label") :: any,
			search = locale.s("ds.composer.device.search"),
			items = device_list,
			width = 260,
			trigger = function(menu: Dropdown.Menu): Node
				return chip(menu, locale.t("ds.composer.device.label"), "composer-device-chip", {
					ui.div { shrink = 0, aria_hidden = true, Icon { name = "monitor", size = 13 } },
					FadeText {
						function(): string
							return chosen_device().label
						end,
						roll = true,
						id = "composer-pick-device",
						max_w = DEVICE_MAX,
						shrink = 1,
						fade = 16,
					},
				})
			end,
		})
	end

	local branch, checkout = props.branch, props.checkout
	local function on_git(): boolean
		return in_project() and not where.plain(project, props.projects)
	end
	local branch_chip: Node? = nil
	if branch then
		local function worktree(): boolean
			return checkout == nil or checkout:get() ~= "local"
		end
		local branch_name = ui.computed(function(): string
			local v = branch:get()
			for _, item in where.list_of(props.branches) :: { Dropdown.Item } do
				if item.value == v then
					return item.label
				end
			end
			return v or locale.s("ds.composer.branch.no_ref")
		end)
		local corridor = Menu.corridor()
		branch_chip = ui.show(on_git, Dropdown {
			value = branch,
			label = locale.t("ds.composer.branch.label") :: any,
			search = locale.s("ds.composer.branch.search"),
			items = (props.branches or {}) :: any,
			empty = props.branches_empty,
			width = 280,
			corridor = corridor,
			head = if checkout
				then ui.column {
					w_full = true,
					gap = "$zeronium.list.gap",
					where.submenu(corridor, locale.t("ds.composer.checkout.label"), checkout, where.checkouts, 2),
				}
				else nil,
			trigger = function(menu: Dropdown.Menu): Node
				return chip(menu, locale.t("ds.composer.branch.label"), "composer-branch-chip", {
					ui.presence(function(): string
						return if worktree() then "worktree" else "git-branch"
					end, function(kind: string): Node
						return ui.div { class = `place-lead-{kind}`, Icon { name = kind :: Icon.Name, size = 13 } }
					end, { shrink = 0, w = 13, h = 13, items = "center", justify = "center", id = "composer-place-lead" }),
					ui.text {
						function(): string
							return where.checkouts()[if worktree() then 2 else 1].label
						end,
						literal = true,
						shrink = 0,
					},
					FadeText {
						function(): string
							return branch_name:get()
						end,
						roll = true,
						id = "composer-place-branch",
						color = "$text.tertiary",
						max_w = BRANCH_MAX,
						shrink = 1,
						fade = 16,
					},
				})
			end,
		})
	end

	local function dot(shown: () -> boolean): Node
		return ui.show(shown, ui.text {
			"·",
			literal = true,
			aria_hidden = true,
			text_size = "$font.size.sm",
			color = "$text.disabled",
			shrink = 0,
		})
	end
	-- With no project, the line offers one first.
	table.insert(line, ui.presence(function(): string?
		return if in_project() then nil else "pick"
	end, function(): Node
		return project_menu(function(menu: Dropdown.Menu): Node
			return chip(menu, locale.t("ds.composer.project.label"), "composer-project-chip", {
				ui.div { shrink = 0, aria_hidden = true, Icon { name = "folder", size = 13 } },
				ui.text {
					function(): string
						return locale.s("ds.composer.headline.pick_project")
					end,
					literal = true,
					id = "composer-pick-project",
					shrink = 0,
				},
			})
		end)
	end, { shrink = 0 }))
	if device_chip then
		table.insert(line, dot(function(): boolean
			return not in_project() and has_devices()
		end))
		table.insert(line, device_chip)
	end
	if branch_chip then
		table.insert(line, dot(function(): boolean
			return on_git() and (device_chip == nil or has_devices())
		end))
		table.insert(line, branch_chip)
	end

	local subline: { [any]: any } = {
		items = "center",
		justify = "center",
		flex_wrap = true,
		gap = "$space.1",
		min_w = 0,
	}
	for _, c in line do
		table.insert(subline, c)
	end
	return ui.column {
		id = props.id,
		w_full = true,
		items = "center",
		gap = "$zeronium.composer.headline.gap",
		question,
		ui.row(subline :: any),
	}
end)

--!strict
-- Project section editor: name and customizable round icon (generated pattern, built-in icon,
-- or emoji, each with color choices). Sections sync across every paired device through the
-- registry's `sidebarProfiles` rows, migrating existing saved profiles seamlessly.

local ds = require("@ds")
local locale = require("@ds/locale")
local sessions = require("@account/sessions")
local look = require("@app/screens/shell/project_look")
local project_default = require("@app/screens/shell/project_default")

local M = {}

local PREVIEW = 64
local SWATCH = 18
local RING = 26
local ICON_CELL = 36
local ICON_COLS = 8

local ICONS: { string } = {
	"folder",
	"folder-with-files",
	"file-code",
	"terminal",
	"bot",
	"global",
	"star",
	"flag",
	"lightbulb-minimalistic",
	"heart-angle",
	"leaf",
	"widget",
	"list",
	"shield-check",
	"wallet",
	"smartphone",
	"laptop",
	"monitor",
	"cloud",
	"users-group-rounded",
	"user-rounded",
	"tag",
	"inbox",
	"tuning",
	"palette",
	"magic-stick",
	"plug-circle",
	"calendar",
	"clock-circle",
	"checklist",
	"document",
	"git-branch",
	"pull-request",
	"football",
	"bus",
	"donut-bitten",
	"sun",
	"moon",
	"bell",
	"pin",
}

M.shown = ui.state("shell_section_editor_open", false)
local editing = ui.state("shell_section_editor_id", nil :: string?)
local seed_id = ui.state("shell_section_editor_seed", "")
local initial_projects = ui.state("shell_section_editor_projects", {} :: { string })
local name = ui.state("shell_section_editor_name", "")
local kind = ui.state("shell_section_editor_kind", "generated")
local icon_name = ui.state("shell_section_editor_icon", "folder")
local emoji = ui.state("shell_section_editor_emoji", nil :: string?)
local hue = ui.state("shell_section_editor_hue", nil :: string?)
local problem = ui.state("shell_section_editor_problem", nil :: string?)
local deleting = ui.state("shell_section_editor_deleting", false)
local recents = ui.persist("section_edit_emoji_recents", {} :: { string })
local tone = ui.persist("section_edit_emoji_tone", 0)

local function trim(s: string?): string
	return string.match(s or "", "^%s*(.-)%s*$") or ""
end

local function section_of(id: string?): sessions.Profile?
	if not id then
		return nil
	end
	for _, p in sessions.profiles:peek() do
		if p.id == id then
			return p
		end
	end
	return nil
end

local function active_seed(): string
	return editing:get() or seed_id:get()
end

local function shown_hue(): string
	local h = hue:get()
	if h and h ~= "" then
		return h
	end
	local s = active_seed()
	return if s ~= "" then project_default.hue_of(s) else "violet"
end

function M.open(id: string?, projects: { string }?, start: { [string]: any }?)
	local p = section_of(id)
	local icon = if p and p.icon then p.icon else {}
	local next_seed = if p then p.id else `profile-{os.time()}-{math.random(1, 1e6)}`
	ui.batch(function()
		editing:set(if p then p.id else nil)
		seed_id:set(next_seed)
		initial_projects:set(if p then {} else table.clone(projects or {}))
		name:set(if p then p.name else "")
		emoji:set(icon.emoji)
		icon_name:set(icon.icon or "folder")
		hue:set(icon.hue)
		kind:set(if icon.emoji then "emoji" elseif icon.icon then "icon" else "generated")
		problem:set(nil)
		deleting:set(false)
		if start then
			if start.kind then
				kind:set(start.kind)
			end
			if start.emoji ~= nil then
				emoji:set(start.emoji)
			end
			if start.icon ~= nil then
				icon_name:set(start.icon)
			end
			if start.hue ~= nil then
				hue:set(start.hue)
			end
		end
		M.shown:set(true)
	end)
end

local function kept(change: sessions.ProfileChange): boolean
	if sessions.change_profile(change) then
		return true
	end
	problem:set(locale.s("shell.sidebar.section_editor.outdated"))
	return false
end

local function wanted_icon(): sessions.ProjectSectionIcon?
	local k = kind:peek()
	local h = hue:peek()
	if k == "emoji" then
		local e = emoji:peek()
		if e and e ~= "" then
			return { emoji = e, hue = h }
		end
	elseif k == "icon" then
		local ic = icon_name:peek()
		if ic and ic ~= "" then
			return { icon = ic, hue = h }
		end
	end
	return if h and h ~= "" then { hue = h } else nil
end

local function same_icon(a: sessions.ProjectSectionIcon?, b: sessions.ProjectSectionIcon?): boolean
	local x, y = a or {}, b or {}
	return x.emoji == y.emoji and x.icon == y.icon and x.hue == y.hue
end

local function save()
	local n = trim(name:peek())
	if n == "" then
		problem:set(locale.s("shell.sidebar.section_editor.need_name"))
		return
	end
	n = string.sub(n, 1, 120)
	problem:set(nil)
	local icon = wanted_icon()
	local id = editing:peek()
	local was = section_of(id)
	if not was then
		local made = seed_id:peek()
		if made == "" then
			made = `profile-{os.time()}-{math.random(1, 1e6)}`
		end
		local spaces = initial_projects:peek()
		if not kept({ action = "create", id = made, name = n, icon = icon, spaceIds = if #spaces > 0 then spaces else nil }) then
			return
		end
		M.shown:set(false)
		return
	end
	if was.name ~= n and not kept({ action = "rename", id = was.id, name = n }) then
		return
	end
	if not same_icon(icon, was.icon) and not kept({ action = "set_icon", id = was.id, icon = icon }) then
		return
	end
	M.shown:set(false)
end

local function delete()
	local id = editing:peek()
	if not id or not kept({ action = "delete", id = id }) then
		return
	end
	deleting:set(false)
	M.shown:set(false)
end

local function head(): Node
	return ui.row {
		w_full = true,
		gap = "$space.4",
		items = "center",
		ui.div {
			id = "section-edit-preview",
			role = "img",
			label = ui.t("shell.sidebar.section_editor.preview"),
			shrink = 0,
			rounded = "$radius.full",
			ds.Tile {
				size = PREVIEW,
				round = true,
				label = function(): string?
					return name:get()
				end,
				hue = shown_hue,
				seed = active_seed,
				emoji = function(): string?
					return if kind:get() == "emoji" then emoji:get() else nil
				end,
				icon = function(): string?
					return if kind:get() == "icon" then icon_name:get() else nil
				end,
			},
		},
		ui.column {
			grow = 1,
			min_w = 0,
			gap = "$space.1",
			ds.TextField {
				value = name,
				label = ui.t("shell.sidebar.section_editor.name"),
				placeholder = ui.t("shell.sidebar.section_editor.name_placeholder"),
				select_on_focus = true,
				autofocus = true,
				w_full = true,
				on_key = function(e: any): boolean?
					if e.key == "Enter" and not (e.shift or e.cmd or e.alt or e.ctrl) then
						save()
						return true
					end
					return nil
				end,
			},
			ui.text {
				ui.t("shell.sidebar.section_editor.about"),
				text_size = "$font.size.xs",
				color = "$text.tertiary",
				wrap = true,
				w_full = true,
			},
		},
	}
end

local function colours(): Node
	local swatches: { Node } = {}
	for _, h in look.HUES do
		local function chosen(): boolean
			return shown_hue() == h
		end
		table.insert(
			swatches,
			ui.button {
				label = ui.t(`shell.sidebar.project.edit.hue.{h}`),
				tooltip = locale.s(`shell.sidebar.project.edit.hue.{h}`),
				role = "radio",
				checked = chosen,
				w = RING,
				h = RING,
				px = 0,
				py = 0,
				shrink = 0,
				rounded = "$radius.full",
				items = "center",
				justify = "center",
				bg = "#00000000",
				border = 2,
				border_color = function(): string
					return if chosen() then "$text.primary" else "#00000000"
				end,
				cursor = "pointer",
				hover = { border_color = "$border" },
				focus = { outline = 1, outline_offset = 1, outline_color = "$focus.ring" },
				on_click = function()
					local s = editing:peek() or seed_id:peek()
					hue:set(if s ~= "" and project_default.hue_of(s) == h then nil else h)
				end,
				ui.div { w = SWATCH, h = SWATCH, rounded = "$radius.full", bg = `$palette.{h}.500` },
			}
		)
	end
	return ui.row {
		w_full = true,
		h = 28,
		items = "center",
		gap = "$space.3",
		ui.text { ui.t("shell.sidebar.project.edit.color"), text_size = "$font.size.sm", color = "$text.secondary", grow = 1 },
		ui.row { role = "radiogroup", label = ui.t("shell.sidebar.project.edit.color"), gap = "$space.1", items = "center", table.unpack(swatches) },
	}
end

local function generated_panel(): Node
	return ui.column {
		w_full = true,
		gap = "$space.3",
		ui.text {
			ui.t("shell.sidebar.section_editor.generated_hint"),
			text_size = "$font.size.sm",
			color = "$text.tertiary",
			wrap = true,
			w_full = true,
		},
		colours(),
	}
end

local function icon_panel(): Node
	local rows: { Node } = {}
	for start_i = 1, #ICONS, ICON_COLS do
		local cells: { Node } = {}
		for j = start_i, math.min(start_i + ICON_COLS - 1, #ICONS) do
			local ic = ICONS[j]
			local function picked(): boolean
				return icon_name:get() == ic
			end
			table.insert(
				cells,
				ui.button {
					label = ic,
					role = "radio",
					checked = picked,
					w = ICON_CELL,
					h = ICON_CELL,
					px = 0,
					py = 0,
					shrink = 0,
					rounded = "$radius.full",
					items = "center",
					justify = "center",
					bg = function(): string
						if picked() then
							return `$palette.{shown_hue()}.500`
						end
						return "$surface.sunken"
					end,
					color = function(): string
						if picked() then
							return `$palette.{shown_hue()}.50`
						end
						return "$text.secondary"
					end,
					cursor = "pointer",
					hover = { bg = "$hover", color = "$text.primary" },
					focus = { outline = 1, outline_offset = 1, outline_color = "$focus.ring" },
					on_click = function()
						icon_name:set(ic)
					end,
					ds.Icon { name = ic :: any, size = 18 },
				}
			)
		end
		table.insert(rows, ui.row { w_full = true, justify = "between", items = "center", table.unpack(cells) })
	end
	return ui.column {
		w_full = true,
		gap = "$space.3",
		ui.column {
			id = "section-edit-icons",
			role = "radiogroup",
			label = ui.t("shell.sidebar.section_editor.kind.icon"),
			w_full = true,
			gap = "$space.2",
			table.unpack(rows),
		},
		colours(),
	}
end

local function emoji_panel(): Node
	local EmojiPicker = require("@ds/emoji_picker")
	return ui.column {
		w_full = true,
		gap = "$space.3",
		EmojiPicker {
			id = "section-edit-emoji",
			value = emoji,
			recents = recents,
			tone = tone,
			columns = 10,
			height = 196,
			on_pick = function(e: string)
				emoji:set(e)
			end,
		},
		colours(),
	}
end

local View = ui.component(function(): Node
	return ui.column {
		ds.Dialog {
			open = M.shown,
			size = "md",
			title = function(): string
				return locale.s(if editing:get() then "shell.sidebar.section_editor.edit_title" else "shell.sidebar.section_editor.new_title")
			end,
			confirm = {
				label = function(): string
					return locale.s(if editing:get() then "shell.sidebar.section_editor.save" else "shell.sidebar.section_editor.create")
				end,
				keep_open = true,
				on_click = save,
			},
			ui.column {
				id = "section-editor",
				w_full = true,
				gap = "$space.4",
				head(),
				ds.Segmented {
					value = kind,
					label = ui.t("shell.sidebar.section_editor.icon"),
					fill = true,
					id = "section-edit-kind",
					options = {
						{ value = "generated", label = ui.t("shell.sidebar.section_editor.kind.generated") :: any },
						{ value = "icon", label = ui.t("shell.sidebar.section_editor.kind.icon") :: any },
						{ value = "emoji", label = ui.t("shell.sidebar.section_editor.kind.emoji") :: any },
					},
				},
				ui.switch(function(): string
					return kind:get()
				end, {
					generated = generated_panel(),
					icon = icon_panel(),
					emoji = emoji_panel(),
				}),
				ui.show(function(): boolean
					return problem:get() ~= nil
				end, ui.text {
					function(): string
						return problem:get() or ""
					end,
					id = "section-editor-problem",
					literal = true,
					wrap = true,
					text_size = "$font.size.sm",
					color = "$danger",
				}),
				ui.show(function(): boolean
					return editing:get() ~= nil
				end, ui.row {
					w_full = true,
					ds.Button {
						ui.t("shell.sidebar.section_editor.delete") :: any,
						tone = "ghost",
						size = "sm",
						on_click = function()
							deleting:set(true)
						end,
					},
				}),
			},
		},
		ds.Dialog {
			open = deleting,
			tone = "danger",
			size = "sm",
			title = function(): string
				local p = section_of(editing:get())
				return locale.s("shell.sidebar.section_editor.delete_title", { name = if p then p.name else "" })
			end,
			body = ui.t("shell.sidebar.section_editor.delete_body") :: any,
			confirm = {
				label = ui.t("common.delete") :: any,
				on_click = delete,
			},
		},
	}
end)

M.Dialog = View

return M

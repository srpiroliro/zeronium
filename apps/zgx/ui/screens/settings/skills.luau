--!strict
-- Settings → Skills: the person's skill library on this device (<data dir>/skills),
-- outside every agent's own skill folders. Bots get copies (the bot page's "Add from
-- library"); agents read the library but never change it (src/bots.rs →
-- ListSkillLibrary / UpdateSkillLibrary).

local ds = require("@ds")
local locale = require("@ds/locale")
local toast = require("@ds/toast")
local bots = require("@account/bots")
local search = require("@app/screens/settings/search")
local visits = require("@app/screens/settings/visits")

local M = {}

M.ID = "skills"
M.TITLE = "Skills"

search.index(M.ID, ui.t("settings.skills.title"), ui.t("settings.skills.terms"), {})

local list = ui.state("settings_skills_list", nil :: { bots.Skill }?)
local failed = ui.state("settings_skills_failed", nil :: string?)
local editing = ui.state("settings_skills_editing", false)
local editing_name = ui.state("settings_skills_editing_name", nil :: string?)
local name = ui.state("settings_skills_name", "")
local description = ui.state("settings_skills_description", "")
local body = ui.state("settings_skills_body", "")
local problem = ui.state("settings_skills_problem", nil :: string?)
local saving = ui.state("settings_skills_saving", false)
local removing = ui.state("settings_skills_removing", nil :: string?)
local removing_open = ui.state("settings_skills_removing_open", false)

local function trim(s: string?): string
	return string.match(s or "", "^%s*(.-)%s*$") or ""
end

local function load()
	bots.library():after(function(found: any)
		list:set(if found and found.skills then found.skills else {})
		failed:set(nil)
	end, function(err: any)
		local m = bots.said(err)
		failed:set(if m == "unsupported" then locale.s("bots.page.unsupported") else m)
		if list:peek() == nil then
			list:set({})
		end
	end)
end

local function edit(skill: bots.Skill?)
	problem:set(nil)
	saving:set(false)
	editing_name:set(if skill then skill.name else nil)
	name:set(if skill then skill.name else "")
	description:set(if skill then skill.description else "")
	body:set("")
	editing:set(true)
	if skill then
		bots.library(skill.name):after(function(found: any)
			if found and found.skill and editing_name:peek() == skill.name then
				body:set(found.skill.body or "")
			end
		end, function(err: any)
			problem:set(bots.said(err))
		end)
	end
end

local function save()
	if saving:peek() then
		return
	end
	local n = editing_name:peek() or bots.skill_name(name:peek())
	local d = trim(description:peek())
	if not bots.valid_skill_name(n) then
		problem:set(locale.s("bots.skills.bad_name"))
		return
	elseif d == "" then
		problem:set(locale.s("bots.skills.need_description"))
		return
	end
	problem:set(nil)
	saving:set(true)
	bots.library_update({ op = "save", name = n, description = d, body = body:peek() }):after(function(found: any)
		saving:set(false)
		editing:set(false)
		list:set(if found and found.skills then found.skills else {})
		toast.show { title = locale.s("settings.skills.saved"), tone = "success" }
	end, function(err: any)
		saving:set(false)
		problem:set(bots.said(err))
	end)
end

local function remove()
	local n = removing:peek()
	if not n then
		return
	end
	bots.library_update({ op = "remove", name = n }):after(function(found: any)
		list:set(if found and found.skills then found.skills else {})
	end, function(err: any)
		toast.show { title = locale.s("settings.skills.remove_failed"), body = bots.said(err), tone = "danger" }
	end)
end

local function row(_s: bots.Skill, _i: number, s: State<bots.Skill>): Node
	return ds.Settings.Row {
		label = function(): string
			return s:get().name
		end,
		description = function(): string
			return s:get().description
		end,
		icon = "magic-stick",
		control = ui.row {
			gap = "$space.2",
			ds.Button {
				ui.t("settings.skills.edit"),
				tone = "secondary",
				size = "sm",
				on_click = function()
					edit(s:peek())
				end,
			},
			ds.Button {
				ui.t("settings.skills.remove"),
				tone = "ghost",
				size = "sm",
				on_click = function()
					removing:set(s:peek().name)
					removing_open:set(true)
				end,
			},
		},
	}
end

local skills = ui.computed(function(): { bots.Skill }
	return list:get() or {}
end)

function M.view(): Node
	visits.once(M.ID, load)
	return ds.Settings.Page {
		title = ui.t("settings.skills.title"),
		description = ui.t("settings.skills.description"),
		trail = ds.Button {
			ui.t("settings.skills.new"),
			id = "settings-skills-new",
			tone = "primary",
			size = "sm",
			on_click = function()
				edit(nil)
			end,
		},
		ui.show(function(): boolean
			return failed:get() ~= nil
		end, ds.Banner {
			tone = "danger",
			title = ui.t("settings.skills.load_failed") :: any,
			body = function(): string
				return failed:get() or ""
			end,
		}),
		ui.show(function(): boolean
			local l = list:get()
			return l ~= nil and #l == 0 and failed:get() == nil
		end, ds.EmptyState {
			icon = "magic-stick",
			size = "sm",
			title = ui.t("settings.skills.empty_title") :: any,
			body = ui.t("settings.skills.empty_body") :: any,
		}),
		ds.Settings.Section {
			ds.Settings.Each(skills, row, {
				key = function(s: bots.Skill): string
					return s.name
				end,
			}),
		},
		ui.text {
			ui.t("settings.skills.stored"),
			wrap = true,
			w_full = true,
			text_size = "$font.size.sm",
			color = "$text.tertiary",
		},
		ds.Dialog {
			open = editing,
			size = "lg",
			title = function(): string
				local editing_now = editing_name:get()
				return if editing_now then locale.s("bots.skills.edit", { name = editing_now }) else locale.s("bots.skills.editor_new")
			end,
			confirm = { label = ui.t("bots.skills.save") :: any, keep_open = true, busy = saving, on_click = save },
			ui.show(function(): boolean
				return editing_name:get() == nil
			end, ds.TextField {
				value = name,
				label = ui.t("bots.skills.name"),
				hint = ui.t("bots.skills.name_hint"),
				placeholder = "weekly-report",
				w_full = true,
				autofocus = true,
			}),
			ds.TextField { value = description, label = ui.t("bots.skills.description"), hint = ui.t("bots.skills.description_hint"), w_full = true },
			ds.TextArea { value = body, label = ui.t("bots.skills.body"), rows = 14, max_rows = 30, w_full = true, font = "$font.mono" },
			ui.show(function(): boolean
				return problem:get() ~= nil
			end, ui.text {
				function(): string
					return problem:get() or ""
				end,
				literal = true,
				wrap = true,
				text_size = "$font.size.sm",
				color = "$danger",
			}),
		},
		ds.Dialog {
			open = removing_open,
			tone = "danger",
			title = ui.t("settings.skills.remove_title") :: any,
			body = function(): string
				return locale.s("settings.skills.remove_body", { name = removing:get() or "" })
			end,
			confirm = { label = ui.t("settings.skills.remove") :: any, on_click = remove },
		},
	}
end

return M

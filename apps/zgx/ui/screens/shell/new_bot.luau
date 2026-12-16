--!strict
-- New bot project: a name, what it's for, skills from the person's library and the
-- MCP servers it may use. No folder to pick: Zeronium keeps it (src/bots.rs →
-- CreateBotProject). Made on this device; then a new chat opens in it with its setup
-- beside it.

local ds = require("@ds")
local locale = require("@ds/locale")
local toast = require("@ds/toast")
local sessions = require("@account/sessions")
local bots = require("@account/bots")
local mcp = require("@account/mcp")
local route = require("@app/screens/shell/route")
local boundary = require("@app/screens/shell/boundary")

local M = {}

M.shown = ui.state("shell_new_bot_open", false)
local name = ui.state("shell_new_bot_name", "")
local purpose = ui.state("shell_new_bot_purpose", "")
local skills = ui.state("shell_new_bot_skills", {} :: { [string]: boolean })
local servers = ui.state("shell_new_bot_servers", {} :: { [string]: boolean })
local library = ui.state("shell_new_bot_library", nil :: { bots.Skill }?)
local problem = ui.state("shell_new_bot_problem", nil :: string?)
local creating = ui.state("shell_new_bot_creating", false)
local arriving = ui.state("shell_new_bot_arriving", nil :: string?)

local function trim(s: string?): string
	return string.match(s or "", "^%s*(.-)%s*$") or ""
end

-- Once the new project is in the sidebar: a new chat in it, with its setup open.
ui.effect(function()
	local id = arriving:get()
	if not id then
		return
	end
	for _, p in sessions.projects:get() do
		if p.id == id then
			arriving:set(nil)
			route.new_chat(id)
			local panel: any = boundary.load("@app/screens/panel")
			if panel and panel.show_home then
				panel.show_home()
			end
			return
		end
	end
end)

function M.open()
	name:set("")
	purpose:set("")
	skills:set({})
	servers:set({})
	problem:set(nil)
	creating:set(false)
	library:set(nil)
	M.shown:set(true)
	bots.library():after(function(found: any)
		library:set(if found and found.skills then found.skills else {})
	end, function()
		library:set({})
	end)
end

local function chosen(of: { [string]: boolean }): { string }
	local out = {}
	for key, on in of do
		if on then
			table.insert(out, key)
		end
	end
	table.sort(out)
	return out
end

local function create()
	if creating:peek() then
		return
	end
	local n = trim(name:peek())
	if n == "" then
		problem:set(locale.s("bots.new.need_name"))
		return
	end
	problem:set(nil)
	creating:set(true)
	bots.create({
		name = n,
		instructions = trim(purpose:peek()),
		skills = chosen(skills:peek()),
		mcp = chosen(servers:peek()),
	}):after(function(p: any)
		creating:set(false)
		M.shown:set(false)
		if type(p) == "table" and type(p.space) == "string" then
			require("@account/projects").made(p.space)
			arriving:set(p.space)
		end
	end, function(err: any)
		creating:set(false)
		local m = bots.said(err)
		problem:set(if m == "unsupported" then locale.s("bots.page.unsupported") else m)
		toast.show { title = locale.s("bots.new.failed"), body = m, tone = "danger" }
	end)
end

local server_list = ui.computed(function(): { any }
	return mcp.now:get().servers or {}
end)
local skill_list = ui.computed(function(): { bots.Skill }
	return library:get() or {}
end)

local function section(label: Message | string): Node
	return ui.text { label, text_size = "$font.size.sm", weight = "$font.weight.medium", color = "$text.secondary" }
end

local function hint(text: Message | string): Node
	return ui.text { text, wrap = true, w_full = true, text_size = "$font.size.sm", color = "$text.tertiary" }
end

local function skill_row(_s: any, _i: State<number>, s: State<any>): Node
	return ds.Checkbox {
		value = function(): boolean
			return skills:get()[s:get().name] == true
		end,
		on_change = function(on: boolean)
			skills:set_key(s:peek().name, on)
		end,
		label = function(): string
			return s:get().name
		end,
		description = s:peek().description,
	}
end

local function server_row(_v: any, _i: State<number>, v: State<any>): Node
	return ds.Checkbox {
		value = function(): boolean
			return servers:get()[v:get().id] == true
		end,
		on_change = function(on: boolean)
			servers:set_key(v:peek().id, on)
		end,
		label = function(): string
			local it = v:get()
			return if it.accountLabel and it.accountLabel ~= "" then `{it.name} · {it.accountLabel}` else it.name
		end,
	}
end

local View = ui.component(function(): Node
	return ds.Dialog {
		open = M.shown,
		size = "md",
		title = ui.t("bots.new.title") :: any,
		confirm = {
			label = function(): string
				return locale.s(if creating:get() then "bots.new.creating" else "bots.new.create")
			end,
			keep_open = true,
			busy = creating,
			on_click = create,
		},
		ui.column {
			id = "new-bot",
			w_full = true,
			gap = "$space.4",
			ds.TextField {
				value = name,
				label = ui.t("bots.new.name"),
				placeholder = ui.t("bots.new.name_placeholder"),
				w_full = true,
				autofocus = true,
				on_commit = function()
					create()
				end,
			},
			ds.TextArea {
				value = purpose,
				label = ui.t("bots.new.purpose"),
				hint = ui.t("bots.new.purpose_hint"),
				placeholder = ui.t("bots.new.purpose_placeholder"),
				rows = 3,
				max_rows = 8,
				w_full = true,
			},
			ui.column {
				w_full = true,
				gap = "$space.2",
				section(ui.t("bots.new.skills")),
				ui.show(function(): boolean
					local l = library:get()
					return l ~= nil and #l == 0
				end, hint(ui.t("bots.new.skills_empty"))),
				ui.each(skill_list, skill_row, {
					key = function(s: any): string
						return s.name
					end,
					w_full = true,
					gap = "$space.2",
				}),
			},
			ui.column {
				w_full = true,
				gap = "$space.2",
				section(ui.t("bots.new.mcp")),
				ui.show(function(): boolean
					return #server_list:get() == 0
				end, hint(ui.t("bots.new.mcp_empty"))),
				ui.each(server_list, server_row, {
					key = function(v: any): string
						return v.id
					end,
					w_full = true,
					gap = "$space.2",
				}),
			},
			hint(ui.t("bots.new.folderless")),
			ui.show(function(): boolean
				return problem:get() ~= nil
			end, ui.text {
				function(): string
					return problem:get() or ""
				end,
				id = "new-bot-problem",
				literal = true,
				wrap = true,
				text_size = "$font.size.sm",
				color = "$danger",
			}),
		},
	}
end)

return setmetatable(M, {
	__call = function(): Node
		return ui.div { id = "shell-new-bot", View {} }
	end,
})

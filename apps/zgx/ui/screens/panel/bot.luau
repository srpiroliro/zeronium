--!strict
-- The panel's page for a bot project, in place of its files and changes: what it is
-- for (Instructions), what it knows (Knowledge), what its agents learned (Memory),
-- its Skills and the MCP servers its chats may use. Each change goes to the engine of
-- the project's device (account/bots → src/bots.rs) and comes back as the whole setup.

local ds = require("@ds")
local locale = require("@ds/locale")
local PanelHome = require("@ds/panel_home")
local Icon = require("@ds/icon")
local IconButton = require("@ds/icon_button").IconButton
local toast = require("@ds/toast")
local sessions = require("@account/sessions")
local bots = require("@account/bots")
local route = require("@app/screens/shell/route")

local M = {}

type Entry = { state: string, profile: bots.Profile?, message: string? }

local profiles = ui.state("bot_profiles", {} :: { [string]: Entry })
local sections = ui.state("bot_sections", {} :: { [string]: string })

local REFRESH_MS = 15000
local MEMORY_INDEX = "MEMORY.md"
local MEMORY_TEMPLATE = "# Memory\n\nOne line per note in this folder: `- [Title](note.md) — what it says`.\n"

function M.is_bot(project: any): boolean
	return type(project) == "table" and project.kind == "bot"
end

local function trim(s: string?): string
	return string.match(s or "", "^%s*(.-)%s*$") or ""
end

local function note(text: (() -> string) | string | Message): Node
	return ui.text {
		text,
		literal = true,
		w_full = true,
		px = "$space.2",
		wrap = true,
		text_size = "$font.size.sm",
		color = "$text.tertiary",
	}
end

local function said(err: any): string
	local m = bots.said(err)
	if m == "offline" or string.find(m, "not connected", 1, true) then
		return locale.s("bots.page.offline")
	end
	return m
end

type Ctx = {
	space: string,
	device: string,
	profile: () -> bots.Profile?,
	busy: State<boolean>,
	change: (change: { [string]: any }, done: ((p: bots.Profile) -> ())?) -> (),
	local_device: () -> boolean,
}

-- A row of the page's lists: a title, what it is under it, and its buttons.
local function item(props: { id: string?, icon: Icon.Name?, title: () -> string, detail: (() -> string)?, mono: boolean?, trail: Node? }): Node
	return ui.row {
		id = props.id,
		class = "bot-item",
		w_full = true,
		min_h = PanelHome.ROW_H,
		px = "$space.2",
		py = "$space.1",
		gap = "$space.3",
		items = "center",
		rounded = PanelHome.ROW_RADIUS,
		hover = { bg = "$hover" },
		if props.icon
			then ui.row { w = PanelHome.ICON, h = PanelHome.ICON, shrink = 0, items = "center", justify = "center", color = "$text.tertiary", Icon { name = props.icon, size = PanelHome.ICON } }
			else nil,
		ui.column {
			grow = 1,
			min_w = 0,
			gap = "$space.1",
			ui.text {
				props.title,
				literal = true,
				truncate = true,
				text_size = "$font.size.md",
				font = if props.mono then "$font.mono" else nil,
				color = "$text.primary",
			},
			if props.detail
				then ui.show(function(): boolean
					return (props.detail :: () -> string)() ~= ""
				end, function(): Node
					return ui.text { props.detail, literal = true, wrap = true, text_size = "$font.size.sm", color = "$text.tertiary" }
				end)
				else nil,
		},
		props.trail,
	}
end

---------------------------------------------------------------- instructions

local Instructions = ui.component(function(ctx: Ctx): Node
	local text = ui.use_state("")
	local loaded = ui.use_state(nil :: string?)
	ui.effect(function()
		local p = ctx.profile()
		if not p then
			return
		end
		local was = loaded:peek()
		if was == nil or text:peek() == was then
			text:set(p.instructions)
		end
		loaded:set(p.instructions)
	end)
	local function dirty(): boolean
		local was = loaded:get()
		return was ~= nil and text:get() ~= was
	end
	local function save()
		if not dirty() or ctx.busy:peek() then
			return
		end
		ctx.change({ op = "instructions", instructions = text:peek() }, function()
			toast.show { title = locale.s("bots.instructions.saved"), tone = "success" }
		end)
	end
	return ui.column {
		id = "bot-instructions",
		w_full = true,
		gap = "$space.3",
		note(ui.t("bots.instructions.hint")),
		ds.TextArea {
			value = text,
			label = ui.t("bots.sections.instructions"),
			placeholder = ui.t("bots.instructions.placeholder"),
			rows = 12,
			max_rows = 28,
			w_full = true,
			font = "$font.mono",
			on_submit = save,
		},
		ui.row {
			w_full = true,
			gap = "$space.2",
			justify = "end",
			ui.show(dirty, ds.Button {
				ui.t("bots.instructions.revert"),
				tone = "ghost",
				size = "sm",
				on_click = function()
					local was = loaded:peek()
					if was then
						text:set(was)
					end
				end,
			}),
			ds.Button {
				ui.t("bots.instructions.save"),
				id = "bot-instructions-save",
				tone = "primary",
				size = "sm",
				busy = ctx.busy,
				disabled = function(): boolean
					return not dirty()
				end,
				on_click = save,
			},
		},
	}
end)

---------------------------------------------------------------- knowledge

local Knowledge = ui.component(function(ctx: Ctx): Node
	local query = ui.use_state("")
	local writing = ui.use_state(false)
	local title = ui.use_state("")
	local body = ui.use_state("")
	local problem = ui.use_state(nil :: string?)
	local list = ui.computed(function(): { bots.Note }
		local p = ctx.profile()
		local q = string.lower(trim(query:get()))
		local out = {}
		for _, n in (if p then p.knowledge else {}) do
			if q == "" or string.find(string.lower(n.path), q, 1, true) then
				table.insert(out, n)
			end
		end
		return out
	end)
	local function add_files()
		bots.pick_files(locale.s("bots.knowledge.add_files")):after(function(paths: any)
			if type(paths) ~= "table" or #paths == 0 then
				return
			end
			ctx.change({ op = "import", area = "knowledge", paths = paths }, function()
				toast.show { title = locale.s("bots.knowledge.added", { n = #paths }), tone = "success" }
			end)
		end, function(err: any)
			toast.show { title = locale.s("bots.knowledge.add_failed"), body = said(err), tone = "danger" }
		end)
	end
	local function write()
		local t, b = trim(title:peek()), body:peek()
		if t == "" then
			problem:set(locale.s("bots.knowledge.need_title"))
			return
		end
		problem:set(nil)
		ctx.change({ op = "write_note", area = "knowledge", path = bots.note_path(t), text = `# {t}\n\n{b}` }, function()
			writing:set(false)
			title:set("")
			body:set("")
		end)
	end
	local function row(_n: any, _i: State<number>, n: State<any>): Node
		return item {
			icon = "document",
			title = function(): string
				return n:get().path
			end,
			detail = function(): string
				local it = n:get()
				return bots.size(it.bytes or 0)
			end,
			trail = IconButton {
				icon = "trash-bin-minimalistic",
				label = function(): string
					return locale.s("bots.knowledge.remove", { name = n:peek().path })
				end,
				size = "sm",
				tone = "quiet",
				on_click = function()
					ctx.change({ op = "remove_note", area = "knowledge", path = n:peek().path })
				end,
			},
		}
	end
	return ui.column {
		id = "bot-knowledge",
		w_full = true,
		gap = "$space.3",
		note(ui.t("bots.knowledge.hint")),
		ui.row {
			w_full = true,
			gap = "$space.2",
			items = "center",
			ui.row { grow = 1, min_w = 0, ds.TextField { value = query, placeholder = ui.t("bots.knowledge.search"), icon = "search", clearable = true, w_full = true } },
			ui.show(ctx.local_device, ds.Button {
				ui.t("bots.knowledge.add_files"),
				id = "bot-knowledge-add-files",
				tone = "secondary",
				size = "sm",
				on_click = add_files,
			}),
			ds.Button {
				ui.t("bots.knowledge.new_note"),
				id = "bot-knowledge-new-note",
				tone = "primary",
				size = "sm",
				on_click = function()
					problem:set(nil)
					writing:set(true)
				end,
			},
		},
		ui.show(function(): boolean
			local p = ctx.profile()
			return p ~= nil and #p.knowledge == 0
		end, note(ui.t("bots.knowledge.empty"))),
		ui.show(function(): boolean
			local p = ctx.profile()
			return p ~= nil and #p.knowledge > 0 and #list:get() == 0
		end, note(function(): string
			return locale.s("bots.knowledge.no_match", { query = trim(query:get()) })
		end)),
		ui.each(list, row, {
			key = function(n: any): string
				return n.path
			end,
			w_full = true,
			gap = "$zeronium.list.gap",
		}),
		ds.Dialog {
			open = writing,
			size = "md",
			title = ui.t("bots.knowledge.note_title") :: any,
			confirm = { label = ui.t("bots.knowledge.note_save") :: any, keep_open = true, busy = ctx.busy, on_click = write },
			ds.TextField { value = title, label = ui.t("bots.knowledge.note_name"), w_full = true, autofocus = true },
			ds.TextArea { value = body, label = ui.t("bots.knowledge.note_text"), rows = 8, max_rows = 18, w_full = true },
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
	}
end)

---------------------------------------------------------------- memory

local Memory = ui.component(function(ctx: Ctx): Node
	local forgetting = ui.use_state(false)
	local editing = ui.use_state(false)
	local index = ui.use_state("")
	local entries = ui.computed(function(): { any }
		local p = ctx.profile()
		return bots.memory_entries(if p then p.memory_index else "")
	end)
	local notes = ui.computed(function(): { bots.Note }
		local p = ctx.profile()
		local out = {}
		for _, n in (if p then p.memory else {}) do
			if n.path ~= MEMORY_INDEX then
				table.insert(out, n)
			end
		end
		return out
	end)
	local function forget_all()
		local files = table.clone(notes:peek())
		local i = 0
		local function step()
			i += 1
			local n = files[i]
			if n then
				ctx.change({ op = "remove_note", area = "memory", path = n.path }, step)
			else
				ctx.change({ op = "write_note", area = "memory", path = MEMORY_INDEX, text = MEMORY_TEMPLATE }, function()
					toast.show { title = locale.s("bots.memory.forgot"), tone = "success" }
				end)
			end
		end
		step()
	end
	local function entry_row(_e: any, _i: State<number>, e: State<any>): Node
		return item {
			icon = "lightbulb-minimalistic",
			title = function(): string
				return e:get().title
			end,
			detail = function(): string
				local it = e:get()
				return if it.detail ~= "" then it.detail else (it.file or "")
			end,
		}
	end
	local function note_row(_n: any, _i: State<number>, n: State<any>): Node
		return item {
			icon = "document",
			title = function(): string
				return n:get().path
			end,
			trail = IconButton {
				icon = "trash-bin-minimalistic",
				label = function(): string
					return locale.s("bots.memory.forget", { name = n:peek().path })
				end,
				size = "sm",
				tone = "quiet",
				on_click = function()
					ctx.change({ op = "remove_note", area = "memory", path = n:peek().path })
				end,
			},
		}
	end
	return ui.column {
		id = "bot-memory",
		w_full = true,
		gap = "$space.3",
		note(ui.t("bots.memory.hint")),
		ui.show(function(): boolean
			return #entries:get() == 0 and #notes:get() == 0
		end, note(ui.t("bots.memory.empty"))),
		ui.each(entries, entry_row, {
			key = function(e: any): string
				return e.title .. "|" .. (e.file or "")
			end,
			w_full = true,
			gap = "$zeronium.list.gap",
		}),
		ui.show(function(): boolean
			return #notes:get() > 0
		end, PanelHome.Heading { label = ui.t("bots.memory.notes") }),
		ui.each(notes, note_row, {
			key = function(n: any): string
				return n.path
			end,
			w_full = true,
			gap = "$zeronium.list.gap",
		}),
		ui.row {
			w_full = true,
			gap = "$space.2",
			justify = "end",
			ds.Button {
				ui.t("bots.memory.edit"),
				id = "bot-memory-edit",
				tone = "secondary",
				size = "sm",
				on_click = function()
					local p = ctx.profile()
					index:set(if p then p.memory_index else "")
					editing:set(true)
				end,
			},
			ds.Button {
				ui.t("bots.memory.forget_all"),
				id = "bot-memory-forget-all",
				tone = "ghost",
				size = "sm",
				disabled = function(): boolean
					return #notes:get() == 0 and #entries:get() == 0
				end,
				on_click = function()
					forgetting:set(true)
				end,
			},
		},
		ds.Dialog {
			open = editing,
			size = "lg",
			title = ui.t("bots.memory.edit_title") :: any,
			confirm = {
				label = ui.t("bots.memory.save") :: any,
				keep_open = true,
				busy = ctx.busy,
				on_click = function()
					ctx.change({ op = "write_note", area = "memory", path = MEMORY_INDEX, text = index:peek() }, function()
						editing:set(false)
					end)
				end,
			},
			ds.TextArea { value = index, label = ui.t("bots.memory.index"), rows = 14, max_rows = 30, w_full = true, font = "$font.mono" },
		},
		ds.Dialog {
			open = forgetting,
			tone = "danger",
			title = ui.t("bots.memory.forget_all_title") :: any,
			body = ui.t("bots.memory.forget_all_body") :: any,
			confirm = { label = ui.t("bots.memory.forget_all") :: any, on_click = forget_all },
		},
	}
end)

---------------------------------------------------------------- skills

local Skills = ui.component(function(ctx: Ctx): Node
	local editing = ui.use_state(false)
	local editing_name = ui.use_state(nil :: string?)
	local name = ui.use_state("")
	local description = ui.use_state("")
	local body = ui.use_state("")
	local problem = ui.use_state(nil :: string?)
	local picking = ui.use_state(false)
	local library = ui.use_state(nil :: { bots.Skill }?)
	local removing = ui.use_state(nil :: string?)
	local removing_open = ui.use_state(false)

	local list = ui.computed(function(): { bots.Skill }
		local p = ctx.profile()
		return if p then p.skills else {}
	end)
	local missing = ui.computed(function(): { bots.Skill }
		local have: { [string]: boolean } = {}
		for _, s in list:get() do
			have[s.name] = true
		end
		local out = {}
		for _, s in library:get() or {} do
			if not have[s.name] then
				table.insert(out, s)
			end
		end
		return out
	end)

	local function edit(skill: bots.Skill?)
		problem:set(nil)
		editing_name:set(if skill then skill.name else nil)
		name:set(if skill then skill.name else "")
		description:set(if skill then skill.description else "")
		body:set("")
		editing:set(true)
		if skill then
			bots.profile(ctx.space, ctx.device, skill.name):after(function(p: any)
				if p and p.skill and editing_name:peek() == skill.name then
					body:set(p.skill.body or "")
				end
			end, function(err: any)
				problem:set(said(err))
			end)
		end
	end
	local function save()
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
		ctx.change({ op = "write_skill", name = n, description = d, body = body:peek() }, function()
			editing:set(false)
		end)
	end
	local function pick_from_library()
		library:set(nil)
		picking:set(true)
		bots.library():after(function(found: any)
			library:set(if found and found.skills then found.skills else {})
		end, function(err: any)
			library:set({})
			toast.show { title = locale.s("bots.skills.library_failed"), body = said(err), tone = "danger" }
		end)
	end
	local function to_library(skill_name: string)
		bots.library_update({ op = "save_from_project", space = ctx.space, name = skill_name, device = ctx.device }):after(function()
			toast.show { title = locale.s("bots.skills.saved_to_library"), tone = "success" }
		end, function(err: any)
			toast.show { title = locale.s("bots.skills.library_failed"), body = said(err), tone = "danger" }
		end)
	end

	local function row(_s: any, _i: State<number>, s: State<any>): Node
		return item {
			icon = "magic-stick",
			mono = true,
			title = function(): string
				return s:get().name
			end,
			detail = function(): string
				return s:get().description
			end,
			trail = ui.row {
				gap = "$space.1",
				shrink = 0,
				IconButton {
					icon = "pen",
					label = function(): string
						return locale.s("bots.skills.edit", { name = s:peek().name })
					end,
					size = "sm",
					tone = "quiet",
					on_click = function()
						edit(s:peek())
					end,
				},
				ui.show(ctx.local_device, IconButton {
					icon = "upload-minimalistic",
					label = function(): string
						return locale.s("bots.skills.to_library", { name = s:peek().name })
					end,
					size = "sm",
					tone = "quiet",
					on_click = function()
						to_library(s:peek().name)
					end,
				}),
				IconButton {
					icon = "trash-bin-minimalistic",
					label = function(): string
						return locale.s("bots.skills.remove", { name = s:peek().name })
					end,
					size = "sm",
					tone = "quiet",
					on_click = function()
						removing:set(s:peek().name)
						removing_open:set(true)
					end,
				},
			},
		}
	end
	local function library_row(_s: any, _i: State<number>, s: State<any>): Node
		return PanelHome.Row {
			class = "bot-library-skill",
			icon = "plus",
			label = function(): string
				local it = s:get()
				return if it.description ~= "" then `{it.name} — {it.description}` else it.name
			end,
			on_click = function()
				local skill = s:peek()
				ctx.change({ op = "add_skill", name = skill.name }, function()
					picking:set(false)
				end)
			end,
		}
	end

	return ui.column {
		id = "bot-skills",
		w_full = true,
		gap = "$space.3",
		note(ui.t("bots.skills.hint")),
		ui.row {
			w_full = true,
			gap = "$space.2",
			justify = "end",
			ui.show(ctx.local_device, ds.Button {
				ui.t("bots.skills.add_library"),
				id = "bot-skills-add-library",
				tone = "secondary",
				size = "sm",
				on_click = pick_from_library,
			}),
			ds.Button {
				ui.t("bots.skills.new"),
				id = "bot-skills-new",
				tone = "primary",
				size = "sm",
				on_click = function()
					edit(nil)
				end,
			},
		},
		ui.show(function(): boolean
			local p = ctx.profile()
			return p ~= nil and #list:get() == 0
		end, note(ui.t("bots.skills.empty"))),
		ui.each(list, row, {
			key = function(s: any): string
				return s.name
			end,
			w_full = true,
			gap = "$zeronium.list.gap",
		}),
		ds.Dialog {
			open = editing,
			size = "lg",
			title = function(): string
				local editing_now = editing_name:get()
				return if editing_now then locale.s("bots.skills.edit", { name = editing_now }) else locale.s("bots.skills.editor_new")
			end,
			confirm = { label = ui.t("bots.skills.save") :: any, keep_open = true, busy = ctx.busy, on_click = save },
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
			ds.TextArea { value = body, label = ui.t("bots.skills.body"), rows = 12, max_rows = 26, w_full = true, font = "$font.mono" },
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
			open = picking,
			size = "md",
			title = ui.t("bots.skills.library_title") :: any,
			ui.show(function(): boolean
				return library:get() == nil
			end, note(ui.t("bots.page.loading"))),
			ui.show(function(): boolean
				return library:get() ~= nil and #missing:get() == 0
			end, note(ui.t("bots.skills.library_empty"))),
			ui.each(missing, library_row, {
				key = function(s: any): string
					return s.name
				end,
				w_full = true,
				gap = "$zeronium.list.gap",
			}),
		},
		ds.Dialog {
			open = removing_open,
			tone = "danger",
			title = ui.t("bots.skills.remove_title") :: any,
			body = function(): string
				return locale.s("bots.skills.remove_body", { name = removing:get() or "" })
			end,
			confirm = {
				label = ui.t("bots.skills.remove_confirm") :: any,
				on_click = function()
					local n = removing:peek()
					if n then
						ctx.change({ op = "remove_skill", name = n })
					end
				end,
			},
		},
	}
end)

---------------------------------------------------------------- mcp servers

local function status_word(s: bots.Server): string?
	if not s.enabled then
		return locale.s("bots.mcp.off")
	elseif s.status == "needsAuth" or s.status == "reauthRequired" then
		return locale.s("bots.mcp.needs_sign_in")
	elseif s.status == "error" then
		return locale.s("bots.mcp.error")
	end
	return nil
end

local ServerRow = ui.component(function(props: { ctx: Ctx, server: State<any> }): Node
	local ctx, server = props.ctx, props.server
	local on = ui.use_state(server:peek().attached == true)
	ui.effect(function()
		local attached = server:get().attached == true
		if on:peek() ~= attached then
			on:set(attached)
		end
	end)
	return item {
		icon = "remote-server",
		title = function(): string
			local s = server:get()
			return if s.account and s.account ~= "" then `{s.name} · {s.account}` else s.name
		end,
		detail = function(): string
			return status_word(server:get()) or ""
		end,
		trail = ds.Switch {
			value = on,
			label = function(): string
				return locale.s("bots.mcp.toggle", { server = server:peek().name })
			end,
			on_change = function(now: boolean)
				ctx.change({ op = if now then "attach" else "detach", server = server:peek().id })
			end,
		},
	}
end)

local Servers = ui.component(function(ctx: Ctx): Node
	local list = ui.computed(function(): { bots.Server }
		local p = ctx.profile()
		return if p then p.mcp else {}
	end)
	return ui.column {
		id = "bot-mcp",
		w_full = true,
		gap = "$space.3",
		note(ui.t("bots.mcp.hint")),
		ui.show(function(): boolean
			local p = ctx.profile()
			return p ~= nil and #list:get() == 0
		end, note(ui.t("bots.mcp.empty"))),
		ui.each(list, function(_s: any, _i: State<number>, s: State<any>): Node
			return ServerRow { ctx = ctx, server = s }
		end, {
			key = function(s: any): string
				return s.id
			end,
			w_full = true,
			gap = "$zeronium.list.gap",
		}),
		ui.row {
			w_full = true,
			justify = "end",
			ds.Button {
				ui.t("bots.mcp.manage"),
				id = "bot-mcp-manage",
				tone = "secondary",
				size = "sm",
				on_click = function()
					route.settings("mcp")
				end,
			},
		},
	}
end)

---------------------------------------------------------------- the page

export type Props = { project: sessions.Project }

M.Page = ui.component(function(props: Props): Node
	local space, device = props.project.id, props.project.device
	local busy = ui.use_state(false)

	local function entry(): Entry?
		return profiles:get()[space]
	end
	local function profile(): bots.Profile?
		local e = entry()
		return if e then e.profile else nil
	end
	local function took(p: any)
		if type(p) == "table" and p.space then
			profiles:set_key(space, { state = "ready", profile = p })
		end
	end
	local function load(quiet: boolean)
		local was = profiles:peek()[space]
		if not quiet then
			profiles:set_key(space, { state = "loading", profile = if was then was.profile else nil })
		end
		bots.profile(space, device):after(took, function(err: any)
			if quiet then
				return
			end
			local m = said(err)
			local before = profiles:peek()[space]
			profiles:set_key(space, {
				state = if m == "unsupported" then "unsupported" else "failed",
				message = m,
				profile = if before then before.profile else nil,
			})
		end)
	end
	ui.effect(function()
		load(false)
	end)
	ui.every(REFRESH_MS, function(): boolean
		if not busy:peek() then
			load(true)
		end
		return true
	end)

	local function change(c: { [string]: any }, done: ((p: bots.Profile) -> ())?)
		busy:set(true)
		bots.update(space, device, c):after(function(p: any)
			busy:set(false)
			took(p)
			if done then
				done(p)
			end
		end, function(err: any)
			busy:set(false)
			toast.show { title = locale.s("bots.page.change_failed"), body = said(err), tone = "danger" }
		end)
	end
	local ctx: Ctx = {
		space = space,
		device = device,
		profile = profile,
		busy = busy,
		change = change,
		local_device = function(): boolean
			local here = sessions.here:get()
			return here == nil or here == device
		end,
	}

	local section = ui.use_state(sections:peek()[space] or "instructions")
	local function name(): string
		for _, p in sessions.projects:get() do
			if p.id == space then
				return p.name
			end
		end
		return props.project.name
	end
	local function showing(id: string): () -> boolean
		return function(): boolean
			local e = entry()
			return section:get() == id and e ~= nil and e.profile ~= nil
		end
	end

	return ui.column {
		id = "bot-page",
		role = "group",
		label = ui.t("bots.page.label"),
		w_full = true,
		gap = "$space.4",
		ui.row {
			w_full = true,
			gap = "$space.3",
			items = "center",
			px = "$space.2",
			ui.row {
				w = 32,
				h = 32,
				shrink = 0,
				rounded = "$radius.lg",
				bg = "$hover",
				items = "center",
				justify = "center",
				color = "$text.secondary",
				Icon { name = "bot", size = 18 },
			},
			ui.column {
				grow = 1,
				min_w = 0,
				gap = "$space.1",
				ui.text { name, id = "bot-page-name", literal = true, truncate = true, text_size = "$font.size.lg", weight = "$font.weight.semibold", color = "$text.primary" },
				ui.text { ui.t("bots.page.kind"), text_size = "$font.size.sm", color = "$text.tertiary" },
			},
		},
		ds.Tabs {
			value = section,
			size = "sm",
			label = ui.t("bots.page.label"),
			options = {
				{ value = "instructions", label = ui.t("bots.sections.instructions") },
				{ value = "knowledge", label = ui.t("bots.sections.knowledge") },
				{ value = "memory", label = ui.t("bots.sections.memory") },
				{ value = "skills", label = ui.t("bots.sections.skills") },
				{ value = "mcp", label = ui.t("bots.sections.mcp") },
			},
			on_change = function(v: any)
				sections:set_key(space, v)
			end,
		},
		ui.show(function(): boolean
			local e = entry()
			return e == nil or (e.state == "loading" and e.profile == nil)
		end, note(ui.t("bots.page.loading"))),
		ui.show(function(): boolean
			local e = entry()
			return e ~= nil and e.state == "unsupported"
		end, note(ui.t("bots.page.unsupported"))),
		ui.show(function(): boolean
			local e = entry()
			return e ~= nil and e.state == "failed"
		end, ui.column {
			w_full = true,
			gap = "$space.2",
			note(function(): string
				local e = entry()
				return locale.s("bots.page.failed", { message = if e and e.message then e.message else "" })
			end),
			PanelHome.Row {
				id = "bot-page-retry",
				icon = "refresh",
				label = ui.t("bots.page.retry"),
				on_click = function()
					load(false)
				end,
			},
		}),
		ui.show(showing("instructions"), Instructions(ctx)),
		ui.show(showing("knowledge"), Knowledge(ctx)),
		ui.show(showing("memory"), Memory(ctx)),
		ui.show(showing("skills"), Skills(ctx)),
		ui.show(showing("mcp"), Servers(ctx)),
	}
end)

return M

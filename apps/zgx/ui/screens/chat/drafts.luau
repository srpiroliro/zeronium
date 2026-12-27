-- Unsent new-chat drafts: each lives as a draft chat in its project's sidebar list and opens as the welcome screen with its message, attachments, and settings intact.

local locale = require("@ds/locale")
local AttachmentMentions = require("@ds/attachment_mentions")
local ComposerAtoms = require("@ds/composer_atoms")

local M = {}

M.PREFIX = "draft-"

export type DraftChat = {
	id: string,
	project: string?,
	device: string?,
	checkout: string?,
	branch: string?,
	model: string?,
	effort: string?,
	fast: boolean?,
	options: { [string]: string }?,
	access: string?,
	plan: boolean?,
	text: string,
	atoms: { ComposerAtoms.AtomEntry }?,
	cargo: { any }?,
	quotes: { [string]: string }?,
	created: number,
	updated: number,
}

local function uuid(): string
	local hex = "0123456789abcdef"
	local out = table.create(32)
	for i = 1, 32 do
		local n = math.random(1, 16)
		if i == 13 then
			n = 5
		elseif i == 17 then
			n = 9 + (n % 4)
		end
		out[i] = string.sub(hex, n, n)
	end
	local s = table.concat(out)
	return `{string.sub(s, 1, 8)}-{string.sub(s, 9, 12)}-{string.sub(s, 13, 16)}-{string.sub(s, 17, 20)}-{string.sub(s, 21, 32)}`
end

function M.is_draft(id: string?): boolean
	return type(id) == "string" and string.sub(id, 1, #M.PREFIX) == M.PREFIX
end

function M.new_id(): string
	return M.PREFIX .. uuid()
end

function M.has_content(text: string?, cargo: { any }?): boolean
	if type(text) == "string" and string.find(text, "%S") ~= nil then
		return true
	end
	if type(cargo) == "table" and #cargo > 0 then
		return true
	end
	return false
end

local function clone_draft(d: DraftChat): DraftChat
	local copy = table.clone(d)
	if type(d.options) == "table" then
		copy.options = table.clone(d.options)
	end
	if type(d.atoms) == "table" then
		copy.atoms = table.clone(d.atoms)
	end
	if type(d.cargo) == "table" then
		copy.cargo = table.clone(d.cargo)
	end
	if type(d.quotes) == "table" then
		copy.quotes = table.clone(d.quotes)
	end
	return copy
end

local function sanitize_project(p: string?): string?
	if p == nil or p == "" or p == "none" then
		return nil
	end
	return p
end

local saved = ui.persist("chat_draft_chats", {} :: { [string]: DraftChat })
local legacy_new = ui.persist("chat_new_draft", nil :: any)
local live = ui.shared("chat.draft_chats", {} :: { [string]: DraftChat })

do
	local cur = live:peek()
	if next(cur) == nil then
		local stored = saved:peek()
		local all: { [string]: DraftChat } = {}
		local any = false
		if type(stored) == "table" then
			for id, d in stored do
				if type(id) == "string" and M.is_draft(id) and type(d) == "table" and M.has_content(d.text, d.cargo) then
					local item = clone_draft(d)
					item.id = id
					item.project = sanitize_project(item.project)
					if type(item.atoms) == "table" then
						item.atoms = ComposerAtoms.restyle(item.atoms)
					end
					all[id] = item
					any = true
				end
			end
		end
		if not any then
			local was = legacy_new:peek()
			if type(was) == "table" and M.has_content(was.text, was.cargo) then
				local id = M.new_id()
				local now = os.time()
				local defaults = ui.persist("chat_new_defaults", {} :: any):peek()
				local item: DraftChat = {
					id = id,
					project = if type(defaults) == "table" then sanitize_project(defaults.project) else nil,
					device = if type(defaults) == "table" and type(defaults.device) == "string" then defaults.device else nil,
					checkout = if type(defaults) == "table" and type(defaults.checkout) == "string" then defaults.checkout else nil,
					branch = if type(defaults) == "table" and type(defaults.branch) == "string" then defaults.branch else nil,
					model = if type(defaults) == "table" and type(defaults.model) == "string" then defaults.model else nil,
					effort = if type(defaults) == "table" and type(defaults.effort) == "string" then defaults.effort else nil,
					fast = if type(defaults) == "table" then defaults.fast == true else false,
					options = if type(defaults) == "table" and type(defaults.options) == "table" then table.clone(defaults.options) else {},
					access = if type(defaults) == "table" and type(defaults.access) == "string" then defaults.access else "full",
					plan = if type(defaults) == "table" then defaults.plan == true else false,
					text = if type(was.text) == "string" then was.text else "",
					atoms = if type(was.atoms) == "table" then ComposerAtoms.restyle(was.atoms) else {},
					cargo = if type(was.cargo) == "table" then table.clone(was.cargo) else {},
					quotes = if type(was.quotes) == "table" then table.clone(was.quotes) else {},
					created = now,
					updated = now,
				}
				all[id] = item
				any = true
				saved:set(all)
				legacy_new:set(nil)
			end
		end
		if any then
			live:set(all)
		end
	end
end

local SAVE_EVERY = 250
local saved_at = -math.huge
local save_pending = false
local save_cancel: (() -> ())? = nil

local function write_saved()
	save_pending = false
	if save_cancel then
		save_cancel()
		save_cancel = nil
	end
	saved_at = ui.now()
	local out: { [string]: DraftChat } = {}
	for id, d in live:peek() do
		out[id] = clone_draft(d)
	end
	saved:set(out)
end

local function schedule_save(immediate: boolean?)
	if immediate then
		write_saved()
		return
	end
	local wait = SAVE_EVERY - (ui.now() - saved_at)
	if wait <= 0 then
		write_saved()
	elseif not save_pending then
		save_pending = true
		save_cancel = ui.after(wait, write_saved)
	end
end

function M.flush()
	if save_pending or next(live:peek()) ~= nil or next(saved:peek()) ~= nil then
		write_saved()
	end
end

-- Tracks a draft currently in the middle of `sessions.create` so route guards don't redirect away before the real chat opens.
local sending_id: string? = nil

function M.begin_send(id: string?): DraftChat?
	if not id or not M.is_draft(id) then
		return nil
	end
	sending_id = id
	return M.remove(id)
end

function M.end_send(id: string?)
	if id == nil or sending_id == id then
		sending_id = nil
	end
end

function M.is_sending(id: string?): boolean
	return id ~= nil and sending_id == id
end

M.all = live

function M.get(id: string?): DraftChat?
	if not id or not M.is_draft(id) then
		return nil
	end
	return live:get()[id]
end

function M.peek(id: string?): DraftChat?
	if not id or not M.is_draft(id) then
		return nil
	end
	return live:peek()[id]
end

function M.list(): { DraftChat }
	local out: { DraftChat } = {}
	for _, d in live:get() do
		table.insert(out, d)
	end
	table.sort(out, function(a: DraftChat, b: DraftChat): boolean
		if a.updated ~= b.updated then
			return a.updated > b.updated
		end
		if a.created ~= b.created then
			return a.created > b.created
		end
		return a.id < b.id
	end)
	return out
end

function M.upsert(d: DraftChat, immediate: boolean?): DraftChat
	local item = clone_draft(d)
	item.project = sanitize_project(item.project)
	live:set_key(item.id, item)
	schedule_save(immediate)
	return item
end

function M.patch(id: string, fields: { [string]: any }, immediate: boolean?): DraftChat?
	local existing = live:peek()[id]
	if not existing then
		return nil
	end
	local item = clone_draft(existing)
	local changed = false
	for k, v in fields do
		local val = if k == "project" then sanitize_project(v) else v
		if k == "project" and v == "none" then
			val = nil
		end
		if (item :: any)[k] ~= val then
			(item :: any)[k] = val
			changed = true
		end
	end
	if not changed then
		if immediate and save_pending then
			write_saved()
		end
		return existing
	end
	live:set_key(id, item)
	schedule_save(immediate)
	return item
end

function M.remove(id: string): DraftChat?
	local cur = live:peek()
	local existing = cur[id]
	if not existing then
		return nil
	end
	live:set_key(id, nil)
	write_saved()
	return existing
end

function M.restore(d: DraftChat): DraftChat
	return M.upsert(d, true)
end

function M.remove_for_project(project_id: string)
	local cur = live:peek()
	local next_map: { [string]: DraftChat }? = nil
	for id, d in cur do
		if d.project == project_id then
			next_map = next_map or table.clone(cur)
			;(next_map :: { [string]: DraftChat })[id] = nil
		end
	end
	if next_map then
		live:set(next_map)
		write_saved()
	end
end

local function clip_utf8(s: string, max_chars: number): string
	local ok, off = pcall(utf8.offset, s, max_chars + 1)
	if ok and type(off) == "number" then
		return string.sub(s, 1, off - 1)
	end
	if #s > max_chars * 4 then
		return string.sub(s, 1, max_chars * 4)
	end
	return s
end

function M.preview(d: DraftChat): string
	local raw = if type(d.text) == "string" then AttachmentMentions.prompt(d.text) else ""
	if raw ~= "" then
		for line in string.gmatch(raw, "[^\r\n]+") do
			local trimmed = string.match(string.gsub(line, "%s+", " "), "^%s*(.-)%s*$") or ""
			if trimmed ~= "" then
				return clip_utf8(trimmed, 120)
			end
		end
	end
	local cargo = d.cargo
	if type(cargo) == "table" and #cargo > 0 then
		if #cargo == 1 then
			local item = cargo[1]
			if type(item) == "table" and type(item.name) == "string" and item.name ~= "" then
				return clip_utf8(item.name, 120)
			end
		end
		return locale.s("shell.sidebar.draft_attachments", { n = #cargo })
	end
	return locale.s("shell.sidebar.draft.title")
end

return M

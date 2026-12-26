-- Draft chat entries created when a terminal is opened on a new chat, kept in desktop UI state
-- until the user sends a first message (graduating into a real chat) or closes/discards the draft.

local M = {}

M.PREFIX = "draft-"

export type Draft = {
	id: string,
	project: string?,
	device: string?,
	branch: string?,
	checkout: string?,
	title: string?,
	preview: string?,
	created: number,
	updated: number,
}

M.list = ui.state("shell_drafts", {} :: { Draft })
local next_id = ui.state("shell_drafts_next_id", 1)

function M.is_draft(id: string?): boolean
	return type(id) == "string" and string.sub(id, 1, #M.PREFIX) == M.PREFIX
end

function M.get(id: string?): Draft?
	if not M.is_draft(id) then
		return nil
	end
	for _, d in M.list:get() do
		if d.id == id then
			return d
		end
	end
	return nil
end

function M.peek(id: string?): Draft?
	if not M.is_draft(id) then
		return nil
	end
	for _, d in M.list:peek() do
		if d.id == id then
			return d
		end
	end
	return nil
end

local function clean_project(project: string?): string?
	if type(project) ~= "string" or project == "" or project == "none" then
		return nil
	end
	return project
end

function M.preview_of(text: string?): string?
	if type(text) ~= "string" or text == "" then
		return nil
	end
	for line in string.gmatch(text, "[^\r\n]+") do
		local compact = string.match(string.gsub(line, "%s+", " "), "^%s*(.-)%s*$")
		if compact and compact ~= "" then
			local len = utf8.len(compact)
			if len and len > 60 then
				local cut = utf8.offset(compact, 61)
				if cut then
					return string.sub(compact, 1, cut - 1)
				end
			end
			return compact
		end
	end
	return nil
end

function M.title_of(d: Draft, fallback: string): string
	if type(d.title) == "string" and d.title ~= "" then
		return d.title
	end
	if type(d.preview) == "string" and d.preview ~= "" then
		return d.preview
	end
	return fallback
end

function M.create(opts: {
	project: string?,
	device: string?,
	branch: string?,
	checkout: string?,
	preview: string?,
}?): Draft
	local n = next_id:peek()
	next_id:set(n + 1)
	local now = os.time()
	local d: Draft = {
		id = `{M.PREFIX}{n}`,
		project = clean_project(if opts then opts.project else nil),
		device = if opts then opts.device else nil,
		branch = if opts then opts.branch else nil,
		checkout = if opts then opts.checkout else nil,
		preview = if opts then M.preview_of(opts.preview) else nil,
		created = now,
		updated = now,
	}
	M.list:insert(1, d)
	return d
end

function M.update(id: string, patch: { [string]: any })
	local list = M.list:peek()
	for i, d in list do
		if d.id == id then
			local next_d = table.clone(d)
			local changed = false
			if patch.project ~= nil then
				local p = clean_project(if patch.project == false then nil else patch.project)
				if next_d.project ~= p then
					next_d.project = p
					changed = true
				end
			end
			if patch.device ~= nil then
				local dev = if patch.device == false then nil else patch.device
				if next_d.device ~= dev then
					next_d.device = dev
					changed = true
				end
			end
			if patch.branch ~= nil then
				local b = if patch.branch == false then nil else patch.branch
				if next_d.branch ~= b then
					next_d.branch = b
					changed = true
				end
			end
			if patch.checkout ~= nil then
				local co = if patch.checkout == false then nil else patch.checkout
				if next_d.checkout ~= co then
					next_d.checkout = co
					changed = true
				end
			end
			if patch.preview ~= nil then
				local prev = if patch.preview == false then nil else M.preview_of(patch.preview)
				if next_d.preview ~= prev then
					next_d.preview = prev
					changed = true
				end
			end
			if patch.title ~= nil then
				local t = if type(patch.title) == "string" then string.match(patch.title, "^%s*(.-)%s*$") else nil
				if t == "" then
					t = nil
				end
				if next_d.title ~= t then
					next_d.title = t
					changed = true
				end
			end
			if changed then
				local out = table.clone(list)
				out[i] = next_d
				M.list:set(out)
			end
			return
		end
	end
end

function M.rename(id: string, title: string)
	local trimmed = string.match(title, "^%s*(.-)%s*$") or ""
	M.update(id, { title = if trimmed ~= "" then string.sub(trimmed, 1, 200) else false })
end

function M.remove(id: string): Draft?
	local list = M.list:peek()
	for i, d in list do
		if d.id == id then
			local out = table.clone(list)
			table.remove(out, i)
			M.list:set(out)
			return d
		end
	end
	return nil
end

return M

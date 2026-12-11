--!strict
-- Bot projects' host calls (src/bots.rs), one place, so a fixture stands in for them.
-- A bot project is a project Zeronium keeps for the person: its instructions,
-- knowledge, memory, skills and MCP servers, never a folder they pick.

local M = {}

export type Note = { path: string, bytes: number, modified_ms: number? }
export type Skill = { name: string, description: string }
export type SkillWhole = { name: string, description: string, body: string }
export type Server = {
	id: string,
	name: string,
	agent_name: string,
	account: string?,
	status: string,
	enabled: boolean,
	attached: boolean,
}
export type Profile = {
	space: string,
	device: string,
	name: string,
	kind: string,
	instructions: string,
	skills: { Skill },
	knowledge: { Note },
	memory: { Note },
	memory_index: string,
	mcp: { Server },
	skill: SkillWhole?,
}
export type Library = { skills: { Skill }, skill: SkillWhole? }

local function call(name: string, arg: any): any
	local ok, promise = pcall(ui.call, name, arg)
	if ok then
		return promise
	end
	return {
		after = function(_self: any, _done: any, failed: ((any) -> ())?)
			if failed then
				failed({ message = "unsupported" })
			end
		end,
	}
end

--- The words of a failed call.
function M.said(err: any): string
	if type(err) == "table" and err.message then
		return tostring(err.message)
	end
	return tostring(err)
end

function M.create(fields: { name: string, instructions: string?, skills: { string }?, mcp: { string }?, device: string? }): any
	return call("bots.create", fields)
end

function M.profile(space: string, device: string?, skill: string?): any
	return call("bots.profile", { space = space, device = device, skill = skill })
end

--- A change to a bot: `{ op = "instructions" | "attach" | "detach" | "write_skill" |
--- "remove_skill" | "add_skill" | "write_note" | "remove_note" | "import", … }`.
function M.update(space: string, device: string?, change: { [string]: any }): any
	local arg = table.clone(change)
	arg.space, arg.device = space, device
	return call("bots.update", arg)
end

function M.library(skill: string?): any
	return call("bots.library", { skill = skill })
end

--- `{ op = "save" | "save_from_project" | "remove", … }`.
function M.library_update(change: { [string]: any }): any
	return call("bots.library_update", change)
end

function M.pick_files(title: string): any
	return call("bots.pick_files", { title = title })
end

--- A skill's name from what the person typed: "Weekly Report" → "weekly-report".
function M.skill_name(text: string): string
	local out = string.lower(text)
	out = string.gsub(out, "[^%w]+", "-")
	out = string.gsub(out, "^%-+", "")
	out = string.gsub(out, "%-+$", "")
	return string.sub(out, 1, 64)
end

function M.valid_skill_name(name: string): boolean
	return #name > 0
		and #name <= 64
		and string.match(name, "^[a-z0-9%-]+$") ~= nil
		and string.sub(name, 1, 1) ~= "-"
		and string.sub(name, -1) ~= "-"
		and string.find(name, "--", 1, true) == nil
end

--- A note's file name from a title: "Refund policy" → "refund-policy.md".
function M.note_path(title: string): string
	local stem = M.skill_name(title)
	return (if stem == "" then "note" else stem) .. ".md"
end

--- What a size reads as: 820 B, 12 KB, 3.4 MB.
function M.size(bytes: number): string
	if bytes < 1024 then
		return `{bytes} B`
	elseif bytes < 1024 * 1024 then
		return `{math.max(1, math.floor(bytes / 1024 + 0.5))} KB`
	end
	return string.format("%.1f MB", bytes / (1024 * 1024))
end

--- The memory index's entries: each `- [Title](file.md) — what it says` line (or any
--- other `- ` line), as `{ title, detail, file }`.
function M.memory_entries(index: string): { { title: string, detail: string, file: string? } }
	local out = {}
	for line in string.gmatch(index .. "\n", "([^\n]*)\n") do
		local item = string.match(line, "^%s*[-*]%s+(.+)$")
		if item then
			local title, file, rest = string.match(item, "^%[(.-)%]%((.-)%)%s*(.*)$")
			if title then
				local detail = string.gsub(rest or "", "^[—–:%-]+%s*", "")
				table.insert(out, { title = title, detail = detail, file = file })
			else
				table.insert(out, { title = item, detail = "", file = nil })
			end
		end
	end
	return out
end

return M

-- The composer's context panel for an open chat: the MCP servers and skills
-- its agent carries, asked of the device that runs the chat each time the
-- panel opens (`chat.context` → `GetChatContext`). Display only.
local locale = require("@ds/locale")
local ContextPanel = require("@ds/context_panel")
local route = require("@app/screens/shell/route")

export type Entry = { state: "loading" | "ready" | "failed", context: ContextPanel.Context?, error: string? }

local M = {}

local entries = ui.state("chat_context_panel", {} :: { [string]: Entry })

local function said(err: any): string
	if type(err) == "string" and err ~= "" then
		return err
	elseif type(err) == "table" and type(err.message) == "string" then
		return err.message
	end
	return locale.s("ds.context_panel.failed")
end

local function put(chat: string, entry: Entry)
	local next = table.clone(entries:peek())
	next[chat] = entry
	entries:set(next)
end

function M.load(chat: string, device: string?)
	local was = entries:peek()[chat]
	-- Keep showing what the last answer said while the new one comes.
	put(chat, { state = "loading", context = if was then was.context else nil })
	ui.call("chat.context", { chat = chat, device = device or "" }):after(function(got: any)
		put(chat, { state = "ready", context = got })
	end, function(err: any)
		local now = entries:peek()[chat]
		put(chat, { state = "failed", context = if now then now.context else nil, error = said(err) })
	end)
end

export type Open = { id: string, device: string?, harness: string?, model_label: string? }

-- The panel's props for whichever chat `open` returns.
function M.panel(open: () -> Open?, harness_label: (id: string) -> string?): ContextPanel.Props
	local function entry(): Entry?
		local s = open()
		return if s then entries:get()[s.id] else nil
	end
	local function harness_name(): string?
		local s = open()
		return if s and s.harness then harness_label(s.harness) else nil
	end
	return {
		agent = function(): string?
			local s = open()
			local name = harness_name()
			if s and name and s.model_label and s.model_label ~= "" then
				return `{name} · {s.model_label}`
			end
			return name or (if s then s.model_label else nil)
		end,
		harness_name = harness_name,
		context = function(): ContextPanel.Context?
			local e = entry()
			return if e then e.context else nil
		end,
		loading = function(): boolean
			local e = entry()
			return e ~= nil and e.state == "loading"
		end,
		error = function(): string?
			local e = entry()
			return if e and e.state == "failed" then e.error else nil
		end,
		on_load = function()
			local s = open()
			if s then
				M.load(s.id, s.device)
			end
		end,
		on_manage_servers = function()
			route.settings("mcp")
		end,
	}
end

return M

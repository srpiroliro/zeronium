-- Zeronium's own `/` commands, beside the agent's (crates/ui/src/composer.rs `WorkspaceCommand`, run by shell.rs): each does something in the window rather than goin

local locale = require("@ds/locale")

local M = {}

export type Command = { name: string, detail: string, chat: boolean }

M.CATALOG = {
	{ name = "model", detail = "Zeronium: choose agent, model, and reasoning", chat = false },
	{ name = "new", detail = "Zeronium: start a new conversation", chat = false },
	{ name = "resume", detail = "Zeronium: search and open conversations", chat = false },
	{ name = "settings", detail = "Zeronium: open settings", chat = false },
	{ name = "files", detail = "Zeronium: open project files", chat = true },
	{ name = "terminal", detail = "Zeronium: open a terminal", chat = true },
	{ name = "rename", detail = "Zeronium: rename this conversation", chat = true },
	{ name = "stop", detail = "Zeronium: stop the active run", chat = true },
} :: { Command }

function M.rows(taken: { [string]: boolean }, in_chat: boolean): { any }
	local out = {}
	for _, c in M.CATALOG do
		if c.chat and not in_chat then
			continue
		end
		local name = c.name
		while taken[name] do
			name = `zeronium:{name}`
		end
		table.insert(out, {
			value = name,
			label = `/{name}`,
			detail = locale.s(`chat.zeronium_commands.{c.name}`),
			icon = "command",
			consume = true,
			zeronium = c.name,
		})
	end
	return out
end

function M.of_text(text: string, rows: { any }): string?
	local token = string.match(text, "^/([%w%./_:%-]+)%s*$")
	if not token then
		return nil
	end
	for _, r in rows do
		if r.zeronium and r.value == token then
			return r.zeronium
		end
	end
	return nil
end

function M.run(name: string, session: string?)
	local req: any = require
	if name == "model" then
		req("@app/screens/chat/shared").open_model_picker()
	elseif name == "new" then
		req("@app/screens/shell/route").new_chat()
	elseif name == "resume" then
		req("@app/screens/shell/view").palette:set(true)
	elseif name == "settings" then
		req("@app/screens/shell/route").settings()
	elseif name == "files" then
		req("@app/screens/panel").show_files()
	elseif name == "terminal" then
		req("@app/screens/panel").show_terminal()
	elseif name == "rename" and session then
		req("@app/screens/shell/sidebar").rename(session)
	elseif name == "stop" and session then
		req("@app/screens/chat/store").interrupt(session)
	end
end

return M

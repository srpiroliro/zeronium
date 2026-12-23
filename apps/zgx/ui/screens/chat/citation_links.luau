local FileLinks = require("@app/screens/chat/file_links")

local M = {}

export type OpenContext = {
	session_id: () -> string?,
	cwd: () -> string?,
	project: () -> any?,
	route: any?,
	panel: any?,
	open_link: ((target: string) -> ())?,
	before_file: (() -> ())?,
}

function M.open(citation: any, ctx: OpenContext): boolean
	if type(citation) ~= "table" then
		return false
	end
	local target = citation.target
	if type(target) ~= "table" then
		return false
	end
	local kind = target.kind
	local sid = ctx.session_id()
	local panel = ctx.panel
	local project = if ctx.project then ctx.project() else nil

	if kind == "file" or kind == "document" then
		local raw_path = target.path
		if type(raw_path) == "string" and raw_path ~= "" then
			local resolved = FileLinks.resolve(raw_path, if ctx.cwd then ctx.cwd() else nil)
			local path = if resolved and not resolved.outside then resolved.path else raw_path
			if ctx.before_file then
				ctx.before_file()
			end
			if panel and panel.open_file and sid then
				local at: any = nil
				if type(target.line) == "number" and target.line > 0 then
					at = { line = target.line, end_line = target.endLine }
				end
				;(panel.open_file :: any)(sid, path, project, at)
				return true
			end
		end
		if type(target.url) == "string" and target.url ~= "" then
			if panel and panel.open_url and sid then
				return (panel.open_url :: any)(sid, target.url, project, nil, { quote = citation.quote }) == true
			end
			ui.invoke("open_url", target.url)
			return true
		end
		return false
	end

	if kind == "webPage" then
		local url = target.url
		if type(url) == "string" and url ~= "" then
			if panel and panel.open_url and sid then
				return (panel.open_url :: any)(sid, url, project, nil, { quote = citation.quote }) == true
			end
			ui.invoke("open_url", url)
			return true
		end
		return false
	end

	if kind == "chat" then
		local chat_id = target.chatId
		if type(chat_id) == "string" and chat_id ~= "" then
			if ctx.route and ctx.route.open_session then
				ctx.route.open_session(chat_id)
				return true
			end
			if ctx.open_link then
				ctx.open_link(`zeronium-chat:{chat_id}`)
				return true
			end
		end
		return false
	end

	return false
end

return M

-- Settings → Skills on the shell fixture, with the skill library answered from here.

local bots = require("@account/bots")

local LIBRARY = {
	skills = {
		{ name = "meeting-notes", description = "Turns a transcript into decisions and to-dos." },
		{ name = "summarize", description = "Summarizes long threads into five bullets." },
		{ name = "triage", description = "Sorts incoming tickets by urgency and topic." },
		{ name = "weekly-report", description = "Writes Friday's summary from the week's chats." },
	},
}

local function ok(value: any): any
	return {
		after = function(_self: any, on_ok: ((any) -> ())?)
			if on_ok then
				on_ok(value)
			end
		end,
	}
end

local b = bots :: any
b.library = function(): any
	return ok(LIBRARY)
end
b.library_update = function(): any
	return ok(LIBRARY)
end

return require("@app/shell_fixture")

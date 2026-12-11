-- The shell fixture with Atlas as a bot project: its sidebar mark and menu, and the
-- panel showing its setup in place of files and changes.

local sessions = require("@account/sessions")
local bots = require("@account/bots")

local function ok(value: any): any
	return {
		after = function(_self: any, on_ok: ((any) -> ())?)
			if on_ok then
				on_ok(value)
			end
		end,
	}
end

local ATLAS = {
	space = "atlas",
	device = "mac",
	name = "Atlas",
	kind = "bot",
	instructions = "# Atlas\n\nYou plan trips for the team: flights, hotels and a day-by-day plan.\nAsk before booking anything.\n",
	skills = { { name = "itinerary", description = "Turns a trip's bookings into a day-by-day plan." } },
	knowledge = { { path = "travel-policy.pdf", bytes = 182000, modified_ms = 1 } },
	memory = { { path = "MEMORY.md", bytes = 120, modified_ms = 1 } },
	memory_index = "# Memory\n\n- [Window seats](preferences.md) — Ada prefers window seats\n",
	mcp = {
		{ id = "gmail", name = "Gmail", agent_name = "gmail", account = "Work", status = "connected", enabled = true, attached = true },
	},
}

local b = bots :: any
b.profile = function(): any
	return ok(ATLAS)
end
b.update = function(): any
	return ok(ATLAS)
end
b.library = function(): any
	return ok({ skills = {} })
end

-- Whatever the shell fixture publishes, Atlas stays a bot.
ui.effect(function()
	local now = sessions.now:get()
	for i, p in now.projects or {} do
		if p.id == "atlas" and p.kind ~= "bot" then
			local copy = table.clone(now)
			local projects = table.clone(now.projects)
			local atlas = table.clone(p)
			atlas.kind = "bot"
			projects[i] = atlas
			copy.projects = projects
			sessions.now:set(copy)
			return
		end
	end
end)

return require("@app/shell_fixture")

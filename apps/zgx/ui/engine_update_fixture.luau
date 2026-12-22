ui.theme.strict("warn")
local ds = require("@ds")
ds.setup()
local Update = require("@app/screens/engine/update")
local sessions = require("@account/sessions") :: any

local dark = ui.shared("audit.dark", true)
local restarts = ui.state("test_engine_restarts", 0)
Update.call_restart = function(): any
	restarts:set(restarts:peek() + 1)
	return { after = function() end }
end

local chats = ui.state("test_engine_chats", {} :: { any })
ui.effect(function()
	sessions.now:set({ state = "ready", chats = chats:get(), archived = {}, devices = {}, projects = {} })
end)

ui.command {
	id = "state_port_taken",
	title = "Another app has the engine's port",
	run = function()
		ui.shared("engine.port", { taken = false } :: any):set({ taken = true, port = "27754" })
	end,
}

return ui.column {
	w = 240,
	p = "$space.2",
	theme = function()
		return if dark:get() then "zeronium-dark" else "zeronium-light"
	end,
	Update.Watch(),
	Update.Notice(),
}

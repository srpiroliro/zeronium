-- Isolated visual-audit fixture for Zeronium's own updates (DIV-032): the sidebar foot's
-- notice and the top bar's updates panel, with Zeronium rows for this Mac and other devices.
-- `scripts/ui-snap.sh --spec 'app_updates@900x560|!state_restart|~restart'` (see the `updates` preset).

ui.theme.strict("warn")
local ds = require("@ds")
ds.setup()

local Updates = require("@app/screens/shell/updates")

local updates = ui.shared("updates", { rows = {} })
local dark = ui.shared("audit.dark", true)

local function zeronium(device: string, fields: any): any
	local row: any = {
		id = `{device}:zeronium`,
		device = device,
		device_name = device,
		here = device == "imperium",
		connected = true,
		kind = "zeronium",
		harness = "zeronium",
		name = "Zeronium",
		phase = "available",
		installed = "0.3.29",
		latest = "0.3.30",
		active = false,
	}
	for k, v in fields do
		row[k] = v
	end
	return row
end

local CLAUDE = {
	id = "imperium:claude-code",
	device = "imperium",
	device_name = "imperium",
	here = true,
	connected = true,
	kind = "agent",
	harness = "claude-code",
	name = "Claude Code",
	mark = "claude",
	phase = "available",
	installed = "2.1.4",
	latest = "2.1.5",
	action = "update",
	active = false,
}

local BASE = zeronium("base", { action = "update" })
local EMPIRE = zeronium("empire", {
	message = "0.3.29 → 0.3.30 · update with zinstall",
	action = "copy",
	manual_command = "zinstall --pull",
})

ui.command {
	id = "state_restart",
	title = "This Mac's update is downloaded; other devices can update too",
	run = function()
		updates:set({ rows = { zeronium("imperium", { phase = "ready", action = "restart" }), CLAUDE, BASE, EMPIRE } })
	end,
}

ui.command {
	id = "state_devices",
	title = "This Mac is current; base and empire are behind",
	run = function()
		updates:set({ rows = { BASE, zeronium("studio", { action = "update" }), EMPIRE } })
	end,
}

ui.command {
	id = "state_downloading",
	title = "This Mac is downloading its update",
	run = function()
		updates:set({
			rows = {
				zeronium("imperium", { phase = "downloading", active = true, message = "Downloading 0.3.30… 42%" }),
			},
		})
	end,
}

return ui.row {
	w_full = true,
	h_full = true,
	theme = function()
		return if dark:get() then "zeronium-dark" else "zeronium-light"
	end,
	bg = "$background",
	ui.column {
		id = "fixture-sidebar",
		w = ui.raw(260, "a sidebar's width"),
		h_full = true,
		justify = "end",
		p = "$space.2",
		bg = "$zeronium.inset.bg",
		Updates.Notice(),
	},
	ui.column {
		grow = 1,
		h_full = true,
		items = "end",
		p = "$space.3",
		ui.show(Updates.shown, Updates.Button {}),
	},
	require("@ds/toast").Host {},
}

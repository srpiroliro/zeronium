-- Settings → Agent tools alone, answered by settings_stub (scripts/ui-snap.sh, tests/agent_tools.test.luau).
ui.theme.strict("warn")
local ds = require("@ds")
ds.setup()
ds.PrivateText.hidden:set(false)
require("./settings_stub")
local page = require("@app/screens/settings/agent_tools")

return ui.column {
	id = "page",
	w_full = true,
	h_full = true,
	p = "$space.6",
	page.view(),
}

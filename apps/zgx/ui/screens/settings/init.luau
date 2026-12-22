-- Settings' pages: General, Appearance, Notifications, Providers, Devices, Projects, and About.

local settings = require("@app/screens/shell/settings")
local route = require("@app/screens/shell/route")
local search = require("@app/screens/settings/search")
require("@app/screens/settings/chimes")

local general = require("@app/screens/settings/general")
local appearance = require("@app/screens/settings/appearance")
local activity_page = require("@app/screens/settings/activity")
local notifications = require("@app/screens/settings/notifications")
local providers = require("@app/screens/settings/providers")
local mcp_page = require("@app/screens/settings/mcp")
local skills_page = require("@app/screens/settings/skills")
local agent_tools = require("@app/screens/settings/agent_tools")
local devices = require("@app/screens/settings/devices")
local projects_page = require("@app/screens/settings/projects")
local files = require("@app/screens/settings/files")
local browser = require("@app/screens/settings/browser")
local browser_history = require("@app/screens/settings/browser_history")
local shortcuts = require("@app/screens/settings/shortcuts")
local voice = require("@app/screens/settings/voice")
local appshots = require("@app/screens/settings/appshots")
local about = require("@app/screens/settings/about")

type Module = { ID: string, TITLE: string, view: () -> Node }

local function ahead(): string
	for _, id in settings.pages:peek() do
		if id == "plugins" or id == "archived" then
			return id
		end
	end
	return "archived"
end

local function add(m: Module, icon: string, group: string, private: boolean?)
	settings.add {
		id = m.ID,
		title = m.TITLE,
		icon = icon,
		group = group,
		view = m.view,
		before = ahead(),
		private = private,
	}
end

add(general, "settings-minimalistic", "Personal")
add(appearance, "tuning", "Personal")
add(activity_page, "inbox", "Personal")
add(notifications, "bell", "Personal")
add(voice, "microphone", "Personal")
add(files, "folder", "Personal")
add(shortcuts, "keyboard", "Personal")
add(appshots, "gallery", "Personal")
add(browser, "global", "Browser")
add(browser_history, "clock-circle", "Browser")
add(providers, "widget", "Devices")
add(mcp_page, "remote-server", "Devices", true)
add(skills_page, "magic-stick", "Devices")
add(agent_tools, "command", "Devices")
add(devices, "laptop", "Devices")
add(projects_page, "folder-with-files", "Devices")
settings.add {
	id = about.ID,
	title = about.TITLE,
	icon = "info-square",
	group = "Zeronium",
	view = about.view,
}

settings.head(search.Field, {
	replaces = function(): boolean
		return search.query:get() ~= ""
	end,
})

ui.effect(function()
	local r = route.current:get()
	if r.name == "settings" and (r.page == "account" or r.page == "profile" or r.page == "members" or r.page == "cloud" or r.page == "billing") then
		route.settings("devices")
	end
end)

return {}

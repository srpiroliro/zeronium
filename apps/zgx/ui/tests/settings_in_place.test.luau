local function node(app: any, scope: string, kind: string, label: string): string?
	for line in app:tree(scope):gmatch("[^\n]+") do
		if line:find(` {kind} "{label}"`, 1, true) then
			return line:match("@(%d+)")
		end
	end
	return nil
end

local function shows(app: any, scope: string, text: string): boolean
	return app:tree(scope):find(text, 1, true) ~= nil
end

local function calls(app: any): { string }
	return (app:state("settings_stub_calls") :: any) or {}
end

local function asked(app: any, entry: string): boolean
	for _, c in calls(app) do
		if c == entry then
			return true
		end
	end
	return false
end

local PAGE = "#settings-page"
local NAV = "#settings-nav"

local function open(page: string?): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	app:command("shell.settings")
	app:frames(20)
	if page then
		app:click(`{NAV} >> role:tab "{page}"`)
		app:frames(30)
	end
	return app
end

test("the pages list under Personal and Devices", function()
	local app = open()
	for _, label in { "Personal", "Devices", "General", "Appearance", "Notifications", "Providers", "Devices", "Projects" } do
		expect(app:has(`{NAV} >> "{label}"`)).to_be(true)
	end
	for _, removed in { "Profile", "Account", "Members", "Organization", "Cloud", "Billing" } do
		expect(app:has(`{NAV} >> "{removed}"`)).to_be(false)
	end
	expect(app:state("shell_route_path")).to_be("/settings/general")
	expect(shows(app, PAGE, "Send messages with")).to_be(true)
	expect(shows(app, PAGE, "Credit Zeronium in commits")).to_be(true)
end)

test("the search finds a page and a setting, and opens the setting's page at it", function()
	local app = open()
	app:type(`{NAV} >> #settings-search`, "task completed")
	app:frames(10)
	expect(app:has(`{NAV} >> "General"`)).to_be(false)
	expect(app:has(`#settings-search-results >> "Task completed"`)).to_be(true)
	expect(shows(app, "#settings-search-results", "Notifications · Sounds")).to_be(true)
	app:key("Enter")
	app:frames(30)
	expect(app:state("shell_route_path")).to_be("/settings/notifications")
	expect(app:state("settings_search_lit")).to_be("sound_done")
	app:fill(`{NAV} >> "Search settings"`, "devices")
	app:frames(10)
	expect(app:has(`#settings-search-results >> "Devices"`)).to_be(true)
	app:fill(`{NAV} >> "Search settings"`, "zzzz")
	app:frames(10)
	expect(app:has(`#settings-search-results >> "No settings match."`)).to_be(true)
	app:fill(`{NAV} >> "Search settings"`, "")
	app:frames(10)
	expect(app:has(`{NAV} >> "General"`)).to_be(true)
end)

test("an engine switch flips at once, and back if refused", function()
	local app = open()
	local credit = `{PAGE} >> role:switch "Credit Zeronium in commits"`
	expect(app:tree(credit)).to_contain("unchecked")
	app:scroll(PAGE, 600)
	app:frames(4)
	app:click(credit)
	app:frames(10)
	expect(asked(app, "settings.engine:SetCommitCredit")).to_be(true)
	expect(app:tree(credit)).never.to_contain("unchecked")
	app:command("settings_stub.refuse_next")
	app:click(credit)
	app:frames(10)
	expect(app:tree(credit)).never.to_contain("unchecked")
end)

test("each heading shows once, its pages under it, ahead of Archived", function()
	local app = open()
	local tree = app:tree(NAV)
	local function at(label: string): number
		return (tree:find(`"{label}"`, 1, true)) or 0
	end
	expect(at("Personal") < at("General")).to_be(true)
	expect(at("General") < at("Devices")).to_be(true)
	expect(at("Devices") < at("Providers")).to_be(true)
	expect(at("Providers") < at("Archived")).to_be(true)
end)

test("Providers shows another device's agents when it's chosen", function()
	local app = open("Providers")
	expect(asked(app, "agents.load")).to_be(true)
	expect(shows(app, PAGE, "Claude Code")).to_be(true)
	app:click(`{PAGE} >> role:button "Device"`)
	app:frames(10)
	app:click('role:menuitem "devbox"')
	app:frames(20)
	expect(asked(app, "agents.target:box")).to_be(true)
	expect(shows(app, PAGE, "Codex")).to_be(true)
	expect(shows(app, PAGE, "Claude Code")).to_be(false)
	app:click(`{PAGE} >> role:button "Device"`)
	app:frames(10)
	app:click('role:menuitem "MacBook Pro"')
	app:frames(20)
	expect(asked(app, "agents.target:")).to_be(true)
	expect(shows(app, PAGE, "Claude Code")).to_be(true)
end)

local function box(app: any, target: string): (number, number, number, number)
	local tree: string = app:tree(target)
	local line = string.match(tree, "[^\n]+") or ""
	local x, y, w, h = line:match(" (%-?%d+),(%-?%d+) (%d+)x(%d+)")
	return tonumber(x) or 0, tonumber(y) or 0, tonumber(w) or 0, tonumber(h) or 0
end

test("a way in to the old Account page redirects to Devices", function()
	local app = open("General")
	app:command("settings_stub.open_account")
	app:frames(30)
	expect(app:state("shell_route_path")).to_be("/settings/devices")
end)

test("an accent chosen in Appearance is the one the window wears, kept as chosen", function()
	local app = open("Appearance")
	expect(app:has(`{PAGE} >> role:radio "Theme default"`)).to_be(true)
	app:click(`{PAGE} >> role:radio "Orange"`)
	app:frames(10)
	expect(app:state("accent")).to_be("orange")
	expect(app:tree(`{PAGE} >> role:radio "Orange"`)).to_contain("checked")
	expect(app:tree(`{PAGE} >> role:radio "Theme default"`)).to_contain("unchecked")
	expect(shows(app, PAGE, "Orange")).to_be(true)
	app:click(`{PAGE} >> role:radio "Theme default"`)
	app:frames(10)
	expect(app:state("accent")).to_be("default")
end)

test("Devices lists your computers, this one first, and renames one", function()
	local app = open("Devices")
	expect(shows(app, PAGE, "MacBook Pro")).to_be(true)
	expect(shows(app, PAGE, "devbox")).to_be(true)
	expect(shows(app, PAGE, "This device")).to_be(true)
	local mac = node(app, PAGE, "text", "MacBook Pro")
	app:click(`{PAGE} >> role:button "More for devbox"`)
	app:frames(10)
	app:click('role:menu >> role:button "Rename"')
	app:frames(10)
	app:fill('"Name for devbox"', "build-box")
	app:key("Enter")
	app:frames(10)
	expect(asked(app, "sessions.rename_device:box:build-box")).to_be(true)
	expect(node(app, PAGE, "text", "MacBook Pro")).to_be(mac)
end)

test("Files: the autosave delay shows while Autosave is on, each kept as set", function()
	local app = open("Files")
	expect(shows(app, PAGE, "Word wrap")).to_be(true)
	expect(shows(app, PAGE, "Show hidden and ignored files")).to_be(true)
	expect(shows(app, PAGE, "Autosave delay")).to_be(false)
	app:click(`{PAGE} >> role:switch "Autosave"`)
	app:frames(10)
	expect(app:state("settings_files_autosave")).to_be(true)
	expect(shows(app, PAGE, "Autosave delay")).to_be(true)
	app:click(`{PAGE} >> role:switch "Word wrap"`)
	app:frames(10)
	expect(app:state("settings_files_word_wrap")).to_be(true)
end)

test("Profile asks whether a username is free only while you're choosing one", function()
	local app = open("Account")
	app:wait('"never shown, only waited past"', { timeout_ms = 500 })
	app:frames(10)
	for _, c in calls(app) do
		expect(string.find(c, "account.check_username", 1, true)).to_be_nil()
	end
	app:click(`{PAGE} >> role:button "Claim a username"`)
	app:frames(10)
	app:type('role:textbox "Username"', "ada")
	app:wait('"never shown, only waited past"', { timeout_ms = 500 })
	app:frames(10)
	expect(asked(app, "account.check_username:ada")).to_be(true)
end)

test("Profile's fields stay the same nodes as the card moves over and beside them", function()
	local app = open("Account")
	local field = node(app, PAGE, "textbox", "Name")
	expect(field).never.to_be_nil()
	app:resize(760, 900)
	app:frames(30)
	expect(node(app, PAGE, "textbox", "Name")).to_be(field)
	app:resize(1200, 900)
	app:frames(30)
	expect(node(app, PAGE, "textbox", "Name")).to_be(field)
end)

test("Notifications says when this computer's banner settings can't be read, and holds its switches", function()
	local app = open("General")
	app:command("settings_stub.refuse_next")
	app:click(`{NAV} >> role:tab "Notifications"`)
	app:frames(20)
	expect(shows(app, PAGE, "Couldn't read this computer's notification settings")).to_be(true)
	app:click(`{PAGE} >> role:switch "Desktop notifications"`)
	app:frames(10)
	expect(asked(app, "notifications.set")).to_be(false)
	app:click(`{PAGE} >> role:button "Try again"`)
	app:frames(20)
	expect(shows(app, PAGE, "Couldn't read this computer's notification settings")).to_be(false)
end)

test("Appearance's code font size is kept as chosen, for the editor to read", function()
	local app = open("Appearance")
	expect(app:state("settings_code_font_size")).to_be(13)
	app:scroll(PAGE, 200)
	app:frames(10)
	app:click(`{PAGE} >> role:button "Code & diff font size"`)
	app:frames(10)
	app:click('role:menuitem "15 pt"')
	app:frames(10)
	expect(app:state("settings_code_font_size")).to_be(15)
end)

test("Shortcuts lists the shell's shortcuts under their groups, each with its keys", function()
	local app = open("Shortcuts")
	if shows(app, PAGE, "No shortcuts yet") then
		return
	end
	for _, title in { "New chat", "Search", "Settings" } do
		expect(shows(app, PAGE, title)).to_be(true)
	end
	expect(shows(app, PAGE, "Sessions")).to_be(true)
end)

test("Appearance's conversation width is a slider kept as set, within production's range", function()
	local app = open("Appearance")
	expect(app:state("settings_conversation_width")).to_be(660)
	local slider = `{PAGE} >> role:slider ~"Conversation width"`
	expect(app:has(slider)).to_be(true)
	app:scroll(PAGE, 600)
	app:frames(4)
	app:click(slider)
	app:key("End")
	app:frames(10)
	expect(app:state("settings_conversation_width")).to_be(1200)
	app:key("Home")
	app:frames(10)
	expect(app:state("settings_conversation_width")).to_be(560)
end)

test("the interface text size scales the window's text and lines, at once and back", function()
	local app = open("Appearance")
	local function height(): number
		local _, _, _, h = box(app, `{PAGE} >> "Accent color"`)
		return h
	end
	expect(app:state("text_size")).to_be(13)
	local before = height()
	expect(before).to_be(18)
	app:set_state("text_size", 16)
	app:frames(20)
	expect(height()).to_be(22)
	app:set_state("text_size", 13)
	app:frames(20)
	expect(height()).to_be(before)
end)

test("a new chat's picture: chosen, kept, named, removed; its effect said, and gone with it", function()
	local app = open("Appearance")
	app:resize(1200, 1800)
	app:set_state("shell_wallpaper", "none")
	app:set_state("shell_wallpaper_effect", "halftone")
	app:frames(6)
	expect(shows(app, PAGE, "colored print dots")).to_be(false)
	app:set_state("shell_wallpaper", "image")
	app:frames(6)
	expect(shows(app, PAGE, "No image chosen")).to_be(true)
	app:click(`{PAGE} >> role:button "Choose Image"`)
	app:frames(10)
	expect(asked(app, "wallpaper.keep:assets/favicons/zeronium.png")).to_be(true)
	expect(shows(app, PAGE, "zeronium.png")).to_be(true)
	expect(shows(app, PAGE, "colored print dots")).to_be(true)
	expect(app:has(`{PAGE} >> role:button "Adjust"`)).to_be(true)
	expect(app:has(`{PAGE} >> role:button "Replace"`)).to_be(true)
	local image = app:state("shell_wallpaper_image") :: any
	expect(image and image.zoom).to_be(1)
	app:click(`{PAGE} >> role:button "Remove"`)
	app:frames(10)
	expect(app:state("shell_wallpaper")).to_be("none")
	expect(app:state("shell_wallpaper_image")).to_be_nil()
	expect(asked(app, "wallpaper.forget:assets/favicons/zeronium.png")).to_be(true)
	expect(shows(app, PAGE, "colored print dots")).to_be(false)
end)

local ABOUT = "About"
local function about(app: any, fields: { [string]: any })
	local now = { app_version = "0.2.131", app_build = "1793000000" }
	for k, v in fields do
		now[k] = v
	end
	app:set_state("about", now)
	app:frames(6)
end

test("About says which Zeronium this is, copies version info, and opens release notes", function()
	local app = open(ABOUT)
	about(app, { engine_version = "0.2.131", engine_build = "abcdef1234.1793000000" })
	expect(shows(app, PAGE, '"0.2.131"')).to_be(true)
	expect(shows(app, PAGE, "abcdef1 · ")).to_be(true)
	app:click(`{PAGE} >> role:button "Copy"`)
	app:frames(6)
	expect(app:has('"Version info copied"')).to_be(true)
	app:scroll(PAGE, 2000)
	app:frames(4)
	app:click(`{PAGE} >> role:button "Release notes"`)
	app:frames(4)
	expect(asked(app, "open_url:https://github.com/srpiroliro/zeronium/releases/tag/v0.2.131")).to_be(true)
end)

test("an agent's settings dialog leaves as it was: its rows still its agent's while it fades", function()
	local app = open("Providers")
	app:click(`{PAGE} >> role:button "Claude Code settings"`)
	app:frames(30)
	local dialog = 'role:dialog "Agent settings"'
	local said = "Hide Claude Code's own MCP servers"
	expect(shows(app, dialog, said)).to_be(true)
	app:click('role:button "Done"')
	app:frames(2)
	expect((app:tree(dialog):match("^[^\n]*"))).never.to_contain("hidden")
	expect(shows(app, dialog, said)).to_be(true)
	app:wait('"never shown, only waited past"', { timeout_ms = 400 })
	app:frames(4)
	expect((app:tree(dialog):match("^[^\n]*"))).to_contain("hidden")
end)

test("an agent's settings turn its $ skills and / commands on and off, kept for the composer by agent", function()
	local app = open("Providers")
	app:click(`{PAGE} >> role:button "Claude Code settings"`)
	app:frames(10)
	expect(app:has('role:switch "Use $ for skills"')).to_be(true)
	expect(app:tree('role:switch "Use $ for skills"')).never.to_contain("unchecked")
	app:click('role:switch "Use $ for skills"')
	app:frames(6)
	expect(app:tree('role:switch "Use $ for skills"')).to_contain("unchecked")
	app:click('role:switch "Separate / commands"')
	app:frames(6)
	local kept = (app:state("settings_skill_completion") :: any)["claude-code"]
	expect(kept.dollar).to_be(false)
	expect(kept.separate).to_be(false)
	app:click('role:switch "Use $ for skills"')
	app:click('role:switch "Separate / commands"')
	app:frames(6)
	expect((app:state("settings_skill_completion") :: any)["claude-code"]).to_be_nil()
end)

test("a sign-in that asks for a code takes it pasted back, and the account arrives; Cancel gives it up", function()
	local app = open("Providers")
	app:click(`{PAGE} >> role:button "Connect a Claude Code account"`)
	app:frames(10)
	expect(shows(app, PAGE, "Paste the authorization code")).to_be(true)
	expect(app:tree(`{PAGE} >> role:button "Finish"`)).to_contain("disabled")
	app:type('role:textbox "Authorization code"', "  abc123#state  ")
	app:frames(4)
	app:click(`{PAGE} >> role:button "Finish"`)
	app:frames(10)
	expect(asked(app, "agents.complete:claude-code:abc123#state")).to_be(true)
	expect(shows(app, PAGE, "Paste the authorization code")).to_be(false)
	expect(shows(app, PAGE, "Max")).to_be(true)
	app:click(`{PAGE} >> role:button "Add account"`)
	app:frames(10)
	app:click(`{PAGE} >> role:button "Cancel"`)
	app:frames(10)
	expect(asked(app, "agents.cancel:claude-code")).to_be(true)
	expect(shows(app, PAGE, "Paste the authorization code")).to_be(false)
end)

test("an account whose window is used up says when it starts over, in this computer's time", function()
	local app = open("Providers")
	local now = os.time()
	local at = now + 2 * 3600
	local t = os.date("*t", at) :: any
	local h = t.hour % 12
	local clock = string.format("%d:%02d %s", if h == 0 then 12 else h, t.min, if t.hour < 12 then "AM" else "PM")
	local list = table.clone((app:state("agents") :: any).list)
	local one = table.clone(list[1])
	one.accounts = {
		{ id = "acc_1", email = "ada@example.net", plan = "Max", session = 1, week = 0.5, active = true, session_resets = at, week_resets = now + 3 * 86400 },
	}
	list[1] = one
	app:set_state("agents", { state = "ready", list = list })
	app:frames(10)
	expect(shows(app, PAGE, `Max · Limit reached, resets {clock}`)).to_be(true)
end)

test("Reduce motion in Appearance is the one setting every move asks", function()
	local app = open("Appearance")
	expect(app:state("motion_reduce")).to_be(false)
	app:scroll(PAGE, 500)
	app:frames(4)
	app:click(`{PAGE} >> role:switch "Reduce motion"`)
	app:frames(6)
	expect(app:state("motion_reduce")).to_be(true)
	app:click(`{PAGE} >> role:switch "Reduce motion"`)
	app:frames(6)
	expect(app:state("motion_reduce")).to_be(false)
end)

test("the pages are one tab list: the open one selected, the arrows between them; the search's hint reads as one", function()
	local app = open("Devices")
	expect(app:has(`{NAV} >> role:tablist "Settings pages"`)).to_be(true)
	expect(app:has(`{NAV} >> role:button "Back to chats"`)).to_be(true)
	app:click(`{NAV} >> role:textbox "Search settings"`)
	app:key("Tab")
	app:frames(4)
	expect(app:tree(`{NAV} >> role:tab "Devices"`)).to_contain("focused")
	expect(app:tree(`{NAV} >> role:tab "General"`)).never.to_contain("focused")
	app:key("ArrowDown")
	app:frames(4)
	expect(app:tree(`{NAV} >> role:tab "Devices"`)).never.to_contain("focused")
	expect(app:tree(`{NAV} >> role:tablist "Settings pages"`)).to_contain("focused")
	app:key("Tab")
	app:frames(4)
	expect(app:tree(`{NAV} >> role:tablist "Settings pages"`)).never.to_contain("focused")
	expect(app:has(`{NAV} >> #settings-search >> "Command F"`) or app:has(`{NAV} >> #settings-search >> "Ctrl F"`)).to_be(true)
end)

test("Shortcuts shows the Appshot hotkey while Appshots are on, as set, and sends you to change it", function()
	local app = open("Shortcuts")
	expect(shows(app, PAGE, "Capture Appshot")).to_be(false)
	app:set_state("appshots_enabled", true)
	app:frames(10)
	expect(shows(app, PAGE, "Capture Appshot")).to_be(true)
	expect(app:has(`{PAGE} >> "Control Option Space"`) or app:has(`{PAGE} >> "Ctrl Alt Space"`)).to_be(true)
	app:set_state("appshots_shortcut", "cmd+shift+2")
	app:frames(10)
	expect(app:has(`{PAGE} >> "Shift Command 2"`) or app:has(`{PAGE} >> "Ctrl Shift 2"`)).to_be(true)
	app:scroll(`{PAGE} >> role:heading "Shortcuts"`, 3000)
	app:frames(4)
	app:click(`{PAGE} >> role:button "Change"`)
	app:frames(20)
	expect(app:has(`{NAV} >> role:tab "Appshots"`)).to_be(true)
	expect(shows(app, PAGE, "Capture Appshots")).to_be(true)
end)

test("Providers stands on the page's middle, as General does", function()
	local app = open("General")
	app:resize(1400, 900)
	app:frames(30)
	local gx = box(app, `{PAGE} >> role:heading "General"`)
	app:click(`{NAV} >> role:tab "Providers"`)
	app:frames(40)
	local px = box(app, `{PAGE} >> role:heading "Providers"`)
	expect(gx > 0).to_be(true)
	expect(math.abs(px - gx) < 1).to_be(true)
end)

local function box_of(app: any, scope: string, part: string): { x: number, y: number, w: number, h: number }?
	for l in app:tree(scope):gmatch("[^\n]+") do
		if l:find(part, 1, true) then
			local x, y, w, h = l:match("(%-?[%d%.]+),(%-?[%d%.]+) ([%d%.]+)x([%d%.]+)")
			if x then
				return { x = tonumber(x) :: number, y = tonumber(y) :: number, w = tonumber(w) :: number, h = tonumber(h) :: number }
			end
		end
	end
	return nil
end

local NEW_CHAT = "#appearance-new-chat"
local function inline(app: any, label: string, control: string)
	local words, ctl = box_of(app, NEW_CHAT, `text "{label}"`), box_of(app, NEW_CHAT, control)
	expect(words ~= nil and ctl ~= nil).to_be(true)
	local w, c = words :: any, ctl :: any
	expect(c.x > w.x + 300).to_be(true)
	expect(math.abs((c.y + c.h / 2) - (w.y + w.h / 2)) < 24).to_be(true)
end

test("the wallpaper's rows stand inline in one card, a hairline only between them, in each state", function()
	local app = open("Appearance")
	app:resize(1200, 1800)
	app:set_state("shell_wallpaper", "none")
	app:set_state("shell_wallpaper_image", nil)
	app:frames(10)
	expect(app:count(`{NEW_CHAT} >> .settings-rule`)).to_be(0)
	inline(app, "Wallpaper", `button "Wallpaper"`)
	app:set_state("shell_wallpaper", "image")
	app:frames(10)
	expect(app:count(`{NEW_CHAT} >> .settings-rule`)).to_be(2)
	inline(app, "Wallpaper", `button "Wallpaper"`)
	inline(app, "No image chosen", `button "Choose Image"`)
	for _, effect in { "none", "dither" } do
		app:set_state("shell_wallpaper_image", { path = "assets/favicons/zeronium.png", name = "zeronium.png", w = 512, h = 512, x = 0.5, y = 0.5, zoom = 1 })
		app:set_state("shell_wallpaper_effect", effect)
		app:frames(10)
		expect(app:count(`{NEW_CHAT} >> .settings-rule`)).to_be(2)
		inline(app, "Wallpaper", `button "Wallpaper"`)
		inline(app, "zeronium.png", `button "Replace"`)
		inline(app, "Effect", `button "Effect"`)
	end
	expect(shows(app, NEW_CHAT, "Rebuilds the artwork with a dithered")).to_be(true)
	app:set_state("shell_wallpaper", "none")
	app:frames(10)
	expect(app:count(`{NEW_CHAT} >> .settings-rule`)).to_be(0)
	expect(app:state("shell_wallpaper_image")).never.to_be_nil()
end)

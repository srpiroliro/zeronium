-- Customizable sidebar project sections (migrated from profiles), round icons, drag-and-drop,
-- and the device-only environment picker in the sidebar foot.
local SIDE = "#shell-sidebar"
local K = "screens/shell/sidebar.luau::"
local PICKER = `{SIDE} >> role:button "Environment"`

local function open(cmd: string?): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	if cmd ~= "none" then
		app:command(cmd or "profiles")
		app:frames(20)
	end
	return app
end

local function has(app: any, label: string): boolean
	for line in app:tree("#sidebar"):gmatch("[^\n]+") do
		if line:find(` button "{label}"`, 1, true) then
			return true
		end
	end
	return false
end

local function top(app: any, label: string): number
	for line in app:tree("#sidebar"):gmatch("[^\n]+") do
		if line:find(` button "{label}"`, 1, true) then
			local y = line:match(" %-?%d+,(%-?%d+) ")
			return tonumber(y) :: number
		end
	end
	error(`no "{label}" in the sidebar:\n{app:tree("#sidebar")}`)
end

-- A closed dialog stays in the tree a while, hidden.
local function closed(app: any, title: string): boolean
	for line in app:tree():gmatch("[^\n]+") do
		if line:find(`dialog "{title}"`, 1, true) then
			return line:find(" hidden", 1, true) ~= nil
		end
	end
	return true
end

test("the foot's picker lists only All, devices, and Manage devices (no profiles)", function()
	local function span(app: any, sel: string): (number, number)
		local line = app:tree(sel):match("[^\n]+") or ""
		local y, h = line:match(" %-?%d+,(%-?%d+) %d+x(%d+)")
		local top_y = tonumber(y) or error(`no bounds for {sel}: {line}`)
		return top_y, top_y + (tonumber(h) or 0)
	end
	local function gap(app: any, above: string, below: string): number
		local _, bottom = span(app, above)
		local top_y = span(app, below)
		return top_y - bottom
	end

	local app = open("profiles")
	app:click(PICKER)
	app:frames(20)
	expect(app:wait('role:option "devbox"', { timeout_ms = 2000 })).to_be(true)
	expect(app:has('role:option "Work 1"')).to_be(false)
	expect(app:has('role:option "Home 1"')).to_be(false)
	expect(app:has('role:button "New profile…"')).to_be(false)
	expect(app:has('role:button "Edit profile…"')).to_be(false)
	expect(app:has('role:button "Manage devices"')).to_be(true)

	-- With devices: 2 rules (All | devices | Manage devices).
	expect(app:count(".dropdown-panel >> .menu-rule")).to_be(2)
	local inside = gap(app, 'role:option "MacBook Pro This device"', 'role:option "devbox"')
	local divider = gap(app, 'role:option "devbox"', 'role:button "Manage devices"')
	expect(divider > inside).to_be(true)
	expect(gap(app, 'role:option "All"', 'role:option "MacBook Pro This device"')).to_be(divider)

	-- Arrow keys walk cleanly across group dividers to pick a device.
	app:key("ArrowDown")
	app:key("ArrowDown")
	app:key("Enter")
	app:frames(30)
	expect(app:state("shell_sidebar_scope")).to_be("device:box")

	-- With no devices: only the Manage devices divider remains.
	local plain = open("none")
	plain:click(PICKER)
	plain:frames(20)
	plain:command("fixture.no_devices")
	plain:frames(20)
	expect(plain:count(".dropdown-panel >> .menu-rule")).to_be(1)
	expect(plain:error()).to_be_nil()
	expect(app:error()).to_be_nil()
end)

test("migrated profiles appear as collapsible project sections above unsectioned Projects", function()
	local app = open("profiles")
	expect(has(app, "Work")).to_be(true)
	expect(has(app, "Home")).to_be(true)
	expect(has(app, "Projects")).to_be(true)

	-- Sections appear above the unsectioned Projects header, with their assigned projects inside.
	expect(top(app, "Work") < top(app, "Borealis")).to_be(true)
	expect(top(app, "Borealis") < top(app, "Home")).to_be(true)
	expect(top(app, "Home") < top(app, "Atlas")).to_be(true)
	expect(top(app, "Atlas") < top(app, "Projects")).to_be(true)

	-- Clicking a section collapses its projects and persists via change_profile.
	app:click(`{SIDE} >> role:button "Work"`)
	app:frames(40)
	expect(app:state("calls")).to_contain("profile:collapse:work")
	expect(has(app, "Borealis")).to_be(false)
	expect(has(app, "Atlas")).to_be(true)

	-- Clicking it again expands it back.
	app:click(`{SIDE} >> role:button "Work"`)
	app:frames(40)
	expect(has(app, "Borealis")).to_be(true)
	expect(app:error()).to_be_nil()
end)

test("a sectioned project stays visible even with no chats yet", function()
	local app = open("none")
	app:command("empty_projects")
	app:frames(20)
	app:command("project_sections")
	app:frames(20)
	-- Client Labs starts collapsed and contains Cobalt (which has no chats); expanding reveals Cobalt.
	expect(has(app, "Client Labs")).to_be(true)
	expect(has(app, "Cobalt")).to_be(false)
	app:click(`{SIDE} >> role:button "Client Labs"`)
	app:frames(40)
	expect(has(app, "Cobalt")).to_be(true)
	expect(app:error()).to_be_nil()
end)

test("creating a section supports name validation and custom round icons (generated, icon, emoji)", function()
	local app = open("profiles")
	app:click(`{SIDE} >> role:button "New section"`)
	app:frames(30)
	expect(app:has('role:dialog "New section"')).to_be(true)

	-- Empty name stays open and explains why.
	app:click('role:dialog "New section" >> role:button "Create"')
	app:frames(20)
	expect(app:has("#section-editor-problem")).to_be(true)
	expect(closed(app, "New section")).to_be(false)

	-- Switch to Icon tab, pick an icon and color, enter a name, and create.
	app:type('role:dialog "New section" >> role:textbox "Name"', "Clients")
	app:click('role:dialog "New section" >> role:radio "Icon"')
	app:frames(20)
	app:click('role:dialog "New section" >> role:radio "star"')
	app:click('role:dialog "New section" >> role:radio "Emerald"')
	app:click('role:dialog "New section" >> role:button "Create"')
	app:frames(30)
	expect(closed(app, "New section")).to_be(true)
	expect(app:state("calls")).to_contain("profile:create:")
	expect(has(app, "Clients")).to_be(true)
	expect(top(app, "Clients") < top(app, "Projects")).to_be(true)
	expect(app:error()).to_be_nil()
end)

test("editing a section renames it and updates its icon; deleting returns its projects to Projects", function()
	local app = open("profiles")
	app:right_click(`{SIDE} >> role:button "Home"`)
	app:frames(20)
	expect(app:wait('role:menuitem "Edit section…"', { timeout_ms = 2000 })).to_be(true)
	app:click('role:menuitem "Edit section…"')
	app:frames(30)
	expect(app:has('role:dialog "Edit section"')).to_be(true)
	app:type('role:dialog "Edit section" >> role:textbox "Name"', " & hobbies")
	app:click('role:dialog "Edit section" >> role:radio "Amber"')
	app:click('role:dialog "Edit section" >> role:button "Save"')
	app:frames(30)
	expect(closed(app, "Edit section")).to_be(true)
	expect(app:state("calls")).to_contain("profile:rename:home")
	expect(app:state("calls")).to_contain("profile:set_icon:home")
	expect(has(app, "Home & hobbies")).to_be(true)

	-- Delete from the section's right-click menu.
	app:right_click(`{SIDE} >> role:button "Home & hobbies"`)
	app:frames(20)
	expect(app:wait('role:menuitem "Delete"', { timeout_ms = 2000 })).to_be(true)
	app:click('role:menuitem "Delete"')
	app:frames(30)
	expect(app:wait('role:dialog "Delete Home & hobbies?"', { timeout_ms = 2000 })).to_be(true)
	app:click('role:dialog "Delete Home & hobbies?" >> role:button "Delete"')
	app:frames(30)
	expect(app:state("calls")).to_contain("profile:delete:home")
	expect(has(app, "Home & hobbies")).to_be(false)
	expect(has(app, "Atlas")).to_be(true)
	expect(top(app, "Projects") < top(app, "Atlas")).to_be(true)
	expect(app:error()).to_be_nil()
end)

test("a project's menu moves it between sections, removes it, or creates a new section with it", function()
	local app = open("profiles")
	app:right_click(`{SIDE} >> role:button "Borealis"`)
	app:frames(20)
	app:hover('role:menuitem "Move to section"')
	app:frames(30)
	expect(app:tree('role:menuitemcheckbox "Work"')).to_contain("checked")
	expect(app:tree('role:menuitemcheckbox "Home"')).to_contain("unchecked")
	app:click('role:menuitemcheckbox "Home"')
	app:frames(30)
	expect(app:state("calls")).to_contain("profile:assign:borealis:home")
	expect(top(app, "Home") < top(app, "Borealis")).to_be(true)

	-- Remove Borealis from its section -> moves under Projects.
	app:right_click(`{SIDE} >> role:button "Borealis"`)
	app:frames(20)
	app:hover('role:menuitem "Move to section"')
	app:frames(30)
	app:click('role:menuitem "Remove from section"')
	app:frames(30)
	expect(app:state("calls")).to_contain("profile:assign:borealis:none")
	expect(top(app, "Projects") < top(app, "Borealis")).to_be(true)

	-- Create a new section directly with Borealis inside it.
	app:right_click(`{SIDE} >> role:button "Borealis"`)
	app:frames(20)
	app:hover('role:menuitem "Move to section"')
	app:frames(30)
	app:click('role:menuitem "New section with this project…"')
	app:frames(30)
	expect(app:has('role:dialog "New section"')).to_be(true)
	app:type('role:dialog "New section" >> role:textbox "Name"', "Infra")
	app:click('role:dialog "New section" >> role:button "Create"')
	app:frames(30)
	expect(has(app, "Infra")).to_be(true)
	expect(top(app, "Infra") < top(app, "Borealis")).to_be(true)
	expect(top(app, "Borealis") < top(app, "Projects")).to_be(true)
	expect(app:error()).to_be_nil()
end)

test("projects drag into, between, and out of sections, and sections drag to reorder", function()
	local app = open("profiles")
	-- Drag Atlas (from Home) onto Work -> moves Atlas into Work above Borealis.
	app:drag(`{SIDE} >> role:button "Atlas"`, `{SIDE} >> role:button "Work"`)
	app:frames(30)
	expect(app:state("calls")).to_contain("profile:assign:atlas:work")
	expect(top(app, "Work") < top(app, "Atlas")).to_be(true)
	expect(top(app, "Atlas") < top(app, "Borealis")).to_be(true)
	expect(top(app, "Borealis") < top(app, "Home")).to_be(true)

	-- Drag Borealis down onto Projects header -> unsections Borealis.
	app:drag(`{SIDE} >> role:button "Borealis"`, `{SIDE} >> role:button "Projects"`)
	app:frames(30)
	expect(app:state("calls")).to_contain("profile:assign:borealis:none")
	expect(top(app, "Projects") < top(app, "Borealis")).to_be(true)

	-- Drag Home header onto Work header -> reorders Home ahead of Work.
	app:drag(`{SIDE} >> role:button "Home"`, `{SIDE} >> role:button "Work"`)
	app:frames(30)
	expect(app:state("calls")).to_contain("profile:move:home")
	expect(top(app, "Home") < top(app, "Work")).to_be(true)
	expect(app:error()).to_be_nil()
end)

test("an outdated host refuses section edits cleanly instead of failing", function()
	local app = open("profiles")
	app:command("fixture.profiles_outdated")
	app:frames(10)
	app:click(`{SIDE} >> role:button "New section"`)
	app:frames(30)
	app:type('role:dialog "New section" >> role:textbox "Name"', "Clients")
	app:click('role:dialog "New section" >> role:button "Create"')
	app:frames(30)
	expect(app:error()).to_be_nil()
	expect(closed(app, "New section")).to_be(false)
	expect(app:tree("#section-editor-problem")).to_contain("needs an update to save sections")
	app:key("Escape")
	app:frames(30)
	expect(has(app, "Clients")).to_be(false)
end)

test("a legacy profile scope falls back cleanly to All", function()
	local app = open("profiles")
	app:set_state(`{K}shell_sidebar_scope`, "profile:work")
	app:frames(30)
	expect(app:tree(PICKER)).to_contain('"All"')
	expect(has(app, "Atlas")).to_be(true)
	expect(has(app, "Borealis")).to_be(true)
	app:command("shell.new_chat")
	app:frames(30)
	expect(app:state("shell_route_path")).to_be("/")
	expect(app:state("shell_project")).to_be("none")
	expect(app:error()).to_be_nil()
end)

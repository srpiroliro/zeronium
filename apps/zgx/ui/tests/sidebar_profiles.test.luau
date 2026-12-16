-- Profiles: named groups of projects the sidebar's foot picker shows alone.
local SIDE = "#shell-sidebar"
local K = "screens/shell/sidebar.luau::"
local PICKER = `{SIDE} >> role:button "Environment"`

local function open(): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 800)
	app:frames(30)
	app:command("profiles")
	app:frames(20)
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

-- A closed dialog stays in the tree a while, hidden.
local function closed(app: any, title: string): boolean
	for line in app:tree():gmatch("[^\n]+") do
		if line:find(`dialog "{title}"`, 1, true) then
			return line:find(" hidden", 1, true) ~= nil
		end
	end
	return true
end

local function pick(app: any, option: string)
	app:click(PICKER)
	app:frames(20)
	expect(app:wait(`role:option "{option}"`, { timeout_ms = 2000 })).to_be(true)
	app:click(`role:option "{option}"`)
	app:frames(30)
end

test("the foot's picker lists each profile with its project count, between All and the devices", function()
	local app = open()
	app:click(PICKER)
	app:frames(20)
	local tree = app:tree()
	local function at(label: string): number
		return (tree:find(` option "{label}"`, 1, true) :: number?) or error(`no option {label}`)
	end
	expect(at("All") < at("Work 1")).to_be(true)
	expect(at("Work 1") < at("Home 1")).to_be(true)
	expect(at("Home 1") < at("MacBook Pro This device")).to_be(true)
	expect(app:has('role:button "New profile…"')).to_be(true)
	expect(app:has('role:button "Edit profile…"')).to_be(false)
end)

test("a profile shows only its projects, without projectless chats, and All shows everything again", function()
	local app = open()
	app:command("loose_chats")
	app:frames(20)
	pick(app, "Work 1")
	expect(app:state("shell_sidebar_scope")).to_be("profile:work")
	expect(app:tree(PICKER)).to_contain('"Work"')
	expect(has(app, "Borealis")).to_be(true)
	expect(has(app, "Ship the release")).to_be(true)
	expect(has(app, "Atlas")).to_be(false)
	expect(has(app, "Fix the build")).to_be(false)
	expect(has(app, "Chats")).to_be(false)

	pick(app, "All")
	expect(app:state("shell_sidebar_scope")).to_be(nil)
	expect(has(app, "Atlas")).to_be(true)
	expect(has(app, "Fix the build")).to_be(true)
	expect(app:error()).to_be_nil()
end)

test("a profile's projects show even with no chats yet", function()
	local app = open()
	app:command("empty_projects")
	app:frames(20)
	app:command("profiles")
	app:frames(20)
	app:set_state(`{K}shell_sidebar_scope`, "profile:home")
	app:frames(20)
	expect(has(app, "Atlas")).to_be(true)
	expect(has(app, "Cobalt")).to_be(false)
	app:click(PICKER)
	app:frames(20)
	app:click('role:button "Edit profile…"')
	app:frames(30)
	app:click('role:checkbox "Cobalt"')
	app:click('role:button "Save"')
	app:frames(30)
	expect(has(app, "Cobalt")).to_be(true)

	app:click(PICKER)
	app:frames(20)
	app:click('role:button "Edit profile…"')
	app:frames(30)
	app:click('role:checkbox "Atlas"')
	app:click('role:button "Save"')
	app:frames(30)
	expect(app:state("calls")).to_contain("profile:remove:home")
	expect(has(app, "Atlas")).to_be(false)
	expect(has(app, "Cobalt")).to_be(true)
	expect(app:tree(PICKER)).to_contain('"Home"')
end)

test("New profile… makes one from the projects checked and shows it", function()
	local app = open()
	app:click(PICKER)
	app:frames(20)
	app:click('role:button "New profile…"')
	app:frames(30)
	expect(app:has('role:dialog "New profile"')).to_be(true)
	app:click('role:button "Create"')
	app:frames(20)
	expect(app:has("#profile-editor-problem")).to_be(true)
	app:type('role:dialog "New profile" >> role:textbox "Name"', "Clients")
	app:type('role:dialog "New profile" >> role:textbox "Search projects…"', "bor")
	app:frames(60)
	expect(app:wait('role:checkbox "Borealis · devbox"', { timeout_ms = 2000 })).to_be(true)
	expect(app:has('role:checkbox "Atlas"')).to_be(false)
	app:click('role:checkbox "Borealis · devbox"')
	app:click('role:button "Create"')
	app:frames(30)
	expect(closed(app, "New profile")).to_be(true)
	local scope = app:state("shell_sidebar_scope") :: string
	expect(string.match(scope, "^profile:profile%-") ~= nil).to_be(true)
	expect(app:tree(PICKER)).to_contain('"Clients"')
	expect(has(app, "Borealis")).to_be(true)
	expect(has(app, "Atlas")).to_be(false)
	expect(app:state("calls")).to_contain("profile:create:")
end)

test("Edit profile… renames it; Delete profile… lets it go and shows everything", function()
	local app = open()
	pick(app, "Home 1")
	app:click(PICKER)
	app:frames(20)
	app:click('role:button "Edit profile…"')
	app:frames(30)
	expect(app:has('role:dialog "Edit profile"')).to_be(true)
	expect(app:tree('role:checkbox "Atlas"')).to_contain("checked")
	app:type('role:dialog "Edit profile" >> role:textbox "Name"', " & hobbies")
	app:click('role:button "Save"')
	app:frames(30)
	expect(app:tree(PICKER)).to_contain('"Home & hobbies"')
	expect(app:state("calls")).to_contain("profile:rename:home")

	app:click(PICKER)
	app:frames(20)
	app:click('role:button "Edit profile…"')
	app:frames(30)
	app:click('role:button "Delete profile…"')
	app:frames(30)
	expect(app:wait('role:dialog "Delete Home & hobbies?"', { timeout_ms = 2000 })).to_be(true)
	app:click('role:dialog "Delete Home & hobbies?" >> role:button "Delete"')
	app:frames(30)
	expect(app:state("calls")).to_contain("profile:delete:home")
	expect(app:state("shell_sidebar_scope")).to_be(nil)
	expect(app:tree(PICKER)).to_contain('"All"')
	expect(has(app, "Atlas")).to_be(true)
	expect(has(app, "Borealis")).to_be(true)
end)

test("a project's menu puts it in a profile and takes it out", function()
	local app = open()
	app:right_click(`{SIDE} >> role:button "Borealis"`)
	app:frames(20)
	app:hover('role:menuitem "Profiles"')
	app:frames(30)
	expect(app:tree('role:menuitemcheckbox "Work"')).to_contain("checked")
	expect(app:tree('role:menuitemcheckbox "Home"')).to_contain("unchecked")
	app:click('role:menuitemcheckbox "Home"')
	app:frames(20)
	expect(app:state("calls")).to_contain("profile:add:home")
	app:key("Escape")
	app:key("Escape")
	app:frames(20)
	app:set_state(`{K}shell_sidebar_scope`, "profile:home")
	app:frames(30)
	expect(has(app, "Borealis")).to_be(true)
	expect(has(app, "Atlas")).to_be(true)
end)

test("a gone profile shows everything again", function()
	local app = open()
	app:set_state(`{K}shell_sidebar_scope`, "profile:gone")
	app:frames(30)
	expect(app:tree(PICKER)).to_contain('"All"')
	expect(has(app, "Atlas")).to_be(true)
	expect(has(app, "Borealis")).to_be(true)
end)

test("a new chat in a profile starts in its project, not the one the last chat was in", function()
	local app = open()
	app:click(`{SIDE} >> role:button "Fix the build"`)
	app:frames(30)
	app:set_state(`{K}shell_sidebar_scope`, "profile:work")
	app:frames(30)
	app:command("shell.new_chat")
	app:frames(30)
	expect(app:state("shell_route_path")).to_be("/")
	expect(app:state("shell_project")).to_be("borealis")
end)

test("a project added while a profile shows joins it", function()
	local app = open()
	app:set_state(`{K}shell_sidebar_scope`, "profile:work")
	app:frames(20)
	app:command("project_made")
	app:frames(30)
	expect(app:state("calls")).to_contain("profile:add:work")
	expect(has(app, "Atlas")).to_be(true)
end)

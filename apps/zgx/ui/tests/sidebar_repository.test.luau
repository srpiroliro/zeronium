local SIDE = "#shell-sidebar"
local ORGANIZE = "screens/shell/sidebar.luau::shell_sidebar_organize"

local function open(): any
	local app = mount("shell_fixture.luau")
	app:resize(1400, 800)
	app:frames(30)
	app:command("atlas_cloned_on_box")
	app:set_state(ORGANIZE, { "project" })
	app:frames(40)
	return app
end

local function header(app: any, label: string): string
	return app:tree(`{SIDE} >> role:button "{label}"`)
end

test("a repository's clone on another device is a project of its own, named with that device", function()
	local app = open()
	expect(app:has(`{SIDE} >> role:button "Atlas"`)).to_be(true)
	expect(app:has(`{SIDE} >> role:button "atlas-clone"`)).to_be(true)
	expect(header(app, "atlas-clone")).to_contain('"devbox"')
	expect(header(app, "Atlas"):find('"MacBook Pro"', 1, true)).to_be(nil)
	expect(app:has(`{SIDE} >> role:button "On the clone"`)).to_be(true)
	expect(app:has(`{SIDE} >> role:button "Fix the build"`)).to_be(true)
	expect(app:error()).to_be_nil()
end)

test("a new chat in the clone starts there, on its device; one in Atlas on this one", function()
	local app = open()
	app:hover(`{SIDE} >> role:button "atlas-clone"`)
	app:frames(20)
	app:click(`{SIDE} >> role:button "New chat in atlas-clone on devbox"`)
	app:frames(40)
	expect(app:state("chat_project")).to_be("atlas-clone")
	expect(app:state("chat_device")).to_be("box")

	app:hover(`{SIDE} >> role:button "Atlas"`)
	app:frames(20)
	app:click(`{SIDE} >> role:button "New chat in Atlas"`)
	app:frames(40)
	expect(app:state("chat_project")).to_be("atlas")
	expect(app:state("chat_device")).to_be("mac")
	expect(app:error()).to_be_nil()
end)

test("removing the clone removes it alone, from its device", function()
	local app = open()
	app:right_click(`{SIDE} >> role:button "atlas-clone"`)
	app:frames(20)
	expect(app:wait('role:menuitem "Remove…"', { timeout_ms = 5000 })).to_be(true)
	app:click('role:menuitem "Remove…"')
	app:frames(60)
	expect(app:has("role:dialog >> role:checkbox")).to_be(false)
	expect(app:has('role:dialog >> ~"its 1 session on devbox"')).to_be(true)
	app:click('role:dialog >> role:button "Remove"')
	app:frames(40)
	local calls = string.split(tostring(app:state("calls") or ""), ",")
	expect(table.find(calls, "delete_project:atlas-clone") ~= nil).to_be(true)
	expect(table.find(calls, "delete_project:atlas")).to_be(nil)
	expect(app:has(`{SIDE} >> role:button "Atlas"`)).to_be(true)
	expect(app:has(`{SIDE} >> role:button "atlas-clone"`)).to_be(false)
	expect(app:error()).to_be_nil()
end)

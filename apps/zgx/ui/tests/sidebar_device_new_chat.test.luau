local SIDE = "#shell-sidebar"
local K = "screens/shell/sidebar.luau::"

local function open(organize: { string }?): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 1000)
	app:frames(30)
	app:set_state(`{K}shell_sidebar_organize`, organize or { "project" })
	app:set_state(`{K}shell_sidebar_folded`, {})
	app:frames(40)
	return app
end

local function nth(app: any, label: string, n: number): string
	local i = 0
	for line in app:tree(SIDE):gmatch("[^\n]+") do
		if line:find(` button "{label}"`, 1, true) then
			i += 1
			if i == n then
				return "@" .. (line:match("@(%d+)") :: string)
			end
		end
	end
	error(`no {n}th "{label}" in the sidebar`)
end

local function header(app: any, at: string): string
	return app:tree(at)
end

local function plus(label: string): string
	return `{SIDE} >> role:button "{label}"`
end

test("a project on another device carries its name, and no device groups under it", function()
	local app = open({ "project", "device" })
	expect(app:has(`{SIDE} >> role:button "devbox"`)).to_be(false)
	expect(app:has(`{SIDE} >> role:button "MacBook Pro"`)).to_be(false)
	expect(header(app, `{SIDE} >> role:button "Borealis"`)).to_contain('"devbox"')
	expect(header(app, `{SIDE} >> role:button "Atlas"`):find('"MacBook Pro"', 1, true)).to_be(nil)
	expect(table.concat((app:state(`{K}shell_sidebar_organize`) :: any) or {}, ",")).to_be("project,device")
end)

test("a project's + starts a new chat in it, on the one device it lives on", function()
	local app = open()
	app:set_state("shell_selected", "a1")
	app:frames(30)
	expect(app:state("shell_route_path")).to_be("/session/a1")
	expect(app:has(plus("New chat in Borealis on devbox"))).to_be(false)

	app:hover(`{SIDE} >> role:button "Borealis"`)
	app:frames(20)
	expect(app:has(plus("New chat in Borealis on devbox"))).to_be(true)
	app:click(plus("New chat in Borealis on devbox"))
	app:frames(40)
	expect(app:state("shell_route_path")).to_be("/")
	expect(app:state("shell_project")).to_be("borealis")
	expect(app:state("chat_project")).to_be("borealis")
	expect(app:state("chat_device")).to_be("box")
end)

test("the same folder on two devices is two projects, each one's + its own", function()
	local app = open()
	app:command("atlas_twin_on_box")
	app:frames(40)
	local here, there = nth(app, "Atlas", 1), nth(app, "Atlas", 2)
	if header(app, here):find('"devbox"', 1, true) then
		here, there = there, here
	end
	expect(header(app, there)).to_contain('"devbox"')
	expect(header(app, here):find('"devbox"', 1, true)).to_be(nil)

	app:hover(there)
	app:frames(20)
	app:click(plus("New chat in Atlas on devbox"))
	app:frames(40)
	expect(app:state("chat_device")).to_be("box")
	expect(app:state("chat_project")).to_be("atlas-box")
	expect(app:state("shell_device_pick")).to_be(nil)

	app:hover(here)
	app:frames(20)
	app:click(plus("New chat in Atlas"))
	app:frames(40)
	expect(app:state("chat_device")).to_be("mac")
	expect(app:state("chat_project")).to_be("atlas")
end)

test("chats outside any project are grouped by device: this one's Chats, then each other device's", function()
	local app = open()
	app:command("loose_chats")
	app:frames(40)
	local here, there = nth(app, "Chats", 1), nth(app, "Chats", 2)
	if header(app, here):find('"devbox"', 1, true) then
		here, there = there, here
	end
	expect(header(app, there)).to_contain('"devbox"')
	expect(header(app, here):find('"devbox"', 1, true)).to_be(nil)
	expect(app:has(`{SIDE} >> role:button "Quick question"`)).to_be(true)
	expect(app:has(`{SIDE} >> role:button "Check the disk"`)).to_be(true)

	app:hover(there)
	app:frames(20)
	app:click(plus("New chat in Chats on devbox"))
	app:frames(40)
	expect(app:state("chat_device")).to_be("box")
	expect(app:state("chat_project")).to_be("none")

	app:hover(here)
	app:frames(20)
	app:click(plus("New chat in Chats"))
	app:frames(40)
	expect(app:state("chat_device")).to_be("mac")
	expect(app:state("chat_project")).to_be("none")
end)

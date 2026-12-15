local BOX = 'role:textbox "Message"'

local function settle(app: any)
	app:frames(30)
end

local function calls(app: any): string
	return app:state("calls") or ""
end

local function new_chat(): any
	local app = mount("chat_fixture.luau")
	app:resize(1200, 800)
	settle(app)
	app:command("go_new_by_hand")
	settle(app)
	return app
end

test("a new chat's first message: a chip that writes nothing never sends an empty message", function()
	local app = new_chat()
	-- A file still being captured: no path yet, so it would add nothing to the message.
	app:set_state("chat.composer.cargo", { { id = "file1", kind = "file", name = "notes.txt" } })
	settle(app)
	app:click(BOX)
	app:key("Enter")
	settle(app)
	expect(calls(app)).never.to_contain("send:")
	expect(app:has('~"There\'s nothing to send yet"')).to_be(true)
	expect(#(app:state("chat.composer.cargo") or {})).to_be(1)
end)

test("a new chat's first message: words beside a chip that writes nothing still go", function()
	local app = new_chat()
	app:set_state("chat.composer.cargo", { { id = "file1", kind = "file", name = "notes.txt" } })
	app:type(BOX, "Find the speedup")
	settle(app)
	app:key("Enter")
	settle(app)
	expect(calls(app)).to_contain(":Find the speedup")
end)

test("a new chat's first message that didn't send comes back to the box, and says so", function()
	local app = new_chat()
	app:type(BOX, "Find the speedup")
	settle(app)
	app:command("send_fails")
	app:key("Enter")
	settle(app)
	expect(calls(app)).to_contain(":Find the speedup")
	expect(app:has('~"Your message didn\'t send"')).to_be(true)
	expect(app:state("chat.composer.text")).to_be("Find the speedup")
end)

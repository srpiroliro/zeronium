local SIDE = "#shell-sidebar"
local BOX = "#chat-composer >> role:textbox"

local function open(): any
	local app = mount("shell_fixture.luau")
	app:resize(1240, 820)
	app:frames(30)
	return app
end

local function row_text(app: any, label: string): string
	return app:tree(`{SIDE} >> role:button "{label}"`)
end

local function top_of(app: any, label: string): number
	for line in app:tree(SIDE):gmatch("[^\n]+") do
		if line:find(`button "{label}"`, 1, true) then
			local y = line:match(" %-?%d+,(%-?%d+) ")
			if y then
				return tonumber(y) :: number
			end
		end
	end
	error(`no button "{label}" in {SIDE}`)
end

test("typing on the welcome screen creates a differentiated draft chat in that project", function()
	local app = open()
	app:hover(`{SIDE} >> role:button "Atlas"`)
	app:frames(10)
	app:click(`{SIDE} >> role:button "New chat in Atlas"`)
	app:frames(20)
	expect(app:state("shell_route_path")).to_be("/")
	expect(app:state("chat_project")).to_be("atlas")

	app:type(BOX, "Investigate flaky build cache")
	app:frames(30)

	expect(app:state("shell_route_path")).to_contain("/draft/draft-")
	expect(app:has(`{SIDE} >> role:button "Investigate flaky build cache"`)).to_be(true)
	expect(row_text(app, "Investigate flaky build cache")).to_contain("Draft")
	-- Draft sits above regular sessions inside Atlas
	expect(top_of(app, "Investigate flaky build cache") < top_of(app, "Fix the build")).to_be(true)
	expect(top_of(app, "Investigate flaky build cache") > top_of(app, "Atlas")).to_be(true)
	-- Remains the welcome screen (headline visible)
	expect(app:has("#chat-headline")).to_be(true)
end)

test("switching to an existing chat keeps the draft in the sidebar, and clicking it reopens the welcome screen with its message", function()
	local app = open()
	app:hover(`{SIDE} >> role:button "Atlas"`)
	app:frames(10)
	app:click(`{SIDE} >> role:button "New chat in Atlas"`)
	app:frames(20)
	app:type(BOX, "Draft message for Atlas")
	app:frames(30)
	local draft_path = app:state("shell_route_path")

	app:click(`{SIDE} >> role:button "Fix the build"`)
	app:frames(25)
	expect(app:state("shell_route_path")).to_be("/session/a1")
	expect(app:text(BOX)).to_be("")
	expect(app:has(`{SIDE} >> role:button "Draft message for Atlas"`)).to_be(true)

	app:click(`{SIDE} >> role:button "Draft message for Atlas"`)
	app:frames(25)
	expect(app:state("shell_route_path")).to_be(draft_path)
	expect(app:text(BOX)).to_be("Draft message for Atlas")
	expect(app:state("chat_project")).to_be("atlas")
	expect(app:has("#chat-headline")).to_be(true)
end)

test("New chat and project + open a fresh blank welcome screen without overwriting existing drafts", function()
	local app = open()
	app:hover(`{SIDE} >> role:button "Atlas"`)
	app:frames(10)
	app:click(`{SIDE} >> role:button "New chat in Atlas"`)
	app:frames(20)
	app:type(BOX, "First Atlas draft")
	app:frames(30)

	app:hover(`{SIDE} >> role:button "Atlas"`)
	app:frames(10)
	app:click(`{SIDE} >> role:button "New chat in Atlas"`)
	app:frames(20)
	expect(app:state("shell_route_path")).to_be("/")
	expect(app:text(BOX)).to_be("")
	expect(app:has(`{SIDE} >> role:button "First Atlas draft"`)).to_be(true)

	app:type(BOX, "Second Atlas draft")
	app:frames(30)
	expect(app:has(`{SIDE} >> role:button "First Atlas draft"`)).to_be(true)
	expect(app:has(`{SIDE} >> role:button "Second Atlas draft"`)).to_be(true)

	app:click(`{SIDE} >> role:button "First Atlas draft"`)
	app:frames(20)
	expect(app:text(BOX)).to_be("First Atlas draft")

	app:click(`{SIDE} >> role:button "Second Atlas draft"`)
	app:frames(20)
	expect(app:text(BOX)).to_be("Second Atlas draft")
end)

test("clearing all text in a draft removes it from the sidebar and stays on the welcome screen", function()
	local app = open()
	app:hover(`{SIDE} >> role:button "Atlas"`)
	app:frames(10)
	app:click(`{SIDE} >> role:button "New chat in Atlas"`)
	app:frames(20)
	app:type(BOX, "Temporary thought")
	app:frames(30)
	expect(app:has(`{SIDE} >> role:button "Temporary thought"`)).to_be(true)

	app:fill(BOX, "")
	app:frames(25)
	expect(app:state("shell_route_path")).to_be("/")
	expect(app:state("chat_project")).to_be("atlas")
	expect(app:has(`{SIDE} >> role:button "Temporary thought"`)).to_be(false)
end)

test("changing the project on a draft's welcome screen moves the draft row to the new project", function()
	local app = open()
	app:hover(`{SIDE} >> role:button "Atlas"`)
	app:frames(10)
	app:click(`{SIDE} >> role:button "New chat in Atlas"`)
	app:frames(20)
	app:type(BOX, "Move me to Borealis")
	app:frames(30)
	expect(top_of(app, "Move me to Borealis") < top_of(app, "Borealis")).to_be(true)

	app:set_state("chat_project", "borealis")
	app:frames(30)
	expect(top_of(app, "Move me to Borealis") > top_of(app, "Borealis")).to_be(true)
	expect(top_of(app, "Move me to Borealis") < top_of(app, "Ship the release")).to_be(true)
end)

test("discarding a draft from the sidebar hover button removes it and Undo restores it", function()
	local app = open()
	app:command("fixture.drafts")
	app:frames(30)
	expect(app:has(`{SIDE} >> role:button "Check deployment logs on devbox before tagging"`)).to_be(true)

	app:hover(`{SIDE} >> role:button "Check deployment logs on devbox before tagging"`)
	app:frames(15)
	app:click(`{SIDE} >> role:button "Check deployment logs on devbox before tagging" >> role:button "Discard draft"`)
	app:frames(30)
	expect(app:has(`{SIDE} >> role:button "Check deployment logs on devbox before tagging"`)).to_be(false)
	expect(app:has('role:button "Undo"')).to_be(true)

	app:click('role:button "Undo"')
	app:frames(30)
	expect(app:has(`{SIDE} >> role:button "Check deployment logs on devbox before tagging"`)).to_be(true)
	expect(app:text(BOX)).to_be("Check deployment logs on devbox before tagging")
end)

test("discarding the currently open draft clears the composer and returns to a blank welcome screen", function()
	local app = open()
	app:command("fixture.drafts")
	app:frames(30)
	expect(app:text(BOX)).to_be("Make sure every unsent message becomes a draft chat in its project")

	app:hover(`{SIDE} >> role:button "Make sure every unsent message becomes a draft chat in its project"`)
	app:frames(15)
	app:click(`{SIDE} >> role:button "Make sure every unsent message becomes a draft chat in its project" >> role:button "Discard draft"`)
	app:frames(30)
	expect(app:state("shell_route_path")).to_be("/")
	expect(app:text(BOX)).to_be("")
	expect(app:has(`{SIDE} >> role:button "Make sure every unsent message becomes a draft chat in its project"`)).to_be(false)
end)

test("sending a draft removes it from the sidebar and opens the real chat", function()
	local app = open()
	app:hover(`{SIDE} >> role:button "Atlas"`)
	app:frames(10)
	app:click(`{SIDE} >> role:button "New chat in Atlas"`)
	app:frames(20)
	app:type(BOX, "Ship the draft feature")
	app:frames(30)
	expect(app:has(`{SIDE} >> role:button "Ship the draft feature"`)).to_be(true)

	app:key("Enter")
	app:frames(30)
	expect(app:has(`{SIDE} >> role:button "Ship the draft feature"`)).to_be(false)
	expect(app:state("shell_route_path")).to_contain("/session/")
end)

test("draft chats survive a relaunch and appear in the sidebar", function()
	local first = open()
	first:hover(`{SIDE} >> role:button "Atlas"`)
	first:frames(10)
	first:click(`{SIDE} >> role:button "New chat in Atlas"`)
	first:frames(20)
	first:type(BOX, "Persisted draft prompt")
	first:frames(30)
	first:set_state("app.closing", true)
	first:frames(5)

	local second = open()
	expect(second:has(`{SIDE} >> role:button "Persisted draft prompt"`)).to_be(true)
	expect(row_text(second, "Persisted draft prompt")).to_contain("Draft")
	second:click(`{SIDE} >> role:button "Persisted draft prompt"`)
	second:frames(25)
	expect(second:text(BOX)).to_be("Persisted draft prompt")
	expect(second:state("chat_project")).to_be("atlas")
end)

test("draft chats appear in the command palette with a Draft tag and open when picked", function()
	local app = open()
	app:command("fixture.drafts")
	app:frames(30)
	app:command("shell.palette")
	app:frames(20)
	app:type("#palette-search", "deployment logs")
	app:frames(20)
	expect(app:has('#palette-list >> role:option "Check deployment logs on devbox before tagging"')).to_be(true)
	expect(app:tree('#palette-list >> role:option "Check deployment logs on devbox before tagging"')).to_contain("Draft")
	app:click('#palette-list >> role:option "Check deployment logs on devbox before tagging"')
	app:frames(25)
	expect(app:state("shell_route_path")).to_be("/draft/draft-borealis-1")
	expect(app:text(BOX)).to_be("Check deployment logs on devbox before tagging")
end)

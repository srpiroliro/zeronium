local function on(app: any, name: string): boolean
	return not app:tree(`#page >> role:switch "{name}"`):find("unchecked", 1, true)
end

local function open(): any
	local app = mount("agent_tools_fixture.luau")
	app:resize(900, 1100)
	app:frames(20)
	expect(app:error()).to_be_nil()
	return app
end

test("agent tools: lists each device's tools by group, with the ones turned off shown off", function()
	local app = open()
	expect(app:has(`#page >> "In the chat"`)).to_be(true)
	expect(app:has(`#page >> "show_visual"`)).to_be(true)
	expect(app:has(`#page >> "Themes"`)).to_be(true)
	expect(app:has(`#page >> "Projects"`)).to_be(false)
	expect(on(app, "show_visual")).to_be(true)
	expect(on(app, "use_theme")).to_be(false)
end)

test("agent tools: turning a tool off tells the engine and keeps it off", function()
	local app = open()
	app:click(`#page >> role:switch "show_visual"`)
	app:frames(10)
	expect(app:state("settings_stub_calls")).to_contain("settings.engine:SetZeroniumTool:show_visual:false:")
	expect(on(app, "show_visual")).to_be(false)
	app:click(`#page >> role:switch "use_theme"`)
	app:frames(10)
	expect(app:state("settings_stub_calls")).to_contain("settings.engine:SetZeroniumTool:use_theme:true:")
	expect(on(app, "use_theme")).to_be(true)
	expect(app:error()).to_be_nil()
end)

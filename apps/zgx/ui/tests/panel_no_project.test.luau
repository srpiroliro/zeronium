local function eventually(app: any, ok: () -> boolean, ms: number?): boolean
	local tries = math.ceil((ms or 15000) / 50)
	for _ = 1, tries do
		if ok() then
			return true
		end
		app:wait('"never shown, only waited past"', { timeout_ms = 50 })
	end
	return ok()
end

local function tab_titles(app: any): string
	if not app:has("#panel-strip") then
		return ""
	end
	local out: { string } = {}
	for name in app:tree("#panel-strip"):gmatch('tab "([^"]+)"') do
		table.insert(out, name)
	end
	return table.concat(out, ",")
end

local function open_loose(device: string?): any
	local app = mount("panel_fixture.luau")
	app:resize(900, 640)
	if device then
		app:set_state("test_panel_device", device)
	end
	app:set_state("test_panel_loose", true)
	app:frames(10)
	expect(app:error()).to_be_nil()
	expect(app:wait("#panel-empty", { timeout_ms = 15000 })).to_be(true)
	return app
end

test("a terminal outside any project opens on the device the new chat is set to", function()
	local app = open_loose("imperium")
	expect(app:has("#panel-open-files")).to_be(false)
	app:click("#panel-open-terminal")
	expect(eventually(app, function(): boolean
		return tab_titles(app) == "Terminal 1"
	end)).to_be(true)
	expect(app:state("test_term_targets")).to_be("no-project:imperium@imperium")
end)

test("a terminal outside any project on this device opens here", function()
	local app = open_loose(nil)
	app:click("#panel-open-terminal")
	expect(eventually(app, function(): boolean
		return tab_titles(app) == "Terminal 1"
	end)).to_be(true)
	expect(app:state("test_term_targets")).to_be("no-project@here")
end)

test("each device keeps its own terminals outside any project", function()
	local app = open_loose("imperium")
	app:click("#panel-open-terminal")
	expect(app:wait("#stub-terminal", { timeout_ms = 15000 })).to_be(true)
	expect(tab_titles(app)).to_be("Terminal 1")

	app:set_state("test_panel_device", "base")
	expect(eventually(app, function(): boolean
		return tab_titles(app) == "" and app:has("#panel-empty")
	end)).to_be(true)
	app:click("#panel-open-terminal")
	expect(app:wait("#stub-terminal", { timeout_ms = 15000 })).to_be(true)
	expect(app:state("test_term_targets")).to_be("no-project:imperium@imperium,no-project:base@base")

	app:set_state("test_panel_device", "imperium")
	expect(eventually(app, function(): boolean
		return tab_titles(app) == "Terminal 1" and app:has("#stub-terminal")
	end)).to_be(true)
	expect(app:state("test_term_targets")).to_be("no-project:imperium@imperium,no-project:base@base")
end)

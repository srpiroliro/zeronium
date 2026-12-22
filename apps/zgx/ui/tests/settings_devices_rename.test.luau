local PAGE = "#settings-page"

local function open(): any
	local app = mount("devices_fixture.luau")
	app:resize(900, 900)
	app:frames(20)
	app:command("state_paired")
	app:frames(30)
	return app
end

local function asked(app: any, entry: string): boolean
	for _, c in (app:state("devices_fixture_calls") :: any) or {} do
		if c == entry then
			return true
		end
	end
	return false
end

local function shows(app: any, text: string): boolean
	return app:tree(PAGE):find(text, 1, true) ~= nil
end

local function rename(app: any, name: string)
	app:click(`{PAGE} >> role:button "More actions for {name}"`)
	expect(app:wait('role:menu >> role:menuitem "Rename"', { timeout_ms = 15000 })).to_be(true)
	app:click('role:menu >> role:menuitem "Rename"')
	app:frames(10)
	expect(app:has(`{PAGE} >> "Name for {name}"`)).to_be(true)
	expect(app:text(`{PAGE} >> "Name for {name}"`)).to_be(name)
end

test("a paired computer renames in place, and the name is the synced one", function()
	local app = open()
	rename(app, "empire")
	app:fill(`{PAGE} >> "Name for empire"`, "nope")
	app:key("Escape")
	app:frames(10)
	expect(app:has(`{PAGE} >> "Name for empire"`)).to_be(false)
	expect(asked(app, "sessions.rename_device:dev-studio:nope")).to_be(false)

	rename(app, "empire")
	app:fill(`{PAGE} >> "Name for empire"`, "  Studio ")
	app:key("Enter")
	app:frames(10)
	expect(asked(app, "sessions.rename_device:dev-studio:Studio")).to_be(true)
	expect(asked(app, "peers.rename:dev-studio:Studio")).to_be(false)
	expect(app:has(`{PAGE} >> "Name for empire"`)).to_be(false)
	expect(shows(app, "Studio")).to_be(true)
	expect(shows(app, "empire")).to_be(false)
end)

test("a paired phone has no synced name, so it is named on this computer only", function()
	local app = open()
	app:click(`{PAGE} >> role:button "More actions for iPhone"`)
	expect(app:wait('role:menu >> role:menuitem "Rename"', { timeout_ms = 15000 })).to_be(true)
	expect(app:tree("role:menu"):find("Only on this computer", 1, true) ~= nil).to_be(true)
	app:key("Escape")
	app:frames(10)

	rename(app, "iPhone")
	app:fill(`{PAGE} >> "Name for iPhone"`, "Pocket")
	app:key("Enter")
	app:frames(10)
	expect(asked(app, "peers.rename:dev-phone:Pocket")).to_be(true)
	expect(asked(app, "sessions.rename_device:dev-phone:Pocket")).to_be(false)
	expect(shows(app, "Pocket")).to_be(true)
end)

test("a computer's rename says nothing about this computer only", function()
	local app = open()
	app:click(`{PAGE} >> role:button "More actions for build-box"`)
	expect(app:wait('role:menu >> role:menuitem "Rename"', { timeout_ms = 15000 })).to_be(true)
	expect(app:tree("role:menu"):find("Only on this computer", 1, true) == nil).to_be(true)
end)

test("an unchanged or empty name saves nothing", function()
	local app = open()
	rename(app, "build-box")
	app:fill(`{PAGE} >> "Name for build-box"`, "   ")
	app:frames(5)
	expect(app:tree(`{PAGE} >> role:button "Save"`)).to_contain("disabled")
	app:fill(`{PAGE} >> "Name for build-box"`, "build-box")
	app:key("Enter")
	app:frames(10)
	expect(asked(app, "sessions.rename_device:dev-build:build-box")).to_be(false)
	expect(app:has(`{PAGE} >> "Name for build-box"`)).to_be(false)
end)

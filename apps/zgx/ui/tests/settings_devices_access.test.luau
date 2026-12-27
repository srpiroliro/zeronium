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

test("one-way paired peer shows badge and toggles access from menu", function()
	local app = open()
	expect(app:tree(PAGE):find("work-1", 1, true) ~= nil).to_be(true)
	expect(app:tree(PAGE):find("One-way", 1, true) ~= nil).to_be(true)

	-- Toggle work-1 from one-way to two-way.
	app:click(`{PAGE} >> role:button "More actions for work-1"`)
	expect(app:wait('role:menu >> role:menuitem "Allow two-way access"', { timeout_ms = 15000 })).to_be(true)
	app:click('role:menu >> role:menuitem "Allow two-way access"')
	app:frames(15)
	expect(asked(app, "peers.set_access:dev-worker:full")).to_be(true)

	-- Toggle empire from two-way to one-way.
	app:click(`{PAGE} >> role:button "More actions for empire"`)
	expect(app:wait('role:menu >> role:menuitem "Switch to one-way"', { timeout_ms = 15000 })).to_be(true)
	app:click('role:menu >> role:menuitem "Switch to one-way"')
	app:frames(15)
	expect(asked(app, "peers.set_access:dev-studio:outboundOnly")).to_be(true)
end)

test("connect with link dialog passes one-way access when toggled", function()
	local app = open()
	app:click(`{PAGE} >> role:button "Enter Link"`)
	app:frames(25)
	local dlg = 'role:dialog "Connect with a link"'
	expect(app:wait(`{dlg} >> "Pairing URI"`, { timeout_ms = 15000 })).to_be(true)
	app:fill(`{dlg} >> "Pairing URI"`, "zeronium://pair?v=1&d=dev-x&k=abc&s=xyz&r=127.0.0.1:27655")
	app:click(`{dlg} >> role:switch "One-way access"`)
	app:frames(10)
	app:click(`{dlg} >> role:button "Pair & Connect"`)
	app:frames(20)
	expect(asked(app, "peers.redeem_pairing:outboundOnly")).to_be(true)
end)

test("share this device dialog regenerates pairing link when one-way toggled", function()
	local app = open()
	app:click(`{PAGE} >> role:button "Show QR & Link"`)
	app:frames(25)
	local dlg = 'role:dialog "Share this device"'
	expect(app:wait(`{dlg} >> role:switch "One-way access"`, { timeout_ms = 15000 })).to_be(true)
	expect(asked(app, "peers.create_pairing:full")).to_be(true)
	app:click(`{dlg} >> role:switch "One-way access"`)
	app:frames(20)
	expect(asked(app, "peers.create_pairing:outboundOnly")).to_be(true)
end)

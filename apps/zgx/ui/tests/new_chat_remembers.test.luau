local function settle(app: any)
	app:frames(30)
end

local function go(app: any, where: string)
	app:command(where)
	settle(app)
end

local function shown(app: any): string
	local o = app:state("chat_options") or {}
	local opts: { string } = {}
	for k, v in o do
		table.insert(opts, `{k}={v}`)
	end
	table.sort(opts)
	return `{app:state("chat_model") or "-"}|{app:state("chat_effort") or "-"}|{tostring(app:state("chat_fast"))}|{table.concat(opts, ",")}|{app:state("chat_access") or "-"}|{tostring(app:state("chat_plan"))}|{app:state("chat_device") or "-"}|{app:state("chat_project") or "-"}|{app:state("chat_checkout") or "-"}|{app:state("chat_branch") or "-"}`
end

local function open(): any
	local app = mount("chat_fixture.luau")
	app:resize(900, 700)
	go(app, "go_new")
	return app
end

local function pick(app: any)
	app:set_state("chat_model", "sonnet")
	app:set_state("chat_effort", "low")
	app:set_state("chat_access", "edits")
	app:set_state("chat_plan", true)
	app:set_state("chat_project", "notes")
	app:set_state("chat_checkout", "local")
	settle(app)
	app:wait("#never-shown", { timeout_ms = 200 })
	settle(app)
end

test("the new page's settings come back after visiting a chat", function()
	local app = open()
	pick(app)
	local mine = shown(app)
	go(app, "go_s1")
	expect(app:state("chat_model")).to_be("opus")
	go(app, "go_new")
	expect(shown(app)).to_be((mine:gsub("|notes|local|%-$", "|none|local|-")))
end)

test("a model never picked on the new page doesn't become the last chat's", function()
	local app = open()
	local mine = shown(app)
	expect(app:state("chat_model")).to_be("opus")
	go(app, "go_s1")
	go(app, "go_s2")
	go(app, "go_new")
	expect(shown(app)).to_be(mine)
end)

test("a model's options picked in a chat stay that chat's", function()
	local app = open()
	pick(app)
	local mine = shown(app)
	go(app, "go_s2")
	app:set_state("chat_model", "fusion")
	app:set_state("chat_options", { lead = "sol" })
	settle(app)
	go(app, "go_new")
	expect(shown(app)).to_be((mine:gsub("|notes|local|%-$", "|none|local|-")))
end)

test("a chat made from the new page leaves the new page's settings as they were", function()
	local app = open()
	pick(app)
	local mine = shown(app)
	app:type('role:textbox "Message"', "Start something")
	app:key("Enter")
	settle(app)
	expect(string.find(app:state("calls"), "send:[%w%-]+:Start something") ~= nil).to_be(true)
	app:set_state("chat_model", "opus")
	app:set_state("chat_access", "full")
	settle(app)
	go(app, "go_s1")
	go(app, "go_new")
	expect(shown(app)).to_be((mine:gsub("|notes|local|%-$", "|none|local|-")))
end)

test("the new page's project, picked there, gives way to where New chat or a project's + asks", function()
	local app = mount("chat_fixture.luau")
	app:resize(900, 700)
	go(app, "go_home")
	expect(app:state("chat_project")).to_be("atlas")
	app:set_state("chat_project", "notes")
	settle(app)
	go(app, "go_s1")
	go(app, "go_new")
	expect(app:state("chat_project")).to_be("none")
	go(app, "go_home")
	expect(app:state("chat_project")).to_be("atlas")
end)

local function saved_draft(app: any): any
	local saved = app:state("chat_draft_chats")
	if type(saved) ~= "table" then
		return nil
	end
	local newest: any = nil
	for _, d in saved do
		if type(d) == "table" and (newest == nil or (d.updated or 0) >= (newest.updated or 0)) then
			newest = d
		end
	end
	return newest
end

local function saved_text(app: any): string?
	local d = saved_draft(app)
	return if d then d.text else nil
end

test("a draft chat and what it carries come back after visiting a chat, while New chat starts fresh", function()
	local app = open()
	app:type('role:textbox "Message"', "Half a thought")
	app:command("attach_passage")
	settle(app)
	local cargo = #(app:state("chat.composer.cargo") or {})
	expect(cargo > 0).to_be(true)
	expect(app:state("shell_route_path")).to_contain("/draft/draft-")
	go(app, "go_s1")
	expect(app:text('role:textbox "Message"')).to_be("")
	go(app, "go_new")
	expect(app:text('role:textbox "Message"')).to_be("")
	expect(#(app:state("chat.composer.cargo") or {})).to_be(0)
	go(app, "go_draft")
	expect(app:text('role:textbox "Message"')).to_be("Half a thought")
	expect(#(app:state("chat.composer.cargo") or {})).to_be(cargo)
end)

test("a draft chat's settings, text and what it carries survive a relaunch", function()
	local first = open()
	pick(first)
	local mine = shown(first)
	first:type('role:textbox "Message"', "Half a thought")
	first:command("attach_passage")
	settle(first)
	local cargo = #(first:state("chat.composer.cargo") or {})
	go(first, "go_s1")
	go(first, "go_draft")

	local app = mount("chat_fixture.luau")
	app:resize(900, 700)
	settle(app)
	go(app, "go_draft")
	expect(shown(app)).to_be(mine)
	expect(app:text('role:textbox "Message"')).to_be("Half a thought")
	expect(#(app:state("chat.composer.cargo") or {})).to_be(cargo)
end)

test("the draft chat's last keystrokes are saved as the window closes", function()
	local app = open()
	app:fill('role:textbox "Message"', "Half")
	settle(app)
	expect(saved_text(app)).to_be("Half")
	app:fill('role:textbox "Message"', "Half a thought")
	app:set_state("app.closing", true)
	expect(saved_text(app)).to_be("Half a thought")
end)

test("a message sent from a draft chat is no longer its saved draft, at once", function()
	local app = open()
	app:fill('role:textbox "Message"', "Start something")
	settle(app)
	expect(saved_text(app)).to_be("Start something")
	app:key("Enter")
	expect(saved_text(app)).to_be_nil()
	settle(app)
	expect(string.find(app:state("calls"), "send:[%w%-]+:Start something") ~= nil).to_be(true)
	expect(saved_text(app)).to_be_nil()
end)

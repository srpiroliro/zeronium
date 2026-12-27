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

local function mount_shell(): any
	local app = mount("shell_fixture.luau")
	app:resize(1240, 820)
	app:frames(30)
	expect(app:error()).to_be_nil()
	return app
end

local function sidebar_tree(app: any): string
	return app:tree("#shell-sidebar")
end

local function drafts_list(app: any): { any }
	local map = (app:state("chat.draft_chats") :: any) or {}
	local out = {}
	for _, d in map do
		table.insert(out, d)
	end
	table.sort(out, function(a: any, b: any): boolean
		if a.updated ~= b.updated then
			return a.updated > b.updated
		end
		return a.id < b.id
	end)
	return out
end

local function panel_sessions(app: any): { [string]: any }
	return (app:state("panel_sessions") :: any) or {}
end

local function open_chat(app: any, title: string)
	app:click(`#shell-sidebar >> role:button "{title}"`)
	app:frames(20)
end

test("an existing chat with open terminals is marked in the chat list with count when more than one", function()
	local app = mount_shell()
	open_chat(app, "Write the docs")
	expect(sidebar_tree(app):find("Terminal open", 1, true)).to_be_nil()

	app:command("shell.toggle_terminal")
	expect(eventually(app, function(): boolean
		app:frames(3)
		return sidebar_tree(app):find("Terminal open", 1, true) ~= nil
	end)).to_be(true)
	expect(#drafts_list(app)).to_be(0)
	app:frames(30)

	-- Open a second terminal tab on the same chat via panel home
	app:click('#panel-strip >> role:button "New Tab"')
	app:frames(10)
	app:click("#panel-open-terminal")
	expect(eventually(app, function(): boolean
		app:frames(3)
		return sidebar_tree(app):find("2 terminals open", 1, true) ~= nil
	end)).to_be(true)

	-- Switch to another chat: the badge stays on "Write the docs"
	open_chat(app, "Fix the build")
	expect(sidebar_tree(app):find("2 terminals open", 1, true) ~= nil).to_be(true)

	-- Return and close one terminal: badge drops to "Terminal open"
	open_chat(app, "Write the docs")
	app:click('#panel-strip >> role:tab "Terminal 2"')
	app:frames(5)
	app:key("cmd+w")
	expect(eventually(app, function(): boolean
		app:frames(3)
		local t = sidebar_tree(app)
		return t:find("Terminal open", 1, true) ~= nil and t:find("2 terminals open", 1, true) == nil
	end)).to_be(true)

	-- Close the last terminal: badge disappears
	app:click('#panel-strip >> role:tab "Terminal 1"')
	app:frames(5)
	app:key("cmd+w")
	expect(eventually(app, function(): boolean
		app:frames(3)
		return sidebar_tree(app):find("Terminal open", 1, true) == nil
	end)).to_be(true)
	expect(app:error()).to_be_nil()
end)

test("opening a terminal on a new chat creates a draft entry in the chat list", function()
	local app = mount_shell()
	-- Start a new chat in project Atlas via its + button
	app:hover('#shell-sidebar >> role:button "Atlas"')
	app:frames(5)
	app:click('#shell-sidebar >> role:button "New chat in Atlas"')
	app:frames(20)
	expect(#drafts_list(app)).to_be(0)

	-- Open a terminal via cmd+j (shell.toggle_terminal)
	app:command("shell.toggle_terminal")
	expect(eventually(app, function(): boolean
		app:frames(3)
		return #drafts_list(app) == 1
	end)).to_be(true)

	local d = drafts_list(app)[1]
	expect(d.project).to_be("atlas")
	expect(d.device).to_be("mac")
	local tree = sidebar_tree(app)
	expect(tree:find('button "New chat"', 1, true) ~= nil).to_be(true)
	expect(tree:find("Terminal open", 1, true) ~= nil).to_be(true)
	expect(tree:find('text "Draft"', 1, true) ~= nil).to_be(true)
	expect(app:state("fixture_term_targets")).to_be("atlas@mac")
	app:frames(30)

	-- Opening a second terminal on the same draft keeps one draft with 2 terminals
	app:click('#panel-strip >> role:button "New Tab"')
	app:frames(10)
	app:click("#panel-open-terminal")
	expect(eventually(app, function(): boolean
		app:frames(3)
		return sidebar_tree(app):find("2 terminals open", 1, true) ~= nil
	end)).to_be(true)
	expect(#drafts_list(app)).to_be(1)

	-- Switching away and clicking the draft returns to it with its open terminals
	open_chat(app, "Fix the build")
	expect(sidebar_tree(app):find("2 terminals open", 1, true) ~= nil).to_be(true)
	app:click('#shell-sidebar >> .session-row >> role:button "New chat"')
	expect(eventually(app, function(): boolean
		app:frames(3)
		return app:has('#panel-strip >> role:tab "Terminal 1"') and app:has('#panel-strip >> role:tab "Terminal 2"')
	end)).to_be(true)
	expect(app:error()).to_be_nil()
end)

test("opening a terminal on a projectless new chat creates a draft entry under Chats", function()
	local app = mount_shell()
	app:command("shell.new_chat")
	app:frames(20)
	-- Open the panel first and click Terminal from Panel Home
	app:click('#titlebar >> role:button "Panel"')
	expect(app:wait("#panel-open-terminal", { timeout_ms = 15000 })).to_be(true)
	app:click("#panel-open-terminal")
	expect(eventually(app, function(): boolean
		app:frames(3)
		return #drafts_list(app) == 1
	end)).to_be(true)

	local d = drafts_list(app)[1]
	expect(d.project).to_be_nil()
	expect(d.device).to_be("mac")
	local tree = sidebar_tree(app)
	expect(tree:find('button "Chats"', 1, true) ~= nil).to_be(true)
	expect(tree:find("Terminal open", 1, true) ~= nil).to_be(true)
	expect(tree:find('text "Draft"', 1, true) ~= nil).to_be(true)
	expect(app:state("fixture_term_targets")).to_be("no-project@here")
	expect(app:error()).to_be_nil()
end)

test("typing in a draft updates its title, and a new chat starts a second independent draft", function()
	local app = mount_shell()
	app:command("shell.new_chat")
	app:frames(20)
	app:command("shell.toggle_terminal")
	expect(eventually(app, function(): boolean
		app:frames(3)
		return #drafts_list(app) == 1
	end)).to_be(true)

	app:fill('role:textbox "Message"', "Debug memory leak")
	expect(eventually(app, function(): boolean
		app:frames(3)
		return sidebar_tree(app):find('button "Debug memory leak"', 1, true) ~= nil
	end)).to_be(true)

	-- Start a fresh new chat: Draft 1 stays in the sidebar, fresh composer is empty
	app:command("shell.new_chat")
	app:frames(20)
	expect(app:text('role:textbox "Message"')).to_be("")
	expect(#drafts_list(app)).to_be(1)

	-- Open a terminal on the second new chat: creates Draft 2
	app:command("shell.toggle_terminal")
	expect(eventually(app, function(): boolean
		app:frames(3)
		return #drafts_list(app) == 2
	end)).to_be(true)

	-- Switch back to Draft 1: restores its composer text
	app:click('#shell-sidebar >> role:button "Debug memory leak"')
	expect(eventually(app, function(): boolean
		app:frames(3)
		return app:text('role:textbox "Message"') == "Debug memory leak"
	end)).to_be(true)
	expect(app:error()).to_be_nil()
end)

test("sending a message from a draft graduates it into a real chat while keeping its open terminal", function()
	local app = mount_shell()
	app:hover('#shell-sidebar >> role:button "Atlas"')
	app:frames(5)
	app:click('#shell-sidebar >> role:button "New chat in Atlas"')
	app:frames(20)
	app:command("shell.toggle_terminal")
	expect(eventually(app, function(): boolean
		app:frames(3)
		return #drafts_list(app) == 1 and app:has('#panel-strip >> role:tab "Terminal 1"')
	end)).to_be(true)

	local draft_id = drafts_list(app)[1].id
	local term_tab_id = panel_sessions(app)[`draft:{draft_id}`].tabs[1].id

	app:fill('role:textbox "Message"', "Check the build logs")
	app:frames(10)
	app:key("Enter")
	expect(eventually(app, function(): boolean
		app:frames(3)
		return #drafts_list(app) == 0 and panel_sessions(app)["chat:new-1"] ~= nil
	end)).to_be(true)

	-- Same terminal tab migrated intact to the new chat, panel stayed open, and chat list still marks it
	local migrated = panel_sessions(app)["chat:new-1"]
	expect(#migrated.tabs).to_be(1)
	expect(migrated.tabs[1].id).to_be(term_tab_id)
	expect(panel_sessions(app)[`draft:{draft_id}`]).to_be_nil()
	expect(app:has('#panel-strip >> role:tab "Terminal 1"')).to_be(true)
	expect(eventually(app, function(): boolean
		app:frames(5)
		local t = sidebar_tree(app)
		return t:find("Terminal open", 1, true) ~= nil and t:find('text "Draft"', 1, true) == nil
	end)).to_be(true)
	expect(app:error()).to_be_nil()
end)

test("closing the last terminal on a draft removes a terminal-only draft, but keeps one that still has composer text", function()
	local app = mount_shell()
	app:command("shell.new_chat")
	app:frames(20)
	app:command("shell.toggle_terminal")
	expect(eventually(app, function(): boolean
		app:frames(3)
		return #drafts_list(app) == 1 and app:has('#panel-strip >> role:tab "Terminal 1"')
	end)).to_be(true)

	-- With composer text typed, closing the last terminal keeps the text draft alive and drops the terminal badge
	app:fill('role:textbox "Message"', "Keep this note")
	app:frames(15)
	app:click('#panel-strip >> role:tab "Terminal 1"')
	app:frames(5)
	app:key("cmd+w")
	expect(eventually(app, function(): boolean
		app:frames(3)
		return sidebar_tree(app):find("Terminal open", 1, true) == nil and app:state("fixture_term_closed") == "term-1"
	end)).to_be(true)
	expect(#drafts_list(app)).to_be(1)
	expect(app:text('role:textbox "Message"')).to_be("Keep this note")

	-- On a fresh terminal-only draft (no text), closing its last terminal removes the draft entry cleanly
	app:command("shell.new_chat")
	app:frames(20)
	app:command("shell.toggle_terminal")
	expect(eventually(app, function(): boolean
		app:frames(3)
		return #drafts_list(app) == 2 and app:has('#panel-strip >> role:tab "Terminal 1"')
	end)).to_be(true)
	app:click('#panel-strip >> role:tab "Terminal 1"')
	app:frames(5)
	app:key("cmd+w")
	expect(eventually(app, function(): boolean
		app:frames(3)
		return #drafts_list(app) == 1
	end)).to_be(true)
	expect(app:state("shell_route_path")).to_be("/")
	expect(app:error()).to_be_nil()
end)

test("discarding a draft closes its terminal, confirming first when a command is running", function()
	local app = mount_shell()
	app:command("shell.new_chat")
	app:frames(20)
	app:command("shell.toggle_terminal")
	expect(eventually(app, function(): boolean
		app:frames(3)
		return #drafts_list(app) == 1 and app:has('#panel-strip >> role:tab "Terminal 1"')
	end)).to_be(true)

	-- Mark terminal busy, then click hover discard button on the draft row
	app:set_state("fixture_term_busy", true)
	app:frames(30)
	app:hover('#shell-sidebar >> .session-row >> role:button "New chat"')
	app:frames(10)
	expect(sidebar_tree(app)).to_contain("Discard draft")
	app:click('#shell-sidebar >> role:button "Discard draft"')
	expect(eventually(app, function(): boolean
		app:frames(3)
		return app:tree():find("still running a command", 1, true) ~= nil
	end)).to_be(true)
	expect(#drafts_list(app)).to_be(1)

	-- Confirm discard in dialog
	app:frames(20)
	app:click('role:dialog "Discard draft?" >> role:button "Discard draft"')
	expect(eventually(app, function(): boolean
		app:frames(5)
		return #drafts_list(app) == 0 and sidebar_tree(app):find('text "Draft"', 1, true) == nil
	end)).to_be(true)
	expect(app:state("fixture_term_closed")).to_be("term-1")
	expect(app:error()).to_be_nil()
end)

test("discarding an idle draft closes its terminal immediately without a dialog", function()
	local app = mount_shell()
	app:command("shell.new_chat")
	app:frames(20)
	app:command("shell.toggle_terminal")
	expect(eventually(app, function(): boolean
		app:frames(3)
		return #drafts_list(app) == 1 and app:has('#panel-strip >> role:tab "Terminal 1"')
	end)).to_be(true)

	app:frames(30)
	app:hover('#shell-sidebar >> .session-row >> role:button "New chat"')
	app:frames(10)
	expect(sidebar_tree(app)).to_contain("Discard draft")
	app:click('#shell-sidebar >> role:button "Discard draft"')
	expect(eventually(app, function(): boolean
		app:frames(5)
		return #drafts_list(app) == 0 and sidebar_tree(app):find('text "Draft"', 1, true) == nil
	end)).to_be(true)
	expect(app:state("fixture_term_closed")).to_be("term-1")
	expect(app:error()).to_be_nil()
end)

test("clearing text in a draft with an open terminal keeps the draft alive while the terminal stays open", function()
	local app = mount_shell()
	app:hover('#shell-sidebar >> role:button "Atlas"')
	app:frames(5)
	app:click('#shell-sidebar >> role:button "New chat in Atlas"')
	app:frames(20)
	app:type('#chat-composer >> role:textbox', "Initial draft prompt")
	app:frames(25)
	expect(#drafts_list(app)).to_be(1)

	-- Opening a terminal on an existing text draft reuses that same draft without duplicating it
	app:command("shell.toggle_terminal")
	expect(eventually(app, function(): boolean
		app:frames(3)
		return sidebar_tree(app):find("Terminal open", 1, true) ~= nil
	end)).to_be(true)
	expect(#drafts_list(app)).to_be(1)

	-- Clearing composer text keeps the draft alive because the terminal is still open
	app:fill('#chat-composer >> role:textbox', "")
	app:frames(25)
	expect(#drafts_list(app)).to_be(1)
	expect(sidebar_tree(app):find("Terminal open", 1, true) ~= nil).to_be(true)
	expect(app:error()).to_be_nil()
end)

test("an older chat past the first five stays visible while it has a terminal open", function()
	local app = mount_shell()
	-- Add 5 extra chats to Atlas so "Tidy the tests" (a3) falls past GROUP_FIRST (5)
	app:command("many_in_atlas")
	app:frames(20)
	expect(sidebar_tree(app):find("Show ", 1, true) ~= nil).to_be(true)
	-- Open a terminal on an older chat (a3) directly via panel state
	app:set_state("panel_sessions", {
		["chat:a3"] = {
			tabs = { { id = "tab99", kind = "terminal", n = 1, command = "bridge term-99" } },
			active = "tab99",
			visited = { "tab99" },
		},
	})
	expect(eventually(app, function(): boolean
		app:frames(5)
		local t = sidebar_tree(app)
		return t:find('button "Tidy the tests"', 1, true) ~= nil and t:find("Terminal open", 1, true) ~= nil
	end)).to_be(true)
	expect(app:error()).to_be_nil()
end)

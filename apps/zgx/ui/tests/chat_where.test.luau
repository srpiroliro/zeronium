local function settle(app: any)
	app:frames(30)
end

local function rested(app: any)
	app:wait("#never-shown", { timeout_ms = 900 })
	settle(app)
end

local function showing(app: any, sel: string): boolean
	if not app:has(sel) then
		return false
	end
	local first = string.match(app:tree(sel), "[^\n]+") or ""
	return string.find(first, " hidden", 1, true) == nil
end

local function home(app: any)
	app:resize(960, 760)
	app:command("go_home")
	settle(app)
end

local function close(app: any)
	app:key("Escape")
	app:key("Escape")
	settle(app)
end

-- The branch chip's menu: the checkout, then the branches.
local function panel(app: any)
	if not showing(app, 'role:textbox "Search branches…"') then
		app:click('role:button "Branch"')
		settle(app)
	end
end

-- A new chat's device and project are chips of their own; the checkout is a row of the branch's menu.
local function pick_in(app: any, row: string, option: string)
	if row == "Checkout" then
		panel(app)
		app:click('role:menuitem "Checkout"')
	else
		close(app)
		app:click(`role:button "{row}"`)
	end
	settle(app)
	app:click(`role:option ~"{option}"`)
	settle(app)
end

local function chosen(app: any, row: string): string
	rested(app)
	return app:text(if row == "Device" then "#composer-pick-device[1]" else "#composer-pick-project[1]")
end

local function chip(app: any): string
	rested(app)
	return app:text('role:button "Branch" >> #composer-place-branch[1]')
end

local function send(app: any, words: string)
	close(app)
	app:type('role:textbox "Message"', words)
	app:key("Enter")
	settle(app)
end

local function left(app: any, sel: string): number
	local first = string.match(app:tree(sel), "[^\n]+") or ""
	return tonumber(string.match(first, " (%-?%d+),%-?%d+ ")) or 0
end

test("a new chat names the project's current branch, read from git where it is", function()
	local app = mount("chat_fixture.luau")
	home(app)
	expect(app:state("calls")).to_contain("refs:/tmp/atlas:here")
	expect(chip(app)).to_be("main")
	panel(app)
	expect(app:has('role:option "main Current"')).to_be(true)
	expect(app:has('role:option "fix/render-loop Worktree"')).to_be(true)
	expect(app:has('role:option "release/2.4"')).to_be(true)
	app:click('role:option "release/2.4"')
	settle(app)
	expect(chip(app)).to_be("release/2.4")
end)

test("another device brings its projects and their branches", function()
	local app = mount("chat_fixture.luau")
	home(app)
	pick_in(app, "Device", "Build box")
	expect(chosen(app, "Device")).to_contain("Build box")
	expect(chosen(app, "Project")).to_contain("Borealis")
	expect(app:state("calls")).to_contain("refs:/srv/borealis:box")
	expect(chip(app)).to_be("trunk")
	app:click('role:button "Project"')
	settle(app)
	expect(app:has('role:option ~"Borealis"')).to_be(true)
	expect(app:has('role:option ~"Atlas"')).to_be(false)
	close(app)
	pick_in(app, "Device", "MacBook Pro")
	expect(chosen(app, "Project")).to_contain("Atlas")
	expect(chip(app)).to_be("main")
end)

test("a device out of reach shows why, and can't be picked", function()
	local app = mount("chat_fixture.luau")
	home(app)
	app:click('role:button "Device"')
	settle(app)
	expect(app:has('role:option ~"Old laptop" >> ~"Offline · last seen"')).to_be(true)
	app:click('role:option ~"Old laptop"')
	settle(app)
	expect(chosen(app, "Device")).to_contain("MacBook Pro")
end)

test("the branch search filters the branches", function()
	local app = mount("chat_fixture.luau")
	home(app)
	panel(app)
	app:type('role:textbox "Search branches…"', "rel")
	settle(app)
	expect(app:has('role:option "release/2.4"')).to_be(true)
	expect(app:has('role:option "main Current"')).to_be(false)
	app:type('role:textbox "Search branches…"', "zzz")
	settle(app)
	expect(app:has('~"No branch matches “relzzz”"')).to_be(true)
end)

test("a send in a new worktree goes off the chosen ref", function()
	local app = mount("chat_fixture.luau")
	home(app)
	panel(app)
	app:click('role:option "release/2.4"')
	settle(app)
	pick_in(app, "Checkout", "Worktree An isolated")
	send(app, "Cut the release")
	local calls = app:state("calls")
	expect(calls).to_contain("made:atlas|-|release/2.4|-")
	expect(calls).to_contain("run:/tmp/atlas|worktree|release/2.4")
end)

test("a folder with no git runs in place, though a worktree was picked", function()
	local app = mount("chat_fixture.luau")
	home(app)
	pick_in(app, "Checkout", "Worktree An isolated")
	pick_in(app, "Project", "Notes")
	rested(app)
	expect(showing(app, 'role:button "Branch"')).to_be(false)
	send(app, "Tidy the notes")
	local calls = app:state("calls")
	expect(calls).to_contain("made:notes|-|-|/tmp/notes")
	expect(calls).to_contain("run:/tmp/notes|local|-")
end)

test("a worktree picked waits out a folder with no git for the next repository", function()
	local app = mount("chat_fixture.luau")
	home(app)
	pick_in(app, "Checkout", "Worktree An isolated")
	pick_in(app, "Project", "Notes")
	pick_in(app, "Project", "Atlas")
	panel(app)
	expect(showing(app, 'role:menuitem "Checkout"')).to_be(true)
	expect(app:has("#composer-place-lead >> .place-lead-worktree")).to_be(true)
	send(app, "Cut the release")
	local calls = app:state("calls")
	expect(calls).to_contain("run:/tmp/atlas|worktree|main")
end)

test("a local checkout of a ref with its own worktree runs there", function()
	local app = mount("chat_fixture.luau")
	home(app)
	pick_in(app, "Checkout", "Local checkout Work in")
	panel(app)
	app:click('role:option "fix/render-loop Worktree"')
	settle(app)
	send(app, "Look at the loop")
	local calls = app:state("calls")
	expect(calls).to_contain("made:atlas|-|fix/render-loop|/tmp/atlas-wt/render-loop")
	expect(calls).to_contain("run:/tmp/atlas-wt/render-loop|local|fix/render-loop")
end)

test("a send on another device's project goes to that project there", function()
	local app = mount("chat_fixture.luau")
	home(app)
	pick_in(app, "Device", "Build box")
	pick_in(app, "Checkout", "Local checkout Work in")
	send(app, "Sync it")
	local calls = app:state("calls")
	expect(calls).to_contain("made:borealis|-|trunk|/srv/borealis")
	expect(calls).to_contain("run:/srv/borealis|local|trunk")
end)

test("no project: made on the device chosen, no ref", function()
	local app = mount("chat_fixture.luau")
	home(app)
	app:click('role:button "Project"')
	settle(app)
	app:click('~"Don\'t work in a project"')
	settle(app)
	expect(chosen(app, "Project")).to_contain("No project")
	expect(showing(app, 'role:button "Branch"')).to_be(false)
	send(app, "Just a question")
	local calls = app:state("calls")
	expect(calls).to_contain("made:-|mac|-|-")
	expect(calls).to_contain("run:-|local|-")
end)

test("a new chat picks its device and project on chips of their own, not in the branch's menu", function()
	local app = mount("chat_fixture.luau")
	home(app)
	expect(showing(app, 'role:button "Device"')).to_be(true)
	expect(showing(app, 'role:button "Project"')).to_be(true)
	panel(app)
	expect(showing(app, 'role:menuitem "Checkout"')).to_be(true)
	expect(showing(app, 'role:menuitem "Device"')).to_be(false)
	expect(showing(app, 'role:menuitem "Project"')).to_be(false)
	expect(app:has('~"Don\'t work in a project"')).to_be(false)
	close(app)
	app:click('role:button "Project"')
	settle(app)
	expect(app:has('~"New project"')).to_be(true)
	expect(app:has('role:textbox "Search projects…"')).to_be(true)
end)

test("the device comes first: device, then project, then branch", function()
	local app = mount("chat_fixture.luau")
	home(app)
	expect(chosen(app, "Device")).to_contain("MacBook Pro")
	local device, project, branch = left(app, 'role:button "Device"'), left(app, 'role:button "Project"'), left(app, 'role:button "Branch"')
	expect(device < project).to_be(true)
	expect(project < branch).to_be(true)
	pick_in(app, "Device", "Build box")
	app:wait('#composer-pick-device >> ~"Build"', { timeout_ms = 2000 })
	expect(string.find(app:tree("#composer-pick-device[1]"), "Build", 1, true) ~= nil).to_be(true)
	expect(showing(app, 'role:option ~"Build box"')).to_be(false)
end)

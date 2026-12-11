-- Bot projects: the panel's bot page and New bot project (bots_fixture.luau answers
-- the host calls).

local PAGE = "#bot-page"

local function open(): any
	local app = mount("bots_fixture.luau")
	app:resize(520, 900)
	app:frames(30)
	return app
end

local function section(app: any, name: string)
	app:click(`{PAGE} >> role:tab "{name}"`)
	app:frames(15)
end

test("bot page: opens on its instructions, each section a click away", function()
	local app = open()
	expect(app:has(`{PAGE} >> "Acme Support"`)).to_be(true)
	expect(app:has("#bot-instructions")).to_be(true)
	section(app, "Knowledge")
	expect(app:has("#bot-instructions")).to_be(false)
	expect(app:has(`#bot-knowledge >> "refunds.md"`)).to_be(true)
	section(app, "Memory")
	expect(app:has(`#bot-memory >> "Refund window"`)).to_be(true)
	expect(app:has(`#bot-memory >> "45 days since Nov 1"`)).to_be(true)
	section(app, "Skills")
	expect(app:has(`#bot-skills >> "triage"`)).to_be(true)
	section(app, "MCP")
	expect(app:has(`#bot-mcp >> "Notion"`)).to_be(true)
	expect(app:has(`#bot-mcp >> "Needs sign-in"`)).to_be(true)
	expect(app:error()).to_be_nil()
end)

test("bot page: a bot just made says what to add", function()
	local app = open()
	app:command("bots.fresh")
	app:frames(20)
	expect(app:has(`{PAGE} >> "Research"`)).to_be(true)
	section(app, "Knowledge")
	expect(app:has(`#bot-knowledge >> "Nothing yet. Add files or write a note."`)).to_be(true)
	section(app, "Skills")
	expect(app:has(`#bot-skills >> "No skills yet. Add one from your library or write one."`)).to_be(true)
	expect(app:error()).to_be_nil()
end)

test("bot page: add from library offers only skills the bot doesn't have", function()
	local app = open()
	section(app, "Skills")
	app:click(`{PAGE} >> role:button "Add from library"`)
	app:frames(20)
	expect(app:has(`role:button "meeting-notes — Turns a transcript into decisions and to-dos."`)).to_be(true)
	expect(app:has(`role:button "triage — Sorts incoming tickets by urgency and topic."`)).to_be(false)
	expect(app:error()).to_be_nil()
end)

test("new bot project: a name, what it's for, its skills and servers, no folder", function()
	local app = open()
	app:command("bots.new")
	app:frames(20)
	expect(app:has(`#new-bot >> "meeting-notes"`)).to_be(true)
	expect(app:has(`#new-bot >> "Gmail · Work"`)).to_be(true)
	expect(app:has(`#new-bot >> "No folder to pick: Zeronium keeps it."`)).to_be(true)
	expect(app:error()).to_be_nil()
end)

export type Step = "appearance" | "providers" | "done"
export type Appearance = "system" | "dark" | "light"

local M = {}

M.STEPS = { "appearance", "providers", "done" } :: { Step }
M.PAGES = {
	appearance = "device",
	providers = "device",
} :: { [string]: string }

M.device_done = ui.persist("onboarding_done", {} :: { [string]: boolean })
M.passed = ui.state("passed", {} :: { [string]: boolean })
M.replay = ui.shared("onboarding.replay", false):peek() == true

local raw_start = ui.shared("onboarding.start", "appearance"):peek() :: string
local start: Step = if raw_start == "providers" or raw_start == "done" then raw_start :: Step else "appearance"
M.step = ui.state("step", start)
M.appearance = ui.persist("appearance", "system" :: Appearance)

local visits = require("@app/screens/visits").new("onboarding", function(): string?
	return M.step:get()
end)
M.visit = visits.visit
M.once_a_visit = visits.once
M.ask_until_answered = visits.ask_until_answered
M.answered = visits.answered
M.answer = visits.answer

function M.order(): { Step }
	return M.STEPS
end

function M.position(step: Step): (number?, number)
	local n: number? = nil
	local count = #M.STEPS
	for i, s in M.STEPS do
		if s == step then
			n = i
		end
	end
	return n, count
end

return M

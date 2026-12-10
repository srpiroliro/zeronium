local ds = require("@ds")
local Onboarding = ds.Onboarding
local state = require("@self/state")
local actions = require("@self/actions")
local appearance = require("@self/appearance")
local providers = require("@self/providers")
local done = require("@self/done")

local function nav(_step: state.Step): { [string]: any }
	return { on_back = actions.back, on_continue = actions.next }
end

local arrived = ui.shared("onboarding.arrived", true)

local STEPS: { [state.Step]: () -> Node } = {
	appearance = function()
		return appearance(nav("appearance") :: any)
	end,
	providers = function()
		return providers(nav("providers") :: any)
	end,
	done = function()
		return done(nav("done") :: any)
	end,
}

return function(): Node
	ui.effect(function()
		actions.apply_scheme(state.appearance:get())
	end)
	return Onboarding.Frame {
		opaque = function()
			return not arrived:get()
		end,
		steps = {
			count = function(): number
				local _, count = state.position(state.step:get())
				return count
			end,
			current = function(): number?
				local n = state.position(state.step:get())
				return n
			end,
		},
		ui.presence(state.step, function(s: state.Step)
			local build = STEPS[s] or STEPS.appearance
			return build()
		end, {
			w_full = true,
			h_full = true,
			mode = "wait",
			enter = { opacity = { 0, 1 }, y = { 12, 0 }, blur = { 8, 0 }, duration = 420, ease = "outExpo" },
			exit = { opacity = 0, y = -8, duration = 160, ease = "inQuad" },
		}),
	}
end

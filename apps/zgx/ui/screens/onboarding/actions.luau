local state = require("./state")
local material = require("@ds/material")
local palettes = require("@ds/palettes")

local M = {}

function M.go(step: state.Step)
	state.step:set(step)
end

local function index(step: state.Step): number?
	return table.find(state.order(), step)
end

function M.next()
	local step = state.step:peek()
	M.finished(step)
	local order = state.order()
	local i = index(step) or 0
	if i < #order then
		state.step:set(order[i + 1])
	end
end

function M.back()
	local step = state.step:peek()
	local order = state.order()
	local i = index(step) or 1
	if i > 1 then
		state.step:set(order[i - 1])
	end
end

function M.finished(step: state.Step)
	if state.PAGES[step] == "device" then
		local done = table.clone(state.device_done:peek())
		done[step] = true
		state.device_done:set(done)
	end
end

function M.apply_scheme(mode: state.Appearance)
	if mode == "system" then
		ui.theme.follow_system { dark = palettes.scheme.dark, light = palettes.scheme.light }
		ui.invoke("appearance", ui.null)
	else
		ui.theme.follow_system(false)
		ui.theme.current:set(if mode == "dark" then palettes.scheme.dark else palettes.scheme.light)
		ui.invoke("appearance", mode == "dark")
	end
end

function M.appearance(mode: state.Appearance)
	state.appearance:set(mode)
	M.apply_scheme(mode)
end

M.frosted = material.frosted

function M.finish()
	ui.invoke("app.open_main")
end

return M

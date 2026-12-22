--!strict
-- Settings → Agent tools: Zeronium's own tools (show_visual, ask_user, run_command, …) that
-- agents on a device may use. A tool turned off there is hidden from that device's agents,
-- refused if called, and left out of their instructions, so it costs them no context
-- (engine: GetZeroniumTools / SetZeroniumTool; crates/mcp/src/tools/switches.rs).

local host = require("@app/screens/settings/host")
local ds = require("@ds")
local toast = require("@ds/toast")
local sessions = require("@account/sessions")
local search = require("@app/screens/settings/search")
local visits = require("@app/screens/settings/visits")

local M = {}

M.ID = "agent_tools"
M.TITLE = "Agent tools"

search.index(M.ID, ui.t("settings.agent_tools.title"), ui.t("settings.agent_tools.terms"), {})

type Tool = { name: string, group: string, summary: string }

-- The engine's groups (switches.rs), in the order the page shows them.
local GROUPS = { "chat", "chats", "devices", "projects", "mcp", "plugins", "themes" }

-- "" is this device.
local target = ui.state("settings_agent_tools_target", "")
local tools = ui.state("settings_agent_tools_list", nil :: { Tool }?)
local failed = ui.state("settings_agent_tools_failed", false)

local switches: { [string]: State<boolean> } = {}
local function switch_of(name: string): State<boolean>
	local s = switches[name]
	if not s then
		s = ui.state(`settings_agent_tool_{name}`, true)
		switches[name] = s
	end
	return s
end

local function params(p: { [string]: any }): { [string]: any }
	local t = target:peek()
	if t ~= "" then
		p.targetDeviceId = t
	end
	return p
end

local function apply(v: any)
	local off: { [string]: boolean } = {}
	for _, name in v.off or {} do
		off[name] = true
	end
	ui.batch(function()
		for _, t in v.tools or {} do
			switch_of(t.name):set(not off[t.name])
		end
		tools:set(v.tools or {})
		failed:set(false)
	end)
end

local function load()
	host.call("settings.engine", { method = "GetZeroniumTools", params = params({}) }):after(apply, function()
		failed:set(true)
	end)
end

local function set_tool(name: string, on: boolean)
	host.call("settings.engine", { method = "SetZeroniumTool", params = params({ name = name, enabled = on }) }):after(apply, function()
		switch_of(name):set(not on)
		toast.show { title = ui.t("settings.engine.couldnt_save"):get(), tone = "danger" }
	end)
end

local function computers(): { sessions.Device }
	return sessions.computers(sessions.devices:get(), true)
end

local function device_options(): { any }
	local out = {}
	for _, d in computers() do
		table.insert(out, {
			value = if d.here then "" else d.id,
			label = if d.here then ui.t("settings.agent_tools.this_device"):get() else d.name,
		})
	end
	return out
end

local function in_group(group: string): { Tool }
	local out = {}
	for _, t in tools:get() or {} do
		if t.group == group then
			table.insert(out, t)
		end
	end
	return out
end

local function Section(group: string): Node
	local rows = ui.computed(function(): { Tool }
		return in_group(group)
	end)
	return ui.show(
		function(): boolean
			return #rows:get() > 0
		end,
		function(): Node
			return ds.Settings.Section {
				title = ui.t(`settings.agent_tools.group.{group}`),
				ds.Settings.Group {
					ui.each(rows, function(t: Tool, i: number): Node
						return ui.column {
							w_full = true,
							if i > 1 then ds.Settings.Rule() else nil,
							ds.Settings.Row {
								label = t.name,
								description = t.summary,
								control = ds.Switch {
									value = switch_of(t.name),
									label = t.name,
									on_change = function(on: boolean)
										set_tool(t.name, on)
									end,
								},
							},
						}
					end, {
						key = function(t: Tool): string
							return t.name
						end,
						w_full = true,
					}),
				},
			}
		end
	)
end

function M.view(): Node
	visits.once(M.ID, load)
	local sections: { Node } = {}
	for _, g in GROUPS do
		table.insert(sections, Section(g))
	end
	return ds.Settings.Page {
		title = ui.t("settings.agent_tools.title"),
		description = ui.t("settings.agent_tools.description"),
		ui.show(
			function(): boolean
				return #computers() > 1
			end,
			function(): Node
				return ds.Settings.Group {
					ds.Settings.Row {
						label = ui.t("settings.agent_tools.device"),
						control = ds.Select {
							value = target,
							name = ui.t("settings.agent_tools.device"),
							size = "sm",
							w = 180,
							options = device_options,
							on_change = function()
								tools:set(nil)
								load()
							end,
						},
					},
				}
			end
		),
		ui.show(
			function(): boolean
				return failed:get()
			end,
			function(): Node
				return ds.Callout {
					tone = "warning",
					title = ui.t("settings.agent_tools.failed.title"),
					body = ui.t("settings.agent_tools.failed.body"),
					action = {
						label = ui.t("common.retry") :: any,
						on_click = function()
							visits.again(M.ID, load)
						end,
					},
				}
			end
		),
		table.unpack(sections),
	}
end

return M

-- Settings → Devices: local devices, paired remote devices, same-LAN code pairing,
-- and QR/link pairing fallback for mobile & cross-network hosts.

local ds = require("@ds")
local Menu = require("@ds/menu")
local locale = require("@ds/locale")
local toast = require("@ds/toast")
local status = require("@ds/status")
local sessions = require("@account/sessions")
local peers = require("@account/peers")
local search = require("@app/screens/settings/search")
local rename = require("@app/screens/settings/rename_row")

local M = {}

M.ID = "devices"
M.TITLE = "Devices"

search.index(M.ID, ui.t("settings.devices.title"), ui.t("settings.devices.terms"), {
	{ key = "devices", title = ui.t("settings.devices.yours.label"), terms = ui.t("settings.devices.yours.terms") },
	{ key = "devices", title = ui.t("settings.devices.rename_one.label"), terms = ui.t("settings.devices.rename_one.terms") },
	{ key = "devices", title = ui.t("settings.devices.remove_one.label"), terms = ui.t("settings.devices.remove_one.terms") },
})

local PLATFORMS: { [string]: string } = {
	macos = "macOS",
	linux = "Linux",
	windows = "Windows",
	ios = "iOS",
}

function M.describe(d: sessions.Device, now: number): string
	local parts = { PLATFORMS[d.platform] or d.platform }
	if d.version then
		table.insert(parts, `v{d.version}`)
	end
	if d.here then
		return table.concat(parts, " · ")
	elseif d.online then
		table.insert(parts, ui.t("settings.devices.online"):get())
	elseif d.seen then
		table.insert(parts, ui.t("settings.devices.last_seen", { ago = status.ago(math.max(0, now - d.seen)) }):get())
	else
		table.insert(parts, ui.t("settings.devices.offline"):get())
	end
	return table.concat(parts, " · ")
end

local function describe_peer(p: peers.PeerSnapshot, now: number): string
	local parts = {}
	local plat = PLATFORMS[p.platform] or p.platform
	if plat and plat ~= "" then
		table.insert(parts, plat)
	end
	local st = p.status
	if st and st.state == "online" then
		local detail = peers.describe_status(st)
		if detail ~= "" then
			table.insert(parts, detail)
		end
	elseif st and (st.state == "reconnecting" or st.state == "connecting" or st.state == "disabled") then
		table.insert(parts, peers.describe_status(st))
	elseif p.lastSeenMs and p.lastSeenMs > 0 then
		local seen_s = math.floor(p.lastSeenMs / 1000)
		table.insert(parts, ui.t("settings.devices.last_seen", { ago = status.ago(math.max(0, now - seen_s)) }):get())
	else
		table.insert(parts, ui.t("settings.devices.offline"):get())
	end
	return table.concat(parts, " · ")
end

local renaming = ui.state("settings_device_renaming", "")
local new_name = ui.state("settings_device_name", "")
local removing = ui.state("settings_device_removing", "")
local removing_name = ui.state("settings_device_removing_name", "")
local removing_open = ui.state("settings_device_removing_open", false)
local removing_busy = ui.state("settings_device_removing_busy", false)

local unpairing_id = ui.state("settings_peer_unpairing_id", "")
local unpairing_name = ui.state("settings_peer_unpairing_name", "")
local unpairing_open = ui.state("settings_peer_unpairing_open", false)
local unpairing_busy = ui.state("settings_peer_unpairing_busy", false)

local routes_peer_id = ui.state("settings_peer_routes_id", "")
local routes_open = ui.state("settings_peer_routes_open", false)
local route_draft = ui.state("settings_peer_route_draft", "")
local route_busy = ui.state("settings_peer_route_busy", false)

local qr_open = ui.state("settings_peer_qr_open", false)
local qr_one_way = ui.state("settings_peer_qr_one_way", false)
local pairing_uri = ui.state("settings_peer_pairing_uri", "")
local pairing_qr_svg = ui.state("settings_peer_pairing_qr_svg", "")
local pairing_busy = ui.state("settings_peer_pairing_busy", false)

local link_open = ui.state("settings_peer_link_open", false)
local connect_one_way = ui.state("settings_peer_connect_one_way", false)
local connect_uri = ui.state("settings_peer_connect_uri", "")
local connect_busy = ui.state("settings_peer_connect_busy", false)

local lan_starting_id = ui.state("settings_peer_lan_starting_id", "")
local lan_code_open = ui.state("settings_peer_lan_code_open", false)
local lan_one_way = ui.state("settings_peer_lan_one_way", false)
local lan_session_id = ui.state("settings_peer_lan_session_id", "")
local lan_target_name = ui.state("settings_peer_lan_target_name", "")
local lan_code_input = ui.state("settings_peer_lan_code_input", "")
local lan_code_busy = ui.state("settings_peer_lan_code_busy", false)
local lan_code_error = ui.state("settings_peer_lan_code_error", "")

local pending = ui.state("settings_device_pending_names", {} :: { [string]: string })

local function trimmed(s: string): string
	return string.match(s, "^%s*(.-)%s*$") or ""
end

local function code_digits(s: string): string
	return (string.gsub(s, "[^%d]", ""))
end

local function err_message(err: any): string
	if type(err) == "string" then
		return err
	elseif (type(err) == "table" or type(err) == "userdata") and err.message then
		return tostring(err.message)
	end
	return "Operation failed"
end

local function access_value(one_way: boolean): string
	return if one_way then "outboundOnly" else "full"
end

local function one_way_toggle_row(value: State<boolean>, on_change: ((boolean) -> ())?): Node
	return ui.row {
		w_full = true,
		px = "$space.3",
		py = "$space.2",
		gap = "$space.3",
		items = "center",
		rounded = "$radius.md",
		bg = "$zeronium.field.bg",
		border = 1,
		border_color = "$border.subtle",
		ui.column {
			grow = 1,
			min_w = 0,
			gap = "$space.1",
			ui.text {
				"One-way access",
				literal = true,
				text_size = "$font.size.sm",
				line_height = "$font.line.sm",
				weight = "$font.weight.medium",
				color = "$text.primary",
			},
			ui.text {
				"Manage this device without giving it access here.",
				literal = true,
				text_size = "$font.size.xs",
				line_height = "$font.line.sm",
				color = "$text.secondary",
				wrap = true,
			},
		},
		ds.Switch {
			value = value,
			label = "One-way access",
			on_change = on_change,
		},
	}
end

local function create_qr_link(one_way: boolean)
	if pairing_busy:peek() then
		return
	end
	pairing_busy:set(true)
	peers.create_pairing(600, nil, access_value(one_way)):after(function(bundle: any)
		ui.batch(function()
			pairing_busy:set(false)
			if bundle and bundle.uri then
				pairing_uri:set(tostring(bundle.uri))
				pairing_qr_svg:set(if bundle.qrSvg then tostring(bundle.qrSvg) else "")
				qr_open:set(true)
			end
		end)
	end, function(err: any)
		pairing_busy:set(false)
		toast.show { title = "Could not create pairing link", body = err_message(err), tone = "danger" }
	end)
end

local function open_qr_dialog()
	qr_one_way:set(false)
	create_qr_link(false)
end

local function connect_peer()
	local uri = trimmed(connect_uri:peek())
	if uri == "" or connect_busy:peek() then
		return
	end
	connect_busy:set(true)
	local one_way = connect_one_way:peek()
	peers.redeem_pairing(uri, access_value(one_way)):after(function(reply: any)
		ui.batch(function()
			connect_busy:set(false)
			connect_uri:set("")
			connect_one_way:set(false)
			link_open:set(false)
		end)
		local name = if reply and reply.peer and reply.peer.name then tostring(reply.peer.name) else "Remote device"
		local body = if one_way
			then "One-way access enabled. It cannot access this device."
			else "Direct connection established."
		toast.show { title = `Paired with {name}`, body = body, tone = "success" }
	end, function(err: any)
		connect_busy:set(false)
		toast.show { title = "Pairing failed", body = err_message(err), tone = "danger" }
	end)
end

local function start_lan_pair(n: peers.NearbyPeer)
	if lan_starting_id:peek() ~= "" then
		return
	end
	lan_starting_id:set(n.deviceId)
	peers.start_lan_pairing(n.deviceId):after(function(session: any)
		ui.batch(function()
			lan_starting_id:set("")
			if session and session.sessionId then
				lan_session_id:set(tostring(session.sessionId))
				lan_target_name:set(tostring(session.name or n.name))
				lan_code_input:set("")
				lan_code_error:set("")
				lan_one_way:set(false)
				lan_code_busy:set(false)
				lan_code_open:set(true)
			end
		end)
	end, function(err: any)
		lan_starting_id:set("")
		toast.show { title = `Could not reach {n.name}`, body = err_message(err), tone = "danger" }
	end)
end

local function submit_lan_code()
	local sid = lan_session_id:peek()
	local digits = code_digits(lan_code_input:peek())
	if sid == "" or #digits ~= 6 or lan_code_busy:peek() then
		return
	end
	lan_code_busy:set(true)
	lan_code_error:set("")
	local one_way = lan_one_way:peek()
	peers.submit_lan_code(sid, digits, access_value(one_way)):after(function(reply: any)
		if reply and reply.outcome == "wrongCode" then
			local left = tonumber(reply.attemptsRemaining) or 0
			ui.batch(function()
				lan_code_busy:set(false)
				lan_code_input:set("")
				lan_code_error:set(
					if left > 0
						then `Incorrect code — {left} {if left == 1 then "attempt" else "attempts"} remaining.`
						else "Incorrect code."
				)
			end)
			return
		end
		local name = if reply and reply.peer and reply.peer.name then tostring(reply.peer.name) else lan_target_name:peek()
		ui.batch(function()
			lan_code_busy:set(false)
			lan_code_open:set(false)
			lan_session_id:set("")
			lan_code_input:set("")
			lan_code_error:set("")
			lan_one_way:set(false)
		end)
		local body = if one_way
			then "One-way access enabled. It cannot access this device."
			else "Direct connection established."
		toast.show { title = `Paired with {name}`, body = body, tone = "success" }
	end, function(err: any)
		local msg = err_message(err)
		ui.batch(function()
			lan_code_busy:set(false)
			lan_code_open:set(false)
			lan_session_id:set("")
			lan_code_error:set("")
			lan_one_way:set(false)
		end)
		toast.show { title = "Pairing failed", body = msg, tone = "danger" }
	end)
end

local function confirm_unpair()
	local id = unpairing_id:peek()
	local name = unpairing_name:peek()
	if id == "" or unpairing_busy:peek() then
		return
	end
	unpairing_busy:set(true)
	peers.remove(id):after(function()
		ui.batch(function()
			unpairing_busy:set(false)
			unpairing_open:set(false)
			if routes_peer_id:peek() == id then
				routes_open:set(false)
			end
		end)
		toast.show { title = "Device unpaired", body = name, tone = "neutral" }
	end, function(err: any)
		ui.batch(function()
			unpairing_busy:set(false)
			unpairing_open:set(false)
		end)
		toast.show { title = "Could not unpair device", body = err_message(err), tone = "danger" }
	end)
end

local function add_route_current()
	local id = routes_peer_id:peek()
	local addr = trimmed(route_draft:peek())
	if id == "" or addr == "" or route_busy:peek() then
		return
	end
	route_busy:set(true)
	peers.add_route(id, addr, nil):after(function()
		ui.batch(function()
			route_busy:set(false)
			route_draft:set("")
		end)
		toast.show { title = "Route added", body = addr, tone = "success" }
	end, function(err: any)
		route_busy:set(false)
		toast.show { title = "Could not add route", body = err_message(err), tone = "danger" }
	end)
end

local function peer_status_tone(state: string?): string
	if state == "online" then
		return "success"
	elseif state == "reconnecting" or state == "connecting" then
		return "warning"
	end
	return "neutral"
end

local function peer_status_label(state: string?): string
	if state == "online" then
		return "Online"
	elseif state == "reconnecting" then
		return "Reconnecting"
	elseif state == "connecting" then
		return "Connecting"
	elseif state == "disabled" then
		return "Disabled"
	end
	return "Offline"
end

local function device(id: string): sessions.Device?
	for _, d in sessions.devices:get() or {} do
		if d.id == id then
			return d
		end
	end
	return nil
end

local function peer_of(id: string): peers.PeerSnapshot?
	for _, p in peers.list:get() do
		if p.deviceId == id then
			return p
		end
	end
	return nil
end

-- The name a device goes by: the one synced across devices when it has one (computers),
-- else the paired device's own or the one given it here (phones).
local function current_name(id: string): string?
	local d = device(id)
	if d then
		return d.name
	end
	local p = peer_of(id)
	return if p then p.name else nil
end

local function name_of(d: sessions.Device): string
	return pending:get()[d.id] or d.name
end

local function peer_name(p: peers.PeerSnapshot): string
	return pending:get()[p.deviceId] or current_name(p.deviceId) or p.name
end

local function set_pending(id: string, name: string?)
	pending:set_key(id, name)
end

ui.effect(function()
	local waiting = pending:get()
	for id, name in waiting do
		local now = current_name(id)
		if not now or now == name then
			set_pending(id, nil)
		end
	end
end)

local function why(err: any): string
	local word = if type(err) == "string" then err elseif type(err) == "table" or type(err) == "userdata" then err.message else nil
	if word == "offline" then
		return ui.t("settings.engine.offline"):get()
	elseif word == "online" then
		return ui.t("settings.devices.online_now"):get()
	elseif word == "outdated" then
		return ui.t("settings.engine.outdated"):get()
	end
	return ui.t("settings.devices.try_later"):get()
end

local function save_rename(id: string)
	local name = trimmed(new_name:peek())
	renaming:set("")
	local d = device(id)
	if not d or name == "" or name == name_of(d) then
		return
	end
	set_pending(id, name)
	sessions.rename_device(id, name):after(function() end, function(err: any)
		set_pending(id, nil)
		toast.show { title = ui.t("settings.devices.couldnt_rename"):get(), body = why(err), tone = "danger" }
	end)
end

-- A computer's new name syncs to every device; a phone has no synced name, so it is
-- named on this computer only.
local function save_peer_rename(id: string)
	local name = trimmed(new_name:peek())
	renaming:set("")
	local before = current_name(id)
	if not before or name == "" or name == (pending:peek()[id] or before) then
		return
	end
	set_pending(id, name)
	local saving = if device(id) then sessions.rename_device(id, name) else peers.rename(id, name)
	saving:after(function() end, function(err: any)
		set_pending(id, nil)
		toast.show { title = ui.t("settings.devices.couldnt_rename"):get(), body = why(err), tone = "danger" }
	end)
end

local function remove()
	local id = removing:peek()
	if id == "" or removing_busy:peek() then
		return
	end
	removing_busy:set(true)
	sessions.remove_device(id):after(function()
		ui.batch(function()
			removing_busy:set(false)
			removing_open:set(false)
		end)
	end, function(err: any)
		ui.batch(function()
			removing_busy:set(false)
			removing_open:set(false)
		end)
		toast.show { title = ui.t("settings.devices.couldnt_remove"):get(), body = why(err), tone = "danger" }
	end)
end

function M.icon(platform: string): any
	return if platform == "linux" then "remote-server" elseif platform == "ios" then "smartphone" else "laptop"
end
local icon_of = M.icon

function M.picker(shown: () -> string?, choose: (id: string) -> (), extra: (() -> { any })?): Node
	local function computers(): { sessions.Device }
		return sessions.computers(sessions.devices:get(), true)
	end
	local function here(): string
		for _, d in sessions.devices:get() or {} do
			if d.here then
				return d.id
			end
		end
		return ""
	end
	local function extras(): { any }
		return if extra then extra() else {}
	end
	return ui.show(
		function(): boolean
			return #computers() > 1 or #extras() > 0
		end,
		ui.component(function(): Node
			local chosen = ui.use_state(shown() or here())
			ui.effect(function()
				local id = shown() or here()
				if id ~= chosen:peek() then
					chosen:set(id)
				end
			end)
			return ds.Select {
				value = chosen,
				name = ui.t("settings.providers.device"),
				size = "sm",
				w = 200,
				options = function(): { any }
					local options = {}
					for _, d in computers() do
						table.insert(options, {
							value = d.id,
							label = d.name,
							icon = icon_of(d.platform),
							description = if not d.here and d.online == false then ui.t("settings.devices.offline") else nil,
						})
					end
					for _, e in extras() do
						table.insert(options, e)
					end
					return options
				end,
				on_change = choose,
			}
		end)({})
	)
end

local clock: State<number> = ui.state("settings_devices_clock", 0)

local function peer_row(_p: peers.PeerSnapshot, _i: number, p: State<peers.PeerSnapshot>): Node
	local id = p:peek().deviceId
	local menu_open = ui.use_state(false)
	local trigger = ui.ref()
	local function shown(): string
		return peer_name(p:get())
	end
	local function editing(): boolean
		return renaming:get() == id
	end
	local function synced(): boolean
		return device(id) ~= nil
	end
	local function refocus()
		ui.after(0, function()
			local el = trigger:peek()
			if el then
				el:focus()
			end
		end)
	end
	local function start_rename()
		menu_open:set(false)
		new_name:set(peer_name(p:peek()))
		renaming:set(id)
	end
	local function one_way(): boolean
		return p:get().access == "outboundOnly"
	end
	local function toggle_access()
		menu_open:set(false)
		local next_one_way = p:peek().access ~= "outboundOnly"
		local name = peer_name(p:peek())
		peers.set_access(id, access_value(next_one_way)):after(function()
			if next_one_way then
				toast.show {
					title = `{name} set to one-way`,
					body = "This device can manage it; it cannot access this device.",
					tone = "neutral",
				}
			else
				toast.show {
					title = `{name} set to two-way`,
					body = "Both devices can now access and sync with each other.",
					tone = "neutral",
				}
			end
		end, function(err: any)
			toast.show { title = "Could not update access", body = err_message(err), tone = "danger" }
		end)
	end
	local more = ds.IconButton {
		icon = "more-horizontal",
		label = function(): string
			return `More actions for {shown()}`
		end,
		tooltip = function(): string
			return `More actions for {shown()}`
		end,
		size = "md",
		tone = "quiet",
		on_click = function()
			menu_open:set(not menu_open:peek())
		end,
	}
	local menu = ui.menu(Menu.panel {
		open = menu_open,
		anchor = more,
		placement = { side = "bottom", align = "end", offset = 4 },
		w = 240,
		Menu.Group {
			ui.show(
				synced,
				Menu.Row {
					icon = "pen",
					label = locale.s("settings.devices.rename"),
					role = "menuitem",
					on_click = start_rename,
				}
			),
			ui.show(
				function(): boolean
					return not synced()
				end,
				Menu.Row {
					icon = "pen",
					label = locale.s("settings.devices.rename"),
					description = locale.s("settings.devices.rename_here"),
					role = "menuitem",
					on_click = start_rename,
				}
			),
			Menu.Row {
				icon = "refresh",
				label = "Retry",
				role = "menuitem",
				on_click = function()
					menu_open:set(false)
					peers.retry(id)
					toast.show { title = `Reconnecting to {peer_name(p:peek())}…`, tone = "neutral" }
				end,
			},
			Menu.Row {
				icon = "plug-circle",
				label = "Routes…",
				role = "menuitem",
				on_click = function()
					menu_open:set(false)
					ui.batch(function()
						routes_peer_id:set(id)
						route_draft:set("")
						routes_open:set(true)
					end)
				end,
			},
			ui.show(
				function(): boolean
					return not one_way()
				end,
				Menu.Row {
					icon = "shield-check",
					label = "Switch to one-way",
					description = "Block inbound access from this device",
					role = "menuitem",
					on_click = toggle_access,
				}
			),
			ui.show(
				one_way,
				Menu.Row {
					icon = "lock-keyhole-unlocked",
					label = "Allow two-way access",
					description = "Let this device access chats and tools here",
					role = "menuitem",
					on_click = toggle_access,
				}
			),
		},
		Menu.Rule {},
		Menu.Group {
			Menu.Row {
				icon = "trash-bin-minimalistic",
				label = "Unpair",
				role = "menuitem",
				danger = true,
				on_click = function()
					menu_open:set(false)
					ui.batch(function()
						unpairing_id:set(id)
						unpairing_name:set(peer_name(p:peek()))
						unpairing_open:set(true)
					end)
				end,
			},
		},
	})
	local icon = M.icon(p:peek().platform)
	return rename.Row {
		row = ds.Settings.Row {
			label = shown,
			description = function(): string
				return describe_peer(p:get(), clock:get())
			end,
			lead = rename.lead(icon),
			badge = ui.row {
				gap = "$space.1",
				items = "center",
				shrink = 0,
				ui.presence(function(): string
					return (p:get().status and p:get().status.state) or "offline"
				end, function(st: string): Node
					return ds.Badge {
						peer_status_label(st),
						size = "sm",
						tone = peer_status_tone(st),
					}
				end),
				ui.show(one_way, function(): Node
					return ds.Badge {
						"One-way",
						icon = "shield-check",
						size = "sm",
						tone = "info",
						tooltip = "This device can manage it; it cannot access this device.",
					}
				end),
			},
			truncate = true,
			control = ui.div { ref = trigger, menu },
		},
		lead = function(): Node
			return rename.lead(icon)
		end,
		editing = editing,
		value = new_name,
		name = ui.t("settings.devices.name_of", { name = peer_name(p:peek()) }),
		can_save = function(): boolean
			return trimmed(new_name:get()) ~= ""
		end,
		on_save = function()
			save_peer_rename(id)
			refocus()
		end,
		on_cancel = function()
			renaming:set("")
			refocus()
		end,
	}
end

local function nearby_row(_n: peers.NearbyPeer, _i: number, n: State<peers.NearbyPeer>): Node
	local id = n:peek().deviceId
	return ds.Settings.Row {
		label = function(): string
			return n:get().name
		end,
		description = function(): string
			local cur = n:get()
			local plat = PLATFORMS[cur.platform] or cur.platform
			return if plat and plat ~= "" then `{plat} · On this network` else "On this network"
		end,
		lead = rename.lead(M.icon(n:peek().platform)),
		truncate = true,
		control = ds.Button {
			"Pair",
			size = "sm",
			busy = function(): boolean
				return lan_starting_id:get() == id
			end,
			on_click = function()
				start_lan_pair(n:peek())
			end,
		},
	}
end

local function device_row(_d: sessions.Device, _i: number, d: State<sessions.Device>): Node
	local id = d:peek().id
	local menu_open = ui.use_state(false)
	local trigger = ui.ref()
	local function editing(): boolean
		return renaming:get() == id
	end
	local function refocus()
		ui.after(0, function()
			local el = trigger:peek()
			if el then
				el:focus()
			end
		end)
	end
	local more = ds.IconButton {
		icon = "more-horizontal",
		label = ui.t("settings.devices.more_for", { name = d:peek().name }),
		size = "md",
		tone = "quiet",
		on_click = function()
			menu_open:set(not menu_open:peek())
		end,
	}
	local function online(): boolean
		return d:get().online == true
	end
	local remove_row = Menu.Row {
		icon = "trash-bin-minimalistic",
		label = locale.s("settings.devices.remove"),
		danger = true,
		on_click = function()
			menu_open:set(false)
			removing:set(id)
			removing_name:set(name_of(d:peek()))
			removing_open:set(true)
		end,
	}
	local remove_later = Menu.Row {
		icon = "trash-bin-minimalistic",
		label = locale.s("settings.devices.remove"),
		description = locale.s("settings.devices.remove_online"),
		disabled = true,
	}
	local menu = ui.menu(Menu.panel {
		open = menu_open,
		anchor = more,
		placement = { side = "bottom", align = "end", offset = 4 },
		w = 232,
		Menu.Group {
			Menu.Row {
				icon = "pen",
				label = locale.s("settings.devices.rename"),
				on_click = function()
					menu_open:set(false)
					new_name:set(name_of(d:peek()))
					renaming:set(id)
				end,
			},
		},
		if d:peek().here
			then nil
			else ui.column {
				w_full = true,
				Menu.Rule {},
				Menu.Group {
					ui.show(function(): boolean
						return not online()
					end, remove_row),
					ui.show(online, remove_later),
				},
			},
	})
	local icon = icon_of(d:peek().platform)
	return rename.Row {
		row = ds.Settings.Row {
			label = function(): string
				return name_of(d:get())
			end,
			description = function(): string
				return M.describe(d:get(), clock:get())
			end,
			lead = rename.lead(icon),
			badge = if d:peek().here then ds.Badge { ui.t("settings.devices.this_device"), size = "sm" } else nil,
			truncate = true,
			control = ui.div { ref = trigger, menu },
		},
		lead = function(): Node
			return rename.lead(icon)
		end,
		editing = editing,
		value = new_name,
		name = ui.t("settings.devices.name_of", { name = d:peek().name }),
		can_save = function(): boolean
			return trimmed(new_name:get()) ~= ""
		end,
		on_save = function()
			save_rename(id)
			refocus()
		end,
		on_cancel = function()
			renaming:set("")
			refocus()
		end,
	}
end

local function list_kind(list: State<{ sessions.Device }>): string
	if #list:get() > 0 then
		return "devices"
	end
	local s = sessions.state:get()
	return if s == "offline" then "offline" elseif s == "ready" then "none" else "loading"
end

function M.view(): Node
	local list = ui.computed(function(): { sessions.Device }
		local out = {}
		for _, d in sessions.computers(sessions.devices:get()) do
			if d.here then
				table.insert(out, d)
			end
		end
		return out
	end)

	local nearby_unpaired = ui.computed(function(): { peers.NearbyPeer }
		local paired_ids: { [string]: boolean } = {}
		for _, p in peers.list:get() do
			paired_ids[p.deviceId] = true
		end
		local out = {}
		for _, n in peers.nearby:get() do
			-- iOS pairs via QR code only and never appears as a LAN code-pairing target.
			if not paired_ids[n.deviceId] and n.platform ~= "ios" and n.lanPair ~= false then
				table.insert(out, n)
			end
		end
		return out
	end)

	local active_routes_peer = ui.computed(function(): peers.PeerSnapshot?
		local id = routes_peer_id:get()
		if id == "" then
			return nil
		end
		for _, p in peers.list:get() do
			if p.deviceId == id then
				return p
			end
		end
		return nil
	end)

	local active_routes = ui.computed(function(): { peers.Route }
		local cur = active_routes_peer:get()
		return if cur and cur.routes then cur.routes else {}
	end)

	clock = ui.use_state(os.time())
	ui.every(60000, function()
		clock:set(os.time())
		return true
	end)

	-- Trigger an immediate LAN mDNS probe whenever Settings → Devices mounts.
	ui.effect(function()
		peers.scan_nearby()
	end)

	-- React to remote Decline / Expiry / Failure while the LAN code-entry dialog is open.
	ui.effect(function()
		local out = peers.outgoing:get()
		if not out or not lan_code_open:peek() then
			return
		end
		if out.sessionId ~= lan_session_id:peek() then
			return
		end
		if out.status == "declined" or out.status == "expired" or out.status == "failed" then
			local msg = out.error or "Pairing request ended"
			ui.batch(function()
				lan_code_open:set(false)
				lan_session_id:set("")
				lan_code_busy:set(false)
				lan_code_error:set("")
			end)
			toast.show { title = "Pairing cancelled", body = msg, tone = "neutral" }
		elseif out.status == "completed" then
			ui.batch(function()
				lan_code_open:set(false)
				lan_session_id:set("")
				lan_code_busy:set(false)
				lan_code_error:set("")
			end)
		end
	end)

	-- If user dismisses the LAN code dialog via backdrop/Escape, cancel the backend session cleanly.
	ui.effect(function()
		if not lan_code_open:get() then
			local sid = lan_session_id:peek()
			if sid ~= "" then
				lan_session_id:set("")
				peers.cancel_lan_pairing(sid)
			end
		end
	end)

	return ui.column {
		w_full = true,
		items = "center",
		ds.Settings.Page {
			title = ui.t("settings.devices.title"),
			description = "Pair and connect directly to your other devices on the same network, over Tailscale, or via QR code.",
			search.anchor(
				"devices",
				ds.Settings.Section {
					title = ui.t("settings.devices.yours.label"),
					ui.presence(function(): string
						return list_kind(list)
					end, function(kind: string): Node
						if kind == "loading" then
							return ui.column {
								w_full = true,
								label = ui.t("common.loading"),
								live = "polite",
								ds.Settings.Group {
									ds.SkeletonRow { trail = 28 },
									ds.SkeletonRow { title = 110, line = 180, trail = 28 },
								},
							}
						elseif kind == "offline" then
							return ds.Callout {
								tone = "danger",
								title = ui.t("settings.devices.offline_title") :: any,
								body = ui.t("settings.engine.offline") :: any,
							}
						elseif kind == "none" then
							return ds.Settings.Group {
								ds.EmptyState {
									icon = "laptop",
									title = ui.t("settings.devices.empty_title"),
									body = ui.t("settings.devices.empty_body"),
									size = "sm",
								},
							}
						end
						return ds.Settings.Each(list, device_row, {
							key = function(d: sessions.Device): string
								return d.id
							end,
						})
					end, { w_full = true, enter = { opacity = { 0, 1 }, duration = 120 }, exit = { opacity = 0, duration = 60 }, mode = "wait" }),
				}
			),
			ds.Settings.Section {
				title = "Paired Remote Devices",
				ui.show(
					function(): boolean
						return #peers.list:get() > 0
					end,
					function()
						return ds.Settings.Each(peers.list, peer_row, {
							key = function(p: peers.PeerSnapshot): string
								return p.deviceId
							end,
						})
					end,
					function()
						return ds.Settings.Group {
							ds.EmptyState {
								icon = "laptop",
								title = "No paired devices yet",
								body = "Pair a nearby device on your local network below, or connect with a QR code or link.",
								size = "sm",
							},
						}
					end
				),
			},
			ds.Settings.Section {
				title = "Pair a Device",
				trail = ds.Button {
					ds.Icon { name = "refresh", size = 14 },
					"Scan",
					size = "xs",
					tone = "ghost",
					on_click = function()
						peers.scan_nearby()
						toast.show { title = "Scanning local network…", tone = "neutral" }
					end,
				},
				ui.show(
					function(): boolean
						return #nearby_unpaired:get() > 0
					end,
					function()
						return ds.Settings.Each(nearby_unpaired, nearby_row, {
							key = function(n: peers.NearbyPeer): string
								return n.deviceId
							end,
						})
					end,
					function()
						return ds.Settings.Group {
							ds.Settings.Row {
								label = "Nearby on this network",
								description = "Open Zeronium on another computer on the same Wi-Fi or LAN to pair with a 6-digit code.",
								lead = rename.lead("laptop"),
							},
						}
					end
				),
				ds.Settings.Group {
					ds.Settings.Row {
						label = "QR code or pairing link",
						description = "Scan a QR code from iOS or use a one-time link for remote networks and headless servers.",
						control = ui.row {
							gap = "$space.2",
							items = "center",
							shrink = 0,
							ds.Button {
								"Show QR & Link",
								size = "sm",
								tone = "secondary",
								busy = function(): boolean
									return pairing_busy:get()
								end,
								on_click = open_qr_dialog,
							},
							ds.Button {
								"Enter Link",
								size = "sm",
								tone = "ghost",
								on_click = function()
									connect_uri:set("")
									connect_one_way:set(false)
									link_open:set(true)
								end,
							},
						},
					},
				},
			},
		},
		-- 1. Remove local/synced device confirmation dialog
		ds.Dialog {
			open = removing_open,
			title = (function(): string
				return ui.t("settings.devices.remove_title", { name = removing_name:get() }):get()
			end) :: any,
			body = ui.t("settings.devices.remove_body"),
			tone = "danger",
			size = "sm",
			confirm = {
				label = ui.t("settings.devices.remove_confirm"),
				keep_open = true,
				busy = function(): boolean
					return removing_busy:get()
				end,
				on_click = remove,
			},
		},
		-- 2. Unpair remote device confirmation dialog
		ds.Dialog {
			open = unpairing_open,
			title = (function(): string
				return `Unpair {unpairing_name:get()}?`
			end) :: any,
			body = "This disconnects the remote device and stops direct syncing until you pair it again.",
			tone = "danger",
			size = "sm",
			confirm = {
				label = "Unpair",
				keep_open = true,
				busy = function(): boolean
					return unpairing_busy:get()
				end,
				on_click = confirm_unpair,
			},
		},
		-- 3. Routes management dialog (opened from three-dot menu → Routes…)
		ds.Dialog {
			open = routes_open,
			title = (function(): string
				local cur = active_routes_peer:get()
				return if cur then `Routes for {peer_name(cur)}` else "Routes"
			end) :: any,
			body = "Addresses used to reach this device. Zeronium automatically uses the fastest healthy route.",
			size = "md",
			cancel = "Done",
			ui.column {
				w_full = true,
				gap = "$space.3",
				ui.show(
					function(): boolean
						return #active_routes:get() > 0
					end,
					function()
						return ui.column {
							w_full = true,
							gap = "$space.2",
							ui.each(active_routes, function(r: peers.Route): Node
								local rid = r.id
								local rkind = r.kind
								return ui.row {
									w_full = true,
									px = "$space.3",
									py = "$space.2",
									gap = "$space.2",
									items = "center",
									rounded = "$radius.md",
									bg = "$zeronium.field.bg",
									border = 1,
									border_color = "$border.subtle",
									ui.text {
										rid,
										literal = true,
										font = "$font.mono",
										text_size = "$font.size.xs",
										line_height = "$font.line.sm",
										color = "$text.primary",
										grow = 1,
										min_w = 0,
										truncate = true,
									},
									ui.row {
										gap = "$space.1",
										items = "center",
										shrink = 0,
										ui.show(function(): boolean
											local cur = active_routes_peer:get()
											local st = cur and cur.status
											return st ~= nil
												and st.state == "online"
												and (st.routeId == rid or st.addr == rid)
										end, function()
											return ds.Badge { "Active", size = "sm", tone = "success" }
										end),
										ds.Badge { peers.route_label(rkind), size = "sm", tone = "neutral" },
										ds.IconButton {
											icon = "close",
											label = `Remove route {rid}`,
											size = "sm",
											tone = "quiet",
											on_click = function()
												local pid = routes_peer_id:peek()
												if pid == "" then
													return
												end
												peers.remove_route(pid, rid):after(function()
													toast.show { title = "Route removed", body = rid, tone = "neutral" }
												end, function(err: any)
													toast.show { title = "Could not remove route", body = err_message(err), tone = "danger" }
												end)
											end,
										},
									},
								}
							end, {
								key = function(r: peers.Route): string
									return r.id
								end,
							}),
						}
					end,
					function()
						return ui.text {
							"No routes configured yet. Add an IP address or hostname below.",
							literal = true,
							text_size = "$font.size.sm",
							line_height = "$font.line.sm",
							color = "$text.secondary",
						}
					end
				),
				ui.row {
					w_full = true,
					gap = "$space.2",
					items = "center",
					ds.TextField {
						value = route_draft,
						name = "Add route (IP, Tailscale host, or host:port)",
						placeholder = "192.168.1.42 or host.ts.net",
						size = "sm",
						grow = 1,
						on_commit = add_route_current,
					},
					ds.Button {
						"Add route",
						size = "sm",
						tone = "secondary",
						shrink = 0,
						busy = function(): boolean
							return route_busy:get()
						end,
						on_click = add_route_current,
					},
				},
				ui.show(function(): boolean
					local cur = active_routes_peer:get()
					return cur ~= nil and cur.suppressedRoutes ~= nil and #cur.suppressedRoutes > 0
				end, function()
					return ui.row {
						w_full = true,
						justify = "start",
						ds.Button {
							"Restore auto-discovered routes",
							size = "xs",
							tone = "ghost",
							on_click = function()
								local pid = routes_peer_id:peek()
								if pid == "" then
									return
								end
								peers.reset_routes(pid):after(function()
									toast.show { title = "Auto-discovered routes restored", tone = "success" }
								end, function(err: any)
									toast.show { title = "Could not restore routes", body = err_message(err), tone = "danger" }
								end)
							end,
						},
					}
				end),
			},
		},
		-- 4. Enter 6-digit LAN pairing code dialog
		ds.Dialog {
			open = lan_code_open,
			title = (function(): string
				return `Pair with {lan_target_name:get()}`
			end) :: any,
			body = (function(): string
				return `Enter the 6-digit code shown on {lan_target_name:get()}.`
			end) :: any,
			size = "sm",
			confirm = {
				label = "Pair",
				keep_open = true,
				busy = function(): boolean
					return lan_code_busy:get()
				end,
				disabled = function(): boolean
					return #code_digits(lan_code_input:get()) ~= 6
				end,
				on_click = submit_lan_code,
			},
			ui.column {
				w_full = true,
				gap = "$space.2",
				ds.TextField {
					value = lan_code_input,
					name = "6-digit pairing code",
					placeholder = "000 000",
					autofocus = true,
					w_full = true,
					on_key = function(e: any): boolean
						if e.key == "Enter" then
							submit_lan_code()
							return true
						end
						return false
					end,
				},
				one_way_toggle_row(lan_one_way),
				ui.show(function(): boolean
					return lan_code_error:get() ~= ""
				end, function()
					return ui.text {
						function(): string
							return lan_code_error:get()
						end,
						literal = true,
						text_size = "$font.size.xs",
						line_height = "$font.line.sm",
						color = "$danger",
						wrap = true,
					}
				end),
			},
		},
		-- 5. Show QR code & copyable link dialog (for iOS / remote hosts)
		ds.Dialog {
			open = qr_open,
			title = "Share this device",
			body = "Scan this QR code from iOS or copy the one-time link within 10 minutes.",
			size = "sm",
			cancel = "Done",
			confirm = {
				label = "Copy Link",
				keep_open = true,
				on_click = function()
					pcall(ui.clipboard.write, pairing_uri:peek())
					toast.show { title = "Pairing link copied", tone = "success" }
				end,
			},
			ui.column {
				w_full = true,
				gap = "$space.3",
				items = "center",
				ui.presence(function(): string
					return pairing_qr_svg:get()
				end, function(svg: string): Node
					if svg == "" then
						return ui.div {}
					end
					return ui.div {
						shrink = 0,
						rounded = "$radius.lg",
						overflow = "hidden",
						border = 1,
						border_color = "$border",
						ui.svg {
							code = svg,
							w = 164,
							h = 164,
							label = "Pairing QR code",
						},
					}
				end),
				ui.div {
					w_full = true,
					px = "$space.3",
					py = "$space.2",
					rounded = "$radius.md",
					bg = "$zeronium.field.bg",
					border = 1,
					border_color = "$border.subtle",
					ui.text {
						function(): string
							return pairing_uri:get()
						end,
						literal = true,
						font = "$font.mono",
						text_size = "$font.size.xs",
						line_height = "$font.line.sm",
						color = "$text.secondary",
						wrap = true,
					},
				},
				one_way_toggle_row(qr_one_way, function(on: boolean)
					create_qr_link(on)
				end),
			},
		},
		-- 6. Connect with a pairing link dialog (remote / Tailscale / CLI fallback)
		ds.Dialog {
			open = link_open,
			title = "Connect with a link",
			body = "Paste a one-time pairing link from another device or run zeronium pair on a remote host.",
			size = "sm",
			confirm = {
				label = "Pair & Connect",
				keep_open = true,
				busy = function(): boolean
					return connect_busy:get()
				end,
				disabled = function(): boolean
					return trimmed(connect_uri:get()) == ""
				end,
				on_click = connect_peer,
			},
			ui.column {
				w_full = true,
				gap = "$space.3",
				ds.TextField {
					value = connect_uri,
					name = "Pairing URI",
					placeholder = "zeronium://pair?v=1&...",
					autofocus = true,
					w_full = true,
					on_key = function(e: any): boolean
						if e.key == "Enter" then
							connect_peer()
							return true
						end
						return false
					end,
				},
				one_way_toggle_row(connect_one_way),
			},
		},
	}
end

return M

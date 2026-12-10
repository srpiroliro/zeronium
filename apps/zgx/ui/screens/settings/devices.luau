-- Settings → Devices: the computers your sessions sync across, the shipping app's Devices (crates/ui settings/devices.rs): this one first, each with its system, t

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


local renaming = ui.state("settings_device_renaming", "")
local new_name = ui.state("settings_device_name", "")
local removing = ui.state("settings_device_removing", "")
local removing_name = ui.state("settings_device_removing_name", "")
local removing_open = ui.state("settings_device_removing_open", false)
local removing_busy = ui.state("settings_device_removing_busy", false)
local function trimmed(s: string): string
	return string.match(s, "^%s*(.-)%s*$") or ""
end

local pending = ui.state("settings_device_pending_names", {} :: { [string]: string })
local pairing_uri = ui.state("settings_peer_pairing_uri", "")
local pairing_qr_svg = ui.state("settings_peer_pairing_qr_svg", "")
local pairing_busy = ui.state("settings_peer_pairing_busy", false)
local connect_uri = ui.state("settings_peer_connect_uri", "")
local connect_busy = ui.state("settings_peer_connect_busy", false)
local route_drafts = ui.state("settings_peer_route_drafts", {} :: { [string]: string })

local function err_message(err: any): string
	if type(err) == "string" then
		return err
	elseif (type(err) == "table" or type(err) == "userdata") and err.message then
		return tostring(err.message)
	end
	return "Operation failed"
end

local function generate_pairing()
	if pairing_busy:peek() then
		return
	end
	pairing_busy:set(true)
	peers.create_pairing(600, nil):after(function(bundle: any)
		ui.batch(function()
			pairing_busy:set(false)
			if bundle and bundle.uri then
				pairing_uri:set(tostring(bundle.uri))
				pairing_qr_svg:set(if bundle.qrSvg then tostring(bundle.qrSvg) else "")
				pcall(ui.clipboard.write, tostring(bundle.uri))
				toast.show { title = "Pairing URI copied", body = "Scan the QR code or paste the URI on the other device within 10 minutes.", tone = "success" }
			end
		end)
	end, function(err: any)
		pairing_busy:set(false)
		toast.show { title = "Could not create pairing URI", body = err_message(err), tone = "danger" }
	end)
end

local function connect_peer()
	local uri = trimmed(connect_uri:peek())
	if uri == "" or connect_busy:peek() then
		return
	end
	connect_busy:set(true)
	peers.redeem_pairing(uri):after(function(reply: any)
		ui.batch(function()
			connect_busy:set(false)
			connect_uri:set("")
		end)
		local name = if reply and reply.peer and reply.peer.name then tostring(reply.peer.name) else "Remote device"
		toast.show { title = `Paired with {name}`, body = "Direct peer connection established.", tone = "success" }
	end, function(err: any)
		connect_busy:set(false)
		toast.show { title = "Pairing failed", body = err_message(err), tone = "danger" }
	end)
end

local function add_route_for(device_id: string)
	local addr = trimmed((route_drafts:peek() or {})[device_id] or "")
	if addr == "" then
		return
	end
	peers.add_route(device_id, addr, nil):after(function()
		route_drafts:set_key(device_id, "")
		toast.show { title = "Route added", body = addr, tone = "success" }
	end, function(err: any)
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

local function peer_row(_p: peers.PeerSnapshot, _i: number, p: State<peers.PeerSnapshot>): Node
	local id = p:peek().deviceId
	local draft = ui.use_state("")
	ui.effect(function()
		route_drafts:set_key(id, draft:get())
	end)
	local function routes_summary(): string
		local routes = p:get().routes or {}
		if #routes == 0 then
			return "No routes configured"
		end
		local parts = {}
		for _, r in routes do
			local tag = peers.route_label(r.kind)
			table.insert(parts, `{r.id} ({tag})`)
		end
		return table.concat(parts, " · ")
	end
	local manual_routes = ui.computed(function(): { peers.Route }
		local out = {}
		for _, r in p:get().routes or {} do
			if not r.learned then
				table.insert(out, r)
			end
		end
		return out
	end)
	return ui.column {
		w_full = true,
		gap = "$space.2",
		ds.Settings.Row {
			label = function(): string
				return p:get().name
			end,
			description = function(): string
				local cur = p:get()
				return `{peers.describe_status(cur.status)} · fp {cur.fingerprint}`
			end,
			lead = rename.lead(M.icon(p:peek().platform)),
			badge = ui.presence(function(): string
				return (p:get().status and p:get().status.state) or "offline"
			end, function(st: string): Node
				return ds.Badge {
					peer_status_label(st),
					size = "sm",
					tone = peer_status_tone(st),
				}
			end),
			truncate = true,
			control = ui.row {
				gap = "$space.1",
				items = "center",
				ds.Button {
					"Retry",
					size = "sm",
					tone = "ghost",
					on_click = function()
						peers.retry(id)
					end,
				},
				ds.Button {
					"Unpair",
					size = "sm",
					tone = "ghost",
					on_click = function()
						peers.remove(id):after(function()
							toast.show { title = "Device unpaired", body = p:peek().name, tone = "neutral" }
						end, function(err: any)
							toast.show { title = "Could not unpair device", body = err_message(err), tone = "danger" }
						end)
					end,
				},
			},
		},
		ds.Settings.Row {
			label = "Routes",
			description = routes_summary,
			control = ui.row {
				gap = "$space.1",
				items = "center",
				ds.TextField {
					value = draft,
					name = "Add route (IP, Tailscale host, or host:port)",
					placeholder = "192.168.1.42 or host.ts.net",
					size = "sm",
					w = 220,
					on_commit = function()
						add_route_for(id)
						draft:set("")
					end,
				},
				ds.Button {
					"Add route",
					size = "sm",
					on_click = function()
						add_route_for(id)
						draft:set("")
					end,
				},
			},
		},
		ui.show(function(): boolean
			return #manual_routes:get() > 0
		end, function(): Node
			return ds.Settings.Row {
				label = "Saved routes",
				description = "Custom routes kept alongside automatically learned LAN and Tailscale endpoints.",
				control = ui.column {
					gap = "$space.1",
					items = "end",
					ui.each(manual_routes, function(r: peers.Route): Node
						local rid = r.id
						return ds.Button {
							`Remove {rid}`,
							size = "sm",
							tone = "ghost",
							on_click = function()
								peers.remove_route(id, rid):after(function()
									toast.show { title = "Route removed", body = rid, tone = "neutral" }
								end, function(err: any)
									toast.show { title = "Could not remove route", body = err_message(err), tone = "danger" }
								end)
							end,
						}
					end, {
						key = function(r: peers.Route): string
							return r.id
						end,
					}),
				},
			}
		end),
	}
end

local function device(id: string): sessions.Device?
	for _, d in sessions.devices:get() or {} do
		if d.id == id then
			return d
		end
	end
	return nil
end

local function name_of(d: sessions.Device): string
	return pending:get()[d.id] or d.name
end

local function set_pending(id: string, name: string?)
	pending:set_key(id, name)
end

ui.effect(function()
	local waiting = pending:get()
	for id, name in waiting do
		local d = device(id)
		if not d or d.name == name then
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
		local paired_ids: { [string]: boolean } = {}
		for _, p in peers.list:get() do
			paired_ids[p.deviceId] = true
		end
		local out = {}
		for _, d in sessions.computers(sessions.devices:get()) do
			if d.here or not paired_ids[d.id] then
				table.insert(out, d)
			end
		end
		return out
	end)
	local nearby_unpaired = ui.computed(function(): { peers.NearbyPeer }
		local info = peers.info:get()
		if not info or not info.nearbyPeers then
			return {}
		end
		local paired_ids: { [string]: boolean } = {}
		for _, p in peers.list:get() do
			paired_ids[p.deviceId] = true
		end
		local out = {}
		for _, n in info.nearbyPeers do
			if not paired_ids[n.deviceId] then
				table.insert(out, n)
			end
		end
		return out
	end)
	clock = ui.use_state(os.time())
	ui.every(60000, function()
		clock:set(os.time())
		return true
	end)
	return ui.column {
		w_full = true,
		items = "center",
		ds.Settings.Page {
			title = ui.t("settings.devices.title"),
			description = "Pair and connect directly to your other devices over LAN, Tailscale, or direct IP — fastest healthy route wins automatically.",
			ds.Settings.Section {
				title = "Direct Peer Pairing",
				ds.Settings.Group {
					ds.Settings.Row {
						label = "This device",
						description = function(): string
							local info = peers.info:get()
							if not info then
								return "Starting direct peer listener…"
							end
							local route_list = {}
							for _, r in info.routes or {} do
								table.insert(route_list, `{r.addr}:{r.port} ({peers.route_label(r.kind)})`)
							end
							local routes_text = if #route_list > 0 then table.concat(route_list, ", ") else "loopback only"
							return `Fingerprint {info.fingerprint} · Port {info.port} · {routes_text}`
						end,
						control = ui.row {
							gap = "$space.1",
							items = "center",
							ds.Button {
								"Generate Pairing URI",
								size = "sm",
								busy = function(): boolean
									return pairing_busy:get()
								end,
								on_click = generate_pairing,
							},
							ui.show(function(): boolean
								return pairing_uri:get() ~= ""
							end, function()
								return ds.Button {
									"Copy URI",
									size = "sm",
									tone = "ghost",
									on_click = function()
										pcall(ui.clipboard.write, pairing_uri:peek())
										toast.show { title = "Pairing URI copied", tone = "success" }
									end,
								}
							end),
						},
					},
					ui.show(function(): boolean
						return pairing_uri:get() ~= ""
					end, function()
						return ds.Settings.Row {
							label = "Active pairing URI",
							description = function(): string
								return pairing_uri:get()
							end,
							control = ui.show(function(): boolean
								return pairing_qr_svg:get() ~= ""
							end, function()
								return ui.svg {
									code = pairing_qr_svg:peek(),
									w = 148,
									h = 148,
									shrink = 0,
									label = "Pairing QR code",
								}
							end),
						}
					end),
					ui.show(function(): boolean
						return #nearby_unpaired:get() > 0
					end, function()
						return ds.Settings.Row {
							label = "Nearby on LAN",
							description = function(): string
								local parts = {}
								for _, n in nearby_unpaired:get() do
									table.insert(parts, `{n.name} ({n.addr}:{n.port} · fp {n.fingerprint})`)
								end
								return table.concat(parts, " · ")
							end,
						}
					end),
					ds.Settings.Row {
						label = "Connect to a device",
						description = "Paste a zeronium://pair?... URI from another device (or `zeronium pair`).",
						control = ui.row {
							gap = "$space.1",
							items = "center",
							ds.TextField {
								value = connect_uri,
								name = "Pairing URI",
								placeholder = "zeronium://pair?v=1&...",
								size = "sm",
								w = 260,
								on_commit = connect_peer,
							},
							ds.Button {
								"Pair & Connect",
								size = "sm",
								busy = function(): boolean
									return connect_busy:get()
								end,
								on_click = connect_peer,
							},
						},
					},
				},
			},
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
						return ds.EmptyState {
							icon = "laptop",
							title = "No paired devices yet",
							body = "Generate a pairing URI above or run `zeronium pair` on a remote host, then paste it here to connect directly.",
							size = "sm",
						}
					end
				),
			},
			search.anchor(
				"devices",
				ds.Settings.Section {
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
							return ds.EmptyState {
								icon = "laptop",
								title = ui.t("settings.devices.empty_title"),
								body = ui.t("settings.devices.empty_body"),
								size = "sm",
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
		},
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
	}
end

return M

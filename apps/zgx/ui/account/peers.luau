-- Direct P2P remote devices & multi-route state backed by `apps/zgx/src/peers.rs`.

local M = {}

export type Route = {
	id: string,
	kind: string,
	addr: string,
	port: number,
	learned: boolean?,
	lastRttMs: number?,
}

export type PeerStatus = {
	state: string,
	routeId: string?,
	routeKind: string?,
	transport: string?,
	addr: string?,
	rttMs: number?,
	connectedSinceMs: number?,
	attempt: number?,
	nextRetryMs: number?,
	lastSeenMs: number?,
	lastError: string?,
}

export type PeerSnapshot = {
	deviceId: string,
	name: string,
	platform: string,
	fingerprint: string,
	routes: { Route },
	suppressedRoutes: { string }?,
	pairedAtMs: number,
	lastSeenMs: number?,
	enabled: boolean,
	access: string?,
	status: PeerStatus,
}

export type NearbyPeer = {
	deviceId: string,
	name: string,
	platform: string,
	fingerprint: string,
	addr: string,
	port: number,
	seenAtMs: number,
	lanPair: boolean?,
}

export type IncomingLanPairing = {
	sessionId: string,
	deviceId: string,
	name: string,
	platform: string,
	code: string,
	createdAtMs: number,
	expiresAtMs: number,
}

export type OutgoingLanPairing = {
	sessionId: string,
	deviceId: string,
	name: string,
	platform: string,
	expiresAtMs: number,
	attemptsRemaining: number,
	status: string,
	error: string?,
}

export type LocalPeerInfo = {
	deviceId: string,
	name: string,
	platform: string,
	fingerprint: string,
	port: number,
	routes: { Route },
	nearbyPeers: { NearbyPeer }?,
}

export type SharedPeers = {
	state: string,
	info: LocalPeerInfo?,
	list: { PeerSnapshot }?,
	nearby: { NearbyPeer }?,
	incoming: { IncomingLanPairing }?,
	outgoing: OutgoingLanPairing?,
}

M.shared = ui.shared("peers", {
	state = "loading",
	info = nil,
	list = {},
	nearby = {},
	incoming = {},
	outgoing = nil,
} :: SharedPeers)

M.state = ui.computed(function(): string
	return (M.shared:get() :: SharedPeers).state or "loading"
end)

M.info = ui.computed(function(): LocalPeerInfo?
	return (M.shared:get() :: SharedPeers).info
end)

M.list = ui.computed(function(): { PeerSnapshot }
	return (M.shared:get() :: SharedPeers).list or {}
end)

M.nearby = ui.computed(function(): { NearbyPeer }
	local s = M.shared:get() :: SharedPeers
	if s.nearby ~= nil then
		return s.nearby
	end
	if s.info and s.info.nearbyPeers then
		return s.info.nearbyPeers
	end
	return {}
end)

M.incoming = ui.computed(function(): { IncomingLanPairing }
	return (M.shared:get() :: SharedPeers).incoming or {}
end)

M.outgoing = ui.computed(function(): OutgoingLanPairing?
	return (M.shared:get() :: SharedPeers).outgoing
end)

function M.refresh_info()
	return ui.call("peers.refresh_info")
end

function M.create_pairing(ttl_secs: number?, label: string?, access: string?)
	return ui.call("peers.create_pairing", { ttl_secs = ttl_secs, label = label, access = access })
end

function M.redeem_pairing(uri: string, access: string?)
	return ui.call("peers.redeem_pairing", { uri = uri, access = access })
end

function M.add_route(device_id: string, addr: string, port: number?)
	return ui.call("peers.add_route", { device_id = device_id, addr = addr, port = port })
end

function M.remove_route(device_id: string, route_id: string)
	return ui.call("peers.remove_route", { device_id = device_id, route_id = route_id })
end

function M.remove(device_id: string)
	return ui.call("peers.remove", { device_id = device_id })
end

function M.retry(device_id: string)
	return ui.call("peers.retry", { device_id = device_id })
end

-- Names a paired device on this computer only (`name` blank or nil: back to its own name).
function M.rename(device_id: string, name: string?)
	return ui.call("peers.rename", { device_id = device_id, name = name })
end

local function rejected_promise(message: string): any
	return {
		after = function(_self: any, _on_ok: ((any) -> ())?, on_err: ((any) -> ())?)
			if on_err then
				on_err({ message = message })
			end
		end,
	}
end

local function safe_call(name: string, args: any?, fallback: (() -> any)?): any
	local ok, result = pcall(ui.call, name, args)
	if ok then
		return result
	end
	if fallback then
		return fallback()
	end
	return rejected_promise("Restart Zeronium after rebuilding to use this feature.")
end

function M.set_access(device_id: string, access: string)
	return safe_call("peers.set_access", { device_id = device_id, access = access })
end

function M.reset_routes(device_id: string)
	return safe_call("peers.reset_routes", { device_id = device_id })
end

function M.scan_nearby()
	return safe_call("peers.scan_nearby", nil, function()
		return M.refresh_info()
	end)
end

function M.start_lan_pairing(device_id: string, access: string?)
	return safe_call("peers.start_lan_pairing", { device_id = device_id, access = access })
end

function M.submit_lan_code(session_id: string, code: string, access: string?)
	return safe_call("peers.submit_lan_code", { session_id = session_id, code = code, access = access })
end

function M.cancel_lan_pairing(session_id: string)
	return safe_call("peers.cancel_lan_pairing", { session_id = session_id })
end

function M.decline_incoming_pairing(session_id: string)
	return safe_call("peers.decline_incoming_pairing", { session_id = session_id })
end

local ROUTE_LABELS: { [string]: string } = {
	loopback = "Loopback",
	lanIp = "LAN",
	mdns = "mDNS",
	tailscaleIp = "Tailscale",
	tailscaleMagicDns = "Tailscale",
	directCustom = "Direct",
}

local SUMMARY_ROUTE_LABELS: { [string]: string } = {
	loopback = "Local",
	lanIp = "LAN",
	mdns = "LAN",
	tailscaleIp = "Tailscale",
	tailscaleMagicDns = "Tailscale",
	directCustom = "Direct",
}

function M.route_label(kind: string?): string
	if not kind then
		return "Direct"
	end
	return ROUTE_LABELS[kind] or kind
end

function M.format_code(code: string?): string
	local s = tostring(code or "")
	if #s == 6 then
		return `{string.sub(s, 1, 3)} {string.sub(s, 4, 6)}`
	end
	return s
end

function M.describe_status(status: PeerStatus?): string
	if not status then
		return "Offline"
	end
	if status.state == "online" then
		local kind = if status.routeKind then (SUMMARY_ROUTE_LABELS[status.routeKind] or M.route_label(status.routeKind)) else nil
		local parts = {}
		if kind then
			table.insert(parts, kind)
		end
		if status.rttMs then
			table.insert(parts, `{math.floor(status.rttMs)}ms`)
		end
		return if #parts > 0 then table.concat(parts, " · ") else "Connected"
	elseif status.state == "reconnecting" then
		return "Reconnecting…"
	elseif status.state == "connecting" then
		return "Connecting…"
	elseif status.state == "disabled" then
		return "Disabled"
	end
	return "Offline"
end

return M

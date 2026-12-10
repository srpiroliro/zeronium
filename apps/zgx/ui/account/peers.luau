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
	pairedAtMs: number,
	lastSeenMs: number?,
	enabled: boolean,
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
}

M.shared = ui.shared("peers", { state = "loading", info = nil, list = {} } :: SharedPeers)

M.state = ui.computed(function(): string
	return (M.shared:get() :: SharedPeers).state or "loading"
end)

M.info = ui.computed(function(): LocalPeerInfo?
	return (M.shared:get() :: SharedPeers).info
end)

M.list = ui.computed(function(): { PeerSnapshot }
	return (M.shared:get() :: SharedPeers).list or {}
end)

function M.refresh_info()
	return ui.call("peers.refresh_info")
end

function M.create_pairing(ttl_secs: number?, label: string?)
	return ui.call("peers.create_pairing", { ttl_secs = ttl_secs, label = label })
end

function M.redeem_pairing(uri: string)
	return ui.call("peers.redeem_pairing", { uri = uri })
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

local ROUTE_LABELS: { [string]: string } = {
	loopback = "Loopback",
	lanIp = "LAN",
	mdns = "mDNS",
	tailscaleIp = "Tailscale IP",
	tailscaleMagicDns = "Tailscale",
	directCustom = "Direct",
}

function M.route_label(kind: string?): string
	if not kind then
		return "Direct"
	end
	return ROUTE_LABELS[kind] or kind
end

function M.describe_status(status: PeerStatus?): string
	if not status then
		return "Offline"
	end
	if status.state == "online" then
		local kind = M.route_label(status.routeKind)
		local transport = if status.transport == "tcpTls" then "TCP/TLS" else "QUIC"
		local rtt = if status.rttMs then ` · {math.floor(status.rttMs)}ms` else ""
		local addr = if status.addr then ` ({status.addr})` else ""
		return `Online · {kind} {transport}{rtt}{addr}`
	elseif status.state == "reconnecting" then
		if status.lastError and status.lastError ~= "" then
			return `Reconnecting · {status.lastError}`
		end
		return "Reconnecting…"
	elseif status.state == "connecting" then
		return "Connecting…"
	elseif status.state == "disabled" then
		return "Disabled"
	end
	if status.lastError and status.lastError ~= "" then
		return `Offline · {status.lastError}`
	end
	return "Offline"
end

return M

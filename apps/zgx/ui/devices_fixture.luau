-- Isolated visual-audit fixture for Settings → Devices.
-- Renders the real Settings → Devices screen + global incoming LAN pairing prompt
-- inside the standard Settings scroll container with deterministic state commands
-- so `scripts/ui-snap.sh` can snapshot and layout-check every state headlessly.

ui.theme.strict("warn")
local ds = require("@ds")
ds.setup()

local sessions = require("@account/sessions")
local peers = require("@account/peers")
local devices = require("@app/screens/settings/devices")
local LanPairingPrompt = require("@app/screens/shell/lan_pairing_prompt")

local dark = ui.shared("audit.dark", true)

local function ok_promise(value: any): any
	return {
		after = function(_self: any, on_ok: ((any) -> ())?, _on_err: ((any) -> ())?)
			if on_ok then
				on_ok(value)
			end
		end,
	}
end

local SAMPLE_QR_SVG = [[<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 21 21" shape-rendering="crispEdges">
<rect width="21" height="21" fill="#ffffff"/>
<path fill="#111111" d="M1,1h7v7h-7z M2,2v5h5v-5z M3,3h3v3h-3z M13,1h7v7h-7z M14,2v5h5v-5z M15,3h3v3h-3z M1,13h7v7h-7z M2,14v5h5v-5z M3,15h3v3h-3z M9,1h1v2h-1z M11,2h1v3h-1z M9,5h2v2h-2z M1,9h2v1h-2z M5,9h3v1h-3z M9,9h3v3h-3z M13,9h2v2h-2z M17,9h3v1h-3z M2,11h3v1h-3z M7,11h1v1h-1z M15,11h4v1h-4z M9,13h2v2h-2z M12,13h3v1h-3z M17,13h3v2h-3z M10,16h2v4h-2z M13,15h3v3h-3z M17,16h2v2h-2z M14,19h6v1h-6z"/>
</svg>]]

local SAMPLE_PAIRING_URI = "zeronium://pair?v=1&d=dev-local&k=abc123&s=k9f2x7q4m8p1v5n3w6b0&n=imperium&r=192.168.0.31:27655,100.121.54.40:27655"

local LOCAL_INFO: peers.LocalPeerInfo = {
	deviceId = "dev-local",
	name = "imperium",
	platform = "macos",
	fingerprint = "E83A-3C02-1D41-9C4D",
	port = 27655,
	routes = {
		{ id = "192.168.0.31:27655", kind = "lanIp", addr = "192.168.0.31", port = 27655, learned = false },
		{ id = "imperium.local:27655", kind = "mdns", addr = "imperium.local", port = 27655, learned = false },
		{ id = "100.121.54.40:27655", kind = "tailscaleIp", addr = "100.121.54.40", port = 27655, learned = false },
	},
	nearbyPeers = {},
}

local NEARBY_PEERS: { peers.NearbyPeer } = {
	{
		deviceId = "dev-mini",
		name = "Mac-Mini-LAN",
		platform = "macos",
		fingerprint = "1234-5678-90AB-CDEF",
		addr = "192.168.0.77",
		port = 27655,
		seenAtMs = 1700000000000,
		lanPair = true,
	},
}

local PAIRED_PEERS: { peers.PeerSnapshot } = {
	{
		deviceId = "dev-studio",
		name = "empire",
		platform = "linux",
		fingerprint = "F69F-8BE0-6565-A806",
		routes = {
			{ id = "192.168.0.169:27655", kind = "lanIp", addr = "192.168.0.169", port = 27655, learned = true, lastRttMs = 6 },
			{ id = "empire.local:27655", kind = "mdns", addr = "empire.local", port = 27655, learned = true },
			{ id = "100.104.46.92:27655", kind = "tailscaleIp", addr = "100.104.46.92", port = 27655, learned = true, lastRttMs = 18 },
			{ id = "studio.tail9c1a.ts.net:27655", kind = "tailscaleMagicDns", addr = "studio.tail9c1a.ts.net", port = 27655, learned = false, lastRttMs = 18 },
		},
		suppressedRoutes = { "fd7a:115c:a1e0::6d3a:2e5d:27655" },
		pairedAtMs = 1700000000000,
		lastSeenMs = 1700000005000,
		enabled = true,
		status = {
			state = "online",
			routeId = "192.168.0.169:27655",
			routeKind = "lanIp",
			transport = "quic",
			addr = "192.168.0.169:27655",
			rttMs = 6,
		},
	},
	{
		deviceId = "dev-build",
		name = "build-box",
		platform = "linux",
		fingerprint = "4455-6677-8899-AABB",
		routes = {
			{ id = "100.88.12.9:27655", kind = "tailscaleIp", addr = "100.88.12.9", port = 27655, learned = false },
		},
		pairedAtMs = 1700000000000,
		lastSeenMs = 1700000001000,
		enabled = true,
		status = {
			state = "reconnecting",
			attempt = 2,
			lastError = "network changed",
		},
	},
	{
		deviceId = "dev-worker",
		name = "work-1",
		platform = "linux",
		fingerprint = "AA11-BB22-CC33-DD44",
		routes = {
			{ id = "192.168.122.10:27655", kind = "lanIp", addr = "192.168.122.10", port = 27655, learned = false, lastRttMs = 2 },
		},
		pairedAtMs = 1700000000000,
		lastSeenMs = 1700000005000,
		enabled = true,
		access = "outboundOnly",
		status = {
			state = "online",
			routeId = "192.168.122.10:27655",
			routeKind = "lanIp",
			transport = "quic",
			addr = "192.168.122.10:27655",
			rttMs = 2,
		},
	},
	{
		deviceId = "dev-phone",
		name = "iPhone",
		platform = "ios",
		fingerprint = "C0FF-EE00-1234-5678",
		routes = {},
		pairedAtMs = 1700000000000,
		lastSeenMs = 1700000005000,
		enabled = true,
		status = {
			state = "online",
			routeKind = "tailscaleIp",
			transport = "quic",
			rttMs = 31,
		},
	},
}

local INCOMING_PROMPT: { peers.IncomingLanPairing } = {
	{
		sessionId = "lan-sess-1",
		deviceId = "dev-mini",
		name = "Mac-Mini-LAN",
		platform = "macos",
		code = "482917",
		createdAtMs = os.time() * 1000,
		expiresAtMs = (os.time() + 115) * 1000,
	},
}

local LOCAL_DEVICE: sessions.Device = {
	id = "dev-local",
	name = "imperium",
	platform = "macos",
	here = true,
	online = true,
	version = "0.3.29",
}

local EXTRA_DEVICE: sessions.Device = {
	id = "dev-extra",
	name = "macbook-air",
	platform = "macos",
	here = false,
	online = false,
	seen = os.time() - 7200,
	version = "0.3.28",
}

-- The paired computers' synced rows (a phone has none, so it is named on this computer only).
local PAIRED_DEVICES: { sessions.Device } = {
	{ id = "dev-studio", name = "empire", platform = "linux", here = false, online = true, version = "0.3.29" },
	{ id = "dev-build", name = "build-box", platform = "linux", here = false, online = false, version = "0.3.29" },
	{ id = "dev-worker", name = "work-1", platform = "linux", here = false, online = true, version = "0.3.29" },
}

local calls = ui.state("devices_fixture_calls", {} :: { string })
local function log(entry: string)
	calls:push(entry)
end

local function set_sessions(devs: { sessions.Device })
	sessions.now:set {
		state = "ready",
		here = "dev-local",
		devices = devs,
		projects = {},
		chats = {},
		archived = {},
		places = { pinned = {}, sections = {} },
		places_ready = true,
	}
end

local function set_peers(list: { peers.PeerSnapshot }, nearby: { peers.NearbyPeer }, incoming: { peers.IncomingLanPairing }?)
	peers.shared:set {
		state = "ready",
		info = LOCAL_INFO,
		list = list,
		nearby = nearby,
		incoming = incoming or {},
		outgoing = nil,
	}
end

-- Stub host actions cleanly so button clicks in shots work offline.
do
	local p = peers :: any
	p.refresh_info = function()
		return ok_promise(nil)
	end
	p.scan_nearby = function()
		return ok_promise({ ok = true })
	end
	p.create_pairing = function(_ttl: number?, _label: string?, access: string?)
		log(`peers.create_pairing:{access or "full"}`)
		return ok_promise({
			uri = SAMPLE_PAIRING_URI,
			qrSvg = SAMPLE_QR_SVG,
			expiresAtMs = 1800000000000,
		})
	end
	p.redeem_pairing = function(_uri: string, access: string?)
		log(`peers.redeem_pairing:{access or "full"}`)
		set_peers(PAIRED_PEERS, NEARBY_PEERS, {})
		return ok_promise({ peer = { deviceId = "dev-studio", name = "empire", access = access or "full" } })
	end
	p.start_lan_pairing = function(device_id: string, access: string?)
		log(`peers.start_lan_pairing:{device_id}:{access or "full"}`)
		return ok_promise({
			sessionId = "out-sess-1",
			deviceId = device_id,
			name = "Mac-Mini-LAN",
			platform = "macos",
			expiresAtMs = (os.time() + 120) * 1000,
			attemptsRemaining = 3,
			status = "waitingForCode",
		})
	end
	p.submit_lan_code = function(_sid: string, _code: string, access: string?)
		log(`peers.submit_lan_code:{access or "full"}`)
		set_peers(PAIRED_PEERS, {}, {})
		return ok_promise({ outcome = "paired", peer = { deviceId = "dev-mini", name = "Mac-Mini-LAN", access = access or "full" } })
	end
	p.cancel_lan_pairing = function()
		return ok_promise({ cancelled = true })
	end
	p.decline_incoming_pairing = function()
		set_peers(PAIRED_PEERS, NEARBY_PEERS, {})
		return ok_promise({ declined = true })
	end
	p.add_route = function()
		return ok_promise({ ok = true })
	end
	p.remove_route = function()
		return ok_promise({ ok = true })
	end
	p.reset_routes = function()
		return ok_promise({ ok = true })
	end
	p.remove = function()
		set_peers({}, NEARBY_PEERS, {})
		return ok_promise({ ok = true })
	end
	p.retry = function()
		return ok_promise({ ok = true })
	end
	p.set_access = function(device_id: string, access: string)
		log(`peers.set_access:{device_id}:{access}`)
		local shared = table.clone(peers.shared:peek() :: any)
		local list = {}
		for _, peer in shared.list or {} do
			local copy = table.clone(peer)
			if copy.deviceId == device_id then
				copy.access = access
			end
			table.insert(list, copy)
		end
		shared.list = list
		peers.shared:set(shared)
		return ok_promise({ ok = true })
	end
	p.rename = function(device_id: string, name: string?)
		log(`peers.rename:{device_id}:{name or ""}`)
		local shared = table.clone(peers.shared:peek() :: any)
		local list = {}
		for _, peer in shared.list or {} do
			local copy = table.clone(peer)
			if copy.deviceId == device_id then
				copy.name = name or copy.name
			end
			table.insert(list, copy)
		end
		shared.list = list
		peers.shared:set(shared)
		return ok_promise({ ok = true })
	end

	local s = sessions :: any
	s.rename_device = function(id: string, name: string)
		log(`sessions.rename_device:{id}:{name}`)
		local now = table.clone(sessions.now:peek() :: any)
		local devs = {}
		for _, d in now.devices or {} do
			local copy = table.clone(d)
			if copy.id == id then
				copy.name = name
			end
			table.insert(devs, copy)
		end
		now.devices = devs
		sessions.now:set(now)
		return ok_promise(nil)
	end
	s.remove_device = function()
		return ok_promise(nil)
	end
end

-- Default initial state: local device only, no paired devices.
set_sessions({ LOCAL_DEVICE })
set_peers({}, {}, {})

ui.command {
	id = "state_empty",
	title = "Local device only, no paired peers",
	run = function()
		set_sessions({ LOCAL_DEVICE })
		set_peers({}, {}, {})
	end,
}

ui.command {
	id = "state_pairing",
	title = "Nearby LAN peer ready to pair",
	run = function()
		set_sessions({ LOCAL_DEVICE })
		set_peers({}, NEARBY_PEERS, {})
	end,
}

ui.command {
	id = "state_paired",
	title = "Paired online and reconnecting computers, a paired phone, and a nearby LAN peer",
	run = function()
		set_sessions({ LOCAL_DEVICE, PAIRED_DEVICES[1], PAIRED_DEVICES[2], PAIRED_DEVICES[3] })
		set_peers(PAIRED_PEERS, NEARBY_PEERS, {})
	end,
}

ui.command {
	id = "state_incoming_code",
	title = "Incoming LAN 6-digit pairing request modal",
	run = function()
		set_sessions({ LOCAL_DEVICE })
		set_peers(PAIRED_PEERS, NEARBY_PEERS, INCOMING_PROMPT)
	end,
}

ui.command {
	id = "state_other_devices",
	title = "Local device plus an additional unpaired device",
	run = function()
		set_sessions({ LOCAL_DEVICE, EXTRA_DEVICE })
		set_peers({}, {}, {})
	end,
}

local Page = ui.component(function(): Node
	return devices.view()
end)

return ui.overlay {
	id = "devices-fixture",
	w_full = true,
	h_full = true,
	theme = function()
		return if dark:get() then "zeronium-dark" else "zeronium-light"
	end,
	bg = "$background",
	ui.scroll {
		w_full = true,
		h_full = true,
		ui.column {
			id = "settings-page",
			w_full = true,
			px = "$space.6",
			pt = "$space.4",
			pb = "$space.8",
			items = "center",
			Page {},
		},
	},
	LanPairingPrompt {},
	require("@ds/menu_at").Host {},
	ds.toast.Host {},
}

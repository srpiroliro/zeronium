-- Global incoming LAN pairing prompt: displays a 6-digit verification code whenever
-- another device on the same LAN requests to pair, regardless of which screen is open.

local ds = require("@ds")
local toast = require("@ds/toast")
local peers = require("@account/peers")

local PLATFORMS: { [string]: string } = {
	macos = "macOS",
	linux = "Linux",
	windows = "Windows",
	ios = "iOS",
}

local function remaining_text(expires_at_ms: number, now_ms: number): string
	local secs = math.max(0, math.floor((expires_at_ms - now_ms) / 1000))
	local m = math.floor(secs / 60)
	local s = secs % 60
	return string.format("Expires in %d:%02d", m, s)
end

return ui.component(function(): Node
	local open = ui.use_state(false)
	local active = ui.use_state(nil :: peers.IncomingLanPairing?)
	local now_ms = ui.use_state(os.time() * 1000)
	local last_sid = ui.use_state("")
	local last_name = ui.use_state("")
	local system_closing = false

	ui.every(1000, function()
		if open:peek() then
			now_ms:set(os.time() * 1000)
		end
		return true
	end)

	ui.effect(function()
		local list = peers.incoming:get()
		local current = list[1]
		if current then
			ui.batch(function()
				active:set(current)
				last_sid:set(current.sessionId)
				last_name:set(current.name)
				now_ms:set(os.time() * 1000)
				open:set(true)
			end)
		else
			if open:peek() then
				local prev_sid = last_sid:peek()
				local prev_name = last_name:peek()
				system_closing = true
				open:set(false)
				system_closing = false
				-- If the requesting device is now in our paired peers list, show a confirmation toast.
				if prev_sid ~= "" and prev_name ~= "" then
					local prev = active:peek()
					if prev then
						for _, p in peers.list:peek() do
							if p.deviceId == prev.deviceId then
								toast.show {
									title = `Paired with {prev_name}`,
									body = "Direct connection established.",
									tone = "success",
								}
								break
							end
						end
					end
				end
				last_sid:set("")
			end
		end
	end)

	ui.effect(function()
		if not open:get() and not system_closing then
			local sid = last_sid:peek()
			if sid ~= "" then
				last_sid:set("")
				peers.decline_incoming_pairing(sid)
			end
		end
	end)

	return ds.Dialog {
		open = open,
		title = "Pairing Request",
		body = (function(): string
			local cur = active:get()
			if not cur then
				return ""
			end
			local plat = PLATFORMS[cur.platform] or cur.platform
			local label = if plat and plat ~= "" then `{cur.name} ({plat})` else cur.name
			return `{label} wants to pair with this device. Enter this code on {cur.name}:`
		end) :: any,
		size = "sm",
		dismissable = false,
		cancel = "Decline",
		ui.column {
			w_full = true,
			gap = "$space.2",
			items = "center",
			ui.div {
				w_full = true,
				py = "$space.4",
				px = "$space.5",
				rounded = "$radius.lg",
				bg = "$zeronium.field.bg",
				border = 1,
				border_color = "$border",
				items = "center",
				justify = "center",
				ui.text {
					function(): string
						local cur = active:get()
						return if cur then peers.format_code(cur.code) else ""
					end,
					literal = true,
					font = "$font.mono",
					text_size = "$font.size.xl",
					line_height = "$font.line.xl",
					weight = "$font.weight.semibold",
					color = "$text.primary",
				},
			},
			ui.text {
				function(): string
					local cur = active:get()
					if not cur then
						return ""
					end
					return remaining_text(cur.expiresAtMs, now_ms:get())
				end,
				literal = true,
				text_size = "$font.size.xs",
				line_height = "$font.line.sm",
				color = "$text.tertiary",
			},
		},
	}
end)

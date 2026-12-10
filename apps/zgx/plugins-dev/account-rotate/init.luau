local zeronium = require("./zeronium")("account-rotate")

local service = zeronium.service()

service:on("rotating", function(e)
	if e.status == "waiting" then
		zeronium.toast(`Claude Code is at {e.remaining}% ({e.window}). Switching to {e.to} when its chats finish.`)
	end
end)

service:on("rotated", function(e)
	zeronium.toast(`Claude Code switched to {e.to}.`)
end)

service:on("stuck", function(e)
	zeronium.toast(`Claude Code is at {e.remaining}% ({e.window}), and no other saved account has more left.`)
end)

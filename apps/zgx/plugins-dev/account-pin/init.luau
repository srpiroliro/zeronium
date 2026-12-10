local zeronium = require("./zeronium")("account-pin")

local service = zeronium.service()

service:on("pinned", function(e)
	zeronium.toast(`A new Claude Code chat is running on {e.to}.`)
end)

service:on("lost", function(e)
	zeronium.toast(`A saved account was removed; its chats run on the active account now.`)
end)

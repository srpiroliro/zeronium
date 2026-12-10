local zeronium = require("./zeronium")("keep-going")

local MARKER = "[continue]"

local function asks(reply: string?): boolean
	if type(reply) ~= "string" then
		return false
	end
	local last = ""
	for line in string.gmatch(reply, "[^\n]+") do
		if string.match(line, "%S") then
			last = line
		end
	end
	return string.match(last, "^%s*(.-)%s*$") == MARKER
end

zeronium.on("turn.finished", function(e)
	if e.outcome ~= "completed" or not asks(e.reply) then
		return
	end
	local sent = zeronium.send_message({ chat = e.chat, text = "continue" }):await()
	zeronium.emit("continued", { chat = e.chat, delivery = sent.delivery })
end)

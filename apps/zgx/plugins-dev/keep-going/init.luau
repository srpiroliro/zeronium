local zeronium = require("./zeronium")("keep-going")

zeronium.service():on("continued", function(e)
	local title = e.chat
	local session = zeronium.sessions()[e.chat]
	if session and session.title then
		title = session.title
	end
	zeronium.toast(`Sent "continue" to {title}.`)
end)

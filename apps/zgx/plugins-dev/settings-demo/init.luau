local zeronium = require("./zeronium")("settings-demo")

local show = zeronium.setting("show")
local words = zeronium.setting("words")
local tone = zeronium.setting("tone")

zeronium.on_setting(function(id: string, value: any, _was: any)
	zeronium.toast(`Greeter: {id} is now {tostring(value)}`)
end)

local function check_words()
	local said = words:peek() or ""
	if string.match(said, "^%s*$") then
		zeronium.set_status("words", { badge = "Empty", tone = "warning", text = "Say something, or it greets with nothing." })
	else
		zeronium.set_status("words", nil)
	end
end
check_words()
zeronium.on_setting(function(id: string)
	if id == "words" then
		check_words()
	end
end)

zeronium.place {
	at = "#titlebar-actions",
	after = function(): Node
		return ui.text {
			id = "greeter",
			function(): string
				if not show:get() then
					return ""
				end
				local said = words:get() or ""
				return if tone:get() == "excited" then `{said}!` else said
			end,
			text_size = "$font.size.sm",
			color = "$text.secondary",
		}
	end,
}

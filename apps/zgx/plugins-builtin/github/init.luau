--!strict

local zeronium = require("./zeronium")("github")
local Badge = require("./badge")
local CardRow = require("./card_row")
local pulls = require("./pulls")(zeronium)
local watch = require("./watch")(zeronium, pulls)
local Viewer = require("./viewer")(zeronium, pulls)
local Board = require("./board")(zeronium, pulls, Viewer)
require("./notices")(zeronium, watch)

zeronium.place {
	at = ".session-title",
	after = function(): Node
		local id = zeronium.need("session").id
		local pr = watch.pr(id)
		local panel = zeronium.context("panel")
		return ui.show(function(): boolean
			return pr() ~= nil
		end, Badge {
			words = zeronium,
			pr = pr,
			on_open = function()
				local now = pr()
				if now and panel then
					zeronium.open({ session = id })
					panel.open_tab {
						kind = "github-pr",
						title = if now.title and now.title ~= "" then now.title else `#{now.number}`,
						icon = "pull-request",
						data = { url = now.url, number = now.number, session = id },
					}
				end
			end,
		})
	end,
}

zeronium.place {
	at = ".session-card-end",
	after = function(): Node
		local pr = watch.pr(zeronium.need("session").id)
		return ui.show(function(): boolean
			return pr() ~= nil
		end, CardRow(pr))
	end,
}

local GitSlot = require("./git_slot")(zeronium, watch)
zeronium.place {
	at = "slot:git.branch",
	after = GitSlot.build,
}

require("./git_history")(zeronium, pulls)

zeronium.place {
	at = "slot:zeronium.panel.details",
	after = require("./panel_row")(zeronium, watch),
}

zeronium.tab("github-pr", function(tab: any): Node
	return Viewer { tab = tab }
end)

zeronium.page {
	id = "pulls",
	title = zeronium.t("page.pulls"),
	icon = "pull-request",
	build = function(page: any): Node
		return Board { page = page, panel = zeronium.context("panel") }
	end,
}

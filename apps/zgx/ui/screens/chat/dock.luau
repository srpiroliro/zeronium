--!strict

local prefs = require("@app/screens/settings/prefs")

local M = {}

M.GAP = 8
M.FOOTER = 32
M.REST = 81
M.TITLE_H = 38
M.LIFT = 48
-- The room a new chat's headline takes over its composer (the headline and its gap to it), 0 while none shows.
M.headline_room = ui.state("chat_headline_room", 0)
-- How far a new chat's composer sits from the window's middle: lifted a little, and down by half its headline's room, so the two together sit where the composer alone would.
function M.hero_offset_with(room: number): number
	return M.TITLE_H / 2 - M.LIFT + room / 2
end
function M.hero_offset(): number
	return M.hero_offset_with(M.headline_room:get())
end
M.SIDES = ui.raw(32, "the composer's room from the page's edges")

function M.head(): number
	return (ui.theme.get("zeronium.files.head") :: number?) or 40
end

function M.page_pad(): any
	return ui.raw(M.FOOTER + M.GAP, "the docked composer's footer line and its gap to the foot")
end

function M.room(height: () -> number, target: (() -> number)?): { foot: () -> number, foot_target: (() -> number)? }
	return {
		foot = function(): number
			return height() - M.FOOTER
		end,
		foot_target = if target
			then function(): number
				return target() - M.FOOTER
			end
			else nil,
	}
end

export type DockProps = { height: State<number>, composer: Node, id: string? }

function M.Dock(props: DockProps): Node
	return ui.overlay {
		absolute = true,
		left = 0,
		right = 0,
		top = 0,
		bottom = 0,
		pointer_events = "none",
		ui.row {
			absolute = true,
			pointer_events = "none",
			left = 0,
			right = 0,
			bottom = M.GAP,
			px = M.SIDES,
			justify = "center",
			ui.div {
				id = props.id,
				w_full = true,
				pointer_events = "auto",
				max_w = function(): number
					return prefs.conversation_width:get()
				end,
				on_resize = function(size: { w: number, h: number })
					if math.abs(props.height:peek() - size.h) >= 0.5 then
						props.height:set(size.h)
					end
				end,
				props.composer,
			},
		},
	}
end

return M

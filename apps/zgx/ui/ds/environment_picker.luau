-- The sidebar foot's environment picker: which device's projects and chats the list shows, or
-- all of them. The caller gives the choices (`Dropdown` items, the first one the fallback) and
-- draws the trigger, so the sidebar and the settings nav each keep their own row.
local Dropdown = require("@self/dropdown")
local Icon = require("@self/icon")

export type Props = {
	value: State<string>,
	items: () -> { Dropdown.Item },
	actions: { Dropdown.Action }?,
	label: () -> string,
}
export type Trigger = (menu: Dropdown.Menu, current: () -> Dropdown.Item) -> Node

local M = {}

local NONE: Dropdown.Item = { value = "", label = "" }

function M.current(props: Props): () -> Dropdown.Item
	local chosen = ui.computed(function(): Dropdown.Item
		local v = props.value:get()
		local list = props.items()
		for _, item in list do
			if item.value == v then
				return item
			end
		end
		return list[1] or NONE
	end)
	return function(): Dropdown.Item
		return chosen:get()
	end
end

function M.glyph(current: () -> Dropdown.Item): Node
	return ui.presence(function(): string
		return current().icon or "monitor"
	end, function(name: string): Node
		return Icon { name = name :: any, size = 16 }
	end)
end

function M.chevron(): Node
	return ui.div { shrink = 0, color = "$text.tertiary", Icon { name = "alt-arrow-up", size = 12 } }
end

function M.Picker(props: Props, trigger: Trigger): Node
	local current = M.current(props)
	return Dropdown {
		value = props.value :: any,
		items = props.items,
		actions = props.actions,
		label = props.label :: any,
		search = false,
		width = 240,
		placement = { side = "top", align = "start", offset = 6 },
		trigger = function(menu: Dropdown.Menu): Node
			return trigger(menu, current)
		end,
	}
end

return M

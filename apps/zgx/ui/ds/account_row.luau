local Surface = require("@self/surface")
local Avatar = require("@self/avatar")
local ToggleButton = require("@self/toggle_button")
local FadeText = require("@self/fade_text")
local EnvironmentPicker = require("@self/environment_picker")
local locale = require("@self/locale")

-- With `environment`, the environment picker takes the person's place (as in the sidebar's foot),
-- and `name`, `id`, `avatar`, `on_user` and `user_open` go unused.
export type Props = {
	name: (() -> string)?,
	id: (() -> string?)?,
	avatar: (() -> string?)?,
	on_user: (() -> ())?,
	user_open: (() -> boolean)?,
	environment: EnvironmentPicker.Props?,
	on_settings: () -> (),
	settings_open: () -> boolean,
}

local SLOT = 30

local function words(text: () -> string): Node
	return FadeText {
		text,
		grow = 1,
		min_w = 0,
		mr = "$space.2",
		text_size = "$font.size.md",
		weight = "$font.weight.medium",
		color = "$text.primary",
	}
end

local function lead(glyph: Node, tone: string?): Node
	return ui.div {
		w = SLOT,
		h = SLOT,
		shrink = 0,
		items = "center",
		justify = "center",
		color = tone,
		glyph,
	}
end

local function person(props: Props): Node
	local function name(): string
		return if props.name then props.name() else ""
	end
	return Surface {
		depth = "flat",
		selected = props.user_open,
		on_click = props.on_user,
		label = name,
		grow = 1,
		min_w = 0,
		h = SLOT,
		border = 0,
		items = "center",
		direction = "row",
		lead(ui.presence(function(): string
			return (if props.id then props.id() else nil) or name()
		end, function(seed: string): Node
			return Avatar {
				seed = seed,
				size = 20,
				label = name(),
				src = function(): string?
					return if props.avatar then props.avatar() else nil
				end,
			}
		end)),
		words(name),
	}
end

local function environment(env: EnvironmentPicker.Props): Node
	-- The dropdown holds its trigger at the trigger's own width, so the trigger is given the room's.
	local room = ui.use_state(0)
	return ui.row {
		grow = 1,
		min_w = 0,
		on_resize = function(size)
			if math.abs(room:peek() - size.w) >= 0.5 then
				room:set(size.w)
			end
		end,
		EnvironmentPicker.Picker(env, function(menu: any, current: () -> any): Node
			return Surface {
				depth = "flat",
				selected = function(): boolean
					return menu.open:get()
				end,
				on_click = menu.toggle,
				label = env.label,
				w = function(): number
					return ui.raw(room:get(), "the foot's room beside the settings button")
				end,
				min_w = 0,
				h = SLOT,
				border = 0,
				items = "center",
				direction = "row",
				lead(EnvironmentPicker.glyph(current), "$text.secondary"),
				words(function(): string
					return current().label
				end),
				ui.div { shrink = 0, mr = "$space.2", EnvironmentPicker.chevron() },
			}
		end),
	}
end

return function(props: Props): Node
	local on = ui.use_state(props.settings_open())
	ui.effect(function()
		local v = props.settings_open()
		if on:peek() ~= v then
			on:set(v)
		end
	end)
	return ui.row {
		w_full = true,
		gap = "$zeronium.list.gap",
		items = "center",
		if props.environment then environment(props.environment) else person(props),
		ToggleButton {
			on = on,
			label = locale.s("ds.account_row.settings"),
			icon = "settings",
			tone = "quiet",
			w = SLOT,
			h = SLOT,
			rounded = "$radius.lg",
			shrink = 0,
			on_change = function()
				props.on_settings()
			end,
		},
	}
end

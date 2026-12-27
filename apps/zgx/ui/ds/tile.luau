export type Props = {
	label: (string | Message | () -> string?)?,
	hue: (string | () -> string?)?,
	size: number?,
	inside: Node?,
	src: (string | () -> string?)?,
	emoji: (string | () -> string?)?,
	icon: (string | () -> string?)?,
	seed: (string | () -> string?)?,
	project: (string | () -> string?)?,
	round: boolean?,
}

local control = require("@self/control")
local truchet = require("@self/truchet")
local Icon = require("@self/icon")

local function corner(size: number): string
	return if size >= 56 then "$radius.xl" elseif size >= 32 then "$radius.md" else "$radius.sm"
end

local EMOJI = 0.62
local EMOJI_SMALL = 0.8
local EMOJI_ROUND = 0.56
local EMOJI_ROUND_SMALL = 0.72
local ICON_RATIO = 0.56
local WASH = 0.22

local function read(v: (string | () -> string?)?): string?
	if type(v) == "function" then
		return v()
	end
	return v :: string?
end

local function tile(props: Props): Node
	local size = props.size or 18
	local radius = if props.round then "$radius.full" else corner(size)
	local function artwork(): Node
		return ui.div {
			w = size,
			h = size,
			shrink = 0,
			rounded = radius,
			overflow = "hidden",
			ui.image {
				src = if type(props.src) == "function"
					then function(): string
						return (props.src :: () -> string?)() or ""
					end
					else props.src :: string,
				w_full = true,
				h_full = true,
				fit = "contain",
			},
		}
	end
	local function emoji(): Node
		local hue = props.hue
		local ratio = if props.round
			then (if size < 32 then EMOJI_ROUND_SMALL else EMOJI_ROUND)
			else (if size < 32 then EMOJI_SMALL else EMOJI)
		return ui.div {
			w = size,
			h = size,
			shrink = 0,
			rounded = radius,
			overflow = "hidden",
			relative = true,
			items = "center",
			justify = "center",
			bg = "$zeronium.secondary.bg",
			ui.div {
				absolute = true,
				left = 0,
				top = 0,
				w = size,
				h = size,
				bg = if type(hue) == "function"
					then function(): string
						local h = hue()
						return if h then `$palette.{h}.500` else "#00000000"
					end
					elseif hue then `$palette.{hue}.500`
					else "#00000000",
				opacity = WASH,
			},
			ui.text {
				if type(props.emoji) == "function"
					then function(): string
						return (props.emoji :: () -> string?)() or ""
					end
					else props.emoji :: string,
				text_size = ui.raw(math.floor(size * ratio + 0.5), "an emoji's glyph, in proportion to its tile"),
				line_height = size,
				h = size,
				align = "center",
				aria_hidden = true,
			},
		}
	end
	local function glyph_badge(): Node
		local hue = props.hue
		local glyph_size = math.max(10, math.floor(size * ICON_RATIO + 0.5))
		local icon_node: Node
		if type(props.icon) == "function" then
			local fn = props.icon :: () -> string?
			icon_node = ui.presence(function(): string
				return fn() or "folder"
			end, function(name: string): Node
				return Icon { name = name :: Icon.Name, size = glyph_size }
			end)
		else
			icon_node = Icon { name = (props.icon :: string) :: Icon.Name, size = glyph_size }
		end
		return ui.div {
			w = size,
			h = size,
			shrink = 0,
			rounded = radius,
			overflow = "hidden",
			bg = if type(hue) == "function"
				then function(): string
					local h = hue()
					return if h then `$palette.{h}.500` else "$zeronium.secondary.bg"
				end
				elseif hue then `$palette.{hue}.500`
				else "$zeronium.secondary.bg",
			color = if type(hue) == "function"
				then function(): string
					local h = hue()
					return if h then `$palette.{h}.50` else "$text.secondary"
				end
				elseif hue then `$palette.{hue}.50`
				else "$text.secondary",
			items = "center",
			justify = "center",
			icon_node,
		}
	end
	local function hued(): Node
		local hue = props.hue
		local function initial(): string
			local name = control.text(props.label) or ""
			local first = string.match(name, "^" .. utf8.charpattern) or ""
			return string.upper(first)
		end
		return ui.div {
			w = size,
			h = size,
			shrink = 0,
			rounded = radius,
			bg = if type(hue) == "function"
				then function(): string
					local h = hue()
					return if h then `$palette.{h}.500` else "$zeronium.secondary.bg"
				end
				elseif hue then `$palette.{hue}.500`
				else "$zeronium.secondary.bg",
			color = if type(hue) == "function"
				then function(): string
					local h = hue()
					return if h then `$palette.{h}.50` else "$text.secondary"
				end
				elseif hue then `$palette.{hue}.50`
				else "$text.secondary",
			items = "center",
			justify = "center",
			props.inside or ui.text {
				if type(props.label) == "function" or control.is_message(props.label) then initial else initial(),
				text_size = if size >= 32
					then ui.raw(math.floor(size * 0.46 + 0.5), "a big tile's initial, in proportion to it")
					else "$font.size.xs",
				weight = "$font.weight.semibold",
			},
		}
	end
	local function pattern(): Node
		local key_src = props.seed or props.project
		local function cur_seed(): string
			return read(key_src) or control.text(props.label) or ""
		end
		local function cur_hue(): string?
			return read(props.hue)
		end
		local dynamic = type(key_src) == "function" or type(props.hue) == "function"
		local ref = if dynamic then ui.ref() else nil
		local function sync(el: Element?)
			local s = cur_seed()
			local h = cur_hue()
			if el then
				truchet.apply(el, s, h)
			end
		end
		if dynamic and ref then
			ui.effect(function()
				sync(ref:get())
			end)
		end
		local name_label: (string | () -> string?)? = nil
		if props.label ~= nil then
			if type(props.label) == "function" or control.is_message(props.label) then
				name_label = function(): string?
					return control.text(props.label)
				end
			else
				name_label = control.text(props.label)
			end
		end
		return ui.div {
			w = size,
			h = size,
			shrink = 0,
			rounded = radius,
			overflow = "hidden",
			bg = "$zeronium.secondary.bg",
			bg_shader = truchet.shader,
			shader_params = truchet.params(cur_seed(), cur_hue()),
			label = name_label,
			ref = ref,
			on_mount = if dynamic
				then function(el: Element)
					sync(el)
				end
				else nil,
		}
	end
	local use_truchet = props.inside == nil and (props.seed ~= nil or props.project ~= nil)
	local src, glyph, icon = props.src, props.emoji, props.icon
	if type(src) == "function" or type(glyph) == "function" or type(icon) == "function" then
		return ui.switch(function(): string
			local s, e, ic = read(src), read(glyph), read(icon)
			return if s and s ~= "" then "artwork" elseif e and e ~= "" then "emoji" elseif ic and ic ~= "" then "icon" else "default"
		end, {
			artwork = if src then artwork() else ui.div {},
			emoji = if glyph then emoji() else ui.div {},
			icon = if icon then glyph_badge() else ui.div {},
			default = if use_truchet then pattern() else hued(),
		})
	end
	if src and src ~= "" then
		return artwork()
	end
	if glyph and glyph ~= "" then
		return emoji()
	end
	if icon and icon ~= "" then
		return glyph_badge()
	end
	return if use_truchet then pattern() else hued()
end

return function(props: Props): Node
	local project = props.project
	if project == nil then
		return tile(props)
	end
	local size = props.size or 18
	return ui.div {
		w = size,
		h = size,
		shrink = 0,
		provide = {
			project = if type(project) == "function"
				then ui.computed(function(): string?
					return (project :: () -> string?)()
				end)
				else project,
		},
		ui.div {
			class = "project-icon",
			w = size,
			h = size,
			shrink = 0,
			tile(props),
		},
	}
end

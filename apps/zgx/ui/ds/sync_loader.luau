-- Mobile-matched 6-dot Braille-ring loading animation (mirrors iOS StatusGlyph.spinner
-- and SessionViewController's centered sync loader).

local motion = require("@self/motion")
local locale = require("@self/locale")

local M = {}

export type SpinnerProps = { size: number?, label: any? }
export type ScreenProps = {
	id: string?,
	label: any?,
	size: number?,
	pb: any?,
}

-- Matches iOS StatusGlyph.swift:
--   ring = [[0, 1], [5, 2], [4, 3]]
--   d = 3.5, gap = 1.5 at 12pt base; period = 0.75s
--   opacity(t, dim=0.1): <0.45 fade 1->0.1, <0.92 dim, >=0.92 snap 0.1->1
local DOTS = ui.shader([[
fn zr_dot_opacity(t_in: f32) -> f32 {
 let t = fract(t_in);
 let dim = 0.1;
 if t < 0.45 { return 1.0 + (dim - 1.0) * (t / 0.45); }
 if t < 0.92 { return dim; }
 return dim + (1.0 - dim) * ((t - 0.92) / 0.08);
}
fn fill(input: FillInput) -> vec4<f32> {
 let u = min(input.size.x, input.size.y) / 14.0;
 let step = 5.0 * u;
 let r = 1.75 * u;
 let q = input.p - input.size * 0.5;
 let still = input.params[3].x > 0.5;
 let base = select(input.time / 0.75, 0.0, still);
 var col_out = vec3<f32>(0.0);
 var alpha_out = 0.0;
 for (var row = 0; row < 3; row++) {
  let tint = select(select(input.params[0], input.params[1], row == 1), input.params[2], row == 2);
  let cy = (f32(row) - 1.0) * step;
  for (var col = 0; col < 2; col++) {
   let cx = (f32(col) - 0.5) * step;
   let d = length(q - vec2<f32>(cx, cy)) - r;
   let cov = clamp(0.5 - d * input.scale, 0.0, 1.0);
   if cov > 0.0 {
    var ring_ix = 0.0;
    if row == 0 && col == 0 { ring_ix = 0.0; }
    else if row == 0 && col == 1 { ring_ix = 1.0; }
    else if row == 1 && col == 1 { ring_ix = 2.0; }
    else if row == 2 && col == 1 { ring_ix = 3.0; }
    else if row == 2 && col == 0 { ring_ix = 4.0; }
    else { ring_ix = 5.0; }
    let op = zr_dot_opacity(base + ring_ix / 6.0);
    let a = tint.a * cov * op;
    if a > alpha_out {
     col_out = tint.rgb;
     alpha_out = a;
    }
   }
  }
 }
 return vec4<f32>(col_out, alpha_out);
}
]])

local PERIOD = 0.75
local PERIOD_MS = 750
local FPS = 30
local DARK_TINTS = { "#aba1f9", "#8b7cf6", "#7266ca" }
local LIGHT_TINTS = { "#7965ec", "#5b43e8", "#4332ac" }

local function loader_tints(kind: string): (string, string, string)
	local dark = not (kind == "light" or kind == "high-contrast-light")
	local fallback = if dark then DARK_TINTS else LIGHT_TINTS
	local top = ui.theme.get("zeronium.loader.top")
	local mid = ui.theme.get("zeronium.loader.mid")
	local bot = ui.theme.get("zeronium.loader.bot")
	return if type(top) == "string" and top ~= "" then top else fallback[1],
		if type(mid) == "string" and mid ~= "" then mid else fallback[2],
		if type(bot) == "string" and bot ~= "" then bot else fallback[3]
end

function M.Spinner(props: SpinnerProps?): Node
	local p = props or {} :: SpinnerProps
	local size = p.size or 24
	return ui.presence(function(): string
		return ui.theme.kind()
	end, function(kind: string): Node
		local top, mid, bot = loader_tints(kind)
		local playing = false
		return ui.div {
			w = size,
			h = size,
			shrink = 0,
			class = "sync-loader-spinner",
			label = p.label,
			aria_hidden = if p.label then nil else true,
			bg_shader = DOTS,
			shader_params = {
				top,
				mid,
				bot,
				{ if motion.reduced_now() then 1 else 0, 0, 0, 0 },
			},
			on_visible = function(visible: boolean, el: Element)
				if visible then
					if not playing and not motion.reduced_now() then
						playing = true
						local anim = anime.animate(el, {
							shaderTime = { 0, PERIOD },
							duration = PERIOD_MS,
							loop = true,
							ease = "linear",
							frameRate = FPS,
						})
						anim.currentTime = ui.now() % PERIOD_MS
					end
				elseif playing then
					playing = false
					anime.utils.remove(el)
				end
			end,
		}
	end, { w = size, h = size, shrink = 0 })
end

function M.Screen(props: ScreenProps?): Node
	local p = props or {} :: ScreenProps
	local has_label = p.label ~= nil
	local size = p.size or 24
	local children: { any } = {
		M.Spinner {
			size = size,
			label = if has_label then nil else locale.t("ds.sync_loader.loading"),
		},
	}
	if has_label then
		table.insert(
			children,
			ui.text {
				p.label,
				text_size = "$font.size.md",
				color = "$text.tertiary",
				selectable = false,
			}
		)
	end
	return ui.column {
		id = p.id,
		class = "sync-loader-screen",
		w_full = true,
		h_full = true,
		grow = 1,
		min_h = 0,
		items = "center",
		justify = "center",
		pb = p.pb,
		px = "$space.5",
		ui.column {
			items = "center",
			gap = "$space.3",
			table.unpack(children),
		},
	}
end

return M

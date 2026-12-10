-- Deterministic 3×3 Truchet tiles for projects: bit-identical to `crates/proto/src/truchet.rs`.

local palette = require("./palette")

local M = {}

export type Spec = {
	mask: number,
	bg: string,
	primary: string,
	secondary: string,
}

local WHEEL = {
	"red", "orange", "amber", "yellow", "lime", "green", "emerald", "teal",
	"cyan", "sky", "blue", "indigo", "violet", "purple", "fuchsia", "pink", "rose",
}

local WHEEL_INDEX: { [string]: number } = {}
for i, name in WHEEL do
	WHEEL_INDEX[name] = i
end

local WGSL = [[
fn fill(input: FillInput) -> vec4<f32> {
 let sz = max(input.size, vec2<f32>(1.0));
 let g = (input.p / sz) * 3.0;
 let cell = clamp(floor(g), vec2<f32>(0.0), vec2<f32>(2.0));
 let f = g - cell;
 let cx = u32(cell.x);
 let cy = u32(cell.y);
 let idx = cy * 3u + cx;
 let mask = u32(input.params[3].x + 0.5);
 let flip = ((mask >> idx) & 1u) != 0u;
 let d0 = min(abs(length(f) - 0.5), abs(length(f - vec2<f32>(1.0, 1.0)) - 0.5));
 let d1 = min(abs(length(f - vec2<f32>(1.0, 0.0)) - 0.5), abs(length(f - vec2<f32>(0.0, 1.0)) - 0.5));
 let d = select(d0, d1, flip);
 let aa = 3.0 / max(min(sz.x, sz.y) * max(input.scale, 1.0), 1.0);
 let cov = 1.0 - smoothstep(0.14 - aa * 0.65, 0.14 + aa * 0.65, d);
 let fg = select(input.params[1].rgb, input.params[2].rgb, ((cx + cy) & 1u) == 1u);
 return vec4<f32>(mix(input.params[0].rgb, fg, cov), 1.0);
}
]]

M.shader = if ui then ui.shader(WGSL) else nil

local function hash(s: string): number
	local h = 2166136261
	for i = 1, #s do
		h = bit32.bxor(h, string.byte(s, i))
		h = (bit32.lshift(h, 24) + h * 403) % 4294967296
	end
	return h
end

local function channel(hex: string, at: number): number
	local n = tonumber(string.sub(hex, at, at + 1), 16)
	assert(n, "not a #rrggbb colour")
	return n / 255
end

local function rgb(hex: string): { number }
	return { channel(hex, 2), channel(hex, 4), channel(hex, 6), 1 }
end

function M.spec(seed: string, hue: string?): Spec
	local state = hash("truchet:" .. seed)
	local function next_u32(): number
		state = (state * 1664525 + 1013904223) % 4294967296
		return state
	end
	local fallback_idx = math.floor((next_u32() / 4294967296) * #WHEEL) + 1
	local mask = 0
	for i = 0, 8 do
		if next_u32() < 2147483648 then
			mask = bit32.bor(mask, bit32.lshift(1, i))
		end
	end
	if hue == "gray" then
		return {
			mask = mask,
			bg = palette.gray["900"],
			primary = palette.gray["400"],
			secondary = palette.gray["300"],
		}
	end
	local base = if hue then WHEEL_INDEX[hue] else nil
	if not base then
		base = fallback_idx
	end
	local h0 = WHEEL[base]
	local h1 = WHEEL[(base + 1) % #WHEEL + 1]
	return {
		mask = mask,
		bg = (palette :: any)[h0]["900"],
		primary = (palette :: any)[h0]["400"],
		secondary = (palette :: any)[h1]["300"],
	}
end

function M.params(seed: string, hue: string?): { { number } }
	local s = M.spec(seed, hue)
	return {
		rgb(s.bg),
		rgb(s.primary),
		rgb(s.secondary),
		{ s.mask, 0, 0, 0 },
	}
end

function M.apply(el: Element, seed: string, hue: string?)
	local p = M.params(seed, hue)
	anime.utils.set(el, {
		shaderParam0 = p[1][1],
		shaderParam1 = p[1][2],
		shaderParam2 = p[1][3],
		shaderParam4 = p[2][1],
		shaderParam5 = p[2][2],
		shaderParam6 = p[2][3],
		shaderParam8 = p[3][1],
		shaderParam9 = p[3][2],
		shaderParam10 = p[3][3],
		shaderParam12 = p[4][1],
	})
end

return M

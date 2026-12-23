local Icon = require("@self/icon")
local Syntax = require("@self/syntax")
local glass = require("@self/glass")
local motion = require("@self/motion")

export type CitationLine = {
	text: string,
	kind: ("context" | "match" | "add" | "remove")?,
	highlightStart: number?,
	highlightEnd: number?,
}

export type EvidenceTarget = {
	kind: "file" | "webPage" | "document" | "chat" | "toolOutput",
	path: string?,
	line: number?,
	endLine: number?,
	url: string?,
	title: string?,
	page: number?,
	heading: string?,
	chatId: string?,
	messageId: string?,
}

export type Citation = {
	id: string,
	partId: string?,
	start: number,
	["end"]: number,
	anchor: string,
	toolId: string,
	status: ("supported" | "unverified" | "contradicted")?,
	source: ("deterministic" | "attributed")?,
	kind: ("exec" | "edit" | "read" | "webPage" | "document" | "chat" | "toolOutput")?,
	label: string,
	meta: string?,
	added: number?,
	removed: number?,
	command: string?,
	language: string?,
	lines: { CitationLine }?,
	clippedTop: boolean?,
	clippedBottom: boolean?,
	quote: string?,
	target: EvidenceTarget?,
}

export type Anchor = {
	x: number,
	y: number,
	w: number,
	h: number,
	node_x: number?,
	node_y: number?,
	node_w: number?,
	node_h: number?,
	rects: { { x: number, y: number, w: number, h: number } }?,
}

type Active = {
	citation: Citation,
	anchor: Anchor,
	has_open: boolean,
}

local M = {}

local active = ui.state("ds_citation_active", nil :: Active?)
local active_on_open: ((c: Citation) -> ())? = nil
local hovered_card = ui.state("ds_citation_card_hovered", false)
local hide_timer: (() -> ())? = nil
local card_anim_x: any = nil
local card_anim_y: any = nil
local card_anim_alpha: any = nil
local card_anim_slide: any = nil

local pos_x = ui.state("ds_citation_x", 0)
local pos_y = ui.state("ds_citation_y", 0)
local target_x = 0
local target_y = 0
local alpha = ui.state("ds_citation_alpha", 0)
local slide = ui.state("ds_citation_slide", -5)
local mounted = ui.state("ds_citation_mounted", false)

local MARGIN = 16
local CARD_MAX_W = 620
local BODY_MAX_H = 220
local BODY_MIN_H = 72
local CARD_CHROME_H = 60
local EST_CARD_H = 164
local GAP_Y = 8
local LEAVE_QUOTE_MS = 130
local LEAVE_CARD_MS = 90
local host_w: number? = nil
local host_h: number? = nil
local max_body_h_state = ui.state("ds_citation_max_body_h", BODY_MAX_H)

local function cancel_hide()
	if hide_timer then
		hide_timer()
		hide_timer = nil
	end
end

local function window_size(): (number, number)
	if host_w and host_h and host_w > 0 and host_h > 0 then
		return host_w, host_h
	end
	local ok, sz = pcall(function()
		return ui.window.size:peek()
	end)
	if ok and type(sz) == "table" and type(sz.width) == "number" and type(sz.height) == "number" and sz.width > 0 and sz.height > 0 then
		return sz.width, sz.height
	end
	return 1240, 820
end

local function quote_bounds(a: Anchor): (number, number, number)
	local q_left = a.x
	local q_top = a.y
	local q_bottom = a.y + a.h
	if type(a.rects) == "table" and #a.rects > 0 and a.node_x and a.node_y then
		local min_x = math.huge
		local min_y = math.huge
		local max_b = -math.huge
		for _, r in a.rects do
			local rx = (a.node_x :: number) + r.x
			local ry = (a.node_y :: number) + r.y
			if rx < min_x then
				min_x = rx
			end
			if ry < min_y then
				min_y = ry
			end
			if ry + r.h > max_b then
				max_b = ry + r.h
			end
		end
		if min_x < math.huge then
			q_left = min_x
			q_top = min_y
			q_bottom = max_b
		end
	end
	return q_left, q_top, q_bottom
end

local function target_position(a: Anchor, kind: string?, measured_h: number?): (number, number, number, number)
	local win_w, win_h = window_size()
	local avail_w = math.max(280, win_w - MARGIN * 2)
	local desired_w = if kind == "edit" then 584 elseif kind == "exec" then 472 else 512
	local card_w = math.clamp(desired_w, math.min(340, avail_w), math.min(CARD_MAX_W, avail_w))
	local card_h = measured_h or EST_CARD_H

	local q_left, q_top, q_bottom = quote_bounds(a)
	local x = math.clamp(q_left - 12, MARGIN, math.max(MARGIN, win_w - card_w - MARGIN))

	local below = q_bottom + GAP_Y
	local avail_below = math.max(0, win_h - MARGIN - below)
	local avail_above = math.max(0, q_top - GAP_Y - MARGIN)

	-- Always anchor directly underneath the hovered quote unless space below is tight
	-- and there is meaningfully more room above. Cap the scrollable body height to the
	-- available space on the chosen side so tall excerpts never overlap the hovered quote.
	local place_above = false
	if card_h > avail_below and avail_above > avail_below and (avail_above >= card_h or avail_below < 150) then
		place_above = true
	end

	local max_body_h: number
	local y: number
	if place_above then
		max_body_h = math.clamp(avail_above - CARD_CHROME_H, BODY_MIN_H, BODY_MAX_H)
		local capped_h = math.min(card_h, max_body_h + CARD_CHROME_H)
		y = math.max(MARGIN, q_top - GAP_Y - capped_h)
	else
		max_body_h = math.clamp(avail_below - CARD_CHROME_H, BODY_MIN_H, BODY_MAX_H)
		y = below
		if avail_below < BODY_MIN_H + CARD_CHROME_H and avail_above < BODY_MIN_H + CARD_CHROME_H then
			y = math.clamp(below, MARGIN, math.max(MARGIN, win_h - math.min(card_h, max_body_h + CARD_CHROME_H) - MARGIN))
		end
	end
	return x, y, card_w, max_body_h
end

local function animate_to(tx: number, ty: number, was_visible: boolean)
	target_x = tx
	target_y = ty
	local instant = motion.reduced_now()
	if card_anim_x then
		card_anim_x:cancel()
		card_anim_x = nil
	end
	if card_anim_y then
		card_anim_y:cancel()
		card_anim_y = nil
	end
	if card_anim_alpha then
		card_anim_alpha:cancel()
		card_anim_alpha = nil
	end
	if card_anim_slide then
		card_anim_slide:cancel()
		card_anim_slide = nil
	end

	if instant or not was_visible then
		pos_x:set(tx)
		pos_y:set(ty)
		if instant then
			alpha:set(1)
			slide:set(0)
			return
		end
		alpha:set(0)
		slide:set(-5)
		card_anim_alpha = anime.animate(alpha, { value = 1, duration = 150, ease = "outExpo" })
		card_anim_slide = anime.animate(slide, { value = 0, duration = 180, ease = "outExpo" })
	else
		card_anim_x = anime.animate(pos_x, { value = tx, duration = 180, ease = "outExpo" })
		card_anim_y = anime.animate(pos_y, { value = ty, duration = 180, ease = "outExpo" })
		if alpha:peek() < 0.99 then
			card_anim_alpha = anime.animate(alpha, { value = 1, duration = 120, ease = "outExpo" })
		end
		if math.abs(slide:peek()) > 0.1 then
			card_anim_slide = anime.animate(slide, { value = 0, duration = 140, ease = "outExpo" })
		end
	end
end

local function fade_out()
	if card_anim_alpha then
		card_anim_alpha:cancel()
		card_anim_alpha = nil
	end
	if card_anim_slide then
		card_anim_slide:cancel()
		card_anim_slide = nil
	end
	if motion.reduced_now() then
		alpha:set(0)
		mounted:set(false)
		active:set(nil)
		return
	end
	card_anim_alpha = anime.animate(alpha, {
		value = 0,
		duration = 120,
		ease = "outQuad",
		onComplete = function()
			if not active:peek() then
				mounted:set(false)
			end
		end,
	})
	card_anim_slide = anime.animate(slide, { value = -3, duration = 120, ease = "outQuad" })
end

function M.active_id(): string?
	local cur = active:get()
	return if cur then cur.citation.id else nil
end

function M.hover(citation: Citation, anchor: Anchor, on_open: ((c: Citation) -> ())?)
	cancel_hide()
	local prev = active:peek()
	local was_visible = prev ~= nil and mounted:peek()
	local tx, ty, _, max_bh = target_position(anchor, citation.kind)
	active_on_open = on_open
	ui.batch(function()
		max_body_h_state:set(max_bh)
		active:set({ citation = citation, anchor = anchor, has_open = on_open ~= nil })
		mounted:set(true)
	end)
	if not prev or prev.citation.id ~= citation.id or math.abs(tx - target_x) > 1 or math.abs(ty - target_y) > 1 then
		animate_to(tx, ty, was_visible)
	end
end

function M.leave(citation_id: string?, delay_ms: number?)
	cancel_hide()
	hide_timer = ui.after(delay_ms or LEAVE_QUOTE_MS, function()
		hide_timer = nil
		if hovered_card:peek() then
			return
		end
		local cur = active:peek()
		if cur and (citation_id == nil or cur.citation.id == citation_id) then
			active:set(nil)
			fade_out()
		end
	end)
end

function M.dismiss()
	cancel_hide()
	hovered_card:set(false)
	active:set(nil)
	fade_out()
end

function M._reset()
	cancel_hide()
	if card_anim_x then
		card_anim_x:cancel()
		card_anim_x = nil
	end
	if card_anim_y then
		card_anim_y:cancel()
		card_anim_y = nil
	end
	if card_anim_alpha then
		card_anim_alpha:cancel()
		card_anim_alpha = nil
	end
	if card_anim_slide then
		card_anim_slide:cancel()
		card_anim_slide = nil
	end
	active_on_open = nil
	ui.batch(function()
		hovered_card:set(false)
		active:set(nil)
		mounted:set(false)
		alpha:set(0)
		slide:set(-5)
	end)
end

local function highlighted_text_line(line: CitationLine, mono: boolean): Node
	local text = line.text or ""
	local hs, he = line.highlightStart, line.highlightEnd
	local base_color = if line.kind == "match" then "$text.primary" else "$text.secondary"
	local font = if mono then "$font.mono" else nil
	local size = if mono then "$font.size.md" else "$font.size.md"
	local lh = if mono then "$font.line.md" else "$font.line.md"

	if hs and he and he > hs and he <= #text and hs >= 0 then
		local before = string.sub(text, 1, hs)
		local mid = string.sub(text, hs + 1, he)
		local after = string.sub(text, he + 1)
		local props: { [any]: any } = {
			wrap = not mono,
			font = font,
			text_size = size,
			line_height = lh,
			color = base_color,
			literal = true,
		}
		local surround_color = if mono then base_color else "$text.secondary"
		if before ~= "" then
			table.insert(props, ui.span { before, color = surround_color, literal = true })
		end
		table.insert(props, ui.span {
			mid,
			color = "$text.primary",
			weight = if mono then "$font.weight.semibold" else ui.raw(550, "verified claim emphasis"),
			bg = if not mono then "$zeronium.match.wash" else nil,
			padding = if not mono then { ui.raw(4, "quote highlight horizontal pad"), ui.raw(1, "quote highlight vertical pad") } else nil,
			radius = if not mono then "$radius.sm" else nil,
			literal = true,
		})
		if after ~= "" then
			table.insert(props, ui.span { after, color = surround_color, literal = true })
		end
		return ui.rich(props)
	end

	return ui.text {
		text,
		literal = true,
		wrap = not mono,
		truncate = mono,
		font = font,
		text_size = size,
		line_height = lh,
		color = base_color,
	}
end

local function syntax_code_line(text: string, lang: string?, muted: boolean): Node
	if not muted and lang and lang ~= "" and Syntax.highlighter(lang) ~= nil and #text > 0 then
		local parsed = Syntax.lines(text, lang)
		local line = parsed[1]
		if line and #line > 0 then
			local props: { [any]: any } = {
				font = "$font.mono",
				text_size = "$font.size.md",
				line_height = "$font.line.md",
				color = "$text.primary",
				literal = true,
			}
			for _, run in line do
				table.insert(props, ui.span { run.text, color = run.color, literal = true })
			end
			return ui.rich(props)
		end
	end
	return ui.text {
		text,
		literal = true,
		truncate = true,
		font = "$font.mono",
		text_size = "$font.size.md",
		line_height = "$font.line.md",
		color = if muted then "$text.tertiary" else "$text.primary",
	}
end

local function diff_body(c: Citation): Node
	local rows: { any } = {
		w_full = true,
		min_w = 0,
		gap = ui.raw(1, "tight code diff line rhythm"),
		overflow = "hidden",
		fade = { if c.clippedTop then 26 else 0, if c.clippedBottom then 18 else 0 },
	}
	local list = c.lines or {}
	for _, line in list do
		local is_rem = line.kind == "remove"
		local is_add = line.kind == "add"
		local sign = if is_add then "+" elseif is_rem then "-" else " "
		local sign_color = if is_add
			then "$zeronium.diff.added"
			elseif is_rem then "$zeronium.diff.removed"
			else "$text.tertiary"
		table.insert(rows, ui.row {
			w_full = true,
			min_w = 0,
			gap = ui.raw(10, "diff gutter to code column gap"),
			items = "center",
			opacity = if is_rem then 0.55 else 1,
			ui.text {
				sign,
				literal = true,
				shrink = 0,
				w = ui.raw(10, "single diff sign gutter"),
				font = "$font.mono",
				text_size = "$font.size.md",
				line_height = "$font.line.md",
				color = sign_color,
			},
			ui.div {
				grow = 1,
				min_w = 0,
				overflow = "hidden",
				syntax_code_line(line.text or "", c.language, is_rem),
			},
		})
	end
	if #list == 0 then
		table.insert(rows, ui.text {
			c.label,
			literal = true,
			font = "$font.mono",
			text_size = "$font.size.md",
			color = "$text.secondary",
		})
	end
	return ui.column(rows)
end

local function exec_body(c: Citation): Node
	local rows: { any } = {
		w_full = true,
		min_w = 0,
		gap = ui.raw(2, "command to output gap"),
	}
	if c.command and c.command ~= "" then
		table.insert(rows, ui.row {
			w_full = true,
			min_w = 0,
			gap = "$space.2",
			items = "center",
			pb = ui.raw(2, "shell prompt bottom rhythm"),
			ui.text {
				"$",
				literal = true,
				shrink = 0,
				font = "$font.mono",
				text_size = "$font.size.md",
				line_height = "$font.line.md",
				color = "$text.tertiary",
			},
			ui.text {
				c.command,
				literal = true,
				truncate = true,
				grow = 1,
				min_w = 0,
				font = "$font.mono",
				text_size = "$font.size.md",
				line_height = "$font.line.md",
				weight = "$font.weight.medium",
				color = "$text.primary",
			},
		})
	end
	local list = c.lines or {}
	if #list > 0 then
		local out_rows: { any } = {
			w_full = true,
			min_w = 0,
			pl = if c.command and c.command ~= "" then "$space.4" else 0,
			gap = ui.raw(1, "tight terminal output line rhythm"),
			overflow = "hidden",
			fade = { if c.clippedTop then 18 else 0, if c.clippedBottom then 16 else 0 },
		}
		for _, line in list do
			table.insert(out_rows, highlighted_text_line(line, true))
		end
		table.insert(rows, ui.column(out_rows))
	end
	return ui.column(rows)
end

local function quote_body(c: Citation): Node
	local list = c.lines or {}
	local top_fade = if c.clippedTop and list[1] and list[1].kind ~= "match" then 18 else 0
	local bot_fade = if c.clippedBottom and list[#list] and list[#list].kind ~= "match" then 16 else 0
	local body: { any } = {
		grow = 1,
		min_w = 0,
		gap = ui.raw(3, "quote excerpt line rhythm"),
		overflow = "hidden",
		fade = { top_fade, bot_fade },
	}
	if #list > 0 then
		for _, line in list do
			table.insert(body, highlighted_text_line(line, false))
		end
	elseif c.quote and c.quote ~= "" then
		table.insert(body, ui.text {
			c.quote,
			literal = true,
			wrap = true,
			text_size = "$font.size.md",
			line_height = "$font.line.md",
			color = "$text.primary",
		})
	end
	local bar_color = if c.kind == "webPage" then "$accent" else "$text.tertiary"
	return ui.row {
		w_full = true,
		min_w = 0,
		gap = ui.raw(10, "quote bar to excerpt gap"),
		items = "stretch",
		ui.div {
			w = ui.raw(2, "vertical quote accent bar"),
			shrink = 0,
			rounded = ui.raw(1, "rounded quote bar ends"),
			bg = bar_color,
			opacity = 0.7,
		},
		ui.column(body),
	}
end

local function read_body(c: Citation): Node
	local list = c.lines or {}
	local rows: { any } = {
		w_full = true,
		min_w = 0,
		gap = ui.raw(1, "tight code excerpt rhythm"),
		overflow = "hidden",
		fade = { if c.clippedTop then 18 else 0, if c.clippedBottom then 16 else 0 },
	}
	for _, line in list do
		local is_match = line.kind == "match"
		table.insert(rows, ui.div {
			w_full = true,
			min_w = 0,
			px = "$space.1",
			rounded = "$radius.sm",
			bg = if is_match then "$zeronium.secondary.bg" else "#00000000",
			syntax_code_line(line.text or "", c.language, not is_match),
		})
	end
	return ui.column(rows)
end

local function footer_icon(kind: string?): Icon.Name?
	if kind == "webPage" then
		return "global"
	elseif kind == "document" or kind == "read" then
		return "document"
	elseif kind == "chat" then
		return "side-chat"
	end
	return nil
end

local function card_footer(c: Citation, has_open: boolean): Node
	local glyph = footer_icon(c.kind)
	local status = c.status
	return ui.row {
		w_full = true,
		min_w = 0,
		pt = ui.raw(2, "footer top breath"),
		gap = ui.raw(10, "footer label to action gap"),
		items = "center",
		ui.row {
			grow = 1,
			min_w = 0,
			gap = "$space.2",
			items = "center",
			if glyph
				then ui.div {
					shrink = 0,
					color = "$text.tertiary",
					Icon { name = glyph, size = 13 },
				}
				else nil,
			ui.text {
				c.label or "",
				literal = true,
				truncate = true,
				text_size = "$font.size.md",
				color = "$text.secondary",
			},
			if c.added ~= nil
				then ui.text {
					`+{c.added}`,
					literal = true,
					shrink = 0,
					font = "$font.mono",
					text_size = "$font.size.sm",
					color = "$zeronium.diff.added",
				}
				else nil,
			if c.removed ~= nil
				then ui.text {
					`-{c.removed}`,
					literal = true,
					shrink = 0,
					font = "$font.mono",
					text_size = "$font.size.sm",
					color = "$zeronium.diff.removed",
				}
				else nil,
			if c.meta and c.meta ~= ""
				then ui.text {
					c.meta,
					literal = true,
					truncate = true,
					text_size = "$font.size.md",
					color = "$text.tertiary",
				}
				else nil,
			if status == "contradicted"
				then ui.text {
					"Mismatch",
					literal = true,
					shrink = 0,
					text_size = "$font.size.sm",
					weight = "$font.weight.medium",
					color = "$danger",
				}
				elseif status == "unverified"
				then ui.text {
					"Unverified",
					literal = true,
					shrink = 0,
					text_size = "$font.size.sm",
					color = "$zeronium.tone.warning.ink",
				}
				else nil,
		},
		if has_open
			then ui.div {
				shrink = 0,
				color = "$text.tertiary",
				Icon { name = "arrow-up-right", size = 13 },
			}
			else nil,
	}
end

M.Card = ui.component(function(props: { citation: Citation, w: number?, max_body_h: (() -> number)?, on_open: ((c: Citation) -> ())?, on_card_resize: ((size: { w: number, h: number }) -> ())? }): Node
	local c = props.citation
	local kind = c.kind
	local body: Node
	if kind == "edit" then
		body = diff_body(c)
	elseif kind == "exec" or kind == "toolOutput" then
		body = exec_body(c)
	elseif kind == "webPage" or kind == "document" or kind == "chat" then
		body = quote_body(c)
	elseif kind == "read" then
		body = read_body(c)
	else
		body = exec_body(c)
	end

	local cap_h = if props.max_body_h then props.max_body_h() else BODY_MAX_H
	local line_count = math.max(1, #(c.lines or {}))
	local init_h = math.min(line_count * 22 + (if c.command and c.command ~= "" then 24 else 0), cap_h)
	local body_h = ui.use_state(init_h)
	local scroll_body = ui.scroll {
		w_full = true,
		min_w = 0,
		h = function(): number
			local limit = if props.max_body_h then props.max_body_h() else BODY_MAX_H
			return math.min(body_h:get(), limit)
		end,
		overscroll = "contain",
		fade = { 12, 16 },
		fade_overflow = true,
		ui.column {
			w_full = true,
			min_w = 0,
			on_resize = function(sz: { w: number, h: number })
				if sz.w > 100 and sz.h > 0 and math.abs(body_h:peek() - sz.h) >= 0.5 then
					body_h:set(sz.h)
				end
			end,
			body,
		},
	}

	local frame = glass.style({
		id = "citation-evidence-card",
		w = props.w or 480,
		max_w = CARD_MAX_W,
		px = "$space.4",
		py = ui.raw(13, "evidence card vertical padding"),
		gap = ui.raw(10, "evidence body to footer gap"),
		rounded = "$radius.xl",
		overflow = "hidden",
		on_resize = props.on_card_resize,
		cursor = if props.on_open then "pointer" else nil,
		on_click = if props.on_open
			then function()
				local open = props.on_open
				if open then
					open(c)
				end
				M.dismiss()
			end
			else nil,
		scroll_body,
		card_footer(c, props.on_open ~= nil),
	}, "menu")
	return ui.column(frame)
end)

-- Mount once near the root overlay (beside ds.toast.Host) so the floating
-- evidence card glides smoothly across claims without clipping or stealing focus.
M.Host = ui.component(function(_props: { [any]: any }?): Node
	local shown_entry = ui.use_state(nil :: Active?)
	ui.effect(function()
		local cur = active:get()
		if cur then
			shown_entry:set(cur)
		end
	end)

	return ui.div {
		id = "citation-hover-host",
		absolute = true,
		top = 0,
		left = 0,
		right = 0,
		bottom = 0,
		z = 900,
		pointer_events = "none",
		on_resize = function(sz: { w: number, h: number })
			if sz.w > 0 and sz.h > 0 then
				host_w, host_h = sz.w, sz.h
			end
		end,
		ui.presence(function(): string?
			return if mounted:get() and shown_entry:get() ~= nil then "mounted" else nil
		end, function(): Node
			return ui.div {
				id = "citation-hover-layer",
				absolute = true,
				top = 0,
				left = 0,
				right = 0,
				bottom = 0,
				z = 900,
				pointer_events = "none",
				ui.div {
					absolute = true,
					left = function(): number
						return pos_x:get()
					end,
					top = function(): number
						return pos_y:get() + slide:get()
					end,
					opacity = function(): number
						return alpha:get()
					end,
					pointer_events = "auto",
					on_hover = function(inside: boolean)
						hovered_card:set(inside)
						if inside then
							cancel_hide()
						else
							M.leave(nil, LEAVE_CARD_MS)
						end
					end,
					ui.presence(function(): string?
						local cur = shown_entry:get()
						return if cur then cur.citation.id else nil
					end, function(): Node
						local cur = shown_entry:peek()
						if not cur then
							return ui.div {}
						end
						local _, _, card_w = target_position(cur.anchor, cur.citation.kind)
						return M.Card {
							citation = cur.citation,
							w = card_w,
							max_body_h = function(): number
								return max_body_h_state:get()
							end,
							on_open = if cur.has_open then active_on_open else nil,
							on_card_resize = function(size: { w: number, h: number })
								local now = active:peek()
								if not now or size.w <= 100 or size.h <= 0 then
									return
								end
								local tx, ty, _, max_bh = target_position(now.anchor, now.citation.kind, size.h)
								if math.abs(max_bh - max_body_h_state:peek()) >= 1 then
									max_body_h_state:set(max_bh)
								end
								if math.abs(tx - target_x) > 1 or math.abs(ty - target_y) > 1 then
									animate_to(tx, ty, true)
								end
							end,
						}
					end, { enter = { opacity = { 0.85, 1 }, duration = 110, ease = "outQuad" } }),
				},
			}
		end, {
			absolute = true,
			top = 0,
			left = 0,
			right = 0,
			bottom = 0,
			z = 900,
			pointer_events = "none",
		}),
	}
end)

return M

-- Settings → About: local version and build information for Zeronium.

local ds = require("@ds")
local host = require("@app/screens/settings/host")
local search = require("@app/screens/settings/search")
local locale = require("@ds/locale")

local M = {}

M.ID = "about"
M.TITLE = "About"

M.RELEASES = "https://github.com/srpiroliro/zeronium/releases"
M.WEBSITE = "https://github.com/srpiroliro/zeronium"

search.index(M.ID, ui.t("settings.about.title"), ui.t("settings.about.terms"), {
	{ key = "version", title = ui.t("settings.about.version.label"), terms = ui.t("settings.about.version.terms") },
	{ key = "updates", title = ui.t("settings.about.updates.label"), terms = ui.t("settings.about.updates.terms") },
	{
		key = "release_notes",
		title = ui.t("settings.about.release_notes.label"),
		section = ui.t("settings.about.links_section"),
		terms = ui.t("settings.about.release_notes.terms"),
	},
	{ key = "website", title = ui.t("settings.about.website.label"), section = ui.t("settings.about.links_section"), terms = ui.t("settings.about.website.terms") },
	{ key = "copy_version", title = ui.t("settings.about.copy_version.label"), terms = ui.t("settings.about.copy_version.terms") },
})

export type About = {
	app_version: string,
	app_build: string?,
	engine_version: string?,
	engine_build: string?,
}

M.now = ui.shared("about", { app_version = "" } :: About)

-- This device's own update (src/updates.rs `app`): { phase, version, latest?, message?, checked_at?, checks }.
local updates = ui.shared("updates", { rows = {} })
local checking = ui.state("settings_about_checking", false)

function M.update_line(a: any?): string
	local function t(key: string, args: any?): string
		return locale.s(`settings.about.check.{key}`, args)
	end
	if not a then
		return t("idle")
	end
	local p, latest = a.phase, a.latest or ""
	local line = if p == "off" then t("off")
		elseif p == "current" then t("current", { version = a.version or "" })
		elseif p == "available" then a.message or t("available", { latest = latest })
		elseif p == "downloading" then t("downloading", { latest = latest })
		elseif p == "ready" then t("ready", { latest = latest })
		elseif p == "restarting" then t("restarting", { latest = latest })
		elseif p == "failed" then a.message or t("failed")
		elseif p == "checking" then t("checking")
		else t("idle")
	if type(a.checked_at) == "number" and p ~= "off" and p ~= "checking" then
		line ..= ` · {t("checked", { when = locale.ago(os.time() - a.checked_at) })}`
	end
	return line
end

function M.build(b: string?): string?
	if not b or b == "" then
		return nil
	end
	local commit, secs = string.match(b, "^(%x+)%.(%d+)$")
	if not secs then
		secs = string.match(b, "^(%d+)$")
	end
	local n = tonumber(secs)
	local day: string? = nil
	if n and n > 0 then
		day = locale.date(n)
	end
	if commit and day then
		return ui.t("settings.about.build", { commit = string.sub(commit, 1, 7), day = day }):get()
	end
	return day or (if commit then string.sub(commit, 1, 7) else b)
end

function M.summary(a: About): string
	local lines = {
		`Zeronium engine: {a.engine_version or "not connected"}`,
	}
	if a.engine_build then
		table.insert(lines, `Engine build: {a.engine_build}`)
	end
	table.insert(lines, `App: zgx {a.app_version}{if a.app_build and a.app_build ~= "" then ` (built {a.app_build})` else ""}`)
	return table.concat(lines, "\n")
end

local function row(key: string, props: any): Node
	return search.anchor(key, ds.Settings.Row(props))
end

local function fact(text: () -> string): Node
	return ui.text {
		text,
		text_size = "$font.size.md",
		line_height = "$font.line.md",
		color = "$text.secondary",
		tabular = true,
	}
end

function M.view(): Node
	return ds.Settings.Page {
		title = ui.t("settings.about.title"),
		description = ui.t("settings.about.description"),
		ds.Settings.Section {
			ds.Settings.Group {
				row("version", {
					label = "Zeronium",
					description = function(): string
						return M.build(M.now:get().engine_build) or ui.t("settings.about.version.description"):get()
					end,
					control = fact(function(): string
						return M.now:get().engine_version or "—"
					end),
				}),
				row("app_version", {
					label = ui.t("settings.about.app.label"),
					description = function(): string
						local built = M.build(M.now:get().app_build)
						return if built
							then ui.t("settings.about.app.built", { built = built }):get()
							else ui.t("settings.about.app.not_packaged"):get()
					end,
					control = fact(function(): string
						local v = M.now:get().app_version
						return if v ~= "" then v else "—"
					end),
				}),
				row("updates", {
					label = ui.t("settings.about.check.label"),
					description = function(): string
						local u: any = updates:get()
						return M.update_line(u and u.app)
					end,
					control = ds.Button {
						ui.t("settings.about.check.now"),
						tone = "secondary",
						size = "sm",
						busy = checking,
						disabled = function(): boolean
							local u: any = updates:get()
							return u == nil or u.app == nil or u.app.checks ~= true
						end,
						on_click = function()
							if checking:peek() then
								return
							end
							checking:set(true)
							ui.call("updates.run", { kind = "zeronium", device = "", action = "check" }):after(function()
								checking:set(false)
							end, function(err: any)
								checking:set(false)
								ds.toast.show {
									title = ui.t("settings.about.check.couldnt"):get(),
									body = if type(err) == "string" then err else nil,
									tone = "danger",
								}
							end)
						end,
					},
				}),
				row("copy_version", {
					label = ui.t("settings.about.version_info.label"),
					description = ui.t("settings.about.version_info.description"),
					control = ds.Button {
						ui.t("common.copy"),
						tone = "secondary",
						size = "sm",
						on_click = function()
							ui.clipboard.write(M.summary(M.now:peek()))
							ds.toast.show { title = ui.t("settings.about.version_info.copied"):get(), tone = "success" }
						end,
					},
				}),
			},
		},
		ds.Settings.Section {
			title = ui.t("settings.about.links_section"),
			ds.Settings.Group {
				row("release_notes", {
					label = ui.t("settings.about.release_notes.label"),
					description = ui.t("settings.about.release_notes.description"),
					on_click = function()
						local v = M.now:peek().engine_version
						host.invoke("open_url", if v then `{M.RELEASES}/tag/v{v}` else M.RELEASES)
					end,
					href = function(): string
						local v = M.now:peek().engine_version
						return if v then `{M.RELEASES}/tag/v{v}` else M.RELEASES
					end,
				}),
				row("website", {
					label = ui.t("settings.about.website.label"),
					description = "Zeronium (local-first direct P2P)",
					on_click = function()
						host.invoke("open_url", M.WEBSITE)
					end,
					href = M.WEBSITE,
				}),
			},
		},
	}
end

return M

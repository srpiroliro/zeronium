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

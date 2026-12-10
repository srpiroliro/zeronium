local ds = require("@ds")
local Onboarding = ds.Onboarding
local actions = require("./actions")

export type Props = { on_back: () -> () }

local function tick(): Node
	return ui.row {
		w = 32,
		h = 32,
		shrink = 0,
		items = "center",
		justify = "center",
		rounded = "$radius.full",
		bg = "$zeronium.tone.success.wash",
		color = "$zeronium.tone.success.ink",
		ds.Icon { name = "check-circle", size = 16 },
	}
end

return function(props: Props): Node
	local rows: { Node } = {
		ds.Settings.Row {
			label = ui.t("onboarding.done.local.label"),
			description = ui.t("onboarding.done.local.description"),
			lead = tick(),
		},
	}

	return Onboarding.Step {
		back = Onboarding.Back { on_click = props.on_back },
		continue = {
			label = ui.t("onboarding.done.open_zeronium") :: any,
			max_w = 260,
			on_click = actions.finish,
		},
		Onboarding.Form {
			wide = true,
			title = ui.t("onboarding.done.title") :: any,
			body = ui.t("onboarding.done.body") :: any,
			ds.Settings.Group(rows :: any),
		},
	}
end

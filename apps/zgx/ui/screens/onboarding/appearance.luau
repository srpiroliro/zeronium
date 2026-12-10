local ds = require("@ds")
local Onboarding = ds.Onboarding
local state = require("./state")

export type Props = { step: number?, count: number?, on_back: () -> (), on_continue: () -> () }

return function(props: Props): Node
	return Onboarding.Step {
		step = props.step,
		count = props.count,
		continue = { label = ui.t("common.continue") :: any, on_click = props.on_continue },
		Onboarding.Form {
			wide = true,
			title = ui.t("onboarding.appearance.title") :: any,
			body = ui.t("onboarding.appearance.body") :: any,
			ds.AppearancePicker {
				scheme = state.appearance :: any,
				frosted = ds.material.frosted,
				accent = ds.look.accent,
			},
		},
	}
end

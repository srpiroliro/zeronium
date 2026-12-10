-- What a turn's foot says while its reply is unfinished: the working word, or, when there's no turn to speak of, why.

local M = {}

local function say(key: string, english: string, args: { [string]: any }?): string
	if (ui :: any) == nil then
		return english
	end
	return ui.t(`chat.turn_state.{key}`, args):get()
end

M.GRACE = 15

export type State = { text: string, spinner: boolean?, step: string?, summary: string? }
export type Turn = {
	streaming: boolean,
	live: boolean,
	started: number?,
	now: number,
	host_unreachable: boolean?,
	host: string?,
	sending: boolean?,
}

local function interrupted(why: string?): State
	if why then
		return { text = why }
	end
	return { text = say("interrupted", "Interrupted") }
end

function M.of(t: Turn): State?
	if not t.streaming then
		return nil
	end
	if t.host_unreachable then
		if t.sending then
			return nil
		end
		local host = t.host or say("the_host", "its computer")
		return interrupted(say("unreachable", `Interrupted — can't reach {host}`, { host = host }))
	end
	if t.sending or t.live then
		return nil
	end
	if t.started and t.now - t.started < M.GRACE then
		return nil
	end
	return interrupted()
end

return M

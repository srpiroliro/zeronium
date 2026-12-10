local zeronium = require("./zeronium")("checkout-status")

local function status(cwd: string): any
	assert(type(cwd) == "string" and cwd ~= "", "status needs the checkout's folder (cwd)")
	local ran = zeronium.run("git", { "-C", cwd, "status", "--porcelain=v2", "--branch" }, { timeout = 20 }):await()
	if ran.status ~= 0 then
		error(`git: {ran.stderr}`, 0)
	end
	local branch, changes = "", 0
	for line in string.gmatch(ran.stdout, "[^\n]+") do
		local head = string.match(line, "^# branch%.head (.+)$")
		if head then
			branch = head
		elseif string.sub(line, 1, 1) ~= "#" then
			changes += 1
		end
	end
	return { device = zeronium.device.name, branch = branch, changes = changes }
end

zeronium.serve("status", function(args: any, call: any): any
	local answer = status(args.cwd)
	zeronium.emit("checked", { cwd = args.cwd, changes = answer.changes, asked_from = call.from.name })
	return answer
end, { safe = true })

zeronium.tool {
	name = "checkout_status",
	run = function(args: any): any
		return status(args.path)
	end,
}

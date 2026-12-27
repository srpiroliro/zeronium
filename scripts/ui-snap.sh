#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT_DIR="/tmp/zeronium-ui-snap"
LIGHT=0
BOTH=0
STRICT=0
CHECK_LAYOUT=1
OPEN_OUT=0
SCALE=2
SPECS=()
PRESETS=()

usage() {
	cat <<'EOF'
Render offscreen Retina PNG screenshots of Zeronium ZGX screens and run automated
flex overlap/overflow checks — no window, no running engine, no Docker required.

Usage:
  scripts/ui-snap.sh [preset ...] [options]

Presets:
  devices     Settings → Devices (empty, active pairing QR, paired devices, renaming one, narrow width)
  question    Chat interactive question composer (single-select, multi-select, paged)
  secret      Chat request_secret card (masked fields, link, forever, narrow)
  bots        Bot projects: the panel's bot page (each section, a new bot), New bot project, Settings → Skills
  updates     Zeronium updates: the sidebar notice (restart here, other devices) and the updates panel
  context     Composer context panel: the ring, the open panel, on-demand/in-context servers, skills, nearly full, loading, failed
  citations   Claim-to-tool-call citation underlines and hover evidence cards (diff, exec, website quote, PDF document quote)
  drafts      Draft chats on the welcome screen and differentiated in the sidebar project list
  sections    Customizable sidebar project sections (round icons, collapsed count, device-only foot picker, section editor tabs)
  all         Every preset above

Options:
  --spec <spec>   Add a custom audit_shots spec (repeatable), e.g.:
                  --spec 'devices@920x900|!state_paired|~paired'
                  Steps: !command, ^click, ?field=text (type), >key, *hover,
                  =state:json, +ms (wait), #crop, ~name
  --out <dir>     Output directory for PNGs (default: /tmp/zeronium-ui-snap)
  --light         Render in light mode (default: dark mode)
  --both          Render both dark and light modes (into <out>/dark and <out>/light)
  --scale <n>     Pixel scale factor (default: 2)
  --strict        Exit non-zero if any layout overlap/overflow or script error is detected
  --no-check      Skip automated layout overlap/overflow checks
  --open          Open output directory in Finder after rendering
  -h, --help      Show this help text

Examples:
  scripts/ui-snap.sh devices
  scripts/ui-snap.sh devices --strict --both
  scripts/ui-snap.sh question --out /tmp/question-shots
  scripts/ui-snap.sh --spec 'devices@780x860|!state_empty|~narrow' --strict
EOF
}

while [[ $# -gt 0 ]]; do
	case "$1" in
		devices|question|secret|bots|context|updates|citations|drafts|sections|all)
			PRESETS+=("$1")
			shift
			;;
		--spec)
			SPECS+=("${2:?--spec requires a value}")
			shift 2
			;;
		--out)
			OUT_DIR="${2:?--out requires a directory}"
			shift 2
			;;
		--light)
			LIGHT=1
			shift
			;;
		--both)
			BOTH=1
			shift
			;;
		--scale)
			SCALE="${2:?--scale requires a number}"
			shift 2
			;;
		--strict)
			STRICT=1
			shift
			;;
		--no-check)
			CHECK_LAYOUT=0
			shift
			;;
		--open)
			OPEN_OUT=1
			shift
			;;
		-h|--help)
			usage
			exit 0
			;;
		*)
			echo "Unknown argument: $1" >&2
			usage >&2
			exit 2
			;;
	esac
done

if [[ ${#PRESETS[@]} -eq 0 && ${#SPECS[@]} -eq 0 ]]; then
	PRESETS=("devices")
fi

add_preset() {
	case "$1" in
		devices)
			SPECS+=(
				'devices@860x820|!state_empty|~empty'
				'devices@860x860|!state_paired|~paired'
				'devices@860x860|!state_paired|^role:button "More actions for empire"|~menu'
				'devices@860x860|!state_paired|^role:button "More actions for empire"|^role:menuitem "Routes…"|~routes'
				'devices@860x860|!state_paired|^role:button "More actions for empire"|^role:menuitem "Rename"|~rename'
				'devices@860x860|!state_paired|^role:button "More actions for iPhone"|~phone-menu'
				'devices@860x860|!state_pairing|^role:button "Show QR & Link"|~qr'
				'devices@860x860|!state_pairing|^role:button "Pair"|~lan-code'
				'devices@860x860|!state_incoming_code|~incoming-code'
				'devices@720x820|!state_paired|~narrow'
			)
			;;
		question)
			SPECS+=(
				'chat@980x700|!go_s2|!ask_question|~question-single'
				'chat@980x700|!go_s2|!ask_question_multi|~question-multi'
				'chat@980x700|!go_s2|!ask_question_page2|~question-paged'
			)
			;;
		secret)
			SPECS+=(
				'chat@980x760|!go_s2|!ask_secret|~secret'
				'chat@980x760|!go_s2|!ask_secret_forever|~secret-forever'
				'chat@640x760|!go_s2|!ask_secret|~secret-narrow'
			)
			;;
		bots)
			SPECS+=(
				'bots@520x900|~instructions'
				'bots@520x900|^role:tab "Knowledge"|~knowledge'
				'bots@520x900|^role:tab "Memory"|~memory'
				'bots@520x900|^role:tab "Skills"|~skills'
				'bots@520x900|^role:tab "MCP"|~mcp'
				'bots@520x900|!bots.fresh|~fresh'
				'bots@520x900|!bots.fresh|^role:tab "Knowledge"|~fresh-knowledge'
				'bots@900x860|^role:tab "Skills"|^role:button "Add from library"|~add-from-library'
				'bots@900x860|^role:tab "Skills"|^role:button "Edit triage"|~skill-editor'
				'bots@1000x860|!bots.new|~new-bot'
				'skills_page@1240x820|!shell.settings|^#settings-nav >> role:tab "Skills"|~library'
				'bot_shell@1402x1000|^#shell-sidebar >> role:button "Fix the build"|^#titlebar >> role:button "Panel"|+400|~panel'
			)
			;;
		context)
			SPECS+=(
				'context_panel@1000x980|#ctx-stage|~1-rest'
				'context_panel@1000x980|^#composer-context|+300|~2-open'
				'context_panel@1000x980|=ctx_card:true|#ctx-card-shot|~3-servers-on-demand'
				'context_panel@1000x980|=ctx_card:true|=ctx_mode:"direct"|#ctx-card-shot|~4-servers-in-context'
				'context_panel@1000x980|=ctx_card:true|=ctx_offset:420|#ctx-card-shot|~5-skills'
				'context_panel@1000x980|=ctx_card:true|=ctx_level:"full"|#ctx-card-shot|~6-nearly-full'
				'context_panel@1000x980|=ctx_card:true|=ctx_level:"none"|=ctx_answer:"loading"|#ctx-card-shot|~7-loading'
				'context_panel@1000x980|=ctx_card:true|=ctx_answer:"failed"|#ctx-card-shot|~8-failed'
			)
			;;
		updates)
			SPECS+=(
				'app_updates@900x560|!state_restart|~1-restart-here'
				'app_updates@900x560|!state_restart|^#updates-button|+300|~2-panel'
				'app_updates@900x560|!state_devices|~3-other-devices'
				'app_updates@900x560|!state_devices|^#app-update-notice|+300|~4-notice-opens-panel'
				'app_updates@900x560|!state_downloading|~5-downloading'
				'engine_update@280x200|!state_port_taken|+300|~6-port-taken'
			)
			;;
		citations)
			SPECS+=(
				'citations@780x520|!hover_clear|~1-rest'
				'citations@780x520|!hover_retry|~2-edit-diff'
				'citations@780x520|!hover_bench|~3-exec-bench'
				'citations@780x520|!hover_stripe|~4-web-quote'
				'citations@780x520|!hover_msa|~5-doc-quote'
			)
			;;
		drafts)
			SPECS+=(
				'shell@1240x820|!fixture.drafts|+400|~1-welcome-draft'
				'shell@1240x820|!fixture.drafts|+400|#shell-sidebar|~2-sidebar-list'
				'shell@1240x820|!fixture.drafts|+300|*#shell-sidebar >> role:button "Check deployment logs on devbox before tagging"|+200|#shell-sidebar|~3-sidebar-hover-discard'
				'shell@1240x820|!fixture.drafts|+200|!fixture.draft_to_session|+400|#shell-sidebar|~4-sidebar-unselected'
			)
			;;
		sections)
			SPECS+=(
				'shell@1240x860|!empty_projects|!project_sections|+400|#shell-sidebar|~1-sidebar-sections'
				'shell@1240x860|!empty_projects|!project_sections|^#shell-sidebar >> role:button "Environment"|+300|#shell-sidebar|~2-foot-picker'
				'shell@1240x860|!empty_projects|!project_sections|!fixture.section_editor_new|+400|~3-editor-generated'
				'shell@1240x860|!empty_projects|!project_sections|!fixture.section_editor_icon|+400|~4-editor-icon'
				'shell@1240x860|!empty_projects|!project_sections|!fixture.section_editor_emoji|+400|~5-editor-emoji'
			)
			;;
		all)
			add_preset devices
			add_preset updates
			add_preset question
			add_preset secret
			add_preset bots
			add_preset context
			add_preset citations
			add_preset drafts
			add_preset sections
			;;
	esac
}

for p in ${PRESETS[@]+"${PRESETS[@]}"}; do
	add_preset "$p"
done

JOINED_SPECS="$(IFS=,; echo "${SPECS[*]}")"

run_batch() {
	local mode="$1"
	local dir="$2"
	mkdir -p "$dir"
	local env_args=(
		"AUDIT_OUT=$dir"
		"AUDIT_SHOTS=$JOINED_SPECS"
		"AUDIT_SCALE=$SCALE"
		"AUDIT_STRICT_ERRORS=1"
	)
	if [[ "$CHECK_LAYOUT" -eq 1 ]]; then
		env_args+=("AUDIT_CHECK_LAYOUT=1")
	fi
	if [[ "$STRICT" -eq 1 ]]; then
		env_args+=("AUDIT_STRICT_LAYOUT=1")
	fi
	if [[ "$mode" == "light" ]]; then
		env_args+=("AUDIT_LIGHT=1")
	fi
	echo "==> Rendering ($mode) into $dir"
	env "${env_args[@]}" cargo test \
		--manifest-path "$ROOT/apps/zgx/Cargo.toml" \
		--bin zeronium-zgx \
		audit_shots \
		-- --ignored --nocapture
}

if [[ "$BOTH" -eq 1 ]]; then
	run_batch dark "$OUT_DIR/dark"
	run_batch light "$OUT_DIR/light"
else
	if [[ "$LIGHT" -eq 1 ]]; then
		run_batch light "$OUT_DIR"
	else
		run_batch dark "$OUT_DIR"
	fi
fi

if [[ "$OPEN_OUT" -eq 1 ]]; then
	open "$OUT_DIR"
fi

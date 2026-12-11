# shellcheck shell=bash
# Shared helpers for the `z*` dev commands in this directory.
# Sourced, not executed. The Nix dev shell (flake.nix) puts this directory on PATH.

set -euo pipefail

ROOT="${ZERONIUM_ROOT:-$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)}"

# The dev engine apps/zgx spawns from a checkout (see apps/zgx/src/engine/manager.rs).
STAGING_PORT="${ZERONIUM_ZGX_ENGINE_PORT:-27871}"
STAGING_DATA="${ZERONIUM_ZGX_ENGINE_DATA:-$HOME/.zeronium-staging}"

say() { printf '\033[1;36m==>\033[0m %s\n' "$*" >&2; }
warn() { printf '\033[1;33m==>\033[0m %s\n' "$*" >&2; }
die() { printf '\033[1;31merror:\033[0m %s\n' "$*" >&2; exit 1; }

# Cargo profile flags: release unless --debug/-d was passed (set PROFILE first).
PROFILE="${PROFILE:-release}"
profile_flag() { [ "$PROFILE" = release ] && echo --release || true; }

# PIDs of engines running from this checkout's target/ dir (debug or release).
checkout_engines() {
  local pid exe
  for pid in $(pgrep -f 'target/(debug|release)/zeronium-engine' || true); do
    exe="$(readlink -f "/proc/$pid/exe" 2>/dev/null || true)"
    case "$exe" in
      "$ROOT"/target/debug/zeronium-engine | "$ROOT"/target/release/zeronium-engine) echo "$pid" ;;
    esac
  done
}

# Stop checkout engines so the next app launch spawns the freshly built one.
stop_engines() {
  local pids
  pids="$(checkout_engines)"
  [ -z "$pids" ] && return 0
  say "stopping running dev engine (pid $(echo $pids))"
  kill $pids 2>/dev/null || true
  for _ in $(seq 50); do
    [ -z "$(checkout_engines)" ] && return 0
    sleep 0.1
  done
  warn "engine didn't exit in 5s; killing it"
  kill -9 $(checkout_engines) 2>/dev/null || true
}

build_engine() {
  say "building engine ($PROFILE)"
  (cd "$ROOT" && cargo build $(profile_flag) -p zeronium --bin zeronium-engine --bin zeronium)
}

build_app() {
  say "building desktop app ($PROFILE)"
  (cd "$ROOT/apps/zgx" && cargo build $(profile_flag))
}

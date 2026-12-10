#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."

skip=" codex_availability windows_native managed_install muse_account_live pi_live real_acp_lifecycle real_quiet_survey coordinator "
tests=()
for f in crates/harness/tests/*.rs crates/preview/tests/*.rs crates/doc/tests/*.rs; do
  name="$(basename "$f" .rs)"
  [[ "$skip" == *" $name "* ]] || tests+=(--test "$name")
done
for t in misc geometry session_publication restart_resume side_chats message_queue voice_runtime device_routing device_room plugin_services restart_hook peer_e2e; do
  tests+=(--test "$t")
done

exec cargo nextest run --config-file scripts/ci/nextest.toml --locked --no-fail-fast \
  -p zeronium-harness -p zeronium-engine -p zeronium-peer -p zeronium-sync -p zeronium-update -p zeronium-doc -p zeronium-preview \
  -p zeronium-mcp -p zeronium-proto -p zeronium-rpc -p zeronium-orb -p zeronium-voice-session -p zeronium-voice-media \
  -p zeronium-cli -p zeronium-launch -p zeronium-notify -p zeronium-voice \
  --features zeronium-harness/native-fixture \
  --lib --bins "${tests[@]}" \
  -E 'not ((package(zeronium-proto) & not test(voice)) | (package(zeronium-rpc) & kind(lib)))' "$@"

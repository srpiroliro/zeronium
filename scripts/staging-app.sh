#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
unset ZERONIUM_APP ZERONIUM_ORIGIN ZERONIUM_MANAGED_ENGINE ZERONIUM_DATA_DIR ZERONIUM_IPC_PORT \
  ZERONIUM_EDGE_URL ZERONIUM_WORKOS_CLIENT_ID ZERONIUM_CALLBACK_PORT ZERONIUM_IPC_TOKEN ZERONIUM_IPC_TOKEN_FILE

(cd "$ROOT" && LUAU_CXXFLAGS=-DNDEBUG cargo build --release -p zeronium --bin zeronium-engine)
cd "$ROOT/apps/zgx"
ZERONIUM_ZGX_ENGINE_BIN="$ROOT/target/release/zeronium-engine" exec cargo run --release -- "${@:-main}"

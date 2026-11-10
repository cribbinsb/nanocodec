#!/usr/bin/env bash
# Build the browser module (tools/web/build.sh) and run its VP9/AV2/VVC WASM
# smoke tests under node. Called by check.sh (every run, --quick included, so
# browser API changes cannot land unchecked) and by land.sh for a candidate
# that changes only web/. It builds with the gate profile (Cargo.toml: no
# fat LTO, so rebuilds are fast) unless WEB_PROFILE says otherwise, and
# web/pkg then holds that build: run tools/web/build.sh before serving or
# timing the browser module.
set -euo pipefail
cd "$(dirname "$0")/../.."
WEB_PROFILE=${WEB_PROFILE:-gate} BUILD_JOBS=${BUILD_JOBS:-8} tools/web/build.sh
node --no-warnings web/tests/vp9-wasm-smoke.mjs
node --no-warnings web/tests/av2-wasm-smoke.mjs
node --no-warnings web/tests/vvc-wasm-smoke.mjs

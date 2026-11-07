#!/usr/bin/env bash
# Build the real browser codec module. Generated output is not source-controlled.
set -euo pipefail
repo_root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
cd "$repo_root"
export PATH="$HOME/.cargo/bin:$PATH"
bindgen=${WASM_BINDGEN:-wasm-bindgen}
if ! command -v "$bindgen" >/dev/null 2>&1; then
  echo 'Install wasm-bindgen-cli 0.2.105, or set WASM_BINDGEN to its executable.' >&2
  echo 'cargo install wasm-bindgen-cli --version 0.2.105 --locked' >&2
  exit 1
fi
if [[ "$($bindgen --version)" != 'wasm-bindgen 0.2.105' ]]; then
  echo 'The browser crate requires wasm-bindgen-cli 0.2.105 (matching Cargo.lock).' >&2
  exit 1
fi
export RUSTFLAGS="${RUSTFLAGS:-} -C target-feature=+simd128 -C link-arg=-zstack-size=8388608"
cargo build --locked --release -p nc-web --target wasm32-unknown-unknown -j "${BUILD_JOBS:-2}"
target_root=${CARGO_TARGET_DIR:-$repo_root/target}
mkdir -p web/pkg
"$bindgen" "$target_root/wasm32-unknown-unknown/release/nc_web.wasm" --target web --out-dir web/pkg --out-name nc_web
printf 'Built web/pkg. Serve with: python3 -m http.server 8765 --bind 127.0.0.1 --directory web\n'

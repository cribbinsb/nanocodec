#!/usr/bin/env bash
# Repository checks: formatting, lints, tests, kernel bit-exactness, the WASM
# build, the crate layering rule and (full run only) the syntax-coverage
# stress test and the H.264 decoder conformance streams. Run before every commit:
#
#   tools/ci/check.sh            all checks
#   tools/ci/check.sh --quick    skip the WASM checkasm run, the syntax stress test and
#                                the H.264 conformance streams
#                                (the VP9/AV2/VVC browser-module smoke tests always run)
#
# Exits non-zero on the first failure.
set -euo pipefail

cd "$(dirname "$0")/../.."
export PATH="$HOME/.cargo/bin:$PATH"

quick=false
[[ "${1:-}" == "--quick" ]] && quick=true

step() { printf '\n== %s\n' "$*"; }

# Agents build into their own target directories (docs/PROCEDURES.md).
target_dir=${CARGO_TARGET_DIR:-target}

step "format"
cargo fmt --all --check

step "clippy (host)"
cargo clippy --workspace --all-targets -- -D warnings

step "tests"
cargo test --workspace --quiet

step "checkasm (host SIMD vs scalar)"
cargo run --release --quiet -p nc-checkasm

step "crate layering"
python3 tools/ci/check_layering.py

# Runs in --quick too (land.sh), so browser API changes cannot land unchecked.
step "browser module (VP9/AV2/VVC WASM smoke tests under node)"
BUILD_JOBS=${BUILD_JOBS:-8} tools/web/build.sh
node --no-warnings web/tests/vp9-wasm-smoke.mjs
node --no-warnings web/tests/av2-wasm-smoke.mjs
node --no-warnings web/tests/vvc-wasm-smoke.mjs

if ! $quick; then
    step "syntax stress (random legal decisions vs JM/HM/aomdec/dav1d/ffmpeg)"
    cargo build --release --quiet -p nc-cli
    NC_NANOCODEC_BIN="$target_dir/release" python3 tools/ci/syntax_stress.py --quick

    step "clippy + build (wasm32, SIMD128)"
    export RUSTFLAGS="-C target-feature=+simd128"
    cargo clippy --workspace --all-targets --target wasm32-wasip1 -- -D warnings
    cargo build --release --quiet -p nc-dsp --target wasm32-unknown-unknown
    cargo build --release --quiet -p nc-checkasm --target wasm32-wasip1
    unset RUSTFLAGS

    step "checkasm (SIMD128 under node)"
    node --no-warnings tools/ci/wasi-run.mjs "$target_dir"/wasm32-wasip1/release/nc-checkasm.wasm

    # The browser's second module: relaxed SIMD must match scalar exactly too.
    step "checkasm (SIMD128 + relaxed SIMD under node)"
    RUSTFLAGS="-C target-feature=+simd128,+relaxed-simd" CARGO_TARGET_DIR="$target_dir/relaxed-simd" \
        cargo build --release --quiet -p nc-checkasm --target wasm32-wasip1
    node --no-warnings tools/ci/wasi-run.mjs "$target_dir"/relaxed-simd/wasm32-wasip1/release/nc-checkasm.wasm

    step "clippy (aarch64 cross-check)"
    cargo clippy --workspace --all-targets --target aarch64-unknown-linux-gnu -- -D warnings

    step "H.264 decoder conformance (skipped without the downloaded streams)"
    tools/ci/h264_conformance.sh
fi

printf '\nall checks passed\n'

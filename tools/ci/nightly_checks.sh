#!/usr/bin/env bash
# The nightly verifier's checks (tools/dev/verify_schedule.py): the suites the hourly
# `land.sh --verify` leaves out, each run on its own (a failure never hides the rest),
# with one line per check in $OUT/summary (`NAME PASS|FAIL(status) SECONDS`) and its
# output in $OUT/NAME.log.
#
#   tools/ci/nightly_checks.sh x86   on the x86 build box (nc-remote), in a tree with
#                                    cargo: check.sh's full-only steps, host checkasm,
#                                    the official decoder suites (native and WASM, the
#                                    AOM Argon AV1 profile 0-2 sets natively; the
#                                    WASM ones also in Chromium, Firefox and WebKit), the
#                                    AV2 foreign streams, the real-use features, the C
#                                    API against the CLI (capi_check.sh), the
#                                    #[ignore]d tests that need external decoders or
#                                    corpora, the fuzz corpus replay, ISA identity
#   tools/ci/nightly_checks.sh arm   on a Graviton4 box (tools/dev/verify_arm.py), with
#                                    prebuilt binaries in $NC_ARM_BIN: checkasm NEON
#                                    (dotprod, I8MM) and SVE2, the landing conformance
#                                    streams coded on NEON/SVE2, ISA identity
#
# Missing inputs fail (a check that does not run must not pass). Exit status 1 when any
# check failed.
set -uo pipefail

cd "$(dirname "$0")/../.."
export PATH="$HOME/.cargo/bin:$PATH"
mode=${1:?usage: nightly_checks.sh x86|arm}
out=${OUT:-remote-out/nightly}
data=${NC_DATA_ROOT:-$HOME/nanocodec-data}
anchors=$data/anchors/$(uname -m)/bin
mkdir -p "$out"
: >"$out/summary"
failed=0

# `check NAME COMMAND...`: one check, its output in $out/NAME.log, its line in the summary.
check() {
    local name=$1 began=$SECONDS result=PASS
    shift
    printf '== %s\n' "$name"
    ("$@") >"$out/$name.log" 2>&1 || { result="FAIL($?)"; failed=1; }
    printf '%s %s %d\n' "$name" "$result" $((SECONDS - began)) | tee -a "$out/summary"
}

# The #[ignore]d tests nobody can run here: they need a VVdeC trace, a private fixture
# or an idle core (timing). Every other ignored test runs (VVC against VVdeC and ffmpeg,
# the official-corpus decoder tests).
UNRUNNABLE_IGNORED=(
    official_prepared_predictions official_general_predictions
    prepared_bdof_matches_reference prepared_dmvr_matches_reference
    prepared_prof_matches_reference decode_external_standard_fixture real_train_round_trip
    guarded_narrow_rows_native_screen ordinary_variance_native_screen
    compare_byte_stats_with_generic_kernel pricing_cost_probe
)
# Known open defects kept as ignored tests (docs/STATUS.md lists them): skipped here so the
# nightly stays readable; remove a name with its fix.
KNOWN_DEFECT_IGNORED=(
    a_faint_edge_moving_inside_a_cell_survives_the_early_test
)
# The fuzz corpora replayed (the last fuzzing round's and the kept regressions).
FUZZ_ROUND=$data/fuzz/round3-2026-11-23
FUZZ_REGRESSIONS=$data/fuzz/regressions
FUZZ_CODECS=(h264 hevc vvc av1 vp9 av2)
FUZZ_REPLAY_TIMEOUT=20m

ignored_tests() {
    local skips=()
    for name in "${UNRUNNABLE_IGNORED[@]}" "${KNOWN_DEFECT_IGNORED[@]}"; do skips+=(--skip "$name"); done
    NC_FFMPEG=$anchors/ffmpeg-decode NC_VVDEC=$anchors/vvdecapp \
        cargo test --workspace --profile gate-test --no-fail-fast -- --ignored "${skips[@]}"
}

fuzz_replay() {
    local codec status=0 inputs
    (cd fuzz/replay && cargo build --release --quiet) || return 1
    for codec in "${FUZZ_CODECS[@]}"; do
        inputs=()
        [[ -d $FUZZ_ROUND/$codec/corpus ]] && inputs+=("$FUZZ_ROUND/$codec/corpus")
        [[ -d $FUZZ_REGRESSIONS/$codec ]] && inputs+=("$FUZZ_REGRESSIONS/$codec")
        if ((${#inputs[@]} == 0)); then
            echo "FAILED $codec: no fuzz corpus under $FUZZ_ROUND or $FUZZ_REGRESSIONS"
            status=1
            continue
        fi
        echo "== $codec: ${inputs[*]}"
        python3 fuzz/replay/pack.py "${inputs[@]}" 2>/dev/null |
            timeout "$FUZZ_REPLAY_TIMEOUT" "${CARGO_TARGET_DIR:-fuzz/replay/target}/release/nc-fuzz-replay" "$codec" ||
            { echo "FAILED $codec"; status=1; }
    done
    return "$status"
}

# The source clips come from the PC with the box's data (tools/dev/nc_remote_data.py);
# the encoders are anchors there too. The record and the table go next to the log.
foreign_encoders() {
    local bin=$1
    python3 -I tools/ci/foreign_encoder_check.py --clips "$data/clips/foreign-encoders" \
        --bin "$bin" --jobs 16 --json "$out/foreign-encoders.json" \
        --markdown "$out/foreign-encoders.md"
}

x86_checks() {
    local bin=${CARGO_TARGET_DIR:-target}/release/nanocodec
    check build cargo build --release --quiet -p nanocodec-cli
    check check-full env NC_CHECK_STRICT=1 tools/ci/check.sh --full-only
    check checkasm-x86 cargo run --profile gate --quiet -p nc-checkasm -- --require avx2,avx512
    for suite in hevc av1 vp9 vvc; do
        check "conformance-$suite" env NANOCODEC="$bin" JOBS=8 "tools/ci/${suite}_conformance.sh"
    done
    # AOM Argon AV1, profiles 0 to 2 without the stress sets (tools/dev/av1_argon.py;
    # the fetch is incremental, about 2.3 GB on a fresh box), against aomdec: 123 s at
    # 24 jobs once fetched (2026-11-27; the stress sets, --stress, took 14 minutes more).
    check conformance-av1-argon bash -c 'python3 -I tools/dev/av1_argon.py "$1" --fetch &&
        python3 -I tools/dev/av1_argon.py "$1" --bin "$2" --aomdec "$3" --jobs 24 --json "$4"' \
        _ "$data/conformance/av1/argon" "$bin" "$anchors/aomdec" "$out/av1-argon.json"
    check av2-foreign env NC_AV2_FOREIGN="$data/work/av2-foreign" \
        cargo test -p nanocodec-cli --profile gate-test --test integration foreign_streams
    check foreign-encoders foreign_encoders "$bin"
    check wasm-conformance bash -c 'tools/web/build.sh && tools/ci/wasm_conformance.sh'
    # The module and the demo in Chromium, Firefox and WebKit (after wasm-conformance's build).
    check browser-engines bash -c 'PLAYWRIGHT_SKIP_VALIDATE_HOST_REQUIREMENTS=1 \
        python3 -m playwright install chromium chromium-headless-shell firefox webkit >/dev/null &&
        python3 tools/web/browser_engines.py all --jobs 16 --out "$1"' _ "$out/browser-engines"
    check realuse env NANOCODEC="$bin" tools/ci/realuse_conformance.sh
    check capi tools/ci/capi_check.sh
    check ignored-tests ignored_tests
    check fuzz-replay fuzz_replay
    check isa-identity-x86 tools/ci/isa_identity.sh "$bin" --local --clip-dir "$data/clips/main"
}

arm_checks() {
    local bin=${NC_ARM_BIN:?NC_ARM_BIN: the directory of the aarch64 nanocodec and nc-checkasm}
    check cpu-features bash -c 'for f in asimddp i8mm sve2; do
        grep -qw "$f" /proc/cpuinfo || { echo "this CPU lacks $f"; exit 1; }; done; echo "asimddp i8mm sve2"'
    check checkasm-arm "$bin/nc-checkasm" --require neon,sve2
    # NC_REMOTE_BOX: a rented box, where more than 8 workers are allowed.
    check landing-arm env NC_NANOCODEC_BIN="$bin" NC_VERIFIED_DIR="$out/no-verified-cache" NC_REMOTE_BOX=1 \
        python3 tools/ci/landing_conformance.py --workers "$(($(nproc) / 2))"
    check isa-identity-arm tools/ci/isa_identity.sh "$bin/nanocodec" --local \
        --clip-dir "$data/clips/main" --jobs "$(nproc)"
}

case $mode in
    x86) x86_checks ;;
    arm) arm_checks ;;
    *) echo "nightly_checks.sh: unknown mode $mode" >&2; exit 2 ;;
esac
exit "$failed"

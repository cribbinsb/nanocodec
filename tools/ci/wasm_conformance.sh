#!/usr/bin/env bash
# The official H.264, HEVC, VVC, AV1 and VP9 conformance corpora through the browser
# module, all three builds (web/pkg: SIMD128; web/pkg/relaxed: plus relaxed SIMD;
# web/pkg/scalar: no SIMD, for engines without it),
# under node, split into per-picture packets (IVF frames, or Annex-B access
# units) as the page's tools split them
# (tools/web/conformance-runner.mjs has the comparison). The native corpus runs
# (tools/ci/*_conformance.sh) cover the decoders themselves; this
# covers the browser entry point and the Annex-B splitter, where a one-packet-
# per-slice split once failed DELTAQP_B_SONY_3 (four slices per picture).
#
# Run after tools/web/build.sh. H.264 must pass the streams the native decoder
# must (tools/ci/h264_conformance_passing.txt), the others all. A corpus not fetched
# (tools/dev/conformance_fetch.py) fails the run (a suite that does not run must not pass). JOBS (default 8)
# sets the parallel decodes; extra arguments go to every runner (e.g. --only).
# JSON_DIR, when set, receives one result file per build and corpus
# (<build>-<codec>.json, the runner's --json).
set -euo pipefail
REPO=$(cd "$(dirname "$0")/../.." && pwd)
DATA=${NC_DATA_ROOT:-$HOME/nanocodec-data}/conformance
RUNNER=$REPO/tools/web/conformance-runner.mjs
SUITES=("h264 h264 h264_conformance.json --must-pass $REPO/tools/ci/h264_conformance_passing.txt"
        "hevc hevc-v1 hevc_conformance_v1.json"
        "vvc vvc-v1 vvc_conformance_v1.json"
        "av1 av1-libaom av1_conformance_libaom.json"
        "vp9 vp9-libvpx vp9_conformance_libvpx.json")
status=0
# Each corpus whole and intact first (conformance.py --check-corpus: every manifest
# stream with its SHA-256); a partial one is reported once and not decoded.
declare -A intact=()
for suite in "${SUITES[@]}"; do
    read -r codec name _ <<< "$suite"
    if python3 -I "$REPO/tools/ci/conformance.py" --suite "$name" --check-corpus \
            --streams "$DATA/$codec/streams"; then
        intact[$codec]=1
    else
        echo "FAILED $codec: ENVIRONMENT INCOMPLETE: corpus incomplete in $DATA/$codec/streams" >&2
        status=1
    fi
done
# The three builds side by side where the machine has twice their JOBS decodes in cores:
# one after another they took ~13 of the verifier's 19-minute browser step (2026-12-01).
PKGS=("$REPO/web/pkg" "$REPO/web/pkg/relaxed" "$REPO/web/pkg/scalar")
parallel=$(( $(nproc) >= 2 * ${#PKGS[@]} * ${JOBS:-8} ))
run_build() {  # run_build PKG: every intact corpus through one build
    local pkg=$1 suite codec manifest extra json build_status=0
    for suite in "${SUITES[@]}"; do
        read -r codec _ manifest extra <<< "$suite"
        [[ -n ${intact[$codec]:-} ]] || continue
        json=()
        if [[ -n ${JSON_DIR:-} ]]; then
            json=(--json "$JSON_DIR/$(basename "$pkg")-$codec.json")
        fi
        # shellcheck disable=SC2086  # $extra is a flag and its value
        node --no-warnings "$RUNNER" --pkg "$pkg" --codec "$codec" \
            --manifest "$REPO/tools/ci/$manifest" --streams "$DATA/$codec/streams" \
            --jobs "${JOBS:-8}" $extra "${json[@]}" "${RUNNER_ARGS[@]}" || build_status=1
    done
    return $build_status
}
RUNNER_ARGS=("$@")
logs=$(mktemp -d "${TMPDIR:-/tmp}/nanocodec-wasm-conformance-XXXXXX")
declare -a pids=()
for i in "${!PKGS[@]}"; do
    if ((parallel)); then
        run_build "${PKGS[$i]}" >"$logs/$i" 2>&1 &
        pids[$i]=$!
    else
        run_build "${PKGS[$i]}" >"$logs/$i" 2>&1 || status=1
    fi
done
for i in "${!PKGS[@]}"; do
    [[ -z ${pids[$i]:-} ]] || wait "${pids[$i]}" || status=1
    cat -- "$logs/$i"
    rm -- "$logs/$i"
done
rmdir -- "$logs"
exit $status

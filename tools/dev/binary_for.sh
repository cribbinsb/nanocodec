#!/usr/bin/env bash
# Print the directory holding a landed commit's ready CLI binary (`nanocodec`,
# the gate build; often `nc-checkasm` too), for NC_NANOCODEC_BIN:
#
#   tools/dev/binary_for.sh [--exact] COMMIT
#   tools/dev/binary_for.sh --screen COMMIT   # start its screen build now, return at once
#   NC_NANOCODEC_BIN=$(tools/dev/binary_for.sh 1da6bfbfb) python3 tools/dev/preset_identity.py ...
#
# From the landed-commit cache (~/nanocodec-data/charts/builds/<commit>/, filled by
# land.sh --verify), else a cached build with the same sources, else built on the
# remote build box. Never a local compile (tools/dev/build_cache.py). A commit
# that changed no build input (docs, Python) gets the build of the commit where the
# sources last changed, so its streams and anchors are shared; --exact: its own.
#
# --screen starts, detached on the build box, the x86_64 release build a timed screen
# (nceval.quick) of COMMIT will need (aws_cpu_ab.py prebuild --screen) and returns at
# once: start it the moment a candidate commit exists, so the screen finds it built.
set -euo pipefail
: "${1:?usage: binary_for.sh [--exact|--screen] COMMIT}"
if [[ $1 == --screen ]]; then
    : "${2:?usage: binary_for.sh --screen COMMIT}"
    log=${NC_DATA_ROOT:-$HOME/nanocodec-data}/run/prebuild.log
    mkdir -p "$(dirname "$log")"
    setsid nohup python3 "$(dirname "${BASH_SOURCE[0]}")/aws_cpu_ab.py" prebuild --screen "$2" \
        >>"$log" 2>&1 </dev/null &
    printf 'x86_64 release (screen) build of %s started in the background (%s)\n' "$2" "$log"
    exit 0
fi
exec python3 "$(dirname "${BASH_SOURCE[0]}")/build_cache.py" for "$@"

#!/usr/bin/env bash
# Unattended preset tuning (eval/nceval/tune_pool.py; docs/handoff/tuning.md):
# for each preset in turn, a sensitivity sweep of its candidate parameters,
# then two CPU-capped studies on the live ones (maximise J at x86 CPU <= +1 %,
# and at <= -10 %), each followed by its finalists' Jetson cost and
# single-point L3. One heavy job at a time, each in a MemoryMax scope.
#
#   tools/dev/tune_overnight.sh COMMIT [ROTATION [TRIALS]]
#
# COMMIT is built once (nceval.levels.build), so the binary, its presets and
# the Jetson build all match.
# Resumable: rerun the same command (same ROTATION) and every step continues
# where it stopped. Logs: $NC_DATA_ROOT/tuning/overnight-ROTATION.log.
set -euo pipefail
commit=$(git rev-parse "${1:?usage: tune_overnight.sh COMMIT [ROTATION [TRIALS]]}^{commit}")
rotation=${2:-$(date -u +%F)}
trials=${3:-150}
data=${NC_DATA_ROOT:-$HOME/nanocodec-data}
root=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
log=$data/tuning/overnight-$rotation.log
cd "$root/eval"
scoped() { systemd-run --user --scope -q -p MemoryMax=8G -p MemorySwapMax=0 "$@" >> "$log" 2>&1; }
# codec preset sensitivity-file k
for job in "av1 av1-fast av1-fast 0.6" "h264 default h264-default 0.1" \
           "hevc hevc-faster hevc-faster 0.6"; do
  read -r codec preset sens k <<< "$job"
  echo "== $preset: sensitivity ($(date -u +%T))" >> "$log"
  scoped python3 -m nceval.tune sensitivity --codec "$codec" --preset "$preset" \
    --binary "$commit" --space "tune_spaces/$sens-sensitivity.txt" --rotation "$rotation"
  space=$data/tuning/sens-$codec-$preset-$rotation/space.txt
  for cap in 1.01 0.90; do
    echo "== $preset: study at CPU <= $cap ($(date -u +%T))" >> "$log"
    scoped python3 -m nceval.tune search --study "$preset-cpu$cap-$rotation" --codec "$codec" \
      --preset "$preset" --binary "$commit" --space "$space" \
      --rotation "$rotation" --cpu-max "$cap" --k "$k" --trials "$trials" || true
  done
done
echo "== done ($(date -u +%T))" >> "$log"

#!/usr/bin/env bash
# Build the learned layer decision's held-out measurement binaries on the build box
# (tools/dev/layer_closed.py): one gate build per network table in DIR (fold0.rs ...
# fold4.rs, from eval/learned/layer_train.py --exclude-fold K), each put at OUT/foldK.
# Run inside the box's copy of the worktree (nc-remote run); the worktree's own table is
# restored afterwards.
#
#   tools/dev/layer_fold_builds.sh DIR OUT
set -euo pipefail
dir=$1 out=$2
table=crates/nc-encoder/src/layer_model_weights.rs
mkdir -p "$out"
cp "$table" "$out/orig.rs"
for k in 0 1 2 3 4; do
    cp "$dir/fold$k.rs" "$table"
    cargo build -q --profile gate -p nanocodec-cli
    cp target/gate/nanocodec "$out/fold$k"
done
cp "$out/orig.rs" "$table"

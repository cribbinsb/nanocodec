#!/usr/bin/env bash
# Land an agent's branch on variance-integration: the ONLY landing route
# (docs/PROCEDURES.md "Landing").
#
#   tools/dev/land.sh [branch]      run from the agent's own worktree
#
# Twice a branch rebased after it was built broke the integration branch (a
# red test, a commit that did not compile). This script therefore checks
# exactly the commit it lands:
#   1. rebase the branch onto the current integration branch, print its file
#      list against it, and refuse it if it undoes recent upstream changes
#      (tools/dev/land_guard.py: a stale tree, e.g. after `git reset --soft`);
#   2. run tools/ci/check.sh --quick and the eval pytest suite on that exact
#      commit, building into the agent's own target dir (CARGO_TARGET_DIR,
#      default ~/nanocodec-data/targets/<branch>);
#   3. fast-forward the integration worktree to that commit. If the
#      integration branch moved meanwhile, start again (MAX_ATTEMPTS).
#
# Environment: NC_LAND_TARGET (integration branch, default
# variance-integration), NC_INTEGRATION_TREE (its worktree, default
# ~/nanocodec-data/worktrees/variance-integration).
set -euo pipefail

MAX_ATTEMPTS=5
target=${NC_LAND_TARGET:-variance-integration}
integration=${NC_INTEGRATION_TREE:-$HOME/nanocodec-data/worktrees/variance-integration}
branch=${1:-$(git rev-parse --abbrev-ref HEAD)}
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$HOME/nanocodec-data/targets/$branch}

die() { printf 'land: %s\n' "$*" >&2; exit 1; }

[[ "$(git rev-parse --abbrev-ref HEAD)" == "$branch" ]] ||
    die "check out $branch in this worktree first (never land another tree's branch)"
[[ -z "$(git status --porcelain --untracked-files=no)" ]] ||
    die "uncommitted changes: commit or drop them first"
[[ "$(git -C "$integration" rev-parse --abbrev-ref HEAD)" == "$target" ]] ||
    die "$integration is not on $target"

root=$(git rev-parse --show-toplevel)
for attempt in $(seq 1 "$MAX_ATTEMPTS"); do
    base=$(git rev-parse "$target")
    printf '\n== land %s (attempt %d): rebase onto %s %s\n' "$branch" "$attempt" "$target" "${base:0:9}"
    git rebase --quiet "$target" || die "rebase conflict: resolve it, then run land.sh again"
    tested=$(git rev-parse HEAD)

    # A stale tree (e.g. squashed with `git reset --soft`) silently reverts
    # others' work while every check passes (2fae95f): refuse it by content.
    python3 "$root/tools/dev/land_guard.py" "$target" ||
        die "the candidate reverts upstream work (listed above): not landed"

    printf '== checks on %s (CARGO_TARGET_DIR=%s)\n' "${tested:0:9}" "$CARGO_TARGET_DIR"
    nice -n 19 "$root/tools/ci/check.sh" --quick || die "checks failed on ${tested:0:9}: not landed"
    (cd "$root/eval" && nice -n 19 python3 -m pytest -q tests) ||
        die "eval tests failed on ${tested:0:9}: not landed"

    if [[ "$(git rev-parse "$target")" != "$base" ]]; then
        printf '== %s moved during the checks; rebasing again\n' "$target"
        continue
    fi
    if git -C "$integration" merge --ff-only --quiet "$tested"; then
        printf '== landed %s on %s\n' "$(git log --oneline -1 "$tested")" "$target"
        exit 0
    fi
    printf '== fast-forward refused (%s moved); rebasing again\n' "$target"
done
die "$target kept moving: gave up after $MAX_ATTEMPTS attempts"

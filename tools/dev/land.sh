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
#      integration branch moved meanwhile, rebase again (MAX_ATTEMPTS). When
#      the commits that arrived since the last full checks touch none of the
#      candidate's files, a clean rebase only needs `cargo check --workspace`
#      before the fast-forward (both sides were fully checked on their own);
#      any overlap re-runs the full checks.
#
# Environment: NC_LAND_TARGET (integration branch, default
# variance-integration), NC_INTEGRATION_TREE (its worktree, default
# ~/nanocodec-data/worktrees/variance-integration).
set -euo pipefail

MAX_ATTEMPTS=10
target=${NC_LAND_TARGET:-variance-integration}
integration=${NC_INTEGRATION_TREE:-$HOME/nanocodec-data/worktrees/variance-integration}
branch=${1:-$(git rev-parse --abbrev-ref HEAD)}
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$HOME/nanocodec-data/targets/$branch}
export PATH="$HOME/.cargo/bin:$PATH"

die() { printf 'land: %s\n' "$*" >&2; exit 1; }

[[ "$(git rev-parse --abbrev-ref HEAD)" == "$branch" ]] ||
    die "check out $branch in this worktree first (never land another tree's branch)"
[[ -z "$(git status --porcelain --untracked-files=no)" ]] ||
    die "uncommitted changes: commit or drop them first"
[[ "$(git -C "$integration" rev-parse --abbrev-ref HEAD)" == "$target" ]] ||
    die "$integration is not on $target"

root=$(git rev-parse --show-toplevel)

# Whether integration commits between $1 and $2 touch any file the candidate
# (HEAD, on top of $2) changes.
overlaps() {
    local arrived mine
    arrived=$(git diff --name-only "$1" "$2" | LC_ALL=C sort -u)
    mine=$(git diff --name-only "$2" HEAD | LC_ALL=C sort -u)
    [[ -n "$(LC_ALL=C comm -12 <(printf '%s\n' "$arrived") <(printf '%s\n' "$mine") | sed '/^$/d')" ]]
}

checked_base=""  # the integration commit the last full checks ran on top of
for attempt in $(seq 1 "$MAX_ATTEMPTS"); do
    base=$(git rev-parse "$target")
    printf '\n== land %s (attempt %d): rebase onto %s %s\n' "$branch" "$attempt" "$target" "${base:0:9}"
    git rebase --quiet "$target" || die "rebase conflict: resolve it, then run land.sh again"
    tested=$(git rev-parse HEAD)

    # A stale tree (e.g. squashed with `git reset --soft`) silently reverts
    # others' work while every check passes (2fae95f): refuse it by content.
    python3 "$root/tools/dev/land_guard.py" "$target" ||
        die "the candidate reverts upstream work (listed above): not landed"

    if [[ -n "$checked_base" ]] && ! overlaps "$checked_base" "$base"; then
        printf '== %s moved only in files the candidate does not touch: build check only\n' "$target"
        cargo check --workspace --quiet || die "cargo check failed on ${tested:0:9}: not landed"
    else
        printf '== checks on %s (CARGO_TARGET_DIR=%s)\n' "${tested:0:9}" "$CARGO_TARGET_DIR"
        "$root/tools/ci/check.sh" --quick || die "checks failed on ${tested:0:9}: not landed"
        (cd "$root/eval" && python3 -m pytest -q tests) ||
            die "eval tests failed on ${tested:0:9}: not landed"
        checked_base=$base
    fi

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

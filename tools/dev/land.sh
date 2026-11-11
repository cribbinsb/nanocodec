#!/usr/bin/env bash
# Land an agent's branch on variance-integration: the ONLY landing route
# (docs/PROCEDURES.md "Landing").
#
#   tools/dev/land.sh [branch]      run from the agent's own worktree
#
# Twice a branch rebased after it was built broke the integration branch (a
# red test, a commit that did not compile). This script therefore checks
# exactly the commit it lands:
#   1. take the landing lock (one lander at a time, machine-wide), rebase the
#      branch onto the current integration branch, print its file list
#      against it, and refuse it if it undoes recent upstream changes
#      (tools/dev/land_guard.py: a stale tree, e.g. after `git reset --soft`);
#   2. check out that exact commit in the lander worktree and run the checks
#      its changed paths need there (tools/dev/land_scope.py classifies them;
#      the table is in docs/PROCEDURES.md "Landing"): tools/ci/check.sh
#      --quick, limited to the changed crates and their dependents, for Rust;
#      the eval pytest suite for eval/ and presets/; cheap link, parse and
#      syntax checks for docs and scripts; the full gate for build or gate
#      files and anything unclassified; and, for any change that can alter a
#      stream, the landing conformance check (tools/ci/landing_conformance.py:
#      every shipped preset's streams, bit-exact in the standard decoders and
#      ours; evaluation never decodes, so this is where conformance is proved);
#   3. fast-forward the integration worktree to that commit. If the
#      integration branch moved anyway (a landing outside this script),
#      rebase again (MAX_ATTEMPTS). When the commits that arrived since the
#      last full checks touch none of the candidate's files, a clean rebase
#      only needs `cargo check --workspace` before the fast-forward (both
#      sides were fully checked on their own); any overlap re-runs the full
#      checks.
#
# Why one lander worktree and one target dir: the checks build the candidate
# in three profiles (clippy, tests, the gate-profile browser module). In an
# agent's own target dir, keyed by branch, every new branch started cold and
# every older one was hours behind integration: 3-10 min per landing, where
# the same checks on a warm target take 30-60 s (2026-11-11, nc-h264 one-line
# change: cold 2.8 min at -j4, warm 30 s). The lander tree always sits on the
# last landed commit, so each landing rebuilds only its own diff. The lock
# serialises landers, which also ends the "integration moved during the
# checks" re-runs; a waiting lander waits for one warm landing.
#
# Environment: NC_LAND_TARGET (integration branch, default
# variance-integration), NC_INTEGRATION_TREE (its worktree, default
# ~/nanocodec-data/worktrees/variance-integration), NC_LANDER_TREE (the
# lander worktree, created on first use; owned by this script, never edit it;
# default ~/nanocodec-data/worktrees/lander), NC_LAND_TARGET_DIR (its cargo
# target dir, default ~/nanocodec-data/targets/lander), NC_LAND_LOCK (default
# ~/nanocodec-data/run/land.lock), NC_LAND_FULL=1 (run the full gate whatever
# changed), CARGO_BUILD_JOBS (default 8: warm landings are short bursts),
# NC_LAND_PYTEST_WORKERS (eval pytest workers, default the same as the build
# jobs).
set -euo pipefail

MAX_ATTEMPTS=10
data_root=${NC_DATA_ROOT:-$HOME/nanocodec-data}
target=${NC_LAND_TARGET:-variance-integration}
integration=${NC_INTEGRATION_TREE:-$data_root/worktrees/variance-integration}
lander=${NC_LANDER_TREE:-$data_root/worktrees/lander}
lock=${NC_LAND_LOCK:-$data_root/run/land.lock}
branch=${1:-$(git rev-parse --abbrev-ref HEAD)}
# Agents' own CARGO_TARGET_DIR is deliberately ignored: the warm lander
# target is the point.
export CARGO_TARGET_DIR=${NC_LAND_TARGET_DIR:-$data_root/targets/lander}
export PATH="$HOME/.cargo/bin:$PATH"

DEFAULT_BUILD_JOBS=8  # the per-agent cap (CLAUDE.md "Working in parallel")
export CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-$DEFAULT_BUILD_JOBS}
export BUILD_JOBS=${BUILD_JOBS:-$CARGO_BUILD_JOBS}
pytest_workers=${NC_LAND_PYTEST_WORKERS:-$CARGO_BUILD_JOBS}
pytest_parallel=(-n "$pytest_workers")
python3 -c 'import xdist' 2>/dev/null || pytest_parallel=()  # serial without pytest-xdist

die() { printf 'land: %s\n' "$*" >&2; exit 1; }

[[ "$(git rev-parse --abbrev-ref HEAD)" == "$branch" ]] ||
    die "check out $branch in this worktree first (never land another tree's branch)"
[[ -z "$(git status --porcelain --untracked-files=no)" ]] ||
    die "uncommitted changes: commit or drop them first"
[[ "$(git -C "$integration" rev-parse --abbrev-ref HEAD)" == "$target" ]] ||
    die "$integration is not on $target"

# One lander at a time. flock(1) releases the lock when this script exits,
# however it exits, so a crashed lander never blocks the next one.
mkdir -p "$(dirname "$lock")"
exec 9>>"$lock"
if ! flock -n 9; then
    printf '== waiting for the landing lock (held by: %s)\n' "$(cat "$lock.holder" 2>/dev/null || echo unknown)"
    flock 9
fi
printf '%s (pid %d, since %s)\n' "$branch" $$ "$(date +%H:%M:%S)" >"$lock.holder"

if [[ ! -e "$lander/.git" ]]; then
    printf '== creating the lander worktree %s (its first landing builds cold)\n' "$lander"
    git worktree add --quiet --detach "$lander" "$target"
fi

# Whether integration commits between $1 and $2 touch any file the candidate
# (HEAD, on top of $2) changes.
overlaps() {
    local arrived mine
    arrived=$(git diff --name-only "$1" "$2" | LC_ALL=C sort -u)
    mine=$(git diff --name-only "$2" HEAD | LC_ALL=C sort -u)
    [[ -n "$(LC_ALL=C comm -12 <(printf '%s\n' "$arrived") <(printf '%s\n' "$mine") | sed '/^$/d')" ]]
}

# The checks the plan in $1 (land_scope.py output) asks for, on the lander
# worktree's HEAD (run from inside it).
run_checks() {
    local -A plan=()
    local key values root=$lander
    while read -r key values; do plan[$key]=$values; done <<<"$1"
    if [[ "${NC_LAND_FULL:-0}" == 1 ]]; then plan[rust]=all plan[eval]=1 plan[web]=1 plan[conformance]=1; fi

    [[ -z "${plan[docs]}" ]] || { printf '== docs: links and parses\n'; python3 "$root/tools/dev/check_docs.py" ${plan[docs]}; } || return 1
    [[ -z "${plan[python]}" ]] || { printf '== python: byte-compile\n'; python3 -m py_compile ${plan[python]}; } || return 1
    if [[ -n "${plan[shell]}" ]]; then
        printf '== shell: bash -n\n'
        for file in ${plan[shell]}; do bash -n "$file" || return 1; done
    fi
    if [[ -n "${plan[toml]}" ]]; then
        printf '== toml: parse\n'
        python3 -c 'import sys, tomllib; [tomllib.load(open(f, "rb")) for f in sys.argv[1:]]' ${plan[toml]} || return 1
    fi
    [[ -z "${plan[fuzz]}" ]] || { printf '== fuzz: rustfmt --check\n'; rustfmt --check --edition 2024 ${plan[fuzz]}; } || return 1

    # check.sh runs the browser module itself when its selection includes nc-web.
    case ${plan[rust]} in
        none) ;;
        all) "$root/tools/ci/check.sh" --quick || return 1 ;;
        *) "$root/tools/ci/check.sh" --quick --crates "${plan[rust]}" || return 1 ;;
    esac
    if [[ "${plan[web]}" == 1 && "${plan[rust]}" != all && " ${plan[rust]} " != *" nc-web "* ]]; then
        printf '== browser module and product smoke (web/ changed)\n'
        "$root/tools/ci/browser_smoke.sh" || return 1
    fi
    if [[ "${plan[conformance]}" == 1 ]]; then
        # The gate profile: release code generation, incremental, no LTO (same streams).
        printf '== landing conformance (every shipped preset vs the standard decoders and ours)\n'
        cargo build --profile gate --quiet -p nc-cli || return 1
        NC_NANOCODEC_BIN="$CARGO_TARGET_DIR/gate" python3 "$root/tools/ci/landing_conformance.py" || return 1
    fi
    if [[ "${plan[eval]}" == 1 ]]; then
        printf '== eval tests (%s)\n' "${pytest_parallel[*]:-serial}"
        (cd "$root/eval" && python3 -m pytest -q -p no:cacheprovider "${pytest_parallel[@]}" tests) || return 1
    fi
}

checked_base=""  # the integration commit the last full checks ran on top of
for attempt in $(seq 1 "$MAX_ATTEMPTS"); do
    base=$(git rev-parse "$target")
    printf '\n== land %s (attempt %d): rebase onto %s %s\n' "$branch" "$attempt" "$target" "${base:0:9}"
    git rebase --quiet "$target" || die "rebase conflict: resolve it, then run land.sh again"
    tested=$(git rev-parse HEAD)

    # A stale tree (e.g. squashed with `git reset --soft`) silently reverts
    # others' work while every check passes (2fae95f): refuse it by content.
    python3 "$(git rev-parse --show-toplevel)/tools/dev/land_guard.py" "$target" ||
        die "the candidate reverts upstream work (listed above): not landed"

    # The lander tree is this script's: --force discards anything left in it.
    git -C "$lander" checkout --quiet --force --detach "$tested"
    printf '== changed paths by class (tools/dev/land_scope.py)\n'
    scope=$(cd "$lander" && python3 tools/dev/land_scope.py "$base") || die "land_scope.py failed"
    if [[ -n "$checked_base" ]] && ! overlaps "$checked_base" "$base"; then
        printf '== %s moved only in files the candidate does not touch: build check only\n' "$target"
        if ! grep -qx 'rust none' <<<"$scope"; then
            (cd "$lander" && cargo check --workspace --quiet) || die "cargo check failed on ${tested:0:9}: not landed"
        fi
    else
        printf '== checks on %s in %s (CARGO_TARGET_DIR=%s, %s jobs)\n' \
            "${tested:0:9}" "$lander" "$CARGO_TARGET_DIR" "$CARGO_BUILD_JOBS"
        (cd "$lander" && run_checks "$scope") || die "checks failed on ${tested:0:9}: not landed"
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

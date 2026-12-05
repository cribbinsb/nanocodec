#!/usr/bin/env bash
# Land an agent's branch on main: the ONLY landing route
# (docs/PROCEDURES.md "Landing").
#
#   ~/stuff/cribbinsb/nanocodec/tools/dev/land.sh [branch]
#                                  run from the agent's own worktree, on that branch (any
#                                  copy runs the target's own: run_target_lander)
#   tools/dev/land.sh --owner-override REASON [branch]
#                                  the owner's bypass of the review rule (logged)
#   tools/dev/land.sh --verify [streams|tests]
#                                  the post-landing checks (the coordinator runs
#                                  them; verify_target below)
#
# Land first, verify beside (owner, 2026-11-13). There is no landing lock, no
# queue and no train (owner, 2026-11-15: on that day the queue cost agents
# ~21 h, median 7 min and worst 47 min a landing, behind other landers' checks):
#   1. rebase the branch onto the integration head in the agent's own tree;
#   2. the pre-land checks, in that tree and the shared landing target dir
#      (below), only what cannot wait (about 90 s): `cargo check --profile gate` of the
#      crates the diff touches and every crate depending on them, the unit
#      tests (`--lib --bins`) of the touched crates, in the gate profile,
#      byte-compile of touched Python and `bash -n` of touched shell scripts;
#   3. compare-and-swap the integration ref onto the candidate
#      (`git update-ref NEW OLD`: atomic, it fails if anyone landed meanwhile).
#      If the head moved, rebase again and retry; the checks re-run only when
#      the commits that arrived touch a file the candidate changes.
# Everything else (workspace-wide fmt and clippy, workspace tests, checkasm, the browser module,
# the eval suite, landing conformance) runs in `land.sh --verify`. Only a
# real stream mismatch there reverts a landing; other failures are fixed
# forward.
#
# The review guard (owner, 2026-12-04: every commit is reviewed by Astra) refuses a candidate
# without the designated reviewer's LAND for its exact content (tools/dev/review_record.py:
# every commit's diff byte for byte, the report's own verdict and hash); `--owner-override
# REASON` is the owner's bypass, confirmed at a terminal and logged, never an agent's.
# The benchmark evidence guard (tools/dev/land_benchmark_evidence.py) refuses a change that can
# alter streams without a recorded, passing paired curve check on the benchmark history clips
# for each codec it touches; the same override bypasses it (logged).
#
# The revert guard (tools/dev/land_guard.py) refuses a candidate that puts back the
# old text of recently landed commits (a stale tree after `git reset --soft` onto a
# moved integration head), naming the commits and files and the fix; a deliberate revert
# carries `Reverts: SHA` in its message before the review (`land.sh --reverts SHA` checks it).
#
# The integration worktree (the one with main checked out, normally the shared
# checkout) is not needed
# to land; after a landing it is moved to the new head when it was clean at an
# older commit (a stale index otherwise failed every later fast-forward).
#
# The pre-land cargo calls share LAND_SLOTS warm target dirs, LAND_TARGET_NAME-N under
# ~/nanocodec-data/targets, each taken by one lander at a time (a flock; a waiter takes
# whichever frees first), at most LAND_BUILD_JOBS jobs, each cargo
# call in a scope of LAND_MEM_MAX (throttled from LAND_MEM_HIGH). 2026-11-27:
# landers checking from their own cold target dirs, several at once at 4-6.6 GB
# of rustc each, ran the PC out of memory.
#
# NC_LAND_MODE=full runs every check (as the verifier does) in the agent's
# own tree before landing, for a change considered risky.
#
# The whole script is one function, read before it runs: rebasing the
# agent's worktree can rewrite this file mid-run.
#
# Environment: NC_LAND_TARGET (integration branch, default main),
# NC_INTEGRATION_TREE (its worktree, default the worktree that has it checked
# out), NC_LAND_CHECK_BUDGET (seconds the pre-land checks should take, default
# 90: over it they warn), CARGO_BUILD_JOBS (the verifier's; default 8).
set -euo pipefail

MAX_ATTEMPTS=20
DEFAULT_BUILD_JOBS=8  # the per-agent cap (CLAUDE.md "Working in parallel")
#: The pre-land checks' shared target dir (under targets/), jobs and memory (header).
LAND_TARGET_NAME=land-tree
LAND_SLOTS=2
LAND_BUILD_JOBS=8
# nc-dsp's test build needs about 8-10 GB; at 8G/7G it crawled in reclaim (14+ min per lander,
# 2026-11-27). Landers run one at a time, so 15G stays well inside the PC's 60 GB.
LAND_MEM_MAX=15G
LAND_MEM_HIGH=13G
DEFAULT_CHECK_BUDGET=90
DEFAULT_PYTEST_WORKERS=4
#: Seconds any one eval test may take (pytest-timeout), and the whole eval step without it.
PYTEST_TEST_TIMEOUT=120
PYTEST_STEP_TIMEOUT=15m
#: Seconds the revert guard may take (git blame of the touched files).
GUARD_TIMEOUT=${NC_LAND_GUARD_TIMEOUT:-60}
#: Seconds between a waiting lander's tries for a free shared target slot.
SLOT_POLL_SECONDS=2
#: Seconds a lander waits to resync the integration worktree (a few git calls).
SYNC_LOCK_TIMEOUT=30
#: First-parent commits searched for the one a stale integration index matches.
STALE_SEARCH_DEPTH=200
#: Lines of a failed verify log printed.
FAILURE_TAIL=60
#: The streams part's status when every stream decodes bit-exactly but a realuse
#: expectation failed (tools/ci/realuse_conformance.sh EXPECTATIONS_STATUS): fixed
#: forward, never reverted (coordinator, 2026-12-05: only a stream mismatch reverts).
REALUSE_EXPECTATIONS_STATUS=3
#: The streams worker's verdict line for that status (conformance_check, streams_verdict_is).
STREAMS_VERDICT="== streams verdict:"
#: Days check logs are kept.
LOG_DAYS=3

#: Exported as NC_LAND_LANDER: the landing guards refuse a land.sh without it (a pre-gate
#: copy; tools/dev/land_lander.py, whose LANDER_TOKEN this equals).
LANDER_TOKEN=review-gate-1

main() {
    [[ "${1:-}" == --verify || "${1:-}" == --run-part ]] || run_target_lander "$@"
    export NC_LAND_LANDER=$LANDER_TOKEN
    data_root=${NC_DATA_ROOT:-$HOME/nanocodec-data}
    # this tree (its eval package: nceval.heartbeat); the build box's copy has no git
    repo_root=$(git rev-parse --show-toplevel 2>/dev/null || pwd)
    mode=${NC_LAND_MODE:-fast}
    target=${NC_LAND_TARGET:-main}
    logs=$data_root/run/land-logs
    export PATH="$HOME/.cargo/bin:$PATH"
    cargo_shim
    export CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-$DEFAULT_BUILD_JOBS}
    export BUILD_JOBS=${BUILD_JOBS:-$CARGO_BUILD_JOBS}
    pytest_parallel=(-n "${NC_LAND_PYTEST_WORKERS:-$DEFAULT_PYTEST_WORKERS}")
    python3 -c 'import xdist' 2>/dev/null || pytest_parallel=()  # serial without pytest-xdist
    # A hung test fails loudly instead of stalling the verifier (2026-12-03: one waited 52 min).
    pytest_timeout=(--timeout "$PYTEST_TEST_TIMEOUT")
    python3 -c 'import pytest_timeout' 2>/dev/null || pytest_timeout=()
    mkdir -p "$logs"
    prune_logs
    if [[ "${1:-}" == --verify ]]; then verify_target "${2:-}"; exit $?; fi
    if [[ "${1:-}" == --run-part ]]; then run_part_here "${2:-}"; exit $?; fi
    integration=${NC_INTEGRATION_TREE:-$(git worktree list --porcelain |
        awk -v branch="branch refs/heads/$target" '/^worktree /{tree=substr($0, 10)} $0 == branch {print tree}')}

    local reverts=()  # `--reverts SHA`: a deliberate revert of SHA (repeatable)
    override=""  # `--owner-override REASON`: the owner's bypass of the review guard
    while [[ "${1:-}" == --reverts || "${1:-}" == --owner-override ]]; do
        [[ -n "${2:-}" ]] || die "$1 needs a value"
        if [[ "$1" == --reverts ]]; then reverts+=("$2"); else override=$2; fi
        shift 2
    done
    branch=$(git rev-parse --abbrev-ref HEAD)
    [[ $# -eq 0 || "$1" == "$branch" ]] ||
        die "check out $1 in this worktree first (never land another tree's branch)"
    [[ -z "$(git status --porcelain --untracked-files=no)" ]] ||
        die "uncommitted changes: commit or drop them first"
    export CARGO_TARGET_DIR=$data_root/targets/$LAND_TARGET_NAME CARGO_BUILD_JOBS=$LAND_BUILD_JOBS \
        NC_BUILD_MEM=$LAND_MEM_MAX NC_BUILD_MEM_HIGH=$LAND_MEM_HIGH
    local sha
    # Named in the message, the revert guard lets that revert pass. The message is part of the
    # reviewed identity (review_record.py), so the trailer is added before the review, never
    # here after it.
    for sha in "${reverts[@]}"; do
        names_revert "$sha" ||
            die "--reverts $sha: the message has no 'Reverts: $sha'; add it before the review" \
                "(git commit --amend --trailer 'Reverts: $sha'): the message is reviewed too"
    done
    generated_record=$data_root/run/land-generated/${branch//\//%}
    generated=""  # the regeneration commit this lander made (regenerate_site), by its sha
    [[ -f "$generated_record" ]] && generated=$(<"$generated_record")

    local began=$SECONDS base checked_base="" attempt candidate final
    for attempt in $(seq 1 "$MAX_ATTEMPTS"); do
        base=$(git rev-parse "refs/heads/$target")
        drop_site_commit
        git rebase --quiet "$base" || { git rebase --abort 2>/dev/null || true
            die "rebase conflict with $target: rebase, resolve it, then run land.sh again"; }
        candidate=$(git rev-parse HEAD)
        if [[ "$candidate" == "$base" ]]; then
            printf '== nothing to land: %s is already on %s\n' "$branch" "$target"
            exit 0
        fi
        review_guard "$base" "$candidate"  # fail fast, before the checks
        evidence_guard "$base" "$candidate"
        regenerate_site "$base"
        # the one commit every later step judges and the swap lands: the candidate, or the
        # regeneration commit this lander just made on it
        final=$(git rev-parse HEAD)
        [[ "$final" == "${generated:-$candidate}" ]] &&
            [[ -z "$generated" || "$(git rev-parse "$generated^")" == "$candidate" ]] ||
            die "HEAD moved to ${final:0:9} while landing ${candidate:0:9}: run land.sh again"
        if [[ -z "$checked_base" ]]; then
            printf '== land %s on %s %s\n' "$branch" "$target" "${base:0:9}"
            revert_guard "$base"
            train_guard "$base"
            priced_guard "$base"
            pre_land_checks "$base"
        elif touches_same_files "$checked_base" "$base"; then
            printf '== %s moved in files %s changes: checking again\n' "$target" "$branch"
            pre_land_checks "$base"
        fi
        checked_base=$base
        [[ "$(git rev-parse HEAD)" == "$final" ]] ||
            die "HEAD moved from ${final:0:9} during the checks: run land.sh again"
        review_guard "$base" "$final" final  # the literal commit the swap lands
        evidence_guard "$base" "$final" final
        if git update-ref -m "land.sh: $branch" "refs/heads/$target" "$final" "$base" 2>/dev/null; then
            rm -f -- "$generated_record"
            printf '== landed %s on %s in %ds (verify beside: land.sh --verify)\n' \
                "$(git log --oneline -1 "$final")" "$target" $((SECONDS - began))
            conditions_notice "$base" "$final"
            sync_integration_tree
            prebuild_stream_build "$base" "$final"
            exit 0
        fi
        printf '== %s moved (attempt %d): rebasing again\n' "$target" "$attempt"
    done
    die "$target kept moving: gave up after $MAX_ATTEMPTS attempts"
}

# A landing that changes the build: its aarch64 gate build and its x86_64 release build are
# made now, in the background on the build box (aws_cpu_ab.py prebuild), not by the first
# screen that needs them. The aarch64 gate build is what GPU-scored screens' encode rounds
# code with on Graviton (aws_measure.arm_reason: they waited 3-6 min for it, 2026-11-28);
# the x86_64 release build is the base a timed screen (nceval.quick on c8i, the local
# screen) times (5-7 min each, 2026-12-04). Detached: landing never waits for either.
prebuild_stream_build() {  # prebuild_stream_build BASE LANDED
    git diff --quiet "$1" "$2" -- $(python3 -c 'import sys; sys.path.insert(0, "tools/dev")
import chart_refresh; print(" ".join(chart_refresh.BUILD_INPUTS))') && return 0
    mkdir -p "$data_root/run"
    setsid nohup python3 tools/dev/aws_cpu_ab.py prebuild "$2" \
        >>"$data_root/run/prebuild.log" 2>&1 </dev/null &
    setsid nohup python3 tools/dev/aws_cpu_ab.py prebuild --screen "$2" \
        >>"$data_root/run/prebuild.log" 2>&1 </dev/null &
    printf '== aarch64 gate and x86_64 release builds of %s started in the background (%s)\n' \
        "${2:0:9}" "$data_root/run/prebuild.log"
}

# Our benchmark conditions changed (the lock moved): every dev baseline point is stale.
# Re-encode them once, centrally, now, instead of the next screen paying mid-task (owner,
# 2026-11-25; tools/dev/rebaseline.py).
conditions_notice() {  # conditions_notice BASE LANDED
    if ! git diff --quiet "$1" "$2" -- eval/tests/test_conditions_lock.py; then
        printf '\n!!! this landing changes our locked benchmark conditions\n'
        printf '!!! run NOW: systemd-run --user --scope -p MemoryMax=2G python3 tools/dev/rebaseline.py\n'
        printf '!!! (re-encodes every dev baseline point once; until then every screen re-encodes them)\n\n'
    fi
    # a failed or missing rebaseline is never silent (nceval.baseline_state)
    (cd eval && python3 -c 'from nceval import baseline_state as b; n = b.notice(); n and print(n)') ||
        true
}

# Put a `cargo` on PATH that runs every cargo call through
# tools/dev/cargo-capped.sh, memory-capped. The reserved slot: a lander never
# waits behind other agents' builds for the shared slots.
cargo_shim() {
    shim_dir=$(mktemp -d "${TMPDIR:-/tmp}/nanocodec-land-XXXXXX")
    trap 'rm -rf -- "$shim_dir"' EXIT
    ln -s "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/cargo-capped.sh" "$shim_dir/cargo"
    export PATH="$shim_dir:$PATH" NC_BUILD_RESERVED=1
}

die() { printf 'land: %s\n' "$*" >&2; exit 1; }

# Every landing runs the TARGET's land.sh, whichever copy was started (external review
# 2026-12-04, 4th: a worktree's old copy keeps running the functions it loaded even after its
# rebase rewrites the file, so a branch opened before the review gate landed without one).
# The target is resolved once to a commit; its land.sh is read from that commit once, into a
# file this process makes and removes, and compared there (5th review: `git show | grep -q`
# under pipefail failed whenever git took SIGPIPE, and the lander then ran its own copy).
# Equal to this copy: carry on (so the target's copy, run below, recognises itself by content,
# not by an inherited flag). Read but older than this mechanism (the landing that installs
# it): carry on with this copy. Otherwise run it, with that commit's cargo-capped.sh beside
# it, in this worktree as a child, and exit with its status. Any git read error is fatal. A
# pre-gate copy never gets here: the landing guards refuse it (land_lander.py).
run_target_lander() {
    local target=${NC_LAND_TARGET:-main} sha entry status=0
    sha=$(git rev-parse --verify --quiet "refs/heads/$target^{commit}") ||
        die "cannot resolve the target $target"
    entry=$(git ls-tree "$sha" -- tools/dev/land.sh) || die "cannot read $target ($sha)"
    [[ -n "$entry" ]] || return 0  # the target has no lander at all
    lander_dir=$(mktemp -d "${TMPDIR:-/tmp}/nanocodec-land-exec-XXXXXX")
    trap 'rm -rf -- "$lander_dir"' EXIT
    git show "$sha:tools/dev/land.sh" >"$lander_dir/land.sh" ||
        die "cannot read $target's land.sh ($sha)"
    if cmp -s "$lander_dir/land.sh" "${BASH_SOURCE[0]}"; then
        rm -rf -- "$lander_dir"; trap - EXIT; return 0
    fi
    if ! grep -q '^run_target_lander()' "$lander_dir/land.sh"; then
        printf '== %s'"'"'s land.sh (%s) predates running the target'"'"'s copy: using this one\n' \
            "$target" "${sha:0:9}"
        rm -rf -- "$lander_dir"; trap - EXIT; return 0
    fi
    git show "$sha:tools/dev/cargo-capped.sh" >"$lander_dir/cargo-capped.sh" ||
        die "cannot read $target's cargo-capped.sh ($sha)"
    chmod +x "$lander_dir/cargo-capped.sh"
    printf '== this land.sh is not %s'"'"'s: running %s'"'"'s copy (%s)\n' "$target" "$target" \
        "${sha:0:9}"
    bash "$lander_dir/land.sh" "$@" || status=$?
    exit "$status"  # the EXIT trap removes lander_dir
}

# Whether HEAD's message has a `Reverts:` trailer (git's own trailer parsing, not a text
# search) naming the same commit as $1.
names_revert() {  # names_revert SHA
    local wanted value
    wanted=$(git rev-parse --verify --quiet "$1^{commit}") || wanted=$1
    while IFS= read -r value; do
        [[ -n "$value" ]] || continue
        [[ "$(git rev-parse --verify --quiet "$value^{commit}" || printf '%s' "$value")" == "$wanted" ]] &&
            return 0
    done < <(git log -1 --format='%(trailers:key=Reverts,valueonly,unfold)' HEAD)
    return 1
}

# Check logs older than LOG_DAYS, removed one by one.
prune_logs() {
    local old
    while IFS= read -r old; do rm -f -- "$old"; done < <(find "$logs" -type f -mtime +"$LOG_DAYS")
    while IFS= read -r old; do rmdir -- "$old"; done < <(find "$logs" -mindepth 1 -type d -empty)
}

# `timed NAME CMD...`: run CMD, then print its wall time.
timed() {
    local name=$1 began=$SECONDS status=0
    shift
    "$@" || status=$?
    printf -- '-- %s: %ds%s\n' "$name" $((SECONDS - began)) "$([[ $status == 0 ]] || echo ' FAILED')"
    return "$status"
}

# Whether the commits from $1 to $2 (arrived on the integration branch since
# the last check) touch any file HEAD changes on top of $2.
touches_same_files() {
    local arrived mine
    arrived=$(git diff --name-only --no-renames "$1" "$2" | LC_ALL=C sort -u)
    mine=$(git diff --name-only --no-renames "$2" HEAD | LC_ALL=C sort -u)
    [[ -n "$(LC_ALL=C comm -12 <(printf '%s\n' "$arrived") <(printf '%s\n' "$mine") | sed '/^$/d')" ]]
}

# The review guard (review_record.py): the change needs the designated reviewer's LAND for
# its exact identity, unless the owner overrides it at a terminal (logged). Run with the
# TARGET's copy of review_record.py (a candidate cannot rewrite its own gate; the commit that
# introduces it uses its own, once), early to fail fast and again (`final`) on the exact
# commit swapped onto the target (its literal sha), leaving out only the regeneration commit
# this lander made (its sha; each file it touches must be a declared copy, identical to its
# source in the candidate).
review_guard() {  # review_guard BASE COMMIT [final]
    local checker=$shim_dir/review_record.py exclude=() path
    if git cat-file -e "$1:tools/dev/review_record.py" 2>/dev/null; then
        git show "$1:tools/dev/review_record.py" >"$checker"
    else
        cp tools/dev/review_record.py "$checker"
        printf '== review gate: %s has no review_record.py yet: using the candidate'"'"'s\n' "$target"
    fi
    if [[ -n "$generated" && "$2" == "$generated" ]]; then
        exclude=(--generated "$generated")
        for path in "${site_copies[@]}"; do exclude+=(--generated-copy "${path/$'\t'/=}"); done
    fi
    if [[ -n "$override" ]]; then
        [[ "${3:-}" == final ]] || return 0  # confirmed once, for the exact final change
        python3 "$checker" override --target "$target" --head "$2" --reason "$override" \
            "${exclude[@]}" || die "refused: the owner override was not confirmed"
        return 0
    fi
    python3 "$checker" check --target "$target" --head "$2" "${exclude[@]}" || exit 1
}

# The benchmark evidence guard (land_benchmark_evidence.py; owner, 2026-12-05: twice a change
# good on the dev pool's mean was +14..+18 % on benchmark history clips): a change that can
# alter a codec's streams needs a paired curve check on the history clips for that codec,
# recorded for its exact identity, that passes the tail rule. Run like review_guard: the
# TARGET's copies of the gate and the modules it imports, early and on the final commit. Under
# the owner's override (confirmed at a terminal by review_guard just before) it only logs.
evidence_guard() {  # evidence_guard BASE COMMIT [final]
    local dir=$shim_dir/evidence exclude=() path file
    mkdir -p "$dir"
    for file in land_benchmark_evidence.py review_record.py land_priced.py land_lander.py; do
        if git cat-file -e "$1:tools/dev/$file" 2>/dev/null; then
            git show "$1:tools/dev/$file" >"$dir/$file"
        else
            cp "tools/dev/$file" "$dir/$file"
            printf '== evidence gate: %s has no %s yet: using the candidate'"'"'s\n' "$target" "$file"
        fi
    done
    if [[ -n "$generated" && "$2" == "$generated" ]]; then
        exclude=(--generated "$generated")
        for path in "${site_copies[@]}"; do exclude+=(--generated-copy "${path/$'\t'/=}"); done
    fi
    if [[ -n "$override" ]]; then
        [[ "${3:-}" == final ]] || return 0
        python3 "$dir/land_benchmark_evidence.py" override --target "$target" --head "$2" \
            --reason "$override" "${exclude[@]}" || die "refused: the override was not logged"
        return 0
    fi
    python3 "$dir/land_benchmark_evidence.py" check --target "$target" --head "$2" \
        "${exclude[@]}" || exit 1
}

# The revert guard (tools/dev/land_guard.py): a candidate whose diff puts back the
# old text of recently landed commits is refused, with the commits and files it would
# revert and the fix (2026-11-21: twice in a day a `git reset --soft` squash onto a
# moved integration head carried its stale tree, once 45 files, and only luck caught
# it; the guard only warned then). A deliberate revert carries `Reverts: SHA` in its message.
revert_guard() {
    local found status=0
    # Whole files put back first: two git calls, so it always finishes (2026-12-01: a
    # 225-file stale squash got past a land_guard.py timeout).
    python3 tools/dev/land_stale_tree.py "$1" ||
        die "refused: this commit puts files back to older versions of $target (above)"
    found=$(timeout "$GUARD_TIMEOUT" python3 tools/dev/land_guard.py "$1" 2>&1 >/dev/null) ||
        status=$?
    ((status == 0)) && return 0
    # Fail closed: an unchecked candidate is not landed.
    ((status == 124)) &&
        die "refused: land_guard.py did not finish in ${GUARD_TIMEOUT}s (NC_LAND_GUARD_TIMEOUT=N to allow longer)"
    printf '%s\n' "$found" >&2
    [[ $found == *"Fix: rebuild the commit"* ]] ||
        die "refused: land_guard.py failed (exit $status): the candidate is unchecked"
    die "refused: this commit reverts other agents' work (above); see the fix"
}

# A preset change whose nceval.train verdict tripped a guard (PASS-GUARD) lands only
# with a `Guard-justification:` line in its commit message (tools/dev/land_train_guards.py;
# 2026-11-23: a tripped worst-1 % guard went unread and H.264 veryfast was reverted).
train_guard() {
    local found status=0
    found=$(python3 tools/dev/land_train_guards.py "$1" 2>&1 >/dev/null) || status=$?
    ((status == 0)) && return 0
    if [[ $found != *"Fix: "* ]]; then  # the check itself failed
        printf '%s\n== WARNING: land_train_guards.py failed (exit %s): guards unchecked\n' \
            "$found" "$status" >&2
        return 0
    fi
    printf '%s\n' "$found" >&2
    die "refused: nceval.train guards tripped without a justification (above)"
}

# A preset or parameter-default change lands only with a `Priced:` (its CPU charge) or
# `Exact:` (identical streams) line (tools/dev/land_priced.py; 2026-11-28: changes
# adopted on quality alone, with a missing CPU charge scored as 0 %, slowed the front).
priced_guard() {
    local found status=0
    found=$(python3 tools/dev/land_priced.py "$1" 2>&1 >/dev/null) || status=$?
    ((status == 0)) && return 0
    printf '%s\n' "$found" >&2
    die "refused: a preset or default change without a priced verdict (above)"
}

#: Author of the commits land.sh makes on a lander's branch (regenerated files).
SITE_AUTHOR="land.sh <land.sh@nanocodec>"
SITE_SUBJECT="docs: refresh the usage pages' example copies (python3 -m nceval.site)"
#: What eval/nceval/site.py writes: each copy and its source, tab-separated, as its
#: `--outputs` declares them (read by regenerate_site). (The results pages' data,
#: web/results/data, is tools/bench/preview.py's, committed by whoever adds a report: never
#: regenerated here.)
site_copies=()

# The usage pages' example copies (eval/nceval/site.py), rewritten and committed on top of
# the branch when the branch changes their sources since base $1, so they are never left
# stale for the verifier to find. A failure to copy only warns.
regenerate_site() {
    [[ -f eval/nceval/site.py ]] || return 0
    local copy outputs=()
    mapfile -t site_copies < <(cd eval && python3 -m nceval.site --outputs) && ((${#site_copies[@]})) || {
        printf '== WARNING: python3 -m nceval.site --outputs failed: generated files not refreshed\n'
        site_copies=(); return 0; }
    (cd eval && timed "docs examples" python3 -m nceval.site --changed-since "$1" >/dev/null) || {
        printf '== WARNING: python3 -m nceval.site failed: generated files not refreshed\n'; return 0; }
    # only the declared copies: never anything else under their directory (a local untracked
    # file there, external review 2026-12-04, 3rd); a run that wrote nothing makes no commit
    for copy in "${site_copies[@]}"; do
        [[ -e "${copy%%$'\t'*}" ]] && outputs+=("${copy%%$'\t'*}")
    done
    ((${#outputs[@]})) && git add -- "${outputs[@]}"
    git diff --cached --quiet && return 0
    git -c core.hooksPath=/dev/null commit --quiet --author="$SITE_AUTHOR" -m "$SITE_SUBJECT"
    generated=$(git rev-parse HEAD)
    mkdir -p "${generated_record%/*}"
    printf '%s\n' "$generated" >"$generated_record"
    printf '== generated files refreshed: %s\n' "$(git log --oneline -1 HEAD)"
}

# Before rebasing: drop the regeneration commit this lander made (this run's previous
# attempt, or an earlier run that stopped after it: recorded by its sha, never recognised by
# author or subject); it is made again on the new head, instead of conflicting with someone
# else's.
drop_site_commit() {
    [[ -n "$generated" ]] || return 0
    if [[ "$(git rev-parse HEAD)" == "$generated" ]]; then
        git reset --quiet --hard HEAD~1
    fi
    generated=""
    rm -f -- "$generated_record"
}

# One of the LAND_SLOTS shared pre-land targets for this lander's cargo checks.
take_build_slot() {
    local slot
    mkdir -p "$data_root/locks"
    # LAND_SLOTS shared targets, each taken by one lander at a time: two landers check at once
    # (2 x LAND_MEM_MAX stays well inside the PC), the rest take whichever slot frees first
    # (until 2026-11-28 a waiter queued on slot 1 alone while slot 2 sat free).
    local waiting=0
    while true; do
        for ((slot = 1; slot <= LAND_SLOTS; slot++)); do
            exec {lock_fd}>"$data_root/locks/$LAND_TARGET_NAME-$slot"
            flock -n "$lock_fd" && break 2
            exec {lock_fd}>&-
        done
        ((waiting)) || printf '== waiting for another lander'"'"'s checks (all %d shared target slots busy)\n' "$LAND_SLOTS"
        waiting=1
        sleep "$SLOT_POLL_SECONDS"
    done
    export CARGO_TARGET_DIR=$data_root/targets/$LAND_TARGET_NAME-$slot
    # The checks build from the slot's own checkout of the candidate, not this worktree.
    # Cargo's freshness check compares source mtimes: from a different tree, a lander whose
    # sources were older than the last build reused that tree's artifacts (2026-11-27: "no
    # StreamRate in nc_encoder" in clippy after cargo check passed), and touching every
    # source instead rebuilt the whole workspace each landing (2026-12-03: 117-175 s of a
    # one-crate change's 177-223 s landing recompiled nc-dsp and nc-encoder for the unit
    # tests). `git checkout` rewrites only the files whose content differs from the slot's
    # last candidate, so a changed file is newer than every build and an unchanged one
    # keeps the artifacts built from that same content: cargo rebuilds exactly the crates
    # whose sources changed.
    slot_tree=$data_root/worktrees/$LAND_TARGET_NAME-$slot
    checkout_slot_tree "$(git rev-parse HEAD)"
    # Inside the lock no other lander builds here: other worktrees' copies of the workspace
    # crates and their incremental sessions go (each worktree's path gives new hashes;
    # 2026-11-28: 16 GB a slot, 15 of it incremental). Capped at janitor.LAND_TARGET_CAP_GB.
    python3 tools/dev/janitor.py prune-target "$CARGO_TARGET_DIR" ||
        echo "== (pruning $CARGO_TARGET_DIR failed; the build goes on)"
}

# `checkout_slot_tree COMMIT`: the slot's checkout (slot_tree) moved to COMMIT, rewriting
# only the files that differ (take_build_slot); made on first use.
checkout_slot_tree() {
    if [[ ! -e $slot_tree/.git ]]; then
        git worktree prune
        git worktree add --quiet --detach "$slot_tree" "$1"
    else
        git -C "$slot_tree" checkout --quiet --force --detach "$1"
        git -C "$slot_tree" clean --quiet -fd
    fi
}

# `lint NAME BASE CARGO-ARGS...`: a clippy call of the pre-land checks. A failure whose
# diagnostics are all in files this candidate does not change, and that the base fails
# too, is the integration branch's own (a direct merge, 2026-11-27/28: it refused every
# lander of those crates until fixed): it is reported loudly and does not refuse the
# landing; the verifier's clippy lists it for its owner. Anything else refuses.
lint() {
    local name=$1 base=$2 out flagged mine status=0
    shift 2
    out=$(mktemp "${TMPDIR:-/tmp}/nanocodec-land-lint-XXXXXX")
    timed "$name" cargo "$@" --message-format=short -- -D warnings >"$out" 2>&1 || status=$?
    cat "$out"
    if ((status == 0)); then rm -f -- "$out"; return 0; fi
    flagged=$(grep -oE '^[^ :]+\.rs:[0-9]+:[0-9]+: (error|warning)' "$out" | cut -d: -f1 | sort -u)
    rm -f -- "$out"
    mine=$(git diff --name-only "$base" HEAD | sort -u)
    if [[ -z "$flagged" ]] || [[ -n "$(comm -12 <(printf '%s\n' "$flagged") <(printf '%s\n' "$mine"))" ]]; then
        return 1
    fi
    printf '== %s failed only in files this change does not touch: checking the base %s\n' "$name" "${base:0:9}"
    local candidate base_fails=0
    candidate=$(git rev-parse HEAD)
    checkout_slot_tree "$base"  # the files the candidate changes are rewritten both ways
    cargo "$@" --quiet -- -D warnings >/dev/null 2>&1 || base_fails=1
    checkout_slot_tree "$candidate"
    if ((base_fails)); then
        printf '!!! %s FAILS ON %s %s ITSELF (not this change): %s\n' "$name" "$target" "${base:0:9}" \
            "$(tr '\n' ' ' <<<"$flagged")"
        printf '!!! landing anyway; fix it forward (the verifier lists it in run/fix-forward)\n'
        return 0
    fi
    return 1
}

# What cannot wait (header, step 2), on HEAD against base $1.
pre_land_checks() {
    local -A plan=()
    local scope
    scope=$(python3 tools/dev/land_scope.py "$1" 2>/dev/null) || die "tools/dev/land_scope.py failed: not landed"
    while read -r key values; do plan[$key]=$values; done <<<"$scope"
    # A change with no Rust to check (Python, docs, pages) takes no build slot (2026-11-27: a
    # Python-only landing waited 15 min behind Rust landers).
    if [[ ${plan[rust]:-none} != none || -n "${plan[touched]:-}" ]]; then
        take_build_slot
        pushd "$slot_tree" >/dev/null  # the checks run in the slot's checkout (take_build_slot)
    fi
    local began=$SECONDS key values budget=${NC_LAND_CHECK_BUDGET:-$DEFAULT_CHECK_BUDGET}
    [[ -z "${plan[python]:-}" ]] || timed "python byte-compile" python3 -m py_compile ${plan[python]} ||
        die "python byte-compile failed: not landed"
    # The owner's monotone-ladder rule (2026-11-29): a preset or default change may not leave
    # a new checkerboard along a codec's speed ladder without a `Non-monotone:` reason (0.1 s;
    # a tree without the check, such as the landing tests' toy repositories, has no presets).
    if [[ -f tools/ci/check_preset_monotone.py ]]; then
        timed "preset ladder monotone" python3 tools/ci/check_preset_monotone.py --base "$1" ||
            die "a preset pattern is non-monotone along the ladder: not landed"
    fi
    # The owner's uniform-settings rule (2026-12-04): a shared parameter that differs between
    # codecs at a rung, or non-monotonically along a ladder, carries a `Codec reason:` or
    # `Measured:` comment at its pin, else it is on the shrink-only allowlist (0.5 s).
    if [[ -f tools/ci/check_uniform_settings.py ]]; then
        timed "uniform settings" python3 tools/ci/check_uniform_settings.py ||
            die "an unexplained cross-codec or cross-preset difference (tools/ci/check_uniform_settings.py): not landed"
    fi
    # The results data is published as committed (tools/web/publish.sh), and a data-only
    # change runs no eval suite (land_scope.py classes it as web): so the one check that it
    # names no local path runs on every landing (2026-12-05: every view's `source` was the
    # report's absolute path on the measuring PC; well under a second).
    if [[ -f tools/web/check_public_paths.py ]]; then
        timed "results data names no local path" python3 tools/web/check_public_paths.py web/results/data ||
            die "the results data names a local path (above): not landed"
    fi
    # Small modules (CLAUDE.md): no file past the line limit, no allowlisted offender
    # growing (under a second).
    if [[ -f tools/ci/check_file_size.py ]]; then
        timed "file sizes" python3 tools/ci/check_file_size.py ||
            die "a file is over its line limit (tools/ci/check_file_size.py): not landed"
    fi
    # No silently degrading CodecBackend default (owner, 2026-12-04): required items, or a
    # family backstop behind a Support constant, else the shrink-only allowlist (0.1 s).
    if [[ -f tools/ci/check_backend_defaults.py ]]; then
        timed "backend defaults" python3 tools/ci/check_backend_defaults.py ||
            die "a CodecBackend default outside its allowlist (tools/ci/check_backend_defaults.py): not landed"
    fi
    local file
    for file in ${plan[shell]:-}; do bash -n "$file" || die "bash -n $file failed: not landed"; done
    local -a checked=() tested=()
    case ${plan[rust]:-none} in
        none) ;;
        all) checked=(--workspace) ;;
        *) for key in ${plan[rust]}; do checked+=(-p "$key"); done ;;
    esac
    for key in ${plan[touched]:-}; do tested+=(-p "$key"); done
    if ((${#checked[@]})); then
        timed "cargo check (gate) ${checked[*]}" cargo check --profile gate --quiet "${checked[@]}" ||
            die "cargo check failed: not landed"
    fi
    # Formatting and lints of the touched crates: seconds here, and each one
    # left to the verifier stopped its stream check for hours (2026-11-15).
    if ((${#tested[@]})); then
        timed "fmt ${tested[*]}" cargo fmt --check "${tested[@]}" ||
            die "cargo fmt --check failed (run cargo fmt): not landed"
        lint "clippy (gate) ${tested[*]}" "$1" clippy --profile gate --quiet --all-targets "${tested[@]}" ||
            die "clippy failed: not landed"
        # The NEON and SIMD128 kernels compile only for their own targets: a kernel change
        # lints there too (a few seconds incremental), so a cross-target break never lands
        # to stop the verifier (2026-11-28: these lints ran only nightly).
        if [[ " ${plan[touched]:-} " =~ " "(nanocodec-dsp|nanocodec-web|nc-checkasm)" " ]]; then
            lint "clippy (aarch64) ${tested[*]}" "$1" clippy --profile gate --quiet --all-targets \
                --target aarch64-unknown-linux-gnu "${tested[@]}" ||
                die "aarch64 clippy failed: not landed"
            RUSTFLAGS="-C target-feature=+simd128" lint "clippy (wasm32) ${tested[*]}" "$1" clippy \
                --profile gate --quiet --all-targets --target wasm32-wasip1 "${tested[@]}" ||
                die "wasm32 clippy failed: not landed"
        fi
        # Feature builds (`analysis`): code behind a feature broke the verifier's
        # web build twice on 2026-11-16 while the default build passed here.
        timed "cargo check --all-features ${tested[*]}" cargo check --profile gate --quiet --all-features "${tested[@]}" ||
            die "cargo check --all-features failed: not landed"
    fi
    if ((${#tested[@]})); then
        # `--lib` is an error for a package with no library (the CLI), so it
        # is passed only when every touched package has one.
        local lib=--lib
        for key in ${plan[touched]:-}; do
            cargo metadata --no-deps --format-version 1 --offline 2>/dev/null |
                python3 -c 'import json,sys; p=[x for x in json.load(sys.stdin)["packages"] if x["name"]==sys.argv[1]]; sys.exit(0 if p and any("lib" in t["kind"] for t in p[0]["targets"]) else 1)' "$key" ||
                lib=
        done
        # gate-test (Cargo.toml): gate's code with overflow checks and debug assertions, the
        # verifier's profile, so a wrapped subtraction fails here, not after landing
        # (2026-12-04: 262ef2bcd's unit test underflowed and landed on the gate profile).
        # Warm, a one-crate change's step took as long or less than gate's (9/15/13 s ->
        # 2/13/13 s; docs/handoff/build-speed.md).
        timed "unit tests (gate-test) ${tested[*]}" cargo test --profile gate-test --quiet $lib --bins "${tested[@]}" ||
            die "unit tests failed: not landed"
    fi
    # Kernel changes: no SIMD outlined from its #[target_feature] context. The
    # verifier ran this alone, so a closure in a kernel (2a1aacb7f, 2026-11-24) failed
    # every verify after it until fixed forward.
    if [[ " ${plan[touched]:-} " == *" nanocodec-dsp "* ]]; then
        timed "build nc-checkasm (gate)" cargo build --profile gate --quiet -p nc-checkasm ||
            die "nc-checkasm build failed: not landed"
        timed "outlined SIMD (nc-checkasm)" python3 tools/ci/check_outlined_simd.py \
            "${CARGO_TARGET_DIR:-target}/gate/nc-checkasm" ||
            die "SIMD code outside its #[target_feature] context: not landed"
    fi
    if [[ $mode == full ]]; then
        printf '== NC_LAND_MODE=full: every check, in this tree (target %s)\n' "$CARGO_TARGET_DIR"
        run_checks "$scope" || die "full checks failed: not landed"
    fi
    # no slot taken (nothing to build): no lock to release, no checkout to leave
    if [[ -n ${lock_fd:-} ]]; then exec {lock_fd}>&-; popd >/dev/null; fi
    printf -- '-- pre-land checks: %ds\n' $((SECONDS - began))
    (((SECONDS - began) <= budget)) ||
        printf '== note: the pre-land checks took over the %ds budget\n' "$budget"
}

# After a landing: move the integration worktree to the new head, when its
# index is the tree of an older commit and it has no unstaged edits (stale,
# not someone's work). update-ref moves the branch it has checked out, not
# its files. Landing does not depend on this tree: a problem is only logged.
# The lock's fd is closed before returning: a child started later (the detached prebuild)
# would otherwise inherit it and hold the lock for its whole run (2026-11-29: a 3-min prebuild
# kept the next landing's sync out, so the shared checkout stayed on the old stop line).
sync_integration_tree() {
    local tree=$integration
    [[ -e "$tree/.git" ]] || return 0
    [[ "$(git -C "$tree" symbolic-ref -q HEAD)" == "refs/heads/$target" ]] || return 0
    exec 7>>"$data_root/run/integration-sync.lock"
    if flock -w "$SYNC_LOCK_TIMEOUT" 7; then
        sync_integration_tree_locked "$tree"
    else
        printf '== note: %s not synced: its lock was held %ds (by: %s)\n' "$tree" "$SYNC_LOCK_TIMEOUT" \
            "$(cat "$data_root/run/integration-sync.holder" 2>/dev/null || echo unknown)"
    fi
    exec 7>&-
}

sync_integration_tree_locked() {
    local tree=$1 head index commit
    printf '%s pid %d since %s\n' "$branch" $$ "$(date +%T)" >"$data_root/run/integration-sync.holder"
    git -C "$tree" update-index -q --refresh >/dev/null || true
    if ! git -C "$tree" diff --quiet; then
        printf '== note: %s has unstaged edits: not synced\n' "$tree"
        return 0
    fi
    head=$(git rev-parse "refs/heads/$target")
    index=$(git -C "$tree" write-tree)
    [[ "$index" != "$(git rev-parse "$head^{tree}")" ]] || return 0
    for commit in $(git rev-list --first-parent -n "$STALE_SEARCH_DEPTH" "$head"); do
        [[ "$(git rev-parse "$commit^{tree}")" == "$index" ]] || continue
        if git -C "$tree" read-tree -u -m "$commit" "$head"; then
            printf '%s %s: synced %s from %s to %s\n' "$(date +%FT%T)" "$branch" "$tree" "${commit:0:9}" \
                "${head:0:9}" | tee -a "$logs/integration-sync.log"
        fi
        return 0
    done
    printf '== note: %s matches none of the last %d commits of %s: left alone\n' \
        "$tree" "$STALE_SEARCH_DEPTH" "$target" | tee -a "$logs/integration-sync.log"
}

# `land.sh --verify [streams|tests]` (default both, in that order): checks of
# everything landed since the last head each part verified, in its own worktree
# and target dir, so neither holds up landing nor the other part.
#   streams: the landing conformance check and, beside it, the deployment-feature
#     script tools/ci/realuse_conformance.sh (minutes). Success records the
#     head in run/verified-streams-head (mirrors and publishing use it);
#     failure writes run/verify-failed (head, base, log): a stream mismatch,
#     the only failure that reverts a landing. A realuse expectation failure
#     with every stream bit-exact (REALUSE_EXPECTATIONS_STATUS) records the head
#     as verified and appends `head base log` to run/fix-forward, with the alert.
#   tests: fmt, clippy, workspace tests, checkasm, the browser module, the eval
#     suite (tens of minutes). Success records run/verified-head and empties
#     run/fix-forward; failure appends `head base log` to run/fix-forward: its
#     owner fixes forward, nothing is reverted (2026-11-15: the two failed
#     verifies that day were a stale generated file and a renamed label).
# Each success also appends `PART HEAD DATE` to run/verified-history, never
# pruned: a release picks its commit from it (tools/release/release.py), long
# after the check logs are gone. A fatal streams verdict appends
# `streams-failed HEAD DATE`: a head's latest streams verdict decides whether it
# counts as verified, for every reader (tools/dev/verify_state.py stream_verified).
# Both parts copy the binaries they built for the head (the gate CLI, nc-checkasm)
# into ~/nanocodec-data/charts/builds/<commit>/ (cache_binaries): tools/dev/binary_for.sh.
# A part already running elsewhere is skipped (the next call covers its heads).
verify_target() {
    local status=0
    case ${1:-both} in
        streams) verify_streams || status=$? ;;
        tests) verify_tests || status=$? ;;
        both) verify_streams || status=$?; verify_tests || status=$? ;;
        *) die "usage: land.sh --verify [streams|tests]" ;;
    esac
    return "$status"
}

# The streams lock (fd 8, and fd 6 of a waiting caller) is held only while the streams step
# runs: `--verify` (both) goes on to the tests, which held it before 2026-12-03 (a test hung
# 52 min and the next landing's stream check queued behind it).
verify_streams() {
    local status=0
    verify_streams_locked || status=$?
    exec 8>&- 6>&-
    return "$status"
}

verify_streams_locked() {
    local state=$data_root/run/verified-streams-head failed=$data_root/run/verify-failed
    local head base log scope tree status=0
    exec 8>>"$data_root/run/verify-streams.lock"
    if ! flock -n 8; then
        # One caller waits for the running verifier and then checks the head as it is by
        # then (2026-11-28: a skipped call left newer heads unverified, and mirrors and
        # publishing waiting, until the next hourly run); any further caller is covered
        # by that one and skips.
        exec 6>>"$data_root/run/verify-streams.next.lock"
        flock -n 6 || { printf '== a streams verifier is already running (and one waiting)\n'; return 0; }
        printf '== another streams verifier is running: waiting to check the newer head after it\n'
        flock 8
        exec 6>&-
    fi
    head=$(git rev-parse "$target")
    # An outstanding realuse expectation failure (its head already counted as verified,
    # so the failing case is in no later range, nor in this head's own) reruns every
    # realuse case until they pass, on this head too. Each entry is `HEAD BASE LOG
    # PRIOR`: BASE the range it was verified from, PRIOR the streams head file before it
    # (`-`: none), which a later fatal verdict on HEAD restores (below).
    local outstanding=$data_root/run/realuse-outstanding
    # With no streams head file (none before a rolled-back pass), the first outstanding
    # entry's base scopes the range again: only the range, never eligibility.
    base=$(cat "$state" 2>/dev/null || awk '{ print $2; exit }' "$outstanding" 2>/dev/null | grep . ||
        cat "$data_root/run/verified-head" 2>/dev/null || git rev-parse "$target~1")
    if [[ "$head" == "$base" && ! -s "$outstanding" ]]; then
        printf '== streams verified: %s %s (nothing new)\n' "$target" "${head:0:9}"
        return 0
    fi
    verifier_tree "${NC_VERIFIER_STREAMS_TREE:-$data_root/worktrees/verifier-streams}" "$head"
    log=$logs/verify-streams-${head:0:9}.log
    # A retry of the same head keeps the first run's log (an outstanding entry names it).
    [[ ! -e "$log" ]] || log=$logs/verify-streams-${head:0:9}-$(date +%s).log
    scope=$(cd "$tree" && python3 tools/dev/land_scope.py "$base") || return 1
    [[ ! -s "$outstanding" ]] || scope=$(sed 's/^realuse .*/realuse all/' <<<"$scope")
    printf '== verifying streams %s %s..%s (log %s)\n' "$target" "${base:0:9}" "${head:0:9}" "$log"
    local target_dir=${NC_VERIFY_STREAMS_TARGET_DIR:-$data_root/targets/verifier-streams}
    verify_part streams "$tree" "$head" "$scope" "$target_dir" >"$log" 2>&1 || status=$?
    # Exit 3 counts as expectations only with the worker's own verdict in the log (a
    # transport could return 3 for anything): otherwise it is a failure like any other.
    if ((status == REALUSE_EXPECTATIONS_STATUS)) && ! streams_verdict_is expectations "$log"; then
        status=1
    fi
    if ((status == 0 || status == REALUSE_EXPECTATIONS_STATUS)); then
        # Every stream decoded bit-exactly: the head is verified either way.
        local prior_marker
        prior_marker=$(cat "$state" 2>/dev/null || printf -- -)
        printf '%s\n' "$head" >"$state"
        record_verified streams "$head"
        rm -f "$failed"
        printf '== streams verified: %s %s\n' "$target" "${head:0:9}"
        if ((status == REALUSE_EXPECTATIONS_STATUS)); then
            printf '%s %s %s %s\n' "$head" "$base" "$log" "$prior_marker" >>"$outstanding"
            python3 "$repo_root/tools/dev/fix_forward.py" add "$head" "$base" "$log"
            report_failure "REALUSE EXPECTATIONS FAILED (streams bit-exact; fix forward; listed in run/fix-forward)" \
                "$head" "$base" "$log"
        elif [[ -s "$outstanding" ]]; then  # every realuse case ran (realuse all) and passed
            local entry_log
            while read -r _ _ entry_log _; do
                python3 "$repo_root/tools/dev/fix_forward.py" forget "$entry_log"
            done <"$outstanding"
            rm -f "$outstanding"
        fi
    elif environment_incomplete streams "$head" "$base" "$log"; then
        :
    else
        printf '%s %s %s\n' "$head" "$base" "$log" >"$failed"
        # The fatal verdict supersedes any earlier pass of this head (an expectations-only
        # one, before a same-head retry): the history takes it back for every reader
        # (verify_state.py stream_verified), and the head file goes back to what it held
        # before that pass (the head's first outstanding entry's PRIOR; removed if there
        # was none), never to the pass's comparison base, which may never have passed
        # (the tests head or the parent; review astra-review-realuse-in-verify-4). The
        # entry's BASE scopes the next verify's range when no head file is left.
        record_verified streams-failed "$head"
        if [[ "$(cat "$state" 2>/dev/null)" == "$head" ]]; then
            local prior
            prior=$(awk -v h="$head" '$1 == h { print $4; exit }' "$outstanding" 2>/dev/null)
            if [[ -n "$prior" && "$prior" != - && "$prior" != "$head" ]]; then
                printf '%s\n' "$prior" >"$state"
            else
                rm -f "$state"
            fi
        fi
        report_failure "STREAMS FAILED (revert or fix at once)" "$head" "$base" "$log"
    fi
    return "$status"
}

verify_tests() {
    local state=$data_root/run/verified-head
    local head base log scope tree status=0
    exec 9>>"$data_root/run/verify.lock"
    flock -n 9 || { printf '== a tests verifier is already running\n'; return 0; }
    head=$(git rev-parse "$target")
    base=$(cat "$state" 2>/dev/null || git rev-parse "$target~1")
    if [[ "$head" == "$base" ]]; then
        printf '== tests verified: %s %s (nothing new)\n' "$target" "${head:0:9}"
        return 0
    fi
    verifier_tree "${NC_VERIFIER_TREE:-$data_root/worktrees/verifier}" "$head"
    log=$logs/verify-${head:0:9}.log
    # the conformance checks (landing and realuse) are the streams part's
    scope=$(cd "$tree" && python3 tools/dev/land_scope.py "$base") || return 1
    scope=$(sed 's/^conformance .*/conformance 0/; s/^realuse .*/realuse 0/' <<<"$scope")
    printf '== verifying tests %s %s..%s (log %s)\n' "$target" "${base:0:9}" "${head:0:9}" "$log"
    printf '== live: tail -f %s.parts/{python,rust}\n' "$log"
    local target_dir=${NC_VERIFY_TARGET_DIR:-$data_root/targets/verifier} began_at
    began_at=$(date +%s)
    # NC_WEB_TESTS_SINCE: the page tests run only where these changes reach (tools/ci/web_tests.py).
    NC_CHECK_PARTS=$log.parts NC_WEB_TESTS_SINCE=$base \
        verify_part tests "$tree" "$head" "$scope" "$target_dir" --since "$began_at" \
        >"$log" 2>&1 || status=$?
    if ((status == 0)); then
        printf '%s\n' "$head" >"$state"
        record_verified tests "$head"
        # Only this part's lines go: the nightly verifier's (tools/dev/verify_schedule.py,
        # logs under land-logs/nightly-*) stay until their own checks pass.
        python3 "$repo_root/tools/dev/fix_forward.py" drop '/verify-[0-9a-f]*\.log$'
        printf '== tests verified: %s %s\n' "$target" "${head:0:9}"
    elif environment_incomplete tests "$head" "$base" "$log"; then
        :
    else
        python3 "$repo_root/tools/dev/fix_forward.py" add "$head" "$base" "$log"
        report_failure "TESTS FAILED (fix forward; listed in run/fix-forward)" "$head" "$base" "$log"
    fi
    return "$status"
}

# `verify_part PART TREE HEAD SCOPE TARGET_DIR [--since EPOCH]`: one verify part's checks.
# On the build box by default (owner, 2026-11-21: the PC carries no material compute):
# nc-remote syncs the verifier tree, the clips landing conformance reads and the
# verified-stream cache, runs `land.sh --run-part PART` there, and brings back the
# cache (new verified streams) and the gate binaries for the landed-commit cache;
# only the verdict (the exit status) and the log decide here, where the verified
# head and its history line are written. NC_VERIFY_LOCAL=1 runs the checks here.
verify_part() {
    local part=$1 tree=$2 head=$3 scope=$4 target_dir=$5 status=0
    shift 5
    if [[ "${NC_VERIFY_LOCAL:-0}" == 1 ]]; then
        (cd "$tree" && CARGO_TARGET_DIR=$target_dir run_part "$part" "$scope") || status=$?
        cache_binaries "$tree" "$head" "$target_dir" "$@"
        return "$status"
    fi
    local fetched=$tree/remote-out/verify-target clips=() clip binaries=(--fetch target/gate/nanocodec)
    [[ "$part" == tests ]] && binaries+=(--fetch target/gate/nc-checkasm)
    # The browser smoke decodes every conformance corpus; nc-remote --require-data
    # restores the others and the anchors (tools/dev/nc_remote_data.py), and H.264's
    # (fetched on the PC) is sent each time, only changes go up (2026-11-27: the box
    # held partial H.264 folders and 216 decodes failed on missing streams).
    local corpora=() corpus
    if [[ "$part" == tests ]]; then
        for corpus in streams supplementary jm; do
            corpora+=(--sync "$data_root/conformance/h264/$corpus")
        done
    fi
    local changed=()  # the box's tree has no git: the page tests' selection goes with it
    if [[ -n "${NC_WEB_TESTS_SINCE:-}" ]]; then
        changed=(--env "NC_WEB_TESTS_CHANGED=$(git -C "$tree" diff --name-only "$NC_WEB_TESTS_SINCE" HEAD | tr '\n' ' ')")
    fi
    local verified=$data_root/run/verified
    local cache=${verified#"$HOME"/}  # the same place under the box's home
    for clip in $(cd "$tree" && python3 tools/ci/landing_conformance.py --list-clips); do
        clips+=(--clip "$clip")
    done
    rm -rf "$fetched"
    mkdir -p "$verified"
    # the part's launch plan (eval/nceval/launch.py), from the box's job records to
    # 2026-11-28: streams p90 3.9 min (max 8.2), tests p90 22 (max 39)
    local plan=(--expect-minutes 6)
    if [[ "$part" == tests ]]; then
        plan=(--expect-minutes 22 --justify "the landing's Rust and conformance tests: the required post-landing verify")
    fi
    "$HOME/nanocodec-data/bin/nc-remote" run --worktree "$tree" --name "verifier-$part" --tree "verifier-$part" "${plan[@]}" \
        --env "NC_VERIFY_SCOPE=$(base64 -w0 <<<"$scope")" \
        --require-data "${changed[@]}" --env NC_CHECK_STRICT=1 --env NC_CHECKASM_REQUIRE=avx2,avx512 \
        --sync "$verified" --fetch "~/$cache" "${corpora[@]}" \
        "${clips[@]}" "${binaries[@]}" \
        --fetch-to "$fetched" -- "NC_VERIFIED_DIR=\$HOME/$cache NC_CHECK_GROUPS='rust conformance' \
NC_CONFORMANCE_WORKERS=\$(( \$(nproc) / 2 )) \
bash tools/dev/land.sh --run-part $part" || status=$?
    if [[ "$part" == tests ]]; then  # the eval suite needs this repository's git history
        (cd "$tree" && NC_CHECK_GROUPS=python run_part tests "$scope") || status=$?
    fi
    [[ -d "$fetched/target/gate" ]] && cache_binaries "$tree" "$head" "$fetched/target" "$@"
    return "$status"
}

# `run_part PART SCOPE`: the checks of a verify part, in the current tree.
run_part() {
    case $1 in
        streams) timed "streams" conformance_check_plan "$2" ;;
        tests) run_checks "$2" ;;
        *) die "unknown verify part $1" ;;
    esac
}

# `land.sh --run-part PART` on the build box (verify_part): the scope comes in
# NC_VERIFY_SCOPE (base64), CARGO_TARGET_DIR is the job's.
run_part_here() {
    run_part "$1" "$(base64 -d <<<"${NC_VERIFY_SCOPE:?no NC_VERIFY_SCOPE}")"
}

# `cache_binaries TREE HEAD TARGET_DIR [--since EPOCH]`: the binaries the verifier
# has just built for HEAD, copied into the landed-commit cache (charts/builds/<commit>/,
# tools/dev/build_cache.py), so measuring HEAD later needs no compile. Whatever the
# checks' outcome; a binary that is not HEAD's is refused there. Only a note on failure.
cache_binaries() {
    (cd "$1" && python3 tools/dev/build_cache.py store "$2" "$3/gate" "${@:4}") ||
        printf '== note: build_cache.py store failed for %s\n' "${2:0:9}"
}

# `record_verified VERDICT HEAD`: the durable record of one verdict (PART for a pass,
# streams-failed for a fatal streams verdict).
record_verified() {
    printf '%s %s %s\n' "$1" "$2" "$(date -u +%Y-%m-%dT%H:%M:%SZ)" >>"$data_root/run/verified-history"
}

# `verifier_tree DIR HEAD`: the verifier worktree DIR (created on first use) at
# HEAD; sets the caller's $tree.
verifier_tree() {
    tree=$1
    [[ -e "$tree/.git" ]] || git worktree add --quiet --detach "$tree" "$target"
    git -C "$tree" checkout --quiet --force --detach "$2"
}

# `environment_incomplete PART HEAD BASE LOG`: when nc-remote --require-data stopped the
# part before any check ran (its "ENVIRONMENT INCOMPLETE on the build box" report,
# tools/dev/nc_remote_data.py: the box lacks anchors or corpora and the PC copy did not
# restore them), report it as such and record it in run/verify-environment, not as a
# stream mismatch to revert or a test to fix forward; the head stays unverified, so the
# next verify retries it. 2026-11-25..27: a box without the corpora failed every tests
# verify as "rust checks FAILED", and nobody acted on it.
environment_incomplete() {
    grep -q 'ENVIRONMENT INCOMPLETE on the build box' "$4" || return 1
    printf '%s %s %s %s\n' "$1" "$2" "$3" "$4" >>"$data_root/run/verify-environment"
    # Loud, not only a record: a missing corpus failed every verify from 2026-11-25 to 28
    # with nobody alerted (nceval.heartbeat: alerts.log and the journal; the exit stays
    # non-zero).
    PYTHONPATH=$repo_root/eval python3 -m nceval.heartbeat alert "land.sh-verify-$1" \
        "${1} NOT VERIFIED at ${2:0:9}: ENVIRONMENT INCOMPLETE on the build box (log $4)" || true
    printf '== %s NOT VERIFIED at %s (since %s): ENVIRONMENT INCOMPLETE, not a test failure; the box lacks:\n' \
        "${1^^}" "${2:0:9}" "${3:0:9}" >&2
    sed -n '/ENVIRONMENT INCOMPLETE on the build box/,/^\[/p' "$4" >&2
}

# A check that ran but lacked data (a corpus check's "ENVIRONMENT INCOMPLETE" line, e.g.
# tools/ci/wasm_conformance.sh run here) is named in the summary line, beside whatever
# else failed.
report_failure() {  # report_failure WHAT HEAD BASE LOG
    local what=$1 failed
    grep -q 'ENVIRONMENT INCOMPLETE' "$4" && what+=" [ENVIRONMENT INCOMPLETE too: listed last]"
    # Loud, not only a list entry: 2026-12-04, two VVC round-trip tests failed every verify
    # on main for 11 hours, listed in run/fix-forward with nobody alerted (nceval.heartbeat:
    # alerts.log and the journal; the progress check prints verify_state.py failures).
    failed=$(python3 "$repo_root/tools/dev/verify_state.py" summary "$4" 2>/dev/null) ||
        failed="(unread)"
    PYTHONPATH=$repo_root/eval python3 -m nceval.heartbeat alert "land.sh-verify" \
        "$what at ${2:0:9}: $failed (log $4)" || true
    printf '== %s: %s\n' "$what" "$failed" >&2
    printf '== %s at %s (since %s): the last %d lines of %s\n' \
        "$what" "${2:0:9}" "${3:0:9}" "$FAILURE_TAIL" "$4" >&2
    tail -n "$FAILURE_TAIL" "$4" >&2
    grep 'ENVIRONMENT INCOMPLETE' "$4" | sort -u >&2 || true
}

# The conformance check for the plan in $1 (land_scope.py output).
conformance_check_plan() {
    local -A plan=()
    local key values
    while read -r key values; do plan[$key]=$values; done <<<"$1"
    conformance_check plan
}

# Every check the plan in $1 (land_scope.py output) asks for, on the current
# tree (the verifier, or NC_LAND_MODE=full). Three independent groups run side
# by side, each writing its own file (NC_CHECK_PARTS, beside the log, so a
# running check can be followed: `tail -f LOG.parts/rust`; else a temporary
# directory): the cheap checks and the eval suite (Python only); the Rust
# checks (check.sh; the browser smoke for a web-only change); the conformance
# check, in the same target dir (cargo's lock serialises its gate build with
# check.sh's, so the encoder is compiled once). Fails if any group fails,
# after all have finished; a failed group's output is printed last.
run_checks() {
    local -A plan=()
    local key values scratch status=0 group
    while read -r key values; do plan[$key]=$values; done <<<"$1"
    if [[ "${NC_LAND_FULL:-0}" == 1 ]]; then plan[rust]=all plan[eval]=1 plan[web]=1 plan[page]=1 plan[conformance]=all plan[checkasm]=1; fi
    local -A pid=() failed=()
    scratch=${NC_CHECK_PARTS:-$(mktemp -d "${TMPDIR:-/tmp}/nanocodec-land-XXXXXX")}
    mkdir -p "$scratch"
    # NC_CHECK_GROUPS: a subset (verify_part runs the Rust checks on the build box and
    # the Python ones here, where the eval suite has the repository's git history).
    local -a groups=(${NC_CHECK_GROUPS:-python rust conformance})
    for group in "${groups[@]}"; do
        case $group in
            python) python_checks plan >"$scratch/python" 2>&1 & ;;
            rust) rust_checks plan >"$scratch/rust" 2>&1 & ;;
            conformance) conformance_check plan >"$scratch/conformance" 2>&1 & ;;
        esac
        pid[$group]=$!
    done
    for group in "${groups[@]}"; do wait "${pid[$group]}" || { failed[$group]=1 status=1; }; done
    for group in "${groups[@]}"; do [[ -n "${failed[$group]:-}" ]] || print_group "$scratch" "$group"; done
    for group in "${groups[@]}"; do [[ -z "${failed[$group]:-}" ]] || print_group "$scratch" "$group" FAILED; done
    [[ -n "${NC_CHECK_PARTS:-}" ]] || rm -r -- "$scratch"
    return "$status"
}

print_group() {  # print_group DIR GROUP [FAILED]
    [[ ! -s "$1/$2" ]] || { printf '\n==== %s checks%s\n' "$2" "${3:+ $3}"; cat "$1/$2"; }
}

python_checks() {
    local -n p=$1
    # Every tracked document, whatever changed (under a second): a rename or a deleted
    # section breaks links in files the change did not touch.
    timed docs python3 tools/dev/check_docs.py --all || return 1
    # The backend-defaults allowlist only shrinks: a comparison with the base that needs this
    # tree's git history, so it runs here (the build box's check.sh runs the current-source
    # checks only, `--current-source`).
    if [[ -f tools/ci/check_backend_defaults.py ]]; then
        timed "backend defaults (shrink-only)" python3 tools/ci/check_backend_defaults.py || return 1
    fi
    [[ -z "${p[python]}" ]] || timed "python byte-compile" python3 -m py_compile ${p[python]} || return 1
    if [[ -n "${p[shell]}" ]]; then
        for file in ${p[shell]}; do timed "bash -n $file" bash -n "$file" || return 1; done
    fi
    if [[ -n "${p[toml]}" ]]; then
        timed "toml parse" python3 -c 'import sys, tomllib; [tomllib.load(open(f, "rb")) for f in sys.argv[1:]]' \
            ${p[toml]} || return 1
    fi
    if [[ "${p[eval]}" == 1 ]]; then
        (cd eval && timed "eval tests (${pytest_parallel[*]:-serial})" \
            timeout "$PYTEST_STEP_TIMEOUT" python3 -m pytest -q -p no:cacheprovider \
                "${pytest_parallel[@]}" "${pytest_timeout[@]}" tests \
                $(for skipped in ${p[eval_skip]:-}; do printf -- '--ignore=tests/%s ' "$skipped"; done)) ||
            return 1
    fi
}

rust_checks() {
    local -n p=$1
    [[ -z "${p[fuzz]}" ]] || timed "fuzz rustfmt" rustfmt --check --edition 2024 ${p[fuzz]} || return 1
    # check.sh runs the browser module itself when its selection includes nc-web.
    # The page tests in headless Chromium (minutes, and timing-sensitive on a loaded
    # machine) run only when the page itself changed; tools/web/publish.sh runs
    # them before any build goes live.
    export NC_PAGE_TESTS=${p[page]:-1} NC_BROWSER_TESTS=${p[web]:-1} NC_CHECKASM=${p[checkasm]:-1}
    # The syntax stress binary (gate profile) builds beside check.sh's builds: cargo
    # locks per artifact, so two profiles in one target dir compile at once (it took
    # 60-292 s after check.sh, 2026-12-01). Only where the cores allow two builds (the
    # build box); on the PC it builds after check.sh, as before.
    local stress_build="" stress_log
    if [[ "${p[rust]}" != none ]] && (( $(nproc) >= 4 * ${CARGO_BUILD_JOBS:-8} )); then
        stress_log=$(mktemp "${TMPDIR:-/tmp}/nanocodec-stress-build-XXXXXX")
        timed "syntax stress build" cargo build --profile gate --quiet -p nanocodec-cli \
            >"$stress_log" 2>&1 &
        stress_build=$!
    fi
    local check_status=0
    case ${p[rust]} in
        none) ;;
        all) timed check.sh tools/ci/check.sh --quick || check_status=1 ;;
        *) timed check.sh tools/ci/check.sh --quick --crates "${p[rust]}" || check_status=1 ;;
    esac
    if [[ -n "$stress_build" ]]; then
        wait "$stress_build" || check_status=1
        cat -- "$stress_log"
        rm -- "$stress_log"
    fi
    ((check_status == 0)) || return 1
    if [[ "${p[web]}" == 1 && "${p[rust]}" != all && " ${p[rust]} " != *" nc-web "* ]]; then  # web/ only
        timed "browser module and product smoke (web/ changed)" tools/ci/browser_smoke.sh || return 1
    fi
    # Random legal decisions against every decoder (check.sh runs it only without
    # --quick): a VP9 writer abort under it went unseen for a day (95874a490 to
    # 4fc9a1de4, 2026-11-21) because no verify ran it. The gate build is the one the
    # landed-commit cache stores.
    if [[ "${p[rust]}" != none ]]; then
        [[ -n "$stress_build" ]] ||
            timed "syntax stress build" cargo build --profile gate --quiet -p nanocodec-cli || return 1
        NC_NANOCODEC_BIN="${CARGO_TARGET_DIR:-target}/gate" timed "syntax stress" \
            python3 tools/ci/syntax_stress.py --quick --workers 8 || return 1
    fi
}

# The landing conformance check and, beside it, the deployment-feature script
# (realuse_check), each for the codecs its plan line names.
conformance_check() {
    local -n p=$1
    [[ "${p[conformance]}" != 0 || "${p[realuse]:-0}" != 0 ]] || return 0
    local codecs=() realuse="" status=0
    [[ "${p[conformance]}" == all ]] || codecs=(--codecs "${p[conformance]// /,}")
    # The gate profile: release code generation, incremental, no LTO (same streams).
    timed "conformance build" cargo build --profile gate --quiet -p nanocodec-cli || return 1
    if [[ "${p[realuse]:-0}" != 0 ]]; then
        mkdir -p -- "$CARGO_TARGET_DIR"  # its logs' home (a build with nothing to do may not make it)
        timed "realuse conformance" realuse_check "${p[realuse]}" >"$CARGO_TARGET_DIR/realuse-check.log" 2>&1 &
        realuse=$!
    fi
    if [[ "${p[conformance]}" != 0 ]]; then
        printf '== landing conformance (every shipped preset vs the standard decoders and ours)\n'
        NC_NANOCODEC_BIN="$CARGO_TARGET_DIR/gate" timed "landing conformance" \
            python3 tools/ci/landing_conformance.py "${codecs[@]}" \
                --workers "${NC_CONFORMANCE_WORKERS:-4}" || status=1
    fi
    if [[ -n "$realuse" ]]; then
        local realuse_status=0
        wait "$realuse" || realuse_status=$?
        printf '== realuse conformance (deployment features: loss recovery, intra refresh, ...)\n'
        cat -- "$CARGO_TARGET_DIR/realuse-check.log"
        if ((realuse_status == REALUSE_EXPECTATIONS_STATUS)); then
            ((status != 0)) || status=$REALUSE_EXPECTATIONS_STATUS
        elif ((realuse_status != 0)); then
            status=1
        fi
    fi
    # The verdict the verifier checks before it takes exit 3 as expectations only.
    ((status != REALUSE_EXPECTATIONS_STATUS)) || printf '%s expectations\n' "$STREAMS_VERDICT"
    return "$status"
}

# Whether log $2 holds exactly one streams verdict line, and it is $1.
streams_verdict_is() {
    [[ $(grep -c "^$STREAMS_VERDICT " "$2") == 1 ]] && grep -qx "$STREAMS_VERDICT $1" "$2"
}

# `realuse_check all|CODEC...`: tools/ci/realuse_conformance.sh with the gate build, one
# process per codec side by side (each codec's lines printed in order). Until 2026-12-04
# only the nightly ran it, and a stale loss expectation went unseen from 45eff5c99 on.
# Returns 1 on a stream mismatch, REALUSE_EXPECTATIONS_STATUS when only expectations
# failed, 0 otherwise.
realuse_check() {
    local codecs=($1) codec code status=0 expectations=0
    [[ "$1" != all ]] || codecs=(h264 hevc vvc av1 vp9 av2)
    local -A pid=()
    for codec in "${codecs[@]}"; do
        timed "realuse $codec" env NANOCODEC="$CARGO_TARGET_DIR/gate/nanocodec" \
            tools/ci/realuse_conformance.sh "$codec" >"$CARGO_TARGET_DIR/realuse-$codec.log" 2>&1 &
        pid[$codec]=$!
    done
    for codec in "${codecs[@]}"; do
        code=0
        wait "${pid[$codec]}" || code=$?
        cat -- "$CARGO_TARGET_DIR/realuse-$codec.log"
        if ((code == 0)) && realuse_summary_is "$CARGO_TARGET_DIR/realuse-$codec.log" 0; then
            :
        elif ((code == REALUSE_EXPECTATIONS_STATUS)) &&
            realuse_summary_is "$CARGO_TARGET_DIR/realuse-$codec.log" '[1-9][0-9]*'; then
            expectations=1
        else
            status=1  # a mismatch, or no single matching summary (the script stopped): the revert kind
        fi
    done
    ((status != 0 || expectations == 0)) || status=$REALUSE_EXPECTATIONS_STATUS
    return "$status"
}

# Whether realuse log $1 holds exactly one summary line, with no mismatch and
# expectations matching $2 (a regular expression).
realuse_summary_is() {
    [[ $(grep -c '^realuse conformance: mismatches=' "$1") == 1 ]] &&
        grep -qx "realuse conformance: mismatches=0 expectations=$2" "$1"
}

main "$@"
exit

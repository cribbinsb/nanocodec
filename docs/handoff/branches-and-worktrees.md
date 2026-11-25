# Branches and worktrees: what exists and why

State after the cleanup of 2026-11-25. Anything not listed here should not exist: remove it, or
add it here with its reason and the tool that reads it.

## Branches

| Branch | Why it exists | Who moves it |
|---|---|---|
| `main` | The trunk. All landed work. | Kept equal to `variance-integration` (fast-forward) |
| `variance-integration` | The landing tool's target (`tools/dev/land.sh`, `NC_LAND_TARGET`); identical to `main` | `land.sh` |
| `public` | The published mirror's history (`tools/dev/mirror.py`) | the mirror tool, only on a publish |
| `gh-pages` | The published site's built pages (`tools/web/publish.sh`) | the publish tool, only on a publish |
| `phase0-harness` | The branch the owner's checkout (`~/stuff/cribbinsb/nanocodec`) is on; behind `main` | the owner |
| `bench-arm` | Open work awaiting an owner decision: the Graviton benchmark series' staging and the timing-reference smoothing (V6) | merge or archive once decided |

An agent's branch lives only while its work is open. When the work lands, or is rejected and
recorded in the ideas ledger, the branch is archived (below) and its worktree removed.

## Archived branches

Branches that are not needed day to day are kept under `refs/archive/<name>`: they do not show
in `git branch`, their commits are kept, and any one comes back with

    git branch NAME refs/archive/NAME

`git for-each-ref refs/archive` lists them. On 2026-11-25 this holds 653 branches: experiments
that were rejected or superseded, backups, older variants of landed work, and the snapshot
commits of worktrees that had uncommitted files at the cleanup ("archive: the uncommitted state
of worktree …"). Work that reached the trunk under new hashes was deleted, not archived; its
heads are in the cleanup logs (`~/nanocodec-data/scratch/coordinator/cleanup/`, not durable).

To archive a branch: `git update-ref refs/archive/NAME NAME && git branch -D NAME`.

## Worktrees (`~/nanocodec-data/worktrees/`)

| Worktree | Why it exists | Read by |
|---|---|---|
| `variance-integration` | Where a landing is applied, so no one's working copy is touched | `tools/dev/land.sh` |
| `land-optimistic` | The head a conformance pass is started from | `land.sh --verify`, the coordinator's watchdog |
| `verifier` | The tree the tests half of conformance builds and runs in | `land.sh --verify tests` |
| `verifier-streams` | The tree the streams half of conformance builds and runs in | `land.sh --verify streams` |
| `gh-pages` | The site's `gh-pages` branch, checked out for publishing | `tools/web/publish.sh` |
| `demo-publish` | The browser demo's build tree (a WASM build takes about 15 minutes) | `tools/web/publish.sh`, `release.py` |

Temporary trees, made by a tool for one run and removed when that run is done:

| Pattern | Made by | Remove when |
|---|---|---|
| `<agent or area>` | an agent, for its own work | its work has landed or been archived |
| `release-*` | `release.py` | the release is published or abandoned |
| `chart-build*` | `chart_refresh.py` | the chart run is finished |
| `final-check-*` | `nceval.levels final-check` | the check is finished |

`tools/dev/retention.toml` still protects those three patterns from sweeps while they exist; that
protection is for a run in progress, not a reason to keep a finished one. On 2026-11-25 twelve
finished `release-*` and `chart-build*` trees and about 500 agent trees had been left behind.

## Rules

- A worktree with uncommitted work is not deleted: commit the state on its branch first, then
  remove the worktree, then archive the branch.
- `git worktree remove` without `--force`; never `rm` a worktree directory.
- The owner's checkout is never switched, reset or cleaned by an agent.

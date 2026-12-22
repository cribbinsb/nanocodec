# Project review, 2026-12-22

Reviewed at 7207c7ea9. Method: reading code, docs and tooling, the light static checks in `tools/ci`, and one
small probe of the RTP receiver. Not done: a workspace build, the test suite, any encode, or any new speed or
quality measurement. This is a sample of about 700,000 lines of Rust, not a line-by-line audit.

> **Update, same day:** items 1 (with the lost-frame list), 2, 4 and 7 are done, item 5 has its RTP fuzz target (no
> round run yet), and item 8's error latching is in. Open: struct versioning, items 6 and 9.

## Summary

The foundations are good: layering is enforced, `unsafe` is confined, conformance evidence is strong, and HEAD
passed both its streams and tests verification on 2026-12-20. The problems are two RTP receiver bugs, and more settings and documents than can be kept true.

| # | Priority | Suggestion |
|---|---|---|
| 1 | High | RTP: recover when a sender restarts |
| 2 | High | RTP: bound the memory one unit can hold |
| 3 | Settled | No nightly tests (owner, 2026-12-22); run the wide suites before a release |
| 4 | High | Sync the ideas ledger into git |
| 5 | Medium | Fuzz the RTP parsers; run a new decoder round |
| 6 | Medium | Retire "not screened" preset pins and parameters nothing sets |
| 7 | Medium | Cut and correct the working docs |
| 8 | Medium | Make the C API safer to evolve |
| 9 | Low | Replace `unwrap` in the VVC decoder; group `Encoder` state |

## Bugs found

### 1. A restarted RTP sender can freeze the receiver

`crates/nc-rtp/src/assembler.rs` (`push`) discards any packet whose sequence number is behind the next expected
one. The depacketizer never looks at the SSRC, and `seq.rs` says it omits RFC 3550's probation logic. A sender
that restarts with a lower sequence number is therefore treated as late until it catches up.

**Reproduced:** H.264, sequence restarting from 20099 to 100 with a new SSRC and a key frame first. The next unit
came out after 20,000 discarded packets, and no keyframe was requested. A restart at 40000 recovered at once.

**Fix:** reset the assembler and descriptor state on an SSRC change; for the same SSRC, resynchronise after two
consecutive packets at the new position (RFC 3550 A.1). Request a key unless the restart begins with one.

### 2. A unit without a marker grows without limit

The reorder window only counts packets after a *gap*. Contiguous packets with one timestamp and no marker bit are
all kept, and each push walks them again.

**Reproduced:** 20,000 such packets were all held, with no unit delivered or dropped. The time for 4,000 pushes
rose from 50 ms to 467 ms. The input is untrusted network data, so this is a denial-of-service risk.

**Fix:** cap packets and bytes per unit, drop the unit past the cap and ask for a key; remember how far the walk
got instead of restarting it.

Also, `lost_frames` is only drained through `take_lost_frames`, which the C API never calls, so it grows slowly in
a long C session on a lossy link. Bound it or expose it.

## Process

### 3. Scheduled jobs are off

The verify, janitor and watchdog timers have been off since 2026-12-11, and the owner wants no nightly tests
(2026-12-22). Landings are still verified by `land.sh`. What the nightly alone ran (the full official decoder
suites, fuzz corpus replay, browser engines, Arm checks) now needs a deliberate run before a release.

### 4. The ideas ledger is mostly outside git

`eval/results/levers.jsonl` was last synced on 2026-11-21. The local spool has 16,990 records that the repository
lacks, 3,088 of them idea records. Searches read both, but a clone sees a month-old history and I did not find a
second copy of the spool. **Decided (owner, 2026-12-22):** the repository takes
the idea records only; measurement rows stay in the spool, which still needs a second copy.

### 5. Fuzzing has fallen behind

The last round was 2026-11-23 and found an AV2 crash and VP9 timeouts. Since then the decoder paths changed by:
 195 files changed, 25904 insertions(+), 14785 deletions(-). No fuzz target covers RTP, although it parses raw network input. My probe pushed roughly 90 million random datagrams through the
five payload formats without a panic, but it was not coverage-guided.

**Suggest:** add an `nc-rtp` target that also checks bounded memory, then run a round, AV2 first.

## Encoder configuration

### 6. Too many settings, too few with evidence

- 790 registered parameters.
- 466 of 1,376 pins in the non-SVC preset files sit under a comment saying a value was not screened (text match,
  so approximate). HEVC, H.264 and VVC hold most of them.
- 499 cross-codec or ladder differences are allowlisted as unexplained.
- 129 parameter patterns are non-monotone along the ladder; 13 are justified in their preset files.
- 464 parameters are set by no codec default or preset, and 136 of those default to 0. Some are legitimate
  switches (`grain.enable`, `debug.*`, `ltr.interval`); others look like finished experiments, such as
  `planner.rd_split_stop_*`, `planner.split_selector_d_*` and `planner.flip_tree`.

The checks stop this growing but do not shrink it. **Suggest:** sort the 136 into "user option" and "experiment",
and delete the experiments with their code, as was done for the rate controllers on 2026-12-11. Then remove
unscreened pins in bundles, one codec at a time, starting with HEVC: take the shared default, screen the bundle at
the two end rungs and medium, and keep only pins that earn their place.

On results, the README's own figures point to where work is most visible: H.264 `medium` needs 4.7% more bits
than x264 `medium` on VC-1K, while AV1 and VP9 `medium` run at 0.78x and 0.86x their reference's speed. The
changelog reports level fronts from 9 to 11 December, which also argues for simplifying before adding tools.

## Documentation

### 7. The entry points are out of date

- `docs/STATUS.md` says "updated 2026-11-08", has 1,073 lines and is mostly November history, though `CLAUDE.md`
  sends every agent there first.
- `docs/handoff/next-agent.md` still names a retired branch and worktree as the place to integrate.
- `CLAUDE.md` names tools that no longer exist: `eval/nceval/jreal.py`, `tools/dev/fastbd.py` and
  `aws_measure.py`. `docs/PROCEDURES.md` names at least five missing files. The crate list omits nc-vvc, nc-rtp,
  nc-web and nanocodec, and VP9/AV2 are still described as living on a feature branch.
- `docs/PROCEDURES.md` has 2,366 lines, about 1,860 of them in one section.

**Suggest:** reduce STATUS to one page (current state, open defects, next steps) and archive the rest; delete or
archive `next-agent.md`; cut `CLAUDE.md` to standing rules, moving incident history out; extend a CI check to fail
when a named path does not exist.

## Code

### 8. C API

- Config structs have no size or version field, so adding a field breaks callers built against an older header.
  Add a `struct_size` set by the default function, plus an `nc_version()` call.
- After `NC_ERROR_INTERNAL` the caller must destroy the encoder, but nothing enforces it. Latch the error so later
  calls keep failing instead of using half-updated state.

### 9. Structure

- The VVC decoder has about 85 non-test `unwrap()` calls; the other codec crates have 0 to 4. Each needs a reason
  or an error return, because release and WASM builds abort on a panic.
- `Encoder` holds dozens of fields mixing stream setup, per-frame state and diagnostics. A per-frame struct
  rebuilt for each picture would rule out stale-state bugs.
- `CodecBackend` is implemented with 70 to 90 methods per codec. Splitting it by role (syntax, search inputs,
  filters, references) would make a new codec easier to add and review.
- Several files sit just under the 1,500-line cap (1,499, 1,485, 1,482), a sign of splitting to fit the limit.

## Suggested order

1. Fix the two RTP bugs with regression tests, and add the fuzz target.
2. Sync the ledger.
3. Correct `CLAUDE.md` and shorten STATUS.
4. Delete dead experiments, then clear unscreened pins codec by codec.
5. Make the C API changes together in the next minor release.

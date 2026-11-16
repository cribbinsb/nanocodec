# Mode decision: exact speed-ups (feature/md-exact, 2026-11-16)

Exact work only (streams byte-identical). Worktree `~/nanocodec-data/worktrees/md-exact`, work dir
`~/nanocodec-data/work/md-exact/`:
- `prof.sh TAG codec:preset ...`: box callgrind (`--dump-instr=yes`) on WestWindEasy (W) and Johnny (J),
  QP 37, 30 frames and key-only; per P frame = (30 f − 1 f) / 29. Keeps the binary next to the outputs. Run
  with `nc-remote run --sync ~/nanocodec-data/work/md-exact/prof.sh --fetch remote-out/prof-TAG -- 'bash
  ~/nanocodec-data/work/md-exact/prof.sh TAG hevc:fast av1:fast av1:medium'` (quote the command: `~` must
  expand on the box). The Default preset is `medium`.
- `perp.py BASE_LOG NEW_LOG`: per-P-frame table and stream-hash check from two `prof.sh` logs.
- `fnself.py FULL KEY [N] [--incl]`: per-P-frame cost by function (speed agent 2's, for 30 f).
- `instr.py CG BIN FUNCPAT [MIN_M]`: self Ir per instruction with `objdump -l` source lines.
- `calls.py CG PATTERN`: call counts, inclusive cost per call and callers.
- `sites.py CG BIN CALLER CALLEE`: call sites (with inlined source chain) of CALLEE in CALLER.

Compare only builds of the same base: `land.sh` rebases the branch, and other agents' landings move the
numbers (preanalysis moved HEVC Fast Johnny by -2 % between two of these runs).

## Landed (preset_identity 288/288 each)

Per P frame, W / J:
- b11b2f83c `WindowVariance` (nc-dsp): `Dsp::window_variance` checks the source block, picks the two
  kernels and finds the reference's position bounds once per `Measurer`; `at` / `at_four` check only the
  window's position. The Measurer's own "inside" test and the dispatch asserts were the same test done
  twice. HEVC Fast -0.54 % / -0.12 %; AV1 Fast -0.54 % / -0.83 %; AV1 Default -0.28 % / -0.41 %.
- 9e4a3ce91 AV1 `PricedCdf`: each MV CDF keeps its own `Cdf::bits` table; coding a component drops only
  the CDFs it adapted (before: all 16 CDFs, 47 symbols, about 1300 instructions per NEW price after a
  write). AV1 Fast -0.75 % / -0.34 %; AV1 Default -0.33 % / -0.14 %.

## Tried, not landed

- Whole-sample statistics memo per block (`DecisionScratch::whole_sample`, consulted by `stats_of` and the
  ranking): vs the same base, AV1 Fast +0.14 % / +0.22 %, AV1 Default +0.08 % / +0.13 %, H.264 Default
  +0.61 % / +1.87 % (its psy term then needs a separate energy pass where the ranking's fused pass gave
  it), HEVC Default +0.08 % / +0.33 %, VVC Default -0.17 % / -0.06 %, HEVC Fast 0.00 %. The repeats it
  removes are few per block (below), and the lookups cost as much.
- AV1 per-block inter mode prices (`CurrentBlock::mode_signal_bits`: the signalling bits of NEAREST,
  NEAR 1-3, GLOBAL and NEW found once in `stack_for`, so `mode_bits` adds only the vector difference):
  AV1 Fast -0.05 % / +0.20 %, AV1 Default +0.04 % / +0.18 %. Computing all six up front costs what the
  roughly six prices a block save; a lazy per-mode cache needs `CurrentBlock` to stop being `Copy`.

## Where mode decision goes (before these commits)

- HEVC Fast W: `choose_inter_mode` 20.4 M per P frame (22 %), 7.3 k instructions per call, 81 k calls
  in 30 f. Inclusive children: `refine_codec_seed` 8.6 M (its `measure_four`, 1.6 k per call), exact
  predictions (`predict_into`) 4.0 M, HEVC `mv_candidates` (`predictors`, 650 per call) 2.0 M,
  `mode_bits` 1.3 M (97 per call, 4.7 calls per block). Self 2.9 M, spread thin (the `holds` scans are
  0.3 M).
- AV1 Fast W: `choose_inter_mode` 53 M (20 %). AV1 `mode_bits` 10.3 M (590 k calls, 505 per call; the
  MV CDF refresh was 3.8 M of it before 9e4a3ce91), `Measurer::measure` 1.06 M calls (11.6 per block:
  integer probes 3.5, `best_cheap_vector` 2.8, quarter-stage walk 3.8).
- `Measurer::new`: 172 instructions (204 with the handle) per call, 190-217 k calls per 30 f (planner and
  decision), of which `Plane::padded_view` 57 and a builder `memcpy` (the `with_*` chain moves the
  struct).
- Repeated measurements (counted by caller, 30 f W): 6-10 % of all `measure` calls repeat a vector the
  same Measurer already measured on the Default presets (HEVC Fast: none). The largest group is the
  ranking re-measuring whole-sample cheap vectors (3.5-7.5 %); then crosses of the two refinements
  overlapping (HEVC Default 2.6 %).

## Next candidates

- AV1 `mode_bits` (about 400 instructions per price after 9e4a3ce91): only with lazily found per-mode
  prices (above).
- `Measurer::new`: build in one step instead of the `with_*` chain, and a cheaper `padded_view`.
- HEVC `predictors` (merge and AMVP lists, 650 per block) and `mode_bits`.

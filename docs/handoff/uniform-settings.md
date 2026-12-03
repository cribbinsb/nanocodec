# Uniform settings — handoff

Last updated 2026-12-03 (uniform agent). Owner order: one value across codecs and presets by
default; a deviation needs a measured reason; a cross-codec difference with no syntax reason is a
defect. Source lists: [the readers audit](../analysis/analysis-readers-2026-12-02.md) section
4(c) items 3-11 and [the full review](../analysis/full-review-2026-12-02.md) section 5 and item
1.11. Every figure below is in the ideas ledger (`python3 -m nceval.levers ideas search uniform`).

How the figures read. "Loop" is the instruction fast loop (`nceval.quick --local --fast-loop`,
the 12 DEV clips, CPU = instructions): a ranking, never an adoption. "Screen" is the local
adoption screen (`nceval.quick --local`, the day's draw, 62 or 63 clips, timed on the PC);
`--unify` screens pass with the upper bound at most +0.30. Score = dJ + k·dCPU at the rung's
front slope, with the interval the tool prints.

## What landed

| Commit | Change | Evidence |
|---|---|---|
| 6855878cc, fc94d29c8 | 257 preset pins that equalled the value the rung inherits are gone | exact: preset_identity 387/387 each; 29/29 with two temporal layers |
| 4fa5417a9 | Engine defaults `structure.inherited_depth` 1 and `rate.key_still_boost` 6; H.264 keeps depth 0 and HEVC boost 4 in `DEFAULT_PARAMS` | exact: 387/387 |
| e3e58ee8b | VP9 fast takes the key rate set (`rate.period_ceiling` 1, `rate.prekey_quiet` 1, `rate.key_still_boost` 6) | screen dJ -0.41 %, dCPU +1.57 %, score -0.14 [-0.42, +0.12] (`--unify`) |
| 3d523ca7d | AV2 fast inherits `rate.still_level_damping` 0.5 and key still boost 6 | screen dJ -0.27 %, dCPU -0.23 %, score -0.32 [-0.66, -0.02] |
| 6680e3665 | HEVC faster runs `quant.rd_trim` and `quant.rd_trim_block` | screen dJ -1.47 %, dCPU +1.54 %, score -1.00 [-1.36, -0.66]; the CPU check disagreed in sign, the bound holds under either reading (-0.48) |
| ae6d389cf | AV1 veryfast inherits the key-period ceiling and key still boost 6 | screen dJ -0.49 %, dCPU +0.05 %, score -0.47 [-0.99, +0.04] (`--unify`) |
| dc1cde9ea | VVC faster runs `analysis.zero_sads_from_pre`, as every codec's fastest rung | screen dJ -0.04 %, dCPU +0.10 %, score -0.03 [-0.17, +0.11] (`--unify`) |
| fe75a4c25 | `planner.split_selector` is an engine default 1; on at VP9 veryfast to slow and VVC faster to slower | screens: VP9 veryfast -0.64 [-0.93, -0.37], faster -1.44 [-1.96, -0.99], fast -1.83 [-2.40, -1.37]; VVC fast -0.27 [-0.56, +0.01], faster -0.00 [-0.23, +0.24] |
| 861fd718c | The "pinned before ..." comments carry their figures | comments only |

## The rule each lever ended with

| Lever | Rule now | Measured reason for what differs |
|---|---|---|
| `structure.inherited_depth` | engine 1; off at H.264, the AV1 and VP9 fast rungs, AV2 faster | H.264 screen medium +0.06 [-0.17, +0.28], slower +0.16 [-0.05, +0.43] (fails); AV1 fast loop +0.34, veryfast +0.00; VP9 fast loop -0.06, veryfast +0.13; AV2 faster loop -0.08, screen no verdict |
| `planner.fine_floor_*` (the 8x8 gate) | from medium: HEVC to slower, AV1 and AV2 to slower, VVC to slow; VP9 slow only; never H.264 | H.264: streams unchanged at +1.54 % instructions; VP9 medium screen 11-30 +0.43 / +0.40; VVC slower loop +1.16 (dJ +2.21 %): the rung codes 8x8 ungated |
| `rate.key_still_boost` | engine 6; HEVC 4; off at VP9 veryfast | HEVC: 6 trips its key pulse guard (11-15); VP9 veryfast key rate set screen +0.27 [-0.10, +0.60] |
| `rate.still_level_damping` | engine 0.5; 0 at HEVC, VP9 and AV1 veryfast | VP9 loop medium +0.67, slower +0.22, veryfast -0.20; AV1 veryfast loop +0.98; HEVC 11-19 pulse guard |
| `rate.period_ceiling`, `rate.prekey_quiet` | engine 1; off at VP9 veryfast | as the key rate set above |
| `persist.reuse_level_price` | VP9 medium to slower only | HEVC medium loop +0.01, AV1 medium -0.05 (neutral); VP9 medium without it +0.19 |
| `persist.reuse` | off at H.264 and AV1 veryfast and VP9 veryfast and faster (11-30); on elsewhere | HEVC faster screen stage 1 dJ +1.45 %, dCPU -3.65 %, +0.42; AV2 faster loop +0.51; VVC faster +1.01 |
| `structure.unified` | codec rows (not an engine default: `encoder/construct.rs` reads the caller's own value, 88 of 387 streams change); off at H.264, AV1 but medium, VP9 veryfast, faster and slow, AV2 faster, and each slowest rung (the second reference on every frame instead) | AV1 fast loop +0.51; H.264 medium +0.49; VP9 faster screen -0.01 [-0.55, +0.49]; AV2 faster: streams unchanged |
| `planner.rd_split_context` | on at each codec's first RD-search rung only | HEVC slower loop +0.75 (dJ +2.61 %, instructions -19.25 %); AV1 slower +0.29. Not inert with the search off: AV1 medium +0.02, HEVC medium -0.04 |
| `planner.split_selector` | engine 1; pinned 0 at HEVC faster, slower, veryslow and the slowest rung of AV1, VP9, AV2, VVC | not yet screened there: see "Deferred" |
| `effort.regular_fraction` | 1 but HEVC fast 0.174, AV1 veryfast and faster 0, AV2 faster 0, VP9 fast 0 | HEVC fast without the overlay: loop +1.33 (instructions +9.10 %). VP9 fast: see "In the queue" |
| `quant.rd_trim` (+ `_block`) | on where the trellis is off at AV1, VP9, VVC and HEVC faster | HEVC fast screen stage 1 +0.34; H.264 veryfast loop +0.26 (instructions +3.50 %); AV2 faster -0.09 (its own coefficient trim) |
| `analysis.zero_gate_cell` | per codec: no common fast-end value | 32 in place of 64: H.264 veryfast +0.21, faster +0.37; HEVC faster +0.38, fast +0.41; AV1 veryfast +1.57. 64 at VP9 veryfast +0.93 (dJ +2.17 %), at HEVC medium +0.38. HEVC slow 0: +0.29 |
| `analysis.zero_sads_from_pre` | on at every codec's fastest rung, nowhere else | VVC faster screen above |
| pre-transform skip (AV1, AV2) | AV1 every frame to slow; AV2 non-base frames at faster and fast | AV2 with AV1's rule: loop +0.62 to +1.62 at every rung. AV1 with AV2's rule: see "In the queue" |

## In the queue (uniform agent, 2026-12-03 night)

Each is one local screen; results go into the ledger and, when they pass, into a commit.

1. VP9 fast: `effort.regular_fraction` 1 with `quant.rd_trim_block` 1 (the light overlay goes).
   Alone, before the selector ran there: screen dJ -3.37 %, dCPU +8.08 %, score -1.97
   [-2.64, -1.55]. Bundle on the selector state: dJ -2.92 %, dCPU +8.40 %, score -1.47
   [-2.32, -0.91], run at load 30 to 40 with its CPU check disagreeing (time +3.93 %,
   instructions +6.72 %): being re-checked. It makes the rung about 8 % slower.
2. AV1 `av1.pre_tx_skip` 0 at medium (loop dJ -1.38 %, instructions +4.97 %, score -0.68
   [-1.67, +0.30]), then 0 with `nonbase.av1.pre_tx_skip` 1 at fast (loop -0.21). Slow loop
   -0.95 [-1.56, -0.37], faster -0.32, veryfast +0.11.
3. VP9 veryfast `analysis.zero_gate_cell` 32 (loop dJ +0.07 %, instructions -1.53 %, score -0.56
   [-0.90, -0.28]).
4. VVC faster `analysis.zero_gate_cell` 32 (loop -0.17 [-0.57, +0.18]; 64: -0.11).
5. HEVC faster `planner.split_selector` 1 (loop dJ +0.33 %, instructions -0.24 %, score +0.26
   [-0.14, +0.69]).

## Deferred (not run; the fast-loop figures are the only evidence)

| Arm | Fast loop | Why deferred |
|---|---|---|
| `planner.split_selector` 1 at AV1 slower | dJ +0.08 %, instructions -2.64 %, score -0.13 [-0.49, +0.26] | a slowest-rung screen is 45 to 60 min on two timing cores; run it `--stage1-only` first |
| the same at VP9 slower | dJ -0.21 %, instructions -5.95 %, score -0.71 [-1.14, -0.32] | as above |
| the same at AV2 slower | dJ -0.03 %, instructions -5.28 %, score -0.32 [-0.74, +0.20] | as above |
| the same at HEVC slower | dJ +0.15 %, instructions -1.33 %, score +0.02 [-0.20, +0.25] | as above |
| the same at HEVC veryslow | dJ +0.12 %, instructions -5.51 %, score -0.68 [-1.28, -0.09] | as above |
| the same at VVC veryslow | dJ -0.14 %, instructions -3.60 %, score -0.44 [-0.86, -0.06] | as above |
| `structure.inherited_depth` 1 at VP9 fast | dJ -0.06 %, score -0.06 [-0.55, +0.43] (veryfast +0.13) | low value: neutral in the loop |
| `structure.inherited_depth` 1 at AV2 faster | dJ -0.08 %, score -0.08 [-0.35, +0.12]; screen stage 1 dJ +0.00 %, time +2.18 % against instructions 0.00 %: no verdict | needs one re-run on a quiet machine |

If the six selector screens pass, the pins and the `slowest`-rung exception go and
`planner.split_selector` has no pin anywhere but the layered files.

## Left as found, with the reason

- The HEVC `analysis.zero_gate_cell` ladder (64 64 0 64 0 0) and VVC's (0 everywhere) stay
  checkerboards with figures: every uniform alternative tried lost or was neutral in the loop.
- `rate.cadence_startup_period` 8 stays pinned at the AV1, VP9 and AV2 fast rungs although it
  equals the engine default: those codecs' fixed-QP profile sets 0 beneath the preset.
- About 75 pins equal to their inherited value remain on purpose: fixed-QP-profile names,
  `layers.*`, `resolution.adaptive`, and the levers other agents were changing
  (`analysis.recon_reference`, `decision.static_skip`, `decision.static_zero_vector`,
  `analysis.frame_sample_rows`, `analysis.preanalysis_rows`, the intra gate, the sub-pel search).
- `av1.pre_tx_luma_dominant` 1 and `av1.pre_tx_texture_scale` 8 equal AV2's at every rung but are
  two registered codec parameters: making them one engine parameter is a rename across both
  backends (sharing work, not done here).
- A defect seen and not fixed: with `planner.fine_floor_*` set, H.264 spends +1.54 %
  instructions for unchanged streams.

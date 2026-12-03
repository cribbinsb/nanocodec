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

> **Historical, removed 2026-12-03.** This section predates the one-path bundle and names what it deleted: source analysis and its switch (`analysis.recon_reference`, `ReferenceSource`, the kept source frames), row sampling (`analysis.frame_sample_rows`), even-row statistics (`analysis.preanalysis_rows`), the non-mean pyramid levels (`analysis.pyramid_downsample`), the search's own zero-vector SADs (`analysis.zero_sads_from_pre` is now the only behaviour) and the two-path scene fit. Every codec and preset now analyses against the reconstruction, whole frame, on 2x2-mean levels (docs/handoff/static-detect.md, "One path: built").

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

> **Historical, removed 2026-12-03.** This section predates the one-path bundle and names what it deleted: source analysis and its switch (`analysis.recon_reference`, `ReferenceSource`, the kept source frames), row sampling (`analysis.frame_sample_rows`), even-row statistics (`analysis.preanalysis_rows`), the non-mean pyramid levels (`analysis.pyramid_downsample`), the search's own zero-vector SADs (`analysis.zero_sads_from_pre` is now the only behaviour) and the two-path scene fit. Every codec and preset now analyses against the reconstruction, whole frame, on 2x2-mean levels (docs/handoff/static-detect.md, "One path: built").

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
| `planner.split_selector` | engine 1; pinned 0 at HEVC slower and veryslow and the slowest rung of AV1, VP9, AV2, VVC | not yet screened there: see "Deferred" |
| `effort.regular_fraction` | 1 but HEVC fast 0.174, AV1 veryfast and faster 0, AV2 faster 0, VP9 fast 0 | HEVC fast without the overlay: loop +1.33 (instructions +9.10 %). VP9 fast: see "In the queue" |
| `quant.rd_trim` (+ `_block`) | on where the trellis is off at AV1, VP9, VVC and HEVC faster | HEVC fast screen stage 1 +0.34; H.264 veryfast loop +0.26 (instructions +3.50 %); AV2 faster -0.09 (its own coefficient trim) |
| `analysis.zero_gate_cell` | per codec: no common fast-end value | 32 in place of 64: H.264 veryfast +0.21, faster +0.37; HEVC faster +0.38, fast +0.41; AV1 veryfast +1.57. 64 at VP9 veryfast +0.93 (dJ +2.17 %), at HEVC medium +0.38. HEVC slow 0: +0.29 |
| `analysis.zero_sads_from_pre` | on at every codec's fastest rung, nowhere else | VVC faster screen above |
| pre-transform skip (AV1, AV2) | AV1 every frame to slow; AV2 non-base frames at faster and fast | AV2 with AV1's rule: loop +0.62 to +1.62 at every rung. AV1 with AV2's rule: see "In the queue" |

## Screened on 2026-12-03 after this file was first written

| Arm | Screen (63 clips, draw 2026-12-03) | Outcome |
|---|---|---|
| VP9 fast `effort.regular_fraction` 1 with `quant.rd_trim_block` 1 | dJ -2.92 %, dCPU +9.43 %, score -1.29 [-2.13, -0.76]; CPU check time +4.67 % against instructions +6.71 %; worse reading per clip: upper bound -0.53 | landed eb8f662d6 (the light overlay is gone at VP9 fast; the rung is about 9 % slower, 1.57x medium's speed) |
| AV1 `av1.pre_tx_skip` 0 at medium | dJ -1.37 %, dCPU +5.79 %, score -0.56 [-1.01, -0.22] | landed 3729739e7: default off, medium and slow |
| AV1 fast `av1.pre_tx_skip` 0 with `nonbase.av1.pre_tx_skip` 1 | dJ -0.60 %, dCPU +1.20 %, score -0.41 [-0.59, -0.23] | landed 3729739e7 |
| AV1 veryfast `chroma.feedback_disposable` 0 with `av1.cdef_candidate_per_layer` 1 (from the disposable-frames agent) | dJ +0.34 %, dCPU -2.53 %, score -1.12 [-1.53, -0.70]; one flagged clip on a flat curve | landed 1c676e634 |
| HEVC faster `layers.count` 2, `layers.adaptive` 0 (from the disposable-frames agent) | dJ +1.14 %, dCPU -5.67 %, score -0.60 [-1.63, +0.34], upper bound +0.37; CPU check gap 2.13; pool_dancers +18.6 %, a dark videocall clip +11.6 %; 32 of 63 clips worse than +1 % | not landed (coordinator decides) |

HEVC faster `planner.split_selector` 1: screen dJ +0.04 %, dCPU +0.00 %, score +0.04
[-0.14, +0.22] (`--unify`, upper bound +0.20): the pin is gone; HEVC now pins the selector off
only at slower and veryslow.

Still open from this group: AV1 veryfast and faster with the non-base pre-transform rule (loop
-0.32 at faster, +0.11 at veryfast; they pin the old every-frame rule).

## To redo on the single analysis path

The owner ordered every codec and preset onto analysis on the reconstruction (2026-12-03), with
the source path, sampled rows, even-row pre-analysis and the decimated pyramid deleted. Every
`analysis.*` figure in this file was measured on the old path and is void for adoption. Nothing
below was landed; redo each on the single path.

| Arm | Old-path figure |
|---|---|
| VP9 veryfast `analysis.zero_gate_cell` 32 | screen dJ +0.23 %, dCPU -1.49 %, score -0.39 [-0.57, -0.20] (`--unify`, passed); loop -0.56 |
| VP9 veryfast 64 | loop dJ +2.17 %, instructions -3.00 %, score +0.93; with `analysis.preanalysis_rows` 0: +0.87; worst clips two videocall (+9.61 %, +6.08 %) and one lowlight (+5.76 %) |
| VP9 faster and fast 32 in place of 64 | loop +0.13 and -0.14 (the screen was started and cancelled: no figure) |
| VVC faster 64 / 32 | loop -0.11 / -0.17 |
| 32 in place of 64 at H.264 veryfast, faster | loop +0.21, +0.37 |
| 32 in place of 64 at HEVC faster, fast; 32 at slow | loop +0.38, +0.41; +0.13 |
| HEVC medium 64; HEVC slow 0 | loop +0.38 (dJ +0.63 %); +0.29 |
| AV1 veryfast 32 in place of 64; AV1 medium 32 | loop +1.57 (instructions +2.44 %); -0.00 |
| VP9 medium 32; AV2 medium 32; VVC fast 32 | loop -0.14; -0.19; -0.29 |

`analysis.zero_sads_from_pre` at VVC faster (dc1cde9ea) landed before the order; the recon
agent's rewrite of the `analysis.` preset lines supersedes it.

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

> **Historical, removed 2026-12-03.** This section predates the one-path bundle and names what it deleted: source analysis and its switch (`analysis.recon_reference`, `ReferenceSource`, the kept source frames), row sampling (`analysis.frame_sample_rows`), even-row statistics (`analysis.preanalysis_rows`), the non-mean pyramid levels (`analysis.pyramid_downsample`), the search's own zero-vector SADs (`analysis.zero_sads_from_pre` is now the only behaviour) and the two-path scene fit. Every codec and preset now analyses against the reconstruction, whole frame, on 2x2-mean levels (docs/handoff/static-detect.md, "One path: built").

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

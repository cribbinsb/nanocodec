# AV1 medium and VP9 fast speed loss, 12-02 to 12-04 (2026-12-05)

The benchmark history point for 2026-12-04 (main 06a99aa47, against the 2026-12-02 release
bc39d6fb2; `~/nanocodec-data/bench/bp4-prep/reports/history-compare-2026-12-02..04.txt`)
showed two speed losses on both chips:

- AV1 medium: 97.2 / 79.7 Mpx per CPU-second (c8i / c8g) fell to 91.1 / 73.5 (-6.3 % / -7.7 %),
  with BD-J 1.07 better.
- VP9 fast: 137 / 98 fell to 126 / 92 (-7.8 % / -6.1 %), with BD-J 2.85 better.

Both losses were already visible by 12-03 (history commit 91960d8a7): AV1 medium 97.20 to
92.04 on c8i and 79.68 to 74.55 on c8g, VP9 fast 136.69 to 125.16 on c8i. AV1 medium then fell
further on 12-04 (92.04 to 91.11 on c8i, 74.55 to 73.54 on c8g). The history report confirms
these endpoint speeds and the BD-J point differences.

**The finding (what is and is not established).**

- In the bisected interval (bc39d6fb2..91960d8a7), selected analysis and settings changes
  explain most of the net instruction increase on the moving diagnostic clip.
- The static AV1 clip moves the other way (-1.3 % then -3.1 %).
- Part of the later range (91960d8a7..06a99aa47) is not bisected.
- The edge-copy cut, c8be11928 (VP9 border reads, below), is a demonstrated instance of
  avoidable work.
- Two instruction counts on the PC cannot bound a throughput average across the benchmark
  corpus on two other CPUs. Even numerically, both VP9 diagnostic instruction increases to
  12-04 (+16.4 % moving, +14.2 % static) exceed the magnitude of the reported throughput loss
  (-7.8 % / -6.1 %).
- So this note does not show that the benchmark losses are not waste, and it does not explain
  the benchmark slowdown by itself.
- The fast loops below are ranking only, never adoption evidence.

## How it was measured

- `perf stat -e instructions:u` on the PC, using the benchmark's CBR command as
  `tools/dev/frame_cost.py` builds it.
- 150 frames at the default rung: 474 kbps on the moving clip, 519 kbps on the static clip.
- Clips: `pool_crowd_mot20_02_540p` (moving) and `pool_static_london_bus_540p` (static).
- Binaries: cached gate builds (`tools/dev/binary_for.sh`).
- Per-function figures: callgrind through `frame_cost.py --remote`, 60 frames, mean per
  inter frame (the first 5 inter frames are left out).

These are instruction counts, not time. Two named clips are diagnosis only, not evidence, and
the fast loops further down are ranking only, never adoption evidence.

| Instructions | moving clip | static clip |
|---|---|---|
| AV1 medium: bc39d6fb2 → 91960d8a7 → 06a99aa47 | 8.918G → 10.625G (+19.1 %) → 11.061G (+24.0 %) | 12.624G → 12.460G (-1.3 %) → 12.236G (-3.1 %) |
| VP9 fast: same commits | 7.196G → 8.280G (+15.1 %) → 8.378G (+16.4 %) | 6.168G → 6.671G (+8.2 %) → 7.041G (+14.2 %) |

Byte counts barely move. On the static clip AV1 goes the other way. The benchmark's -6 % to
-8 % is a throughput average over the pool on two other CPUs; two instruction counts on the PC
do not bound it (see the finding above).

## Bisect (first parent, bc39d6fb2..91960d8a7)

Each figure is the instruction change at that commit against the bisect point before it.

### AV1 medium

| Commit | What it is | moving clip | static clip |
|---|---|---|---|
| 174319cec | analysis on the reconstruction, scene grid | +0.513G (+5.8 %) | -1.403G (-11.1 %) |
| 3729739e7 | `av1.pre_tx_skip` 1 → 0 at medium | +0.543G (+6.1 %) | +0.536G (+4.8 %) |
| 81c79b7a3 | one analysis path for every codec and preset | +0.655G (+6.6 %) | +0.085G |
| 0195463b8 | the scene unit becomes the half level | +0.037G | +0.711G (+6.0 %) |
| all others | | within ±0.06G | within ±0.06G |

On the moving clip the first three commits account for the whole change: 1.711G against
1.707G measured.

In the 12-04 window, 3ca5fd54f (layer propagation on at medium) adds +0.372G (+3.5 %) on the
moving clip and +0.681G (+5.7 %) on the static clip. Some commit in 91960d8a7..20b332b5a takes
-0.548G off the static clip; that range is not bisected.

### VP9 fast

| Commit | What it is | moving clip | static clip |
|---|---|---|---|
| e3e58ee8b | key rate set: period ceiling, pre-key quiet, key still boost 6 | +0.027G | +0.689G (+11.3 %) |
| fe75a4c25 | split selector on | +0.367G (+5.2 %) | -0.033G |
| eb8f662d6 | light overlay removed, plus `quant.rd_trim_block` 1 | +0.855G (+11.5 %) | +1.025G (+15.3 %) |
| 81c79b7a3 | one analysis path | +0.078G | -0.810G (-10.5 %) |

- e3e58ee8b was measured by passing its settings as params to 16fee17ad. All of its static
  cost comes from `rate.prekey_quiet=1`.
- The VP9 12-04 rise on the static clip (+0.37G) is not bisected. c5c1834a6 accounts for
  +0.10G of it.

## Per function: where the instructions moved

**81c79b7a3, AV1 medium, moving clip.** Inter frames cost +8.41 %; the streams differ; bytes go
from 166,965 to 166,841.

- Grew, per frame: `sub_pixel_variance_w8` +654k, `variance_w8` +486k, `code_plane` +394k,
  8-wide `put_taps` +313k, `compensable_share` +266k, `code_block` +254k, `measure_four`
  +242k, `measure` +217k, `rank_cached_exact` +209k, `plan_node` +201k.
- Shrank: the 16-wide variance and MC kernels (-244k, -232k).
- Reading: 8-wide kernel instruction totals rose and 16-wide totals fell. That establishes a
  shift in where the work was spent, and is consistent with more small-block search or coding.
  It is a diagnosis, not an observed count: more candidate trials on the same committed
  partitions, a different mix of filter phases, or a changed cost per call would also move
  these totals, and similar byte counts do not distinguish them. "Splits deeper" needs a
  final-leaf histogram, and "not costlier work" needs call counts with instructions per call;
  neither was taken. Analysis-side growth is only about 0.5M per frame (~0.8 %).

**eb8f662d6, VP9 fast, moving clip.** Inter frames cost +14.0 %.

- Grew: MC +1.08M per frame, sub-pixel variance about +1.8M (64-, 16- and 32-wide),
  `cheapest_inter_mode` +259k, `plan_node` +212k.
- Shrank: coefficient cost, coefficient writing and the inverse transform, together about
  -1.3M.
- Reading: the regular settings are consistent with more sub-pel search and fewer coded
  coefficients. The coefficient-cost and coefficient-writing drop is a total, not a measured
  count of coefficients, so this inference carries the same caveat as the AV1 one above.

**3729739e7, AV1 medium.** Inter frames cost +6.75 %. `forward_64` +758k, `forward_32` +749k,
`quantize_words` +488k and trellis +402k: transforms that the pre-transform skip used to avoid.

**174319cec, AV1 medium, moving clip.** Inter frames cost +6.50 %. The new scene pass costs
+326k per frame; the rest is decision shift (64x64 SAD grid +400k, 16-wide variance and MC
about +0.5M).

## The trades: fast loops of reverting each one

Five free local fast loops of reverting each setting, on main 555a79838: 16 clips,
instructions, ranking only (never adoption evidence). Score = dJ + k·dCPU. They are separate
from the earlier landing screens in the last column, which used the sized screen. The fast
loops give no reason to replace the previously screened settings, but do not independently
settle adoption.

| Revert | dJ | instructions | score | What the landing commit recorded |
|---|---|---|---|---|
| AV1 medium `av1.pre_tx_skip=1` | +1.47 % | -5.17 % | +0.74 [-0.37, +1.73], point estimate worse, interval spans zero | dJ -1.37 %, dCPU +5.79 %, score -0.56 |
| AV1 medium `layers.propagation=0` | +1.50 % | -1.80 % | +1.24 [+0.24, +2.41], worse | dJ -0.87 %, dCPU +2.00 %, score -0.59 |
| VP9 fast: overlay back, `rd_trim_block=0` | +3.34 % | -9.43 % | +1.71 [+0.24, +2.86], worse | dJ -2.92 %, dCPU +9.43 %, score -1.29 |
| VP9 fast `planner.split_selector=0` | +1.38 % | -1.21 % | +1.18 [+0.17, +2.20], worse | dJ -2.35 %, dCPU +3.01 %, score -1.83 |
| VP9 fast `rate.prekey_quiet=0` | +0.06 % | -0.76 % | -0.07 [-0.47, +0.31], noise | dJ -0.41 %, dCPU +1.57 %, score -0.14 [-0.42, +0.12] (`--unify`); this is the screen of the three-setting key-rate bundle in e3e58ee8b, not of `rate.prekey_quiet` alone |

In the first four rows the reversal point estimate is worse, but only the interval for AV1
`layers.propagation`, VP9 overlay and VP9 `split_selector` excludes zero; AV1 pre-transform
skip's interval spans zero. Only the `rate.prekey_quiet` fast loop (last row, left columns)
isolates that setting; the landing figure beside it is for the whole bundle.

81c79b7a3 and 0195463b8 were landed on correctness gates by the owner's order; neither has a
single setting to revert. For 174319cec the landing screen at medium read dJ -0.47 %,
dCPU +0.95 %, score -0.33 [-0.86, +0.25].

## Open items

1. **`rate.prekey_quiet` at VP9 fast: isolated lever still open.** The bundle landed under the
   `--unify` allowance (upper bound +0.12), not as a front improvement; that screen covered the
   three e3e58ee8b settings together. The isolated setting costs +11 % instructions on the
   static clip, and only its own reversal fast loop (ranking only) isolates it: it shows
   nothing for it. The owner decides whether to screen reverting it.
2. **81c79b7a3's +6.6 % on AV1 medium moving content has no quality figure.** The kernel
   totals are consistent with more small-block search or coding (see the per-function
   section; not a leaf histogram); this may be a threshold calibration of the recon-based
   analysis. It needs a quality figure before it can be called waste or a gain.

## Landed: c8be11928 (exact)

**The problem.** VP9 inter prediction read the reference border in place only when the whole
plane's coded size equalled its visible size. At 540p (coded height 544), and at widths that
are not a multiple of 8, every block whose tap window crosses the visible edge built a copied
window instead.
That copy was about 2.2 % of VP9 fast's inter-frame instructions.

**The fix.** Each side is now checked separately:

- the top and left borders are always read in place;
- the right and bottom borders only where the coded size equals the visible size.

A direct read also requires the complete tap window to fit the allocation.

**Gain** (instructions):

- VP9 fast, 150 frames: -1.38 % on the moving clip, -1.05 % on the static clip.
- Every VP9 rung at 540p: -0.3 % to -1.9 %.
- 720p: the selected windows are unchanged, which alone establishes no timing result.

**Checks:**

- `preset_identity` for VP9: 90/90 streams identical.
- At 540p, every VP9 rung on three clips (one of them 772 wide): 18/18 identical.
- Landing verify: 242/242 VP9 streams bit-exact in every decoder.

Ledger idea: `vp9-inter-border-read-in-place-per-side-540p-non-multiple-of-8-sizes`.

**Tried and rejected.** Sizing AV1's compound-prediction buffers to the block was exact but
saved only -0.005 % / -0.03 % (ledger idea `av1-compound-prediction-buffers-sized-to-the-block`).
The real cut there would be a reusable scratch buffer, which needs `&mut self` through
`predict_plane`.

## To do: the reviewer's cross-codec note

These are ranked by opportunity. Line numbers are at c8be11928.

1. **AV2.** `crates/nc-av2/src/prediction.rs:203` (the `visible` closure), `:230` and `:404`:
   the single and compound predictors reject any window crossing the picture edge before they
   ask for a region, then gather replicated samples. This can happen even on an aligned
   picture.
   - Profile how often these fallbacks run on encoder-owned, extended references.
   - The public predictor promises results independent of the padding contents (`:124`), so the
     check must not be removed for every caller. An encoder-only path with a known extended
     reference could use that guarantee explicitly.
2. **AV1, scaled references.** `crates/nc-av1/src/inter.rs:171` and `:243`: the scaled paths
   still gather when a window crosses the explicit reference size. A per-side cut like VP9's is
   plausible where the border replicates the normative scaled-reference edge. The ordinary
   unscaled paths (`:71`, `:210`) already read the padded region.
3. **HEVC and VVC: nothing to do.** `crates/nc-hevc/src/inter.rs:263` and
   `crates/nc-vvc/src/inter.rs:144,207` already read the padded region in coded-plane
   coordinates. VVC decoder subpicture and wrap-around clamping has separate semantics.

Review: `/home/mark/nanocodec-data/work/astra-review-vp9-edge-20261205.md`.

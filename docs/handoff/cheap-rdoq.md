# Cheap RDOQ substitute on the fast rungs (`quant.rd_trim`)

Owner: the cheap-rdoq agent (2026-11-21). Worktree `~/nanocodec-data/worktrees/cheap-rdoq`,
branch `cheap-rdoq`; scratch and logs in `~/nanocodec-data/work/cheap-rdoq/`. Literature
item 3 of [literature-ideas-2026-11-21.md](../analysis/literature-ideas-2026-11-21.md).

## What exists (2026-11-21, before this work)

Medium (the Default) runs the full trellis (`quant.trellis` 1, one survivor, chroma 0)
in all six codecs. The trellis is off on every rung below it, except VVC fast, which
has it on. There is no rung where medium lacks the trellis. HEVC, VVC and AV2 have no
veryfast.

| codec | fast rungs: plain quantiser and tail rules | medium |
|---|---|---|
| H.264 | inter rounding 1/5.6 step; JM elimination (8x8 2.3, MB 6, chroma AC 3.9); no shave | trellis λx1.3 |
| HEVC | inter rounding 85/512, intra 171; `hevc.shave_gap` 8 | 109/209, trellis on keys too |
| VVC | faster: trellis off, inter 95, `vvc.shave_gap` 9, `vvc.unit_zero_rd` 0; fast: trellis on | trellis, `unit_zero_rd` 0.5 |
| AV1 | inter rounding 32 (veryfast, faster) / 41 (fast); `av1.shave_min_zero_run` 8; `av1.skip_bias_pct` 60 | trellis λx0.6, P frames |
| VP9 | rounding 1/4 (fast 1/4.5); shave 8 (fast: non-base frames); `vp9.residual_rd` 1 | trellis λx1.139, rounding 1/3.78 |
| AV2 | rounding 32/128; `av2.coeff_trim` 3 (a rate-estimate trailing ±1 trim, P frames) | trellis on P frames |

## The mechanism

`crates/nc-encoder/src/rate_trim.rs`, registered `quant.rd_trim*` (default off). It runs
in place of the trellis, at the trellis's hook or the plain quantiser's tail, only where
the trellis is off. It walks the nonzero levels only, uses no entropy contexts, and
applies three rules with a static rate estimate (AV2's `coeff_trim` model, now shared):

- **Trailing ±1** (`quant.rd_trim_trailing`, on by default with `rd_trim`). From the end
  of block backwards, a ±1 is dropped while its added distortion is below λ times its
  bits. The bits are 2 for the level, 0.3 per zero before it, and the end-of-block class
  difference (log2).
- **Interior ±1** (`quant.rd_trim_interior_bits`, `quant.rd_trim_interior_hf_bits`).
  These are the bits charged to a ±1 before the end of block, ramped linearly from the
  first scan position to the last. This is a rate-aware dead zone for the zero/one
  boundary by frequency position. QP enters through λ against the step.
- **Whole block** (`quant.rd_trim_block`). A block is emptied when its levels' static
  bit estimate, end of block included, is worth more than the distortion they remove.

`quant.rd_trim_lambda_scale` sets the multiple of the mode-decision λ the trims use.
`quant.rd_trim_key` also trims key frames.

Each codec supplies its scan, its λ and the distortion of a level's removal. That
distortion is computed the way its trellis model prices candidates:

- multiply-shift codecs use `level_removal_sse`, in quantiser steps times Qstep²;
- reciprocal codecs use `dequantized_removal_sse`, in coefficient units.

The hook sites, all luma only:

| codec | where | in RD trials |
|---|---|---|
| H.264 | `macroblock::rate_trim_luma`, from `trellis_residual` (inter winner, coefficients re-derived as the trellis does) | no |
| HEVC | `quantise_levels` after the shave | yes |
| VVC | `recon::choose_levels` (coded units) | no |
| AV1 | `code_plane` after the shave (transform-tree leaves not yet) | no |
| VP9 | `code_residuals` after `trim_levels` | yes |
| AV2 | `coeff_trim::Trim::apply`: `quant.rd_trim` replaces the trailing rule by the shared three, chroma included as before | yes |

AV2's `coeff_trim` now calls the shared trailing rule. The streams are identical.

## Ceiling: the existing trellis turned on

Fixed QP (`nceval.fixedqp ab --level quick`, n=24), CBR (`nceval.quick` L1, quality
only), and whole-encode cycles (`aws_cpu_ab`: 4 quick clips, 150 f, CBR 600, 5 rounds).

| rung | fixed QP J | CBR L1 J | graviton3 | graviton4 | zen5 |
|---|---|---|---|---|---|
| h264 veryfast | -1.5 | -1.11 | +8.6 % | +8.8 % | +10.4 % |
| h264 faster | -2.5 | -2.44 | +9.6 % | +9.7 % | +11.8 % |
| h264 fast | -2.1 | -1.49 | +7.3 % | +7.3 % | +8.6 % |
| hevc faster | -3.5 | -2.09 | +13.0 % | +13.4 % | +16.3 % |
| hevc fast | -2.0 | -1.18 | +10.6 % | +10.7 % | +12.4 % |
| vvc faster | -2.7 | -3.55 | +6.2 % | +6.5 % | +8.5 % |
| av1 veryfast | -1.1 | -1.19 | +10.0 % | +9.3 % | +20.2 % |
| av1 faster | -0.7 | -0.89 | +8.2 % | +7.8 % | +13.7 % |
| av1 fast | -1.7 | -2.77 | +11.1 % | +10.1 % | +17.5 % |
| vp9 veryfast | -1.4 | | +8.3 % | +8.0 % | +11.1 % |
| vp9 faster | -3.9 | -3.50 | +10.7 % | +10.6 % | +14.4 % |
| vp9 fast | -2.0 | -3.47 | +11.5 % | +11.1 % | +15.7 % |
| av2 faster | -1.5 | -2.82 | +15.0 % | +15.0 % | +21.1 % |
| av2 fast | -1.2 | -2.34 | +13.9 % | +13.3 % | +19.0 % |

Every ceiling is above 0.5 %, so no codec was skipped.

**The ladder moved during this work.** Preset-ladder commit 29fd9799a renamed and
re-pointed some rungs:

- the old H.264 fast became faster;
- the old H.264 faster was retired;
- the new H.264 fast and AV2 fast run the trellis, so they are out of scope.

The fixed-QP rows marked *old* were measured on binaries with the earlier presets. The
"old fast" row of H.264 is today's faster. The CBR quick screens ran on today's ladder.

## Cheap forms against the ceiling

**Variant names.**

- `trail`: `quant.rd_trim` 1, the trailing rule only.
- `tb`: plus `quant.rd_trim_block` 1.
- `i48` / `i26`: interior bits 4 → 8 / 2 → 6.
- `lX`: `quant.rd_trim_lambda_scale` X.
- `key`: `quant.rd_trim_key` 1.

**Measurement.** Fixed-QP J (`nceval.fixedqp ab --level quick`, n=24, draw 2026-11-21)
ranks the variants. "Share" is the best variant's share of the trellis ceiling.

| rung | trellis | trail | tb | best (J, share) | other notable |
|---|---|---|---|---|---|
| h264 veryfast | -1.5 | -0.6 | -0.6 | tb_l3 -2.8 (187 %) | tb_l2 -2.2, tbi26_l2 -2.4 |
| h264 faster *(old faster, retired)* | -2.5 | -1.0 | -1.3 | tbi26_l2 -2.7 (108 %) | tb_l2 -2.6 |
| h264 faster *(old fast)* | -2.1 | -0.7 | -1.0 | tb_l15_key -1.4 (67 %) | tb_l15 -1.4, tb_l3 +0.5 |
| hevc faster | -3.5 | -1.4 | -1.8 | tbi48_key -2.1 (60 %) | tb_l15 -1.7 |
| hevc fast | -2.0 | -0.3 | -0.4 | tbi48_key -0.9 (45 %) | tb_l15 +0.3 |
| vvc faster | -2.7 | -1.1 | -1.3 | tbi48 -1.4 (52 %) | tb_l3 +1.6 |
| av1 veryfast | -1.1 | -0.3 | -0.5 | tb_l15_key -1.7 (155 %) | trail_key -1.4, tb_l2 +1.1 |
| av1 faster | -0.7 | -0.1 | -0.3 | trail_key -0.7 (100 %) | tb_l2 +2.5 |
| av1 fast | -1.7 | -0.9 | -1.7 | tb_l15_key -1.8 (106 %) | tb_l2 +0.8 |
| vp9 veryfast | -1.4 | -0.3 | -0.4 | tbi48 -0.4 (29 %) | tb_l2 +0.7 |
| vp9 faster | -3.9 | -2.2 | -2.7 | tb_l15 -3.0 (77 %) | tbi48 -2.7 |
| vp9 fast | -2.0 | -0.8 | -0.8 | trail_key -1.1 (55 %) | tb_l2 +0.5 |
| av2 faster | -1.5 | 0.0 | +0.1 | tbi48 -0.3 (20 %) | trail_key -0.3 |
| av2 fast *(now trellis)* | -1.2 | 0.0 | +0.1 | none | |

**What the measurements show.**

- **The interior rule at 1 → 3 or 0.5 → 2 bits never fired.** Those variants equal
  `trail` exactly on every rung. A ±1 the dead zone kept is at least 0.75 of a step,
  and adds at least 0.5 Qstep² when removed. λ is about 0.1-0.6 Qstep², so it takes
  4-8 bits before the rule acts.
- **The λ scale is codec-specific.** H.264 wants 1.5-3. Its plain rounding of 1/5.6
  keeps many levels, and its trellis runs at λx1.3. AV1, AV2 and VP9 veryfast/fast lose
  above 1.
- **AV2's trailing rule is the same rule as its `coeff_trim`** (identical streams). The
  other rules add nothing there. AV2's ceiling needs the contexted trellis.
- **Key frames.** AV1 gains most from trimming key frames at fixed QP. In CBR the AV1
  key variants lost (below).

**CBR stage 1** (`nceval.quick`: L1 24 clips, plus the long-window probe; quality J, no
CPU term):

| rung | candidate | L1 J [90 %] | probe J | worst class (probe) | verdict |
|---|---|---|---|---|---|
| h264 veryfast | tb_l3 | -1.78 [-3.39, -0.29] | -2.11 | lowlight +0.26 | CONTINUE |
| h264 veryfast | tb_l2 | -1.75 [-3.25, -0.26] | -2.02 | lowlight +0.05 | CONTINUE |
| h264 faster | tb_l15 | -0.94 [-1.97, -0.06] | -0.33 | lowlight +0.74 | CONTINUE |
| h264 faster | tb_l2 | -0.18 | +0.89 | crowd +2.82 | KILL |
| h264 faster | tbi26_l2 | -0.10 | +0.57 | crowd +2.64 | CONTINUE |
| hevc faster | tbi48_key | -0.98 [-1.69, -0.28] | -0.91 | static +3.43 | CONTINUE |
| hevc fast | tbi48_key | -0.46 [-1.03, +0.12] | -0.40 | static +2.75 | CONTINUE |
| vvc faster | tbi48 | -1.57 [-2.06, -1.12] | -1.07 | static +1.21 | CONTINUE |
| av1 veryfast | tb | +0.18 | -0.47 | static -0.08 | CONTINUE |
| av1 veryfast | trail_key | +1.04 | +1.05 | static +4.21 | CONTINUE |
| av1 veryfast | tb_l15_key | +3.57 | +3.05 | static +8.13 | KILL |
| av1 faster | tb | -0.38 [-0.87, +0.13] | -0.51 | static +0.28 | CONTINUE |
| av1 faster | trail_key | +0.28 | +0.72 | static +3.32 | CONTINUE |
| av1 fast | tb | -1.38 [-1.86, -0.92] | -1.95 | static -0.68 | CONTINUE |
| av1 fast | tb_l15_key | -0.12 | -0.25 | static +4.25 | CONTINUE |
| vp9 veryfast | tbi48 | -0.63 [-1.06, -0.21] | -0.45 | static -0.16 | CONTINUE |
| vp9 faster | tb_l15 | -1.65 [-2.49, -0.82] | -1.86 | static +1.68 | CONTINUE |
| vp9 fast | trail_key | -0.95 [-1.50, -0.42] | -1.62 | lowlight -0.81 | CONTINUE |

For comparison, the trellis ceiling in CBR L1 is: h264 veryfast -1.11, h264 faster
(old fast) -1.49, hevc -2.09 / -1.18, vvc -3.55, av1 -1.19 / -0.89 / -2.77, vp9
veryfast (not run), faster -3.50, fast -3.47.

**Whole-encode cycles** (`aws_cpu_ab`, 720p CBR 600, 4 clips, 5 rounds). Each cell is
graviton3 / graviton4 / zen5, with the trellis for comparison:

| rung | candidate | candidate cycles | trellis cycles |
|---|---|---|---|
| h264 veryfast | tb | +3.0 / +3.0 / +3.1 % | +8.6 / +8.8 / +10.4 % |
| h264 veryfast | tb_l2 | +4.4 / +4.7 / +5.5 % | |
| h264 veryfast | tb_l3 | +6.7 / +7.6 / +8.5 % | |
| h264 faster (old fast) | tb | +3.0 / +3.0 / +3.0 % | +7.3 / +7.3 / +8.6 % |
| h264 faster (old fast) | tb_l15 | +4.8 / +4.8 / +5.5 % | |
| hevc faster | tb (every trial) | +3.9 / +3.6 / +4.7 % | +13.0 / +13.4 / +16.3 % |
| hevc faster | tb (winner only) | +3.4 / +3.3 / +3.9 % | |
| hevc faster | tbi48_key | +4.2 / +3.7 / +5.6 % | |
| hevc fast | tbi48_key | +3.9 / +3.3 / +4.0 % | +10.6 / +10.7 / +12.4 % |
| hevc faster | tbi48_key after cc5b23785 | +2.3 / +1.8 / +2.9 % | |
| hevc fast | tbi48_key after cc5b23785 | +1.4 / +1.5 / +2.1 % | |
| vvc faster | tbi48 | +1.7 / +1.4 / +2.0 % | +6.2 / +6.5 / +8.5 % |
| av1 veryfast | trail_key | -0.1 / 0.0 / 0.0 % | +10.0 / +9.3 / +20.2 % |
| av1 veryfast | tb_l15_key | -0.6 / -0.8 / -0.4 % | |
| av1 faster | trail_key | -0.1 / -0.6 / +1.1 % | +8.2 / +7.8 / +13.7 % |
| av1 fast | tb | +1.8 / +1.3 / +2.9 % | +11.1 / +10.1 / +17.5 % |
| av1 fast | tb_key | +1.3 / +0.9 / +2.4 % | |
| vp9 veryfast | tbi48 | +0.7 / +0.5 / +0.8 % | +8.3 / +8.0 / +11.1 % |
| vp9 faster | tb_l15 | +1.6 / +1.8 / +2.3 % | +10.7 / +10.6 / +14.4 % |
| vp9 fast | trail_key | -0.4 / -0.4 / -0.6 % | +11.5 / +11.1 / +15.7 % |
| av2 faster | tb | +0.6 / +0.4 / +1.2 % | +15.0 / +15.0 / +21.1 % |

The H.264 and HEVC cost is not rate control. At fixed QP 32, `tb` still costs
+3.4 / +3.2 % cycles (graviton4 / zen5) on H.264 veryfast, and +3.1 / +3.9 % on HEVC
faster, with HEVC instructions +5.3 / +6.2 %. The H.264 pass re-derives the coded
quadrants' forward transforms. An exact HEVC cut, finding the last level through the
coded groups (cc5b23785, identical streams), halved HEVC's cost: tbi48_key went from
+3.3-5.6 % to +1.4-2.9 %.

**Kill criterion** (best cheap form under 30 % of the ceiling at under 25 % of the
trellis's CPU on every codec): not met. These rungs pass it at fixed QP:

| rung | share of ceiling | share of trellis CPU |
|---|---|---|
| VP9 faster | 77 % | about 17 % |
| VP9 fast | 55 % | under 0 % |
| AV1 fast | 100 % | about 16 % |
| AV1 faster | 100 % | about 0 % |
| AV1 veryfast | 127 % | 0 % |
| VVC faster | 52 % | about 23 % |

H.264 and HEVC recover 45-187 % of the ceiling at 35-75 % of the trellis's CPU.

## Adoption (stage 3: `nceval.train run`, base f953cd97d, draw 2026-11-21, k 0.6)

| rung | setting | L3 J [90 %], n=108 | final check J [90 %], n=34 | cycles G3 / G4 / Z5 | verdict |
|---|---|---|---|---|---|
| vp9 veryfast | tbi48 | -0.11 [-0.35, +0.14] | -0.34 [-0.57, -0.04] | +0.7 / +0.5 / +0.8 % | landed |
| vp9 faster | tb_l15 | -1.59 [-1.96, -1.24] | -3.20 [-4.06, -2.75] | +1.6 / +1.8 / +2.3 % | passed on the old faster; not landed (below) |
| vp9 fast | trail_key | -1.26 [-1.64, -0.87] | -0.87 [-1.50, -0.63] | -0.4 / -0.4 / -0.6 % | landed |
| vvc faster | tbi48 | -0.61 [-1.16, -0.05] | -1.69 [-2.08, -1.42] | +1.7 / +1.4 / +2.0 % | landed |
| av1 fast | tb | -0.01 [-0.36, +0.35] | -1.19 [-1.67, -1.05] | +1.8 / +1.3 / +2.9 % | ejected (L3 ambiguous) |

Second round, after the cheaper AV1 hook (eb55cd325) and on VP9 faster's new settings
(base eb55cd325, same draw, k 0.6):

| rung | setting | L3 J [90 %], n=108 | final check J [90 %], n=34 | cycles G3 / G4 / Z5 | verdict |
|---|---|---|---|---|---|
| av1 veryfast | tb | -0.70 [-0.90, -0.51] | -0.11 [-0.37, +0.10] | -0.7 / -0.6 / -0.1 % | landed |
| av1 faster | tb | -0.16 [-0.34, +0.02] | -0.40 [-0.61, -0.18] | +0.2 / 0.0 / +0.9 % | landed |
| av1 fast | tb | -0.34 [-0.68, +0.02] | -1.19 [-1.67, -1.05] | +1.2 / +0.9 / +2.3 % | landed |
| vp9 faster | tb_l15 | -0.48 [-0.73, -0.24] | -1.25 [-1.76, -0.80] | +1.2 / +1.3 / +0.9 % | landed |

Notes on the landed rungs:

- **VP9 fast** passed with one rate-ceiling note: 0.44 % mean over target, against the
  anchor's 0.19 % + 0.25.
- **VP9 faster was not landed.** The preset-ladder agent re-pointed VP9 faster
  (7ed51f7ef, 15:07) while this arm was being checked. The pass was measured on the old
  settings, so the value is not carried onto the new rung unscreened.
- **preset_identity** (ed0fb6739 against the presets, VP9 faster included at that
  point): 342/378 identical. The only streams that change are VP9 veryfast, faster and
  fast, and VVC faster, 9 each. After the VP9 faster drop, only veryfast, fast and VVC
  faster change.
- **Landing conformance** for VP9 and VVC: every shipped preset bit-exact in every
  decoder.
- **static_recovery** was not run. The change is quantiser decisions only: no frame
  structure, references or rate-control code.

## Every codec and preset

| codec | veryfast | faster | fast | medium, slow, slower |
|---|---|---|---|---|
| H.264 | not adopted: CPU (tb +3.0 %, tb_l3 +7.6 % cycles for L1 -1.78 %) | not adopted: tb_l15 L1 -0.94 % at +5 % cycles | trellis on since 29fd9799a: rd_trim does not run | trellis on: rd_trim does not run where the trellis runs |
| HEVC | no rung | not adopted: L1 -0.98 % at +2.3 % cycles | not adopted: L1 -0.46 % at +1.7 % | as above |
| VVC | no rung | **adopted** tbi48 | trellis on | as above |
| AV1 | **adopted** tb (after eb55cd325) | **adopted** tb (after eb55cd325) | **adopted** tb (after eb55cd325; first round L3 ambiguous on CPU) | as above |
| VP9 | **adopted** tbi48 | **adopted** tb_l15 (re-screened on the faster of 7ed51f7ef) | **adopted** trail_key | as above |
| AV2 | no rung | no gain: trailing = `coeff_trim`, others +0.0..+0.1 at λx1 | trellis on since 29fd9799a | as above |

Medium has the trellis in every codec, so there is no rung where the cheap form could
replace a missing trellis.

## Existing zero-out gates

The whole-block rule sits beside the codecs' own gates and does not replace them:

- H.264 JM elimination and `h264.residual_rd_lambda`;
- `vp9.residual_rd`;
- `av1.skip_bias_pct`;
- `vvc.unit_zero_rd`;
- `planner.zero_out_gate`, which decides 64-point units against four 32-point leaves.

Those gates price whole macroblocks, units or CUs with the real syntax. The shared rule
prices one transform block with the static estimate. On top of the existing gates, the
block rule added fixed-QP J of:

| rung | block rule's addition |
|---|---|
| H.264 (old faster) | -0.3 |
| HEVC faster | -0.4 |
| VVC faster | -0.2 |
| AV1 fast | -0.7 |
| VP9 faster | -0.5 |

So it is complementary to them. Folding those gates into the shared rule would change
streams on every rung that uses them, and would need its own screen.

## Open

- **H.264 cost.** `rate_trim_luma` re-derives the coded quadrants' forward transforms,
  because the fused 8x8 forward-quantise kernel keeps no coefficients. Keeping the 4x4
  coefficients out of `transform_luma`, or adding a coefficient-keeping 8x8 kernel,
  would remove that. H.264's quality gain is real: on veryfast it is above the trellis's
  at fixed QP. Today the CPU, not the quality, blocks it.
- **The offline fit (literature item 3a) was not done.** No log of the trellis's
  decisions by position and QP was fitted. The interior bit charges were instead ranked
  by a coarse grid at fixed QP (1 → 3, 0.5 → 2, 2 → 6, 4 → 8) on the day's quick draw.
  Only 4 → 8 changed streams.

## AV1: why the static model stops short (diagnosis, 2026-11-21)

The coordinator and the owner asked whether AV1's "no" was real or an implementation
problem.

**Method.** A diagnostic build (not landed) ran the trellis at λx1. On the same plain
luma levels it also ran rd_trim's trailing and whole-block rules, and logged both. Clips:
4 quick clips, 40 f, qindex 150.

| measure | AV1 fast | AV1 faster | VP9 faster | VP9 fast |
|---|---|---|---|---|
| trailing ±1: static against exact coded saving (`CoeffCdfs::cost` / `coeff::cost`, end of block re-coded), correlation | 0.83 | 0.80 | 0.94 | 0.90 |
| the same, static / exact bits | 0.92 | 1.03 | 0.83 | 0.85 |
| plain ±1 levels on which rd_trim and the trellis decide alike | 83 % | 91 % | 98 % | 97 % |
| blocks with identical levels | 26 % | 25 % | 37 % | 37 % |
| plain ±1 levels the trellis zeroes | 27 % | 14 % | 4 % | 4 % |
| isolated interior ±1s the trellis zeroes (both scan neighbours zero) | 35 % | | 2.6 % | |
| non-isolated interior ±1s the trellis zeroes | 11 % | | 0.3 % | |

**The real limit.** On AV1 the trellis drops interior ±1s, mostly isolated ones (35 %
against VP9's 2.6 %). Whether such a drop pays depends on the CDF contexts of the
neighbourhood (the base/BR contexts read five neighbours over the next two
anti-diagonals), and no static per-position charge reproduces it. An isolated-only
interior rule (`rd_trim_interior_isolated`, tried and removed) at 2 → 6, 4 → 8 and 8
bits gave these fixed-QP J results:

| rung | 2 → 6 | 4 → 8 | 8 | tb alone |
|---|---|---|---|---|
| fast | -1.5 | -1.1 | +1.7 | -1.6 |
| faster | -0.3 | -0.2 | +2.7 | -0.3 |
| veryfast | -0.5 | -0.5 | +2.5 | -0.5 |

**The existing trims** (fixed QP; fast / faster):

| setting | fast | faster |
|---|---|---|
| shave and skip-bias off, no rd_trim | +1.4 | +0.7 |
| rd_trim with them off | -1.3 | -0.3 |
| rd_trim with them on | -1.6 | -0.3 |
| trellis with them off | -1.9 | -1.0 |
| trellis with them on | -1.7 | -0.7 |

They overlap: rd_trim takes over what the shave and skip-bias rules did, and is neither
double-counted nor blocked. Rounding 48 with rd_trim loses (-0.5 / +0.8).

**AV1 fast is a quality gain held back by CPU.**

- Fixed QP: rd_trim -1.6..-1.8 against the trellis's -1.7.
- CBR: L1 -1.38 % against the trellis's -2.77 %.
- Train L3 quality was -1.35 %, per class: bodycam -0.87, crowd -1.09, drone -3.24,
  lowlight +0.01, pan -2.68, static -0.77, videocall -0.79. The final check was
  -1.19 %.
- J was -0.01 % only through the CPU charge, +2.2 % x 0.6.
- Callgrind (crowd, CBR 600, 20 f): +0.41 % instructions, mostly different coding.
  Self cost: `code_plane` +6.1 M and the forward transforms of intra-cache misses
  +1.8 M.

eb55cd325 keeps the intra-cache reuse with rd_trim on.

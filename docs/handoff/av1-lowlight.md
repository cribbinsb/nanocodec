# AV1 low-light speed (handoff)

Owner: av1-lowlight agent, branch `feature/av1-lowlight` (2026-11-16).
Goal: `docs/analysis/zen5-fixed-qp-goal.md` (AV1 Faster against SVT-AV1 M12 on
the Zen 5 Fixed QP chart; `lowlight_city_night` was most of the gap). Every
result below is also in the goal record; this file is the map.

## Landed

- **a5ea5528f (exact): CDEF units from the coded-unit map.** The decoder's
  `CdefMap` is shared (`nc-av1/src/cdef_map.rs`); the block writer records
  non-skipped 8x8 units as it codes `skip`, and reuse frames filter through
  the decoder's band driver. Lowlight Faster q184: CDEF 3.46M -> 2.78M Ir per
  P frame, P frame -2.2 %.
- **2822a99fc: AV1 Faster = f-c3n + `rate.prekey_quiet` 1.** Final-check
  quality J -9.78 %, x86 CPU +14.0 %, Zen 5 chart path 376 -> 340 fps.
- **727f97482: preset pins.** Fast, Faster, l2-fast and l3-fast pin
  `decision.exact_rank_margin` 1.1, `av1.keyframe_cfl` 0 and (Fast family)
  `av1.cdef_search_row_step` 4, which the Default's 79d53ba8b bundle had
  leaked into them (key CfL alone +45-52 % of a lowlight key frame).
  `preset_identity`: the fast family matches pre-79d53ba8b, Default/Slow
  match head.
- **`av1.key_linear_rate_eob_share`** (default 0): SVT's linear coefficient
  rate on key-frame trials below an end-of-block share. Measured and not
  adopted (below).
- **The shared CfL prediction-SSE kernel** (`nc-dsp/src/cfl_sse`,
  `Dsp::cfl_sse`; this branch's last commit): scalar reference, AVX2 (also
  the AVX-512 tier), NEON and SIMD128 on the shared `simd::I16Lanes`;
  checkasm `check_cfl_sse` ok on AVX2, AVX-512 and SIMD128 (2.74 M cases).
  The AV1 key CfL slope search (`cfl.rs`) uses it; the early exit is gone
  (a rejected candidate's full sum is still >= the best, so decisions are
  unchanged). AV2's encoder has no CfL search, so there is nothing to share
  there. Gemini's `feature/gemini-av1-10bit` (bdb70310f) adds CfL
  *prediction* SIMD for the decoder on the same lanes; it does not cover the
  SSE. checkasm also ok on NEON (Jetson, 2.89 M cases); `preset_identity`
  72/72. Lowlight Default key frame (x86, q184): 2072M -> 1922M Ir (-7.2 %;
  search plus SSE 264M -> 114M). Jetson, chart builds, crowd 720p, min of 3:
  all-key Default 6 f cycles -5.15 % (instructions -8.76 %); Default CBR 600
  31 f cycles -1.74 % (instructions -3.56 %).

## Measured and not adopted (patches kept)

- **Per-64x64 static CDEF skip** (`~/nanocodec-data/work/av1-lowlight/cdef-static-rejected.patch`):
  -2.7..-5.6 % lowlight P-frame Ir for +1..+3 % bytes on lowlight and
  -0.15..-0.27 dB on crowd. Static residual-coded blocks are where CDEF holds
  back noise.
- **Pre-analysis per-block loop:** about 55 scalar instructions per 8x8
  block; restructuring it did nothing. The lever is a wide SIMD statistics
  kernel (kernel sharing's area), not a static skip.
- **Linear key coefficient rate** (`av1.key_linear_rate_eob_share` 1): key
  frames -32..-43 % Ir; chart +2.2 % (Faster), +1.4 % (Fast), +6.0 %
  (Default); but the Faster final-check is quality J +1.04 % WORSE with a
  +1.28 dB static key pulse. At equal bytes a static key loses 0.23 dB. The
  end-of-block-share threshold buys little: share 0.25 saves 6 % of key Ir.
  Dense blocks hold the time and the misprice.
- **Prefilled coefficient-cost walk** (Gate C in `entropy-cost.md`;
  `walk/walk-prefill-rejected.patch`): exact, but Jetson cycles +0.5..+1.8 %.

## Open

- Key-frame cost: a magnitude-aware cheap rate estimate for dense blocks is
  the remaining stream-changing route (not started).
- Our Faster still codes more non-skip 8x8 units than M12 (lowlight about
  1650-1980 against 850 direction searches), and our luma CDEF 8x8 filter is
  about 730 Ir against M12a's 460 (8-bit lanes).

## Tools

`~/nanocodec-data/work/av1-lowlight/`: `rbuild.sh` (box release build of a
worktree, retried), `lens.sh` (box lens), `q/quality.py`, `q/cg.sh`
(lowlight callgrind per P frame), `pulse/pulse.py` (per-frame key PSNR and
bytes with the rate log), `pulse/keyeff.sh`, `fc/` (chart plans, QP
matching, screens, final-checks, c8a timing `t1`-`t3`).

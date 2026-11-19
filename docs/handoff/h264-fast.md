# H.264 Fast: speed point toward openh264 (H.264 Faster agent, 2026-11-09)

**Naming (2026-11-10).** H.264 has two presets like every other codec: the
Default and H.264 `fast`. H.264 `fast` carries the settings built here (first
named H.264 `faster`); the earlier Fast, the Default with `quant.trellis` 0, was
dropped (BD within 0.3% of today's Fast on the chart, ~5% slower on the
Jetson). Below, **old-fast** is that earlier set, the baseline of every screen;
paths under `h264-faster/` are the original agent's work directories.

Goal (Mark via coordinator): an H.264 preset as close as practical to
openh264's speed on one Jetson core while still clearly beating openh264 on
J_real; Mark asked whether CAVLC would help. Worktree
`~/nanocodec-data/worktrees/h264-faster`, data
`~/nanocodec-data/work/h264-faster/` (`cost.py` host callgrind per config,
`screens/` J_real screens and `queue.sh`, `trend/trend.py` single-key
long-GOP trend, `prof/` Jetson stage profile, `cavlc/` CAVLC cost); Jetson
`~/nanocodec-data/work/h264-faster/{jt.py,jt*.log,prof.sh}`.

## Default/Fast ratio (h264-presets agent, 2026-11-10)

One build (796367cb), each preset at its chart QP (600 kbps rung, 150 f
720p: lowlight_city_night 38/39/39, crowd_mot17_09 44, bodycam_bc1 46 for
Default / old-fast / Fast). Jetson core 3, warm-up + 5 rotated rounds under
`jetson-timed.sh`, median, geomean of the three clips (spread under 1%):

| | Jetson ms (fps) | Default / x | x86 callgrind instr. | Default / x |
|---|---|---|---|---|
| Default | 10.27 (97.3) | 1 | 7.01 G | 1 |
| old-fast | 9.71 (103.0) | 1.06x | 6.53 G | 1.07x |
| Fast | 9.22 (108.4) | **1.11x** | 6.11 G | **1.15x** |

Per clip (x86 instructions): lowlight 1.29x, crowd 1.11x, bodycam 1.06x.
The chart's earlier x86 point for this set (262 fps, 1.56x the Default) was
a timing outlier: x264 medium paired with it also ran 17% faster than in
the Default's window. The PC was too loaded to re-time it, so the chart's
x86 Fast is the Default's time scaled by these instruction ratios (193 fps).
On the chart BD the two Fast sets were within 0.3% (-12.1% vs -11.8% vs x264
medium) and TRAIN J_real favoured this one (-1.5 at k 0.6), so it became
H.264 `fast`. Scripts and raw data: `~/nanocodec-data/work/h264-presets/`
(`pt.py`, `t-jetson.json`, `cg-x86.json`).

**Update (2026-11-10, h264-default-q):** the Default took its quality set
(h264.md "Default quality set"; H.264 `fast` pins it back): Default / Fast is
now ~1.42x crowd / ~1.27x bodycam Jetson cycles, 1.45x x86 instructions at
the rate-matched QPs. The text below is the state before.

The ratio is far below the 1.5x rule. Default quality levers that were
turned down for CPU rather than quality, now worth a k 0.1 screen:
- `h264.split_gate_lambda` 0.8 (h264.md, "Not adopted"): crowd PSNR BD vs
  openh264 -1.3% -> -3.8%, high rate +12.9% -> +2.0%; +14% instructions at
  QP 37, free at QP 45. Rejected only against the openh264 speed target.
- Trellis extensions (trellis.md next steps): chroma and Intra_4x4 are not
  trellised; states/lambda untuned for H.264.
- `h264.residual_rd_lambda` luma: quality -0.2 / -0.4%, +3.9% CPU, worst-1%
  NEG +3.4% (weak; last).

## Rate-matched speed gap

Jetson core 3, 150 f 720p, median of 3 rotated rounds (`jt.py`, under
`jetson-timed.sh`), at QPs that match openh264's file size (crowd09 QP 39
vs openh264 QP 38, bodycam_bc1 45 vs 48; sizes within 3%):

| | crowd09 | bodycam_bc1 |
|---|---|---|
| openh264 (medium, CAVLC) | 10.3 ms (97 fps) | 12.1 ms (83 fps) |
| old-fast | 12.3 ms (81 fps), 1.19x | 14.6 ms (69 fps), 1.21x |
| H.264 Fast | 11.6 ms (86 fps), 1.12x | 14.1 ms (71 fps), 1.17x |

The gap at matched rate is ~1.2x, not the 1.5-1.9x that fixed-QP fps
comparisons suggest (openh264 at a given QP spends fewer bits).

## Stage profile of old-fast (Jetson perf, self time)

| stage | crowd QP 39 | bodycam QP 45 |
|---|---|---|
| mode decision: inter ranking + sub-pel | 22.8% | 19.3% |
| analysis / ME (pre-analysis, HME, full-pel) | 15.9% | 21.7% |
| transform + quant | 14.1% | 12.5% |
| MC for coding + recon + copies | 11.2% | 10.4% |
| entropy (CABAC bins, contexts, syntax) | 11.1% | 6.5% |
| frame / MB control | 9.5% | 10.3% |
| partition + skip/zero tests | 7.1% | 6.5% |
| deblocking | 4.9% | 6.2% |
| intra | 2.5% | 5.4% |
| RD rate estimation | ~0.5% (`mode_bits`) | |

RD rate estimation is negligible in old-fast: trellis and `residual_rd`
are off, so the CABAC bit-cost tables are unused; ranking uses fixed bit
guesses and the JM-scale `coefficient_cost`.

## CAVLC: rejected (desk estimate, measured inputs)

- Speed: only entropy coding gets cheaper (no RD rate model to simplify).
  openh264's CAVLC costs ~30% of our CABAC instructions per frame
  (h264-vs-openh264.md), so ~-7.5% crowd, ~-4.5% bodycam, ~-6% overall.
- Bits: CAVLC vs CABAC inside the same encoder (`cavlc_cost.py`, fixed QP
  30-42, 4 clips, PSNR-Y BD): openh264 +9..+21% (mean +14%), x264
  +9..+18% (mean +12.5%); +10..+33% at QP 42 (the low rates we target).
- J at k 0.6 ~ +13 - 0.6 x 6 = **+9**: fails, and would spend most of the
  -21% margin over openh264. Not implemented.

## Lever screens (J_real vs old-fast, k 0.6, dCPU = Jetson:host 2:1)

| lever | host P instr. | Jetson crowd / bodycam | J_real (stage) | verdict |
|---|---|---|---|---|
| `h264.inter_zero_luma_scale` 2 | -9.0% | -10.7 / -6.3% | -3.4 (proxy-4), crowd +6.3, worst-1% +3.9 | WORSE (guards) |
| `h264.exact_ranking` 0 | -9.0% | -7.8 / -8.3% | -1.4, crowd +4.9, pan +6.2 | WORSE |
| `decision.codec_subpel_seed_lambdas` 1 / 0.3 | -7.1 / -4.7% | -7.0 / -4.5% (1) | +9.2 / +2.5, crowd +30 / +10 | WORSE |
| `decision.psy_strength` 0 | -4.0% | -3.5 / -1.2% | +0.4, pan +6.2 | WORSE |
| `decision.intra_gate_variance` 150 / 80 | -3.6 / -1.3% | -0.9 / -3.2% (150) | +1.7 (proxy-6) / +0.2 | WORSE / no gain |
| `analysis.window_half_width` 2 + `_height` 0 | -1.6% | -2.4 / -4.5% | +2.3, crowd +5.9 | WORSE |
| `h264.inter_zero_luma_scale` 1.5 | -5.2% | -6.9 / -4.4% | -1.6 (TRAIN), crowd/lowlight +3.3 | WORSE (guards) |
| `h264.inter_zero_luma_scale` 1.25 | -2.8% | -4.5 / -2.4% | -1.1 (proxy-6), no guard | ambiguous |
| `decision.subpel_quarter_needs_half_move` 1 | -2.5% | -2.0 / -0.8% | -1.0 (proxy-6), no guard | ambiguous |
| `h264.inter_zero_chroma_scale` 2 | -1.9% | -3.2 / -1.0% | -1.6 (proxy-6) BETTER | **long-GOP FAIL** |
| zl 1.25 + zc 2 | | -7.7 / -2.6% | -2.9 TRAIN BETTER, no guard | **long-GOP FAIL** |
| zl 1.5 + zc 2 + qhm | | -11.9 / -5.5% | -3.6 (proxy-6), crowd/pan/static +4..5 | WORSE |
| zl 1.25 + zc 2 + qhm | | -9.0 / -3.7% | -3.2 TRAIN, static +4.4 | WORSE |
| **zl 1.25 + qhm (H.264 Fast)** | ~-4.3% | **-6.1 / -3.4%** | **-1.5 TRAIN BETTER** (quality +1.4 / +0.7, no guard, periodic pulse -0.01 dB) | landed |

Under 1% host: split gate 48/64, split refine 1, intra4x4 gate 48, HME
level-1 gate, static zero vector, exact-rank margin, cheap-vector cap,
distortion row step 2 (+0.25%), sub-pel skip variance.

**Chroma zero bound fails long GOPs.** Single-key 300-frame CBR 600 kbps
(`trend/trend.py`, PSNR-YUV 6:1:1 per third, vs old-fast): zc 2 decays
pan_jaad_0223 -0.34 / -0.52 / -0.70 dB and static_meva_hospital -0.21 /
-0.52 / -0.64 dB (zc 1.5: -0.17..-0.34; 1.25: -0.08..-0.16): skipped chroma
residual accumulates over P chains. The 150-frame screens do not see it.
The luma bound at 1.25 and the bundle zl 1.25 + qhm stay flat (pan -0.17 /
-0.15 / -0.19, static -0.15 / -0.20 / -0.20, crowd and bodycam ~0).

## Board row vs openh264 (VAL natural, 150 f, CBR ladder, full gate)

`nanocodec-h264@fast` (then `@faster`) at 11d9c020 (page
`reports/realboard-2026-11-09-2141.md`): J_real **-21.6%** (J full -22.2%,
J low -21.1%; Default row at 58b3314: -21.2%), PSNR-YUV -22.8%, VMAF NEG
-28.5%, MS-SSIM -15.2%, worst-1% Y / NEG -12.2% / -24.2%, 0/11 clips
worse on J full. Per class J full / J low: bodycam -24.4 / -24.8, crowd
-26.2 / -28.4, lowlight -21.3 / -28.7, pan -31.8 / -35.2, static -7.2 /
**+11.8%** (Default +9.4%; anchor non-compliant on 3/3 static clips),
flicker +0.18 dB (Default +0.19). vs x264 veryfast (context): -15.6%.
Same weaknesses as the Default (static low rates, flicker), none new.

## Conclusion and next steps

Registered parameters do not close the gap: everything that saves more than
~3% trips a class guard (crowd, pan or static +3..+10%) or a long-GOP
trend. H.264 Fast takes the two quality-safe levers (~-5% Jetson); the
rest must come from exact structural speed-ups (no screen needed), ranked by
stage share:

1. Mode decision / sub-pel (19-23%): sub-pel candidates are pre-ranked with
   bilinear `sub_pixel_variance` in `Measurer::measure_four` (~2.7 calls/MB,
   ~300 instr each) before the exact 6-tap ranking. The parked lazy
   half-sample planes (h264.md) were slower; any rework must beat that.
2. Transform/quant (13-14%): fused per-MB residual -> fdct -> quant and
   dequant -> idct -> add kernels (h264.md next step 4).
3. Analysis / ME (16-22%): pre-analysis 4x4 sub-SADs per 8x8 every frame
   (h264-vs-openh264.md item 5), shared by all codecs.
4. Entropy (6-11%): bit-serial CABAC renormalisation (h264.md "CABAC").

## Exact speed-ups (h264-exact agent, 2026-11-09)

Byte-identical structural work on the control code (kernels are the SIMD
agent's). Worktree `~/nanocodec-data/worktrees/h264-exact`, data
`~/nanocodec-data/work/h264-exact/`: `ident.sh A B` (96 streams: six codecs,
Default + h264-fast/old-fast/balanced, HEVC Fast, AV1 Fast, VP9 Fast, two QPs,
CBR 600 and 100 kbps), `cg.sh BIN TAG` (H.264 Fast callgrind, crowd QP 39 +
bodycam_bc1 QP 45, 13 f), `cgx.sh A B` (all-codec callgrind deltas),
`cgf.py` / `cgl.py` / `cglf.py` / `cgi.py` (per-function, per-line and
inline-site attribution of callgrind profiles; `cgi.py` needs
`--dump-instr=yes`), `ship.sh NAME REV` (build on the Jetson into
`work/h264-exact/bin/NAME`); Jetson `work/h264-exact/{jt.py,jperf.py,jprof.sh}`.

| commit | change | host instr. crowd / bodycam | Jetson instr. crowd / bodycam | Jetson time (5 rounds) |
|---|---|---|---|---|
| source energy | psy term + intra gate share one source-energy value, from the pre-analysis 8x8 moments (exact sum kept in `BlockStats`) | -1.0 / -1.4% | -1.2 / -1.6% | -0.8 / -1.0% |
| dead zone | `apply_planned_dead_zone` skipped at `min_level` 1 (a no-op over every coded block) | -2.2 / -2.8% | -1.5 / -2.1% | -1.6 / -1.9% |
| deblock bS | bS per edge (intra and vector tests once per edge), tC0 by indexA row | -1.0 / -1.1% | -0.7 / -0.8% | |
| total (first landing) | | | **-3.3 / -4.5%** | |
| intra edges | Intra 16x16 / chroma neighbours gathered once per block and plane (`predict::Edges`), plane mode by ramp | -2.8 / -4.3% | (with the next two) | |
| directional | vertical / horizontal predictors built by whole rows, not a per-sample `from_fn` | -1.3 / -2.1% | | |
| chroma src | chroma mode choice takes the source views once | -0.2 / -0.3% | -1.7 / -4.7% (three together; single-step Jetson builds of "intra edges" were stale, see gotchas) | -1.2 / -2.2% (5 rounds) |
| rank index | ranking closures tell cheap vectors by first-occurrence index, no `holds(cheap)` search | -0.3 / -0.4% | | |
| deblock table | thresholds of every qPav / QPc built once per picture; tC0 by masked bS | -0.55 / -0.6% | | |
| total (second landing) | | | **-6.2 / -10.4%** vs the start | |
| intra in place | `predict_intra` predicts each mode on the stack and copies it into the macroblock buffer only while it wins (no iterator-minimum moves of 256-byte predictions) | -2.0 / -3.2% | (with the next) | |
| search stats | the exact-filter ranking reuses the search vector's statistics measured to seed refinement (H.264 has no planner stats: it was a second variance pass per block) | -1.4 / -1.8% | -2.3 / -4.0% (two together) | -2.0 / -3.5% (5 rounds) |
| total (third landing) | | | **-7.8 / -13.4%** vs the start | |
| per-leaf copies | `code_leaf` saves only `lambda_scale` (not the whole `DecisionParams`) around a leaf; `sub_block_vectors` writes each vector once (no zero-fill `memset`) | -0.13 / -0.15% | -0.36 / -0.38% (cycles -0.8 / -0.25%) | |

Jetson time after the third batch (5 rounds, crowd / bodycam): 10.98 / 12.91
ms against openh264 10.31 / 12.10 ms: **1.065x / 1.067x**. (The engine-rect
landing between batches 2 and 3 cost ~+1% host instructions on H.264; its
author has a partial fix pending.)

Jetson time after the second batch (5 rounds, crowd / bodycam): 11.04 / 13.25
ms against openh264 10.29 / 12.11 ms: **1.07x / 1.09x** (was 1.12x / 1.17x).
Bodycam P frames code ~40% of macroblocks intra (the engine's DC-intra
gate), which is why the intra work pays most there.

Other codecs (callgrind, 7 f crowd, all three): HEVC -0.14% (HEVC Fast -0.24%),
AV1/AV2/VP9/VVC -0.01..-0.03%; H.264 Default -4.2%. Second batch (rank index
is the shared part): AV1 -0.13%, HEVC -0.15% (Fast -0.21%), VVC -0.13%,
AV2 -0.05%, VP9 0; H.264 Default -5.8%.

Tried and dropped (no gain): keeping the exact-luma cache in place instead
of moving it through a `Cell<Option<..>>` (host -0.03%: the compiler already
elides the copies); `copy_rows` through chunk iterators (+0.3%); branch-free
max-based skip-test thresholds in `residual_skip_views` (+0.2%); chroma DC
prediction by rows (+0.05%); a generic (not `&dyn Fn`) per-sample fill in
the Intra 4x4 predictor (+1.1%: inlining bloat); `Neighbours::of` via row
slices (-0.02%).

Gotcha: Jetson builds of several revisions into one target dir from `git
archive` extracts can silently reuse the previous binary (archive files keep
commit-time mtimes, older than the last build). `ship.sh` now touches the
sources; compare binary checksums when two revisions measure identically.

Where the control time still is (Jetson self time after the fourth landing,
crowd / bodycam): `code_leaf` (the inlined decision) 6.2 / 4.9%,
`code_macroblock` 3.9 / 4.7%, CABAC `write_residual` + `write_residual_block`
+ `write_coded` ~11 / ~6%, `code_picture` (deblock control) 2.5 / 2.7%,
`residual_skip_views` glue 1.4 / 1.0%, `Measurer::source_energy` (the
moments path, vectorised with a large prologue for four cells) ~1%,
`motion::search` glue 1.8 / 2.3%. Candidate next steps:

1. Psy `prediction_energy` of whole-sample candidates is a second pass over
   the reference block the ranking just measured. A fused measure+energy
   would remove it, but `variance_energy_w16` on NEON costs ~2.8x a
   `variance::<16>` call (Jetson profile), so it only pays once that kernel
   is near 1.3x (SIMD agent's area).
2. Candidate dedup (`holds` + the `rank_with_stats` loop) is still ~1% of
   host P instructions; a grouped compare and a vectorised `holds` both
   measured worse. A per-block packed candidate set may still win.
3. Static-skip block copies (`copy_rows`, ~1% on crowd): the iterator form
   was slower; a kernel copy (nc-dsp) is the remaining option.
4. `luma_energy` for 16x16: a scalar four-cell path may beat the
   vectorised generic loop on the Jetson.
5. Entropy coding (~11% of crowd on the Jetson): see the h264-exact2 section.

## Entropy coding (h264-exact2 agent, 2026-11-10)

Worktree `~/nanocodec-data/worktrees/h264-exact2`, data
`~/nanocodec-data/work/h264-exact2/` (same scripts as h264-exact, plus
`fdiff.py A.out B.out`: per-function self-Ir differences of two callgrind
profiles); Jetson `work/h264-exact2/{jp.sh,jt.py,jprof.sh}` (`jp.sh BIN...`:
jperf counts of H.264 Fast crowd QP 39 / bodycam QP 45, 150 f). All exact
(96/96 identity, syntax stress 64/64).

| commit | change | Jetson cycles crowd / bodycam |
|---|---|---|
| 1128b574 | residual writer driven by a significance bit mask (finding the last level by scanning all positions was a third of `write_residual_block`); branch-free `EncodeDecision` (select LPS/MPS, unconditional clz renormalisation: MPS-vs-LPS is a coin toss on significance bins); macroblocks coded through a `CabacWriter` holding the coder registers by value, each block's levels on a local writer (`BinSink::code_run`), `put_byte` taking and returning `(low, queue)` as scalars | -2.85 / -2.48% (instr -1.46 / -0.80%; host instr -0.8 / -0.2%: x86 gains little from it) |
| f4a0c9f5 | `Neighbours::of` indexes the row above once | host -0.16 / -0.09% |
| (this landing) | `Dsp::nonzero_mask` kernel (AVX2 movemask, NEON narrow + lane bits + addv; checkasm every length 0..=64) feeds the significance mask; on aarch64 LLVM kept the bit-by-bit mask scalar (~4 instr per level) | -0.37 / -0.15% |

Jetson time after f4a0c9f5 (`jt.py`, 5 rounds, rate-matched QPs): crowd
10.54 ms vs openh264 10.30 (**1.024x**, was 1.062x), bodycam 12.53 vs
12.01 (**1.043x**, was 1.062x).

Jetson self time after these (crowd): `write_coded` 3.7%, `write_residual`
3.2%, `write_residual_block` 0.9% (entropy ~8.5%, was ~11%).

Tried and dropped: a residual-level `code_run` over the whole macroblock
residual (+0.06% host: `write_residual_block` stays out of line, so the
local writer escapes); `copy_rows` by walking row slices or by exact chunks
(-0.03..-0.06% host: the per-row checks are not the cost, `code_leaf`
spills are); vectorising the mask in safe Rust (LLVM keeps 16- and 64-lane
`!= 0` folds scalar on aarch64, with or without a multiply bit-gather).

Second pass (after the coordinator's "keep going"), nothing landed:

- Header bins in registers: every header writer `#[inline]` into
  `write_coded` and the residual as its own `code_run`, so the macroblock's
  writer never escapes. Exact, host instr -0.07 / -0.13%, Jetson instr
  -0.19 / -0.15% but **cycles +0.22 / +0.30%** (inlining bloat): dropped.
  The remaining CABAC register traffic is not worth more work.
- Psy energy by 8x8 cell moments (`ac_energy` from `moments_8x8_row` bands
  instead of the variance kernel against zeros; exact): host +0.6% (the
  moments kernel costs more per sample than `variance_w16`): dropped. A
  fused measure + energy pass still needs a cheaper `variance_energy`
  kernel (SIMD agent; ~2.8x `variance` on NEON).
- Candidate dedup (`holds` in `rank_with_stats`): host ~0.45% in total, so
  at most ~0.3% to gain; not attempted while the engine-partition agent
  (engine-rect2) rewrites `decision.rs` / `encoder.rs`.

Where Jetson time is now (head 66102b33, bodycam self time): kernels lead
(`sad_grid_best_64x64` 7.2%, `sad_scan_16x16_even_rows` 5.6%, deblock luma
5.1%, `satd_8x8_tiles` 4.8%, `variance<16>` 4.6%); control code is
`code_leaf` 5.5%, `code_macroblock` 4.3%, `write_coded` 3.1%,
`code_picture` (deblock control) 2.9%, `motion::search` 2.9%. The rest of
the gap to openh264 (2.4% crowd, 4.3% bodycam) is mostly in the motion
search and SATD/variance kernels (SIMD agent) and the engine's per-leaf
control (engine agents). Small exact items seen: `motion::search` clears
its per-frame `Fields` buffers with a memset (~0.3% host);
`reconstruct_macroblock` / `transform_chroma` zero-fill scratch (~0.3%).

## Kernels (h264-simd2 agent, 2026-11-10)

The NEON kernel batch (`simd-kernels.md`, "H.264 Fast kernels on the Jetson": byte-lane
deblocking, dot-product SAD scan / grid / variance energy / block sums, SATD pairwise max)
took H.264 Fast ~−4.1% (crowd) / −6.2% (bodycam) Jetson cycles, streams identical.
Jetson time (`work/h264-simd2/jt.py`, 5 interleaved rounds, rate-matched QPs, landed
e61f8441): crowd 10.00 ms vs openh264 10.33 (**0.969x**, was 1.010x at the start of the
batch), bodycam 11.76 vs 12.12 (**0.971x**, was 1.037x). H.264 Fast is now faster than
openh264 on both clips.

## Engine psy fusion (engine-psy agent, 2026-11-10)

Worktree `~/nanocodec-data/worktrees/engine-psy`, data `~/nanocodec-data/work/engine-psy/`
(same scripts as h264-exact2: `ident.sh`, `cg.sh`, `cgx.sh`, `fdiff.py`, `ship.sh`); Jetson
`work/engine-psy/{jp.sh,jt.py,jprof.sh}`. Exact: 96/96 identity.

| commit | change | host instr. crowd / bodycam | Jetson instr. / cycles (min of 8) |
|---|---|---|---|
| 958e22de | `Measurer::measure_with_energy`: whole-sample candidates the ranking measures itself, and the search vector, take the reference block's psy energy from one `variance_energy` pass (the psy term was a second `block_sums` pass over the same samples) | −0.65 / −0.48% | −1.06 / −1.12%, cycles −0.80 / −0.78% |
| (prefetch) | motion search hints the next SB's full-pel reference window (at the current SB's centre) before that SB's zero SAD and HME (`nc_dsp::prefetch_block`, `prfm` per cache line, aarch64 only); the grid kernel's remaining time was reference misses | +0.02% (no hints on x86) | +0.78 / +0.58%, cycles **≈ −0.5 / −0.35%** (mean of 4 jperf runs, each −0.13..−0.77%); AV1 Fast −0.30 / −0.18% |

Other codecs (psy off): host +0.02..+0.05% (AV1 / HEVC / VVC: the
`(Variance, Option<u64>)` shape of the ranking's whole-sample closure); H.264 Default
−0.39%. Variants: fusing only the ranked candidates (not the search vector) was
host −0.36 / −1.08% but Jetson cycles only −0.48 / −0.83%; inlining the energy gate
(`#[inline]` split) cut AV1's host cost to +0.01% but grew `code_leaf` and lost the
bodycam Jetson gain (cycles +0.04%).

Prefetch on x86-64 is off: the same hints cost +0.5% host instructions and
the host was too busy to time their cycle effect; time it on a quiet machine
before enabling (`prefetch.rs` `hint`). A cheaper hint loop (one hint per
line by aligned walk, not per 64-byte chunk plus the last sample) gained
~0.05-0.1% more on the Jetson.

Jetson time after the psy landing (`jt.py`, 5 interleaved rounds,
rate-matched): crowd 9.91 ms vs openh264 10.35 (**0.958x**, was 0.967x),
bodycam 11.72 vs 12.14 (**0.966x**, was 0.970x).

Looked at and not worth it: `Variance::n_variance` divides by the area, but
LLVM already turns it into a shift on every hot path (no `sdiv` in the
Jetson annotate); the per-block decision glue (`code_leaf` ~5%) has no line
above 0.2% of host instructions (largest: `holds` in the candidate dedup,
0.19%).


## Gated temporal layers (layer-gate agent, 2026-11-11)

H.264 Fast layers (L1T3) wherever the adaptive layer gate allows, with
cheap settings on the disposable T2 frames and the engine's CBR layer step
ratios (T0 0.35, T1 0.7). J_real vs flat H.264 Fast, k 0.6, full gate:
TRAIN 18 clips -8.8%, VAL 11 clips -8.3%, no guard; x86 instructions
-0.4%; 900-frame single-key runs hold (no drift). The milder ratios
H.264 Faster first used (0.5 / 0.75) drift down over long runs. Details:
docs/handoff/hierarchical-p.md "Layer gate".

## The Default's cheap levers (h264-spacing, 2026-11-19)

Fast, Faster and Veryfast were unchanged since 2026-11-13/15 while the Default gained the
final stage, winner walk and its rate-control set. Each Default lever was screened into
each rung on L1 (pool draw 2026-11-19, k 0.6, x86 callgrind dCPU against the rung):

| lever (Fast) | dCPU | J (k 0.6) | quality |
|---|---:|---:|---:|
| intra gate 16 | +0.5% | -1.44% | -1.7% |
| Intra_8x8 in keys (`h264.intra8x8` 1) | 0.0% | -1.38% | -1.4% |
| rate set (prekey quiet, period ceiling, key still boost, still damping) | 0.0% | -0.85% | -0.9% |
| RD intra in keys (`h264.intra_rd` 1) | -0.1% | -0.43% | -0.4% |
| lambda 0.6625 | +0.2% | -0.40% | -0.5% |
| mixed motion | +0.1% | -0.32% | -0.4% |
| final stage | +14.5% | +2.76% | -6.0% |
| winner walk | +9.8% | +3.82% | -2.1% |
| trellis | +26.6% | +13.9% (ladder) | -2.1% |
| integer probes / cheap refine / sub-pel walk | +6.6 / +8.3 / +4.7% | +2.2 / +3.8 / +1.3% | -1.8 / -1.2 / -1.5% |

Landed: Fast takes the six cheap ones (d79683298; L3 -5.93% [-6.54, -5.33], final-check
-5.20% [-5.74, -4.63]); Faster and Veryfast take intra gate, lambda, rate set and key
Intra_8x8 (ffe1ce38e; L3 -3.92% each). Every rung trips the periodic-key pulse guard
(+0.25 / +0.27 / +0.47 dB): the quiet second holds the P frames before a key and the key is
coded finer (key +0.6..+2.3 dB, P before -0.6..+0.5, all frames +0.1..+0.4 dB on the worst
clips), adopted on judgement as in the Default. Not taken at k 0.6: the final stage (Fast
+15.4% CPU for quality about -8.4% on top of the cheap set; Faster / Veryfast +6.1 / +7.4%
J). It is the lever for a Fast nearer the Default at about 1.7x the Default's speed.


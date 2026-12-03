# HEVC handoff (nc-hevc)

The [shared CABAC encoder trial](astra-shared-cabac.md) (2026-11-14) was
byte-exact but rejected on the whole-encoder gate; no runtime was adopted.

Current optimization work is tracked in `overnight.md`; older architectural
notes below describe the initial angular-intra implementation.

## RD partition search for HEVC Slow (2026-11-21, `rd-split-carry`)

The engine's RD partition search (`planner.rd_split`, `nc-encoder/src/rd_split.rs`; VVC Slow -9.1 %
fixed QP, docs/handoff/vvc.md "RD-checked partition search") now runs on HEVC: node trials over
the whole-CU trial's snapshot, generalised to a square of CUs (`backend/coded_snapshot.rs`:
reconstruction, grid cells, items, transform units, levels, counters, quantization group, per-CU
hints; a snapshot taken after a trial keeps the items, units and levels it added, which the
stores' marks keep valid when put back) and a stack of them (`backend/node_trial.rs`). Price: SSE
of the three planes (chroma weighted by HM's inverse chroma λ ratio) plus λ times the split flags
and CUs estimated by the slice writer's own syntax at the slice's initial contexts. The refactor
of the whole-CU trial onto the snapshot codes identical streams (HEVC `preset_identity` 36/36).
Test: `dec::tests::round_trips::rd_split_streams_reconstruct_exactly_and_differ` (partial CTBs,
block QP, whole-CU pricing nested in node trials); crowd at QP 27/37 decodes in ffmpeg to the
reconstruction.

Fixed QP against HEVC Slow (draw fixedqp-2026-11-21, 24 clips) / x86 callgrind P instructions
(`nceval.fixedqp cost`): quadtree search one level either side J -5.3 % [-5.8, -4.8] / +77 %; no
deeper split -3.6 % / +65 %; no larger leaf -1.8 % / +16 %; with 8x8 inter CUs on offer
(`planner.inter_min_log2` 3) **-7.8 % [-8.5, -7.0] / +105 %**; that with two levels deeper +114 %
(J not measured: the run was stopped for the VVC mismatch below); with the margin gate
(`planner.rd_split_margin` 1.5 / 1.2) +100 % / +84 % (J not measured yet). **Shipped in HEVC Slow** (`planner.rd_split` 1, `planner.inter_min_log2` 3), measured against
the Slow with the final decision stage (3cad52e6e; the fixed-QP numbers above were against the
Slow before it): CBR k 0 (draw 2026-11-21, single-point) L1 -8.56 % [-9.67, -7.45] n24, L2
-8.01 % [-8.91, -7.01] n48 (ceiling guard noted: 0.57 % mean over target against the anchor's
0.23 %); final-check against a66836ad7 (34 clips, 600 f, ladder) J **-8.37 % [-9.26, -7.56]**
(PSNR -10.2, VMAF v1 -8.1, MS-SSIM -8.1 balanced; every class better, 3/34 clips worse on J-full).
The periodic-key pulse guard tripped (worst clip pool_chad_4_109 +0.93 dB, long +0.59) and was
overridden on judgement, as for VVC: absolute PSNR-Y on the 10 s keys (`slow-presets/pulse_abs.py`)
shows the P frames before the key better (+0.15..+1.31 dB) and keys unchanged on most clip-rungs
(the search runs on inter pictures only), keys worse on six clip-rungs: static_chirla_seq_024
-0.30 / -0.39 / -0.11 dB (47 / 93 / 187 k; all frames -0.07 / -0.00 / +0.02), otw_lots_064 -0.74
at 422 k (all +0.21), otw_homes_00323 -0.53 at 97 k (all +0.42; +0.58 / +0.67 at 195 / 779 k),
chad_4_109 -0.57 at 150 k (all +0.40). The same three clips (and the same sign) as VVC's: rate
control gives the keys less where P frames got cheaper? Measured, no: over every clip-rung the keys are +0.09 dB (HEVC) / +0.14 dB (VVC) on average, a one-quantizer flip either way (docs/handoff/rate-control.md "Better P frames, "worse" periodic keys"). `preset_identity`:
only HEVC Slow changes; `landing_conformance --codecs hevc` 33/33 (still cases at every preset);
HEVC Slow decodes to its reconstruction on the still cases (qp and CBR).

## VC-1K: chroma residual against x265 (2026-11-19, `chroma-cost`)

Follows the lead in the two VC-1K sections below: on the worst six we code Cb on 7-16 % of the
picture against x265's 3.7-5.1 %. Branch `chroma-cost-held` (not landed): `631ec3af7` prices the
chroma coded-block flag in the HEVC trellis, `c1a8290e0` the Default candidate. Scratch, logs,
the diagnostic patch (`p1.patch`, `NC_CHROMA_DIAG`) and its analysis (`an.py`, `rec.py`):
`~/nanocodec-data/work/chroma-cost/`. Nothing landed.

### Where the chroma goes (dark clip, flat QP 33, 30 frames, P pictures)

| | ours (Default) | x265 medium |
|---|---:|---:|
| Cb / Cr coded area | 11.1 / 11.3 % | 3.0 / 3.2 % |
| luma coded area | 26.4 % | 24.7 % |
| transform units with chroma but no luma (area) | 10.7 % | 1.8 % |
| residual bits per picture in those units | 263 | 30 |

- The extra chroma sits in units whose luma is uncoded, mostly 32x32 luma transforms (Cb 9.5 % of
  the picture there).
- A coded chroma block holds a single nonzero level in 96 / 91 / 84 % of cases (dark / medium QP
  33, good light QP 39; mean level sum 1.07-1.50). It costs 2.7-4.5 residual bits on average plus
  `cbf_cb` / `cbf_cr` = 1, priced 3.5 bits against 0.15 for a 0 at the slice's states.
- At HM's chroma weight (2.52 at our -3 offset) only 7.5 / 12.6 / 9.9 % of coded chroma blocks cost
  more than the error they remove, holding 13-20 % of the chroma bits. At weight 1 it is 77-82 %.
  So the residual is not badly decided for its quantiser; it is what a chroma step 3 QP finer than
  x265's, with no flag cost in any decision, codes.
- Cb coded area under each knob (same encode): `hevc.chroma_qp_offset` 0 5.4 %;
  `quant.trellis_chroma` 1 9.8 % (the trellis does not price the flag); the trellis with the flag
  priced: 9.8 % at 0.4, 3.6 % at 1 (x265 3.0 %).

The HEVC trellis left the coded-block flag out (`empty_rate` 0; VVC's too), while H.264 and AV1
price theirs. `631ec3af7` adds it for chroma (`RateModel::with_coded_flag`, the flag's depth
context; luma's is inferred at depth 0 of an inter CU when chroma is uncoded, decided after luma).
It changes streams only where the chroma trellis runs (HEVC Slow, 0.25).

### Measured

Worst six (`nceval.fixedqp ab --clipset`, matched QP, against the Default):

| candidate | J [90 %] | PSNR-YUV | VMAF v1 | MS-SSIM |
|---|---:|---:|---:|---:|
| `quant.trellis_chroma` 0.4 (flag not priced) | -1.2 [-1.5, -0.9] | -1.2 | -0.3 | -1.8 |
| `quant.trellis_chroma` 1 (flag not priced) | -2.3 [-3.6, -1.2] | -2.2 | +1.2 | -5.3 |
| `hevc.chroma_inter_rounding` 85 (HM's 1/6) | -1.5 [-2.2, -1.0] | -1.2 | -0.4 | -2.5 |
| `hevc.chroma_inter_rounding` 109 | -0.9 [-1.2, -0.7] | -0.7 | -0.7 | -1.2 |
| flag priced, trellis 0.25 | -1.7 [-2.5, -1.1] | -1.1 | -0.9 | -1.9 |
| flag priced, trellis 0.4 | -2.5 [-4.0, -1.3] | -1.8 | -0.2 | -4.1 |
| flag priced, trellis 0.7 | -2.5 [-4.6, -0.5] | -1.5 | +2.2 | -7.1 |
| flag priced, trellis 1 | -1.1 [-3.7, +1.4] | +0.2 | +6.3 | -8.9 |
| **flag priced, trellis 0.4, rounding 85** (`c1a8290e0`) | **-3.0 [-4.5, -1.7]** | -2.2 | -0.4 | -5.1 |
| flag priced, λ x 2^((QpC - QpY)/3) (H.264 / VP9 form), 1 | -1.5 [-2.2, -0.9] | -1.8 | +0.3 | -2.9 |
| same, 1.6 | -2.8 [-4.0, -1.8] | -2.4 | +1.0 | -6.1 |
| same, 1, rounding 85 | -2.7 [-3.5, -2.0] | -2.5 | -0.4 | -4.5 |

Instructions (callgrind, gate build, 30 frames, QP 36; Johnny / KristenAndSara / WestWindEasy 720p):
flag-priced chroma trellis at λ x 0.40 (the step-ratio form at 1, QP 36) +0.71 / +0.77 / +0.60 %,
with rounding 85 +0.58 / +0.91 / +0.63 %;
bytes -3.2 / -3.2 / -0.8 %.

The pool does not agree:
- `nceval.screen --clips adopt` (draw 2026-11-19, k 0.1, `c1a8290e0` against the 3db6e2c1 build):
  L1 J +1.08 % [-0.24, +2.56] (texture quality +3.66 over its guard), L2 **+3.35 % [+2.36, +4.26]
  WORSE** (texture +7.0, drone +6.6, crowd +4.6, pan +3.2, static +2.0, bodycam +1.6, videocall
  +1.2, lowlight +0.1; 36 of 48 clips worse). L3 and the final-check were not run.
- Fixed QP on the pool (`nceval.fixedqp ab --level quick`, 21 clips): the bundle J +0.5 [-0.7,
  +1.7] (PSNR-YUV +1.0, VMAF v1 +3.8, MS-SSIM -3.1); rounding 85 alone +0.1 (+0.3 / +1.5 / -1.1);
  the flag-priced trellis 0.4 alone +0.4 (+0.9 / +3.0 / -2.8).

On the pool the dropped chroma costs VMAF v1 (whose chroma features see it) and PSNR-YUV and gains
MS-SSIM: the same metric trade as `hevc.chroma_qp_offset` 0, now from the rate model instead of
the step. The worst six are dark or noisy phone video, where those single chroma levels code noise
and every metric gains.

Other codecs (worst-six clips, fixed QP): H.264 `quant.trellis_chroma` 0.25 / 0.5 / 1 J -0.0 /
+0.0 / -0.1 (H.264 already prices `coded_block_flag` and drops cheap chroma AC by
`h264.eliminate_chroma_ac`); VVC (its own worst six) 0.5 +0.3 [+0.2, +0.5], 1 -0.6 [-1.0, -0.2], 1
without `vvc.unit_zero_rd` -0.4 [-1.0, +0.2] (VVC's per-unit drop already charges a bit for the
flag).

### Not known yet

- Why the CBR screen (+3.35 % at L2) is much worse than the pool at fixed QP (+0.5): not measured
  (different draws, CBR's single-rung low-rate estimator, key frames also trellised).
- Whether the flag-priced trellis helps or hurts HEVC Slow (the only preset it changes): not
  screened, which is why `631ec3af7` is not landed.
- A noise-aware form (drop single chroma levels only where pre-analysis measures chroma noise)
  would target the VC-1K case without the pool's VMAF loss; not built.

## VC-1K: shadow RD ceiling and whole-CU pricing (2026-11-19, `hevc-rd-ceiling`)

Follows the block-by-block diagnosis below ("Not known yet": which of x265's RD-cost decisions carry
the gap). Experiment branch `hevc-rd-ceiling` (never landed; `crates/nc-hevc/src/backend/shadow.rs`),
landed work on `hevc-cu-pricing`. Scratch, logs, replays: `~/nanocodec-data/work/hevc-rd-ceiling/`
(`an.py`, `sim.py`, `gate.py`, `tu.py` on `shadow/s1/*.gz`).

### The shadow log

With `NC_SHADOW=<file>` every P-frame CTU, after it is coded, is re-coded in trials by the real coder
and undone (streams identical with the log on). Per node it prices skip with each merge candidate,
merge with residual (our transform tree and 32x32 transforms), AMVP at a searched vector (SATD +
√λ·mvd: 8/4/2/1-sample steps, half, quarter; same two trees), intra (our P-frame search and the full
search) and our own choice. Cost = SSE_Y + w·(SSE_Cb + SSE_Cr) + λ·bits, w = 2.52 (HM's chroma weight
at our −3 offset), bits = CABAC estimate at the running context states, before the loop filters.
Pass A walks our tree in our context (alternatives at every node, our leaves also split one level);
pass B decides the RD-best quadtree bottom-up (HM's search over the same alternatives). 30 frames,
group A = the worst six VC-1K clips at the middle two QPs of our fixed-QP ladder, group B = the six
fresh clips of H.264's shadow (rd-mode-decision.md) at QP 33 / 39.

| share of our coded cost | A (VC-1K worst six) | B (six fresh clips) |
|---|---:|---:|
| best mode at our partition | 5.9 % | 2.9 % |
| + one-level split of our leaves | 6.9 % | 6.4 % |
| RD-best quadtree (the ceiling) | 8.7 % (per run 5.0-14.3) | 7.4 % |

**The decision ceiling is about the same on fresh clips (7.4 %) as on VC-1K (8.7 %), and greedy RD
with our own coder keeps our intra share (A: 22 % ours, 26 % RD-best; x265 4.6-6.6 %).** So most of
the VC-1K gap to x265 (J +24.6) is not our decisions: x265's `--rd 1` loss against itself measures
x265's decisions over x265's coder, not ours. What that leaves open: the coder's tools (x265's
inter prediction and vectors, its psy-rd and RDOQ, its chroma handling: x265 codes 3.7-5.1 % of the
picture's Cb area against our 7.0-15.7 %), partition shapes (AMP / rectangular PUs, which we do not
code), and the rate model (fixed-QP cadence, key QP). None measured here.

Composition (A, area): RD-best uses larger CUs (64x64 46 -> 52 %, 16x16 20 -> 11 %, 8x8 1.1 %),
fewer merge-with-residual (28 -> 18 %), more skip (38 -> 40 %) and AMVP (12 -> 14 %), fractional
vectors on 38 % of its inter area (ours 27 %). B's ceiling is mostly 16x16 -> 8x8 splits (RD-best 8x8
area 9.2 %, ours 0.2 %: `planner.inter_min_log2` 4).

Transitions at our partition (A, share of our cost, total 5.9): inter -> intra 2.0, intra -> inter
1.2, inter -> same kind at another vector 0.9, inter -> 32x32 transforms 0.6 (the same vector with
32x32 transforms instead of our tree is only 0.4), inter -> other inter kind 0.6, intra -> full
intra search 0.3, inter -> skip 0.3. Chroma carries about a third: a luma-only decision captures 4.1
of the 5.9.

Margins: inter -> intra flips are not near the DC test's margin (half their gain is where DC lost by
more than 0.1 λ per sample); the winner's residual error and the intra estimate's ratio to inter
separate them. Intra -> inter flips are near it: 69 % of their gain where intra won by under 0.05 λ
per sample. The ranking's top two are within 0.02 λ per sample on 67 % of inter leaves, so its
margin cannot gate.

### Whole-CU pricing (`decision.cu_price_*`, engine `cu_pricing.rs`)

Shared engine stage after the ranking: where a gate passes, the codec codes the leaf both ways with
its real coder (all planes, `CodecBackend::begin_cu_trial` / `cu_trial_cost` / `undo_cu_trial`) and
keeps the cheaper. The alternative is coded first and undone, then the ranking's choice is coded and
kept when cheaper (one extra CU coding in the common case). HEVC (`backend/cu_trial.rs`): the trial
notes and restores the CU's reconstruction, grid cells, items, levels, counters, quantization group
and hints; the price uses the CU writer on a bit estimator at the slice's initial contexts; intra
CUs coded in a trial take the full luma search (`hevc.trial_full_intra`).

- `cu_price_intra_lambdas`: intra leaves that beat inter by less than this many λ per sample are
  also coded at merge candidate 0.
- `cu_price_error_lambdas` with `cu_price_intra_ratio` and `cu_price_screen_ratio`: inter leaves
  whose winner error exceeds it, whose estimated intra cost is within the ratio of inter's and whose
  intra screen (`final_intra_screen`, from the reconstruction) is within the screen ratio, are also
  coded as intra.

A full CU coding is about 20 % of HEVC Default's instructions (callgrind, Johnny / KristenAndSara
720p, 30 frames, QP 36: `encode_block` 39.6 %, of it the key frame's intra about 20 %).

Worst six J (`nceval.fixedqp ab --clipset`, matched QP, against the same build with pricing off,
whose streams are identical to the base) and gate-build instructions (Johnny / KristenAndSara /
WestWindEasy 720p, 30 frames, QP 36):

| variant (error λ, intra ratio, screen ratio, intra-leaf λ) | J [90 %] | PSNR | VMAF | MS-SSIM | instructions |
|---|---:|---:|---:|---:|---|
| intra leaves 0.05 | -1.9 [-2.5, -1.5] | -1.4 | -3.0 | -1.1 | +0.5 / +0.7 / +4.2 % |
| **intra leaves 0.1** | **-2.5 [-2.8, -2.1]** | -1.7 | -4.0 | -1.5 | +0.6 / +1.2 / +6.6 % |
| intra leaves 0.1, coarse trial intra | -1.9 [-2.4, -1.5] | -1.6 | -3.3 | -1.1 | +0.3 / +0.6 / +4.6 % |
| intra leaves 0.2 | -2.3 [-3.0, -1.7] | -1.8 | -3.6 | -1.7 | +0.6 / +1.4 / +10.6 % |
| 0.1, 2, -, 0.05 | -2.7 [-3.3, -2.2] | -2.5 | -3.9 | -1.8 | +2.1 / +2.9 / +42.6 % |
| 0.1, 4, -, 0.05 | -3.9 [-4.5, -3.3] | -4.3 | -4.9 | -2.9 | +7.7 / +8.9 / +73 % |
| 0.2, 4, -, 0.05 | -3.2 [-3.8, -2.6] | -3.3 | -4.4 | -2.1 | |
| 0.1, 4, 1, 0.05 | -2.6 [-3.3, -2.0] | -2.3 | -3.9 | -1.7 | +1.6 / +2.7 / +17.2 % |
| 0.1, 4, 1.5, 0.05 | -3.3 [-3.8, -2.7] | -3.2 | -4.4 | -2.3 | +2.5 / +4.2 / +37.8 % |
| 0.1, 2, 1, 0.05 | -2.2 [-2.8, -1.7] | -1.7 | -3.5 | -1.3 | +0.8 / +1.4 / +12.5 % |
| 0.1, 4, 0.7, 0.1 | -2.9 [-3.4, -2.4] | -2.1 | -4.5 | -1.8 | +1.6 / +2.4 / +14.7 % |
| 0.2, 4, 1, 0.1 | -2.8 [-3.5, -2.2] | -2.3 | -4.4 | -1.9 | +1.1 / +2.1 / +18.9 % |
| 0.05, 4, 1, 0.1 | -3.5 [-4.0, -2.9] | -3.1 | -4.7 | -2.5 | +3.3 / +4.2 / +20.4 % |
| 0.05, 4, 1, 0.1, coarse trial intra | -3.1 [-3.7, -2.5] | -2.9 | -4.3 | -2.1 | - / +3.5 / +15.8 % |
| `hevc.coarse_inter_intra` 0 (full search everywhere, no pricing) | -0.4 [-0.7, -0.0] | -0.1 | -0.6 | -0.3 | |

Within +10 % on every clip only the intra-leaf pricing fits: pricing intra on inter leaves (the
largest transition) is cheap on the videoconference clips but costs WestWindEasy (texture) +15-73 %,
where the intra trial's full search and transform-tree trials run on many leaves. Chosen: intra
leaves 0.1.

Pool (`nceval.screen --clips adopt`, draw 2026-11-19, same binary with pricing off as anchor):
- first build, all leaves: at k 0.1 (Default's), dCPU 2.8: L1 -2.13 %, L2 -1.10 %, L3 (single
  point, n 108) -0.80 % [-1.06, -0.56], quality -1.08 % (videocall -2.4, lowlight -2.0, bodycam
  -1.9 %), but still-camera clips lost (static +0.31 %: pool_static_cevo_ukof +10.4 %,
  external_otw_natural_noise +7.4 %, otw_lots_064 +5.1 %). (At the screen's default k 0.6 it read
  WORSE, +0.60 %: the CPU charge.)
- **landed: not on blocks pre-analysis marks static** (a static intra leaf refreshes what later
  frames copy; one CU's coded cost does not see that): L1 -1.52 % [-2.00, -1.04], L2 -1.23 %
  [-1.73, -0.73], L3 -1.00 % [-1.39, -0.61] n 108, quality -1.28 % balanced (videocall -2.2,
  bodycam -2.0, drone -1.9, lowlight -1.5, crowd -0.8, pan -0.6, static 0.0 %); 20 clips worse
  (pool_static_london_bus_540p +6.7 %, otw_lots_064 +4.9 %, antare_cart_shouting_fixed +3.2 %).
  Guard: periodic-key pulse +0.56 dB > 0.50 on external_otw_square_native (J -0.3 %). Re-coded
  (150 f from frame 66, keys every 60 frames, 1200 kbps): the second later key got 67.7 KB against
  50.8 KB and is 2.9 dB better (47.2 against 44.3 dB), the P frames before it +0.1 dB, the 8 after
  +1.0 dB, all frames +0.05 dB; at 600 kbps the two streams are within 0.06 dB everywhere. A better
  key, not a worse one: judged no block.
- `nceval.levels final-check --old 14820e2d7 --new 63c964bc4 --codecs hevc` (36 clips, 600 frames,
  CBR ladder, keys every 10 s): J -0.80 % [-0.96, -0.64] BETTER, no guard; PSNR -0.5, VMAF -1.5,
  MS-SSIM -0.5 %; lowlight -2.2, bodycam -1.3, crowd -0.8, pan -0.8, static +0.1, drone +0.3 %;
  worse on 8 of 36 (pool_external_otw_natural_noise +2.3 %, pool_static_chirla_seq_024 +2.1 %,
  pool_chad_3_086 +1.8 %); dKey1 -0.02 dB, dKeyN -0.04 dB; worst-1 % Y +1.1 % balanced (drone +6.4,
  static +1.8 %).
- Worst six with the static exclusion: J -2.1 [-2.6, -1.7] (PSNR -1.4, VMAF -3.2, MS-SSIM -1.3).
- Conformance fix (8b8171025): the trial's undo restored the ranking's cached luma prediction
  although trials overwrite the buffer it lives in, so a CU re-coded after an undo could reconstruct
  from another vector's samples than the stream signals (landing verify: 5 HEVC Default streams
  differed from the decoders). The trial now drops the cache. Every pool and final-check number
  above was measured on that build's reconstruction; the worst six on the fixed build: J -2.2
  [-2.7, -1.6] (PSNR -1.4, VMAF -3.4, MS-SSIM -1.5). Re-run on the fixed build (8b8171025 against
  the same code with the parameter 0, draw 2026-11-19, k 0.1, dCPU 2.8): L1 -1.56 % [-2.01, -1.10],
  L2 -0.97 % [-1.30, -0.64], L3 (single, n 108) -0.87 % [-1.10, -0.63] BETTER, no guard; quality
  -1.15 % balanced (videocall -2.5, bodycam -2.0, lowlight -1.8, static +0.56 %: pool_otw_lots_064
  +8.9 %, pool_otw_homes_00004 +7.7 %). final-check (36 clips, 600 f, keys every 10 s): J -1.08 %
  [-1.29, -0.88], every class better (lowlight -2.3, bodycam -1.2, static -0.4 %), VMAF -1.9 %,
  worst-1 % Y -1.0 %, dKeyN -0.04 dB; verdict WORSE on the periodic-key pulse guard alone, +0.50 dB
  at a +0.50 limit, on pool_otw_homes_00004 (J -0.7 %, dKeyN +0.50 dB). Re-coded there (600 f, key
  every 300, CBR 300 / 600 / 1200 / 2400 kbps): within 0.05 dB at the lower three rungs; at 2400
  kbps the later key got 208 KB against 226 KB and is 0.9 dB lower (43.6 against 44.5 dB), P frames
  before it +0.2 dB, the 8 after -0.4 dB, all frames -0.02 dB: rate control moving key budget, not
  a coded loss. Left to the coordinator's judgement.
- Instructions (gate, QP 36, 30 f; Johnny / KristenAndSara / WestWindEasy / ControlledBurn): +0.51
  / +0.97 / +6.76 / +3.26 %. `preset_identity`: 297/306 identical, the nine differences are HEVC
  Default (Fast, Faster, Slow pin `decision.cu_price_intra_lambdas` 0).

### Next

- The inter -> intra half (2.0 points of the ceiling): -0.4 to -1.4 J more on the worst six
  (table) but +15-73 % instructions on WestWindEasy. A cheaper intra trial (coarse search without
  the transform-tree trials, or a luma-only price first) would make it affordable.
- The partition (2.8 of the 8.7 ceiling points, larger CUs) is not priced.
- Static intra leaves: the exclusion is a stopgap for a cost the greedy CU price cannot see (what
  later frames inherit); pricing with an inheritance weight would replace it.

## VC-1K: block-by-block diagnosis against x265 medium (2026-11-19, `hevc-gap`)

Follows "VC-1K phone video calls against x265" below: what the remaining gap to x265 medium at fixed QP is made of,
measured block by block. Scratch, logs and scripts: `~/nanocodec-data/work/hevc-gap/`. Numbers only,
never frames. Nothing changed in any preset.

Tools:
- `nanocodec stat --codec hevc --records FILE` (analysis build) writes every picture's block records;
  `tools/dev/hevc_block_compare.py` lays two encoders' streams of one source on an 8x8 grid: area,
  bits and luma error by prediction class, and the cross table of our class against theirs.
- `enc.sh` / `lad.sh` / `bd2.py` in the scratch dir: three of the six clips (dark fast / good light
  fast / medium light slow), 60 frames from an ffmpeg pipe, four QPs, PSNR-YUV and PSNR-Y BD-rate in
  a few minutes. They rank ideas only; J on the six clips is `nceval.fixedqp ab --clipset`.
- x265's own tools are sized with the chart's x265 command plus one option (`lad.sh`), and in J with
  `nceval.fixedqp gap --families x265-medium~psnr+rd=1,...`.

Base: 7f233682, HEVC Default. On the three clips our Default is +15.5 % PSNR-YUV / +31.2 % PSNR-Y
BD-rate behind x265 medium; with the fixed-QP cadence off (`rate.cadence_fixed_qp` 0, flat P frames
as x265 codes them) +12.8 % / +26.9 %. The gap is there from the first P frame and does not grow
over the 60 frames (per-frame bytes and PSNR, `perframe.py`).

### What x265 does differently at the same flat QP (P frames, dark / medium / good)

| | ours | x265 medium |
|---|---|---|
| bytes per P frame | 2007 / 2333 / 3452 | 1324 / 1816 / 2852 |
| intra CU area | 26.6 / 4.1 / 22.8 % | 4.6 / 1.4 / 6.6 % |
| skip CU area | 37.9 / 49.3 / 32.3 % | 58.1 / 52.1 / 35.5 % |
| quarter-sample vectors (area) | 5.9 / 21.7 / 17.6 % | 45.0 / 66.0 / 68.9 % |
| 64x64 CUs (area) | 56 / 33 / 16 % | 69 / 58 / 38 % |
| 16x16 CUs (area) | 17 / 31 / 38 % | 7 / 10 / 15 % |
| inter transform area in 32x32 | 68 / 44 / 47 % | 94 / 90 / 88 % |
| Cb coded area (of the picture) | 15.7 / 8.4 / 7.0 % | 5.1 / 3.8 / 3.7 % |
| chroma PSNR at equal QP | 0.7-1.8 dB (dark), 2.0-2.6 dB (medium) above x265's | |

x265 medium here: 3 references (the second and third on 3-7 % of the area), one transform per CU
(`max_transform_hierarchy_depth_inter` 0), weighted prediction signalled, 8x8 CUs on 1-3 %.

**Where we code intra, x265 codes** (share of our intra area; dark / good): skip 44 / 22 %, merge
with residual 33 / 41 %, AMVP 15 / 20 %, intra 8 / 17 %. Its vectors there are fractional on 49-86 %
of the area and zero on 1-35 %; its skip CUs there are 64x64 on 68 / 41 %. In those cells x265
accepts more luma error for fewer bits (dark, our intra where x265 skips: ours 0.68 bits and 31.9
squared error per 8x8 cell, x265 0.12 bits and 40.3).

**Where the luma cost gap sits** (`SSE + λ · bits` per cell at HM's λ; dark / medium): cells we
code as AMVP 61 / 44 % of the gap on 5.8 / 12.0 % of the area (ours 6.0 / 3.2 bits per cell; where
x265 codes those cells as intra, 83 / 87 % of our CUs are 16x16); cells we code with residual and
x265 skips 27 / 41 % (part of them AMVP cells); our intra cells 29 / 12 %; cells we skip are cheaper
than x265's (-21 / -11 %). On the good-light clip the luma cost gap is 1.1 % of x265's cost at
that λ, too small to split.

### Sized, each on the three clips (PSNR-YUV / PSNR-Y BD-rate, negative is better)

x265's own tools, against x265 medium:

| x265 option | PSNR-YUV | PSNR-Y |
|---|---:|---:|
| `--rd 2` (medium is 3) | +0.9 | +0.9 |
| `--rd 1` (x265's documentation: RD-cost split decisions start at level 2) | +20.7 | +22.1 |
| `--ctu 32` | +13.7 | +13.2 |
| `--ctu 16` | +63.7 | +52.5 |
| `--min-cu-size 16` | -0.6 | -0.1 |
| `--max-merge 1` | +6.5 | +5.1 |
| `--subme 0` / `--subme 1` | +1.2 / -0.2 | +1.4 / 0.0 |
| `--ref 1` | +0.5 | +0.3 |
| `--no-signhide` | +0.2 | +0.4 |
| `--psy-rd 0` | -7.2 | -5.7 |
| `--early-skip` | 0.0 | 0.0 |

Ours, against our Default (or flat Default where noted):

| experiment | PSNR-YUV | PSNR-Y | what it shows |
|---|---:|---:|---|
| x265's CU partition forced on us, picture by picture (scratch patch `oracle.patch`; flat) | +0.9 | +0.7 | block sizes alone are not the cause |
| a CU's residual dropped when prediction alone costs less in all three planes (`rd_zero.patch`) | +0.2 | +0.4 | our residual pays for itself given our prediction |
| sub-sample biases 1.0 | -0.8 | -0.5 | |
| winner walk 3 steps, square, ungated | -2.2 | -2.0 | vector precision is worth about 2 %, as x265's `--subme 0` says |
| both | -2.5 | -2.2 | |
| inter ranking counts the residual mean (`dcweight.patch`), all / half | +2.3 / +0.8 | +1.8 / +0.4 | mean-removed ranking is right |
| `decision.intra_test_dc` 0 | +5.3 (dark +12.4) | +2.9 | intra earns its place: with the directional estimate off as well, the dark clip at flat QP 30 keeps its bytes and loses 0.1-0.45 dB Y and 0.4-0.75 dB chroma per frame |
| `hevc.tu16_chroma_concentration` 0 | -1.3 | -1.3 | |
| `hevc.chroma_qp_offset` 0 | +1.5 | -6.0 | |
| all-intra, ours against x265 (dark, medium; 8 frames) | -11.9, +0.7 | -5.6, +9.1 | intra coding is level with x265's: the gap is in inter pictures |
| chroma coded 12 QP coarser in both encoders (flat) | +13.7 | +13.7 | luma alone: half of the PSNR-Y gap (+26.9 flat) |

Chroma takes 19 / 15 % of our bytes (dark / medium, flat QP, 60 frames; the bytes saved by coding
chroma 12 QP coarser) against 8 / 4 % of x265's.
On the medium-light clip at flat QP 33 our stream is 34 % larger at equal PSNR-Y: the key frame
11 points (ours 46.4 dB, x265 43.8 dB), chroma 15, luma in P frames about 8.

J on the six worst clips (`nceval.fixedqp ab --clipset`, matched QP, against the Default):

| candidate | J [90 %] | PSNR-YUV | VMAF v1 | MS-SSIM |
|---|---:|---:|---:|---:|
| winner walk 3 steps, square, ungated | -2.1 [-2.5, -1.7] | -2.2 | -2.4 | -1.5 |
| `hevc.tu16_chroma_concentration` 0 | -2.0 [-2.2, -1.8] | -1.8 | -1.7 | -1.5 |
| `hevc.chroma_qp_offset` 0 | -2.2 [-3.0, -1.4] | +1.2 | -0.6 | -6.7 |
| `hevc.coarse_inter_intra` 0 | -0.4 [-0.7, -0.0] | -0.1 | -0.6 | -0.3 |
| final stage, margin 0.1 (DC intra screen) | +2.9 [+1.3, +4.4] | +4.2 | -0.9 | +3.3 |
| final stage, margin 1 (DC intra screen) | +2.0 [+0.9, +3.2] | +2.5 | -0.7 | +2.2 |

x265's tools in J on the six clips (`nceval.fixedqp gap --clipset`, each family at its own
quantizers; `~psnr` is x265 with `--tune psnr`: psy-rd, psy-rdoq and AQ off):

| pair (first against second) | J [90 %] | PSNR-YUV | VMAF v1 | MS-SSIM |
|---|---:|---:|---:|---:|
| ours against x265 medium | +24.6 [+19.5, +29.4] | +14.2 | +36.5 | +25.8 |
| ours against x265 medium `~psnr` | +30.4 [+24.6, +35.8] | +27.7 | +30.0 | +36.2 |
| x265 medium `~psnr` against x265 medium | -3.9 [-4.9, -3.0] | -10.1 | +5.4 | -7.2 |
| x265 `~psnr+rd=1` against `~psnr` | +26.2 [+24.5, +27.7] | +23.7 | +36.4 | +19.6 |
| x265 `~psnr+ctu=32` against `~psnr` | +14.3 [+12.4, +16.4] | +16.1 | +5.3 | +14.6 |

x265 without its RD-cost decisions (`--rd 1`) is as far behind itself as we are behind it, with the
same VMAF-heavy pattern. At `--rd 1` its P frames change the way ours differ from it (same flat QP,
dark / medium / good): intra CU area 4.6 / 1.4 / 6.6 % becomes 10.9 / 2.7 / 13.5 %, merge with
residual 23.7 / 26.6 / 29.0 % becomes 6.2 / 9.3 / 4.7 %, and it codes 6-18 % more bytes for 0.15 to
0.55 dB less PSNR-Y. Its psy-rd is worth 5.4 % of VMAF and costs it 10.1 % of PSNR-YUV.

### The RD final stage for HEVC: built, not worth its cost (branch `hevc-gap-final-stage`)

`nc-hevc/src/backend/final_cost.rs` implements the stage's hooks: the skip vector (merge candidate
0), an intra screen (best of planar, DC, horizontal, vertical from the reconstruction, on the CU's
largest transform blocks) and the coded luma cost (`luma_transform_cost`, shared with the key-frame
planner: plain quantiser, CABAC estimate, distortion on the coefficients; a merged vector whose
blocks quantise to zero is priced as a skip). With the stage off the streams are identical.

- With a DC-only intra screen: J +2.9 / +2.0 on the six clips (table above): the stage replaces the
  DC test and with it the directional estimate, so intra that is not DC stops competing.
- With the four-mode screen (three clips): margin 0.1 PSNR-YUV +0.3 / PSNR-Y -1.2 %; without the
  intra energy gate -0.4 / -1.8 %; margin 0.3 without it -0.7 / -2.0 %. On the dark clip PSNR-Y is
  +0.1 to -2.1 % and PSNR-YUV +1.0 to +3.4 %: chroma loses where luma gains. J not measured.
- Instructions (callgrind, gate build, Johnny / KristenAndSara 720p, 30 frames, QP 36, four-mode
  screen):
  margin 0.03 +13.9 / +15.5 %, 0.1 +17.2 / +18.8 %, 0.3 +21.0 / +21.5 %; without the intra candidate
  +9.5 / +12.3 %, without the skip candidate +7.3 / +6.5 %. Over the +10 % budget before any gain.
- H.264 gained -9.8 J from the same stage. HEVC's Default already ranks every merge candidate with
  the exact filter, runs the DC test with gate 0 and the directional estimate with its SATD
  fallback; whether that is why the stage adds so little here was not measured.

### Not known yet

- What x265's RD-cost decisions (`--rd 1` to `--rd 2`, 20 %) consist of for us. Its partition alone
  gives us nothing, a luma coded cost between our winner, the skip vector and intra gives about 2 %
  of PSNR-Y, and dropping residual by RD gives nothing. Not tried: the full coder's cost (all three
  planes, every merge candidate with and without residual, AMVP, intra) decided together with the
  split, node by node, as x265 does. A shadow log of that choice (as rd-depth made for H.264) would
  give its ceiling before anything is built.
- Why x265 codes our AMVP cells so much cheaper (61 / 44 % of the luma cost gap): 80 % of its vectors
  there are fractional and its CUs larger, but neither the vector walk nor its partition closes it.
- Why the VMAF gap is the largest of the three metrics. x265 at `--rd 1` shows the same pattern
  against itself (table above), so it comes with whatever the RD-cost decisions do; which decision
  (intra against inter, merge with residual against AMVP, the split) carries it is not known.

### Recommended next

1. `hevc.tu16_chroma_concentration` 0 in the Default: J -2.0 on the six clips, fewer instructions
   and pool L1 -0.33 % (both measured by `hevc-vc1k`, "Held" below); L2, L3 and the final-check
   have still not run (its log estimates about 20 minutes per L3 part on the one free CPU slot):
   they need a quieter machine.
2. A cheaper form of the ungated winner walk (-2.1 J; rd-depth measured about +45 % CPU for it and
   -0.1 to -0.3 J for the gated one).
3. The chroma balance is a metric trade (`hevc.chroma_qp_offset` 0: MS-SSIM -6.7, PSNR-YUV +1.2,
   VMAF -0.6): the pool chose -3.
4. The shadow log above before any further RD-stage work for HEVC.

## VC-1K phone video calls against x265: diagnosis and the moving-camera key (2026-11-18, `hevc-vc1k`)

Question: why HEVC Default is about +30 J behind x265 medium on the six worst VC-1K clips at fixed QP
(`~/nanocodec-data/work/sao-full/vc1k_worst6_hevc.json`; per metric PSNR-YUV +18..22, VMAF v1 +41,
MS-SSIM +31) when it is competitive elsewhere. Scratch, logs and probe scripts are in
`~/nanocodec-data/work/hevc-vc1k/`. Numbers only, never frames.

Tools: `probe.sh` / `bdrun.sh` / `bd.py` there code one clip at four QPs from an ffmpeg pipe and give
the PSNR-YUV BD-rate in about a minute (ranking only, never J). On the levers that were also measured
in J on the six clips the two agreed: key 6 coarser -4.5 / -2.1 / -4.5 % on three clips against
J -4.1; TU16 off -1.7 / -2.1 / -2.7 % against J -1.5.

### What the gap is made of (measured)

1. **The fixed-QP frame structure.** At `--qp` with a 10 s key period our key is 15 QP finer than
   the P frames (`fixed_qp_key_offset`) and the profile runs the cadence at full strength; x265 codes
   the key 3 QP finer and flat P frames. On these handheld clips the finer frames are not inherited.
   PSNR-YUV BD on three of the six clips (dark fast / good light fast / medium light slow), x265
   medium for scale at -21.2 / -11.8 / -14.6 %:
   - key 6 QP coarser -4.5 / -2.1 / -4.5 %, 12 coarser (x265's offset) -6.0 / -2.7 / -6.1 %;
   - with the cadence scaled by the still-block share as well: -8.3 / -4.8 / -8.0 % and
     -10.1 / -5.4 / -10.1 %.
   - J on the six clips: key 6 coarser -4.1 [-5.3, -3.0], 12 coarser -4.7 [-6.2, -3.3]; with the
     scaled cadence -6.0 [-7.4, -4.3] and -7.3 [-9.1, -5.4]. VVC, same six clips: -5.6 [-7.3, -4.2]
     and -5.9 [-8.3, -4.2].
2. **The TU16 chroma heuristic** (`hevc.tu16_chroma_concentration`, a speed lever from before the
   RD transform tree: it forces 32x32 inter transforms into four 16x16 where the chroma residual is
   diffuse). It is why 26-48 % of our inter transform area is 16x16 against x265's 3-7 %. Off:
   J -1.5 [-1.9, -1.1] on the six clips, and fewer instructions (callgrind, 30 frames, QP 36 / 30:
   Johnny -2.1 / -0.6 %, KristenAndSara -2.7 %, ControlledBurn -1.3 / -0.4 %, WestWindEasy
   -0.1 / -0.1 %). The RD tree alone off (`hevc.inter_tu_split` 0) costs +1.1.
3. **Deblocking offsets +2 / +2**: J -0.7 [-1.0, -0.4] (PSNR -1.6, VMAF +0.2), instructions
   unchanged. Weaker deblocking (-2 / -2) costs +3.2 / +2.3 % PSNR-YUV on two clips.
4. All three together (key 12 coarser, scaled cadence, TU16 off, deblocking +2): J -10.6
   [-12.3, -8.5] on the six clips, every metric -10 to -12.
5. Luma against chroma: at equal PSNR-Y x265's PSNR-YUV lead is half its PSNR-Y lead (-21 against
   -33 % on the dark clip): we spend more on chroma. `hevc.chroma_qp_offset` 0 gives PSNR-Y -9.7 /
   -3.4 % but PSNR-YUV -1.1 / +2.7 %, and J -1.9 [-2.7, -1.0] on the six clips (PSNR-YUV +1.3,
   VMAF v1 -0.1, MS-SSIM -6.5); the chroma trellis (`quant.trellis_chroma` 1) gives J -1.8
   [-3.2, -0.2] with VMAF v1 +2.7 and MS-SSIM -5.5, for +0.8 % instructions. Both trade one metric
   against another; not decided, and the pool chose -3.

Not the cause (each measured on these clips):
- The inter dead zone and zero bounds dropping brightness drift: `hevc.pre_transform_zero_scale` 1
  J +0.2, also with DC intra off; inter rounding 128 / 85 J 0.0 / +0.8. The 32x32 block-mean part of
  the reconstruction error is 6-7 % of the MSE, for us and for x265.
- Capping the DC error the intra test charges inter at a DC coefficient's cost (4 / 16 / 64 λ):
  PSNR-YUV +8.0 / +4.4 / +1.6 % on the dark clip. Intra in P frames earns its place on all frames
  alike (-0.2 dB at equal bytes without it); what x265 codes as inter with a vector there is not known yet.
- Vertical motion range: an HME window of ±64 luma rows instead of ±16 changes PSNR-YUV by
  -0.1 / -0.4 %.
- The motion search's absolute zero-vector gates (`analysis.static_sad_per_pixel`,
  `one_position_sad_per_pixel`, `skip_hme_sad_per_pixel`, which dark low-contrast video passes
  while it moves): all off, J -0.7 [-1.3, -0.1] on the six clips (PSNR-YUV -1.1 / -0.1 / -0.6 % on
  the dark, good-light and medium-light clips). Small; CPU not measured.
- Smaller or larger planned blocks (`planner.inter_min_log2` 3 / 5: +4.7..+6.4 % / +1.4..+5.7 %),
  planner λ, decision λ, NEW rate, merge 5, shave, trellis λ, the directional estimate's reach:
  within ±1 or worse.
- The psy term (`decision.psy_strength` 0.25 / 0.5): J +4.1 / +9.1, every metric worse.
- SAO types searched every frame: -1.8 / -0.6 % PSNR-YUV for +8 % instructions (as the SAO work found).

### Landed: the fixed-QP structure under camera motion (engine, `moving_camera.rs`)

`rate.fixed_qp_moving_key` N codes a fixed-QP key up to N QP units coarser under camera motion: the
start-up lookahead's peak displacement for the first key (the measure rate control uses for its
first-key cap), the running camera motion of the inter frames for later keys. The offset grows from
none at 1 luma sample per frame (rate control's still / moving threshold) to all of it at
`rate.cadence_max_camera_motion` (2, where the cadence's motion gate gives up), and fades on a fixed
camera (`period_ledger::fixed_camera` of the still-block share, from 0.8). `rate.fixed_qp_moving_cadence`
1 scaled the cadence by the still-block share under camera motion (removed 2026-12-02, param purge
round 2). Both were engine parameters, off
by default (1da82dfc8: 306/306 preset streams identical; +0.5 % instructions on a 30-frame still clip
for the one lookahead analysis).

**HEVC's fixed-QP profile sets the key 6 coarser** (`FIXED_QP_PARAMS`; Slow pins 0, Fast and Faster
pin the profile off). Fixed QP, matched QP:
- the six worst VC-1K clips: J -3.9 [-5.2, -2.7] (PSNR-YUV -3.9, VMAF v1 -3.6, MS-SSIM -4.4);
- pool draw `fixedqp-2026-11-18`: quick (24 clips) J -1.3 [-2.1, -0.6], adopt (45 clips) -0.8
  [-1.4, -0.4]; 23 clips change, one for the worse (`pool_lowlight_bdd100_bdd_00cee0e0` +1.1 %);
  final level (107 clips, measured after the offset's shape was fixed) J -0.8 [-1.0, -0.5]: 49
  clips change, five for the worse (`static_meva_hospital` +9.1 %, two video-call clips +2.5 and
  +1.2 %, `pool_boxingpractice_pristine` +1.1 %, one pan +0.3 %); by class pan -1.9, video call
  -1.9, bodycam -1.3, low light -0.9, crowd -0.4, static +0.3;
- a long single key (450 frames of a pool video-call clip from a moving start, QP 36): rate -6.0 %,
  key 44.7 -> 38.7 dB, P frames 37.575 -> 37.577 dB, thirds unchanged: no drift;
- periodic keys (300 frames, keys every 100, `pan_bdd_00c12bd0`): every key coarser, a still clip
  identical;
- `preset_identity`: only HEVC Default at fixed QP on the pan clip changes; CBR is untouched.

How the offset's shape was found: with a plain threshold at 1 sample per frame the quick level gave
-1.4 [-2.2, -0.6] but the adopt level +0.2 [-1.1, +1.3], from two clips: `texture_stockholm_360p`
(a slow pan at 1.02 samples per frame) +12.4 % and a still, dark dashcam clip whose global-motion fit
read 6 samples per frame over 95 % unchanged blocks, +6.4 %. The ramp and the fixed-camera fade
answer those two cases with constants the engine already had, but they were chosen after seeing the
adopt level, so the final level above is the independent check. `static_meva_hospital` (+9.1 %)
is the next case to look at: a static-class clip whose key still got coarser. 12 coarser (x265's own key offset) gives
VC-1K -4.7 and pool quick -1.2: no better on the pool, so 6.

VVC (same engine parameters): key + cadence on the six VC-1K clips J -5.6 [-7.3, -4.2]. The key alone
is now the engine default for every codec (585a09daf; see "Landed 2026-11-19" below).


**The cadence half is not adoptable as gated.** Pool fixed-QP draw `fixedqp-2026-11-18`, quick level,
key + cadence against the Default: J +0.9 [-0.6, +2.6] (6 coarser) and +1.4 [-0.4, +3.4] (12), where
the key alone is -1.4 and -1.2: the scaled cadence costs the pool about 2.3 J.
Smooth pans keep the full cadence's gain under motion: `external_uvg_campus_1080p` +36.7 %,
`pool_fit_pan_jaad_0202_540p` +10.8 %, against -4.4 % on `pan_bdd_00cef86b`, -3.5 % on
`bodycam_antare_0815` and -6.5 to -13 % on the pool's two video-call clips. Camera speed does not
separate them (mean 1.6-4.3 samples per frame on the losers, 2.7-23 on the winners), nor does the measured
inheritance loss (`inheritance.rs`: campus 0.28-0.34 dB per QP unit, jaad 0.6, the dark VC-1K clip
0.12-0.27). A measure of what a cadence base frame's quality is worth to the frames after it is the
open question; it would be worth about 2-3 J more on VC-1K.

### Landed 2026-11-19 (`hevc-vvc-held`): TU16 off, deblocking +2 / +2, the moving key everywhere

All CBR pool levels on the day's draw (2026-11-19), the head binary with `--param` against itself; scratch and
logs in `~/nanocodec-data/work/hevc-vvc-held/`.

- **TU16 heuristic off in the Default** (`hevc.tu16_chroma_concentration` 0, cd145e8b0; k 0.1, dCPU -1.0).
  On head 3db6e2c1: L1 -1.45 % [-1.99, -0.95], L2 -0.57 % [-1.31, +0.09] (drone +3.35 guard), L3 -0.31 %
  [-0.69, +0.06] BETTER, no guard; final-check (600 f, n 36) -0.68 % [-0.97, -0.38], no guard. Re-checked on
  the CU-pricing-fixed head 8b817102: L1 -1.42 %, L2 -0.81 %, L3 -0.53 % [-0.81, -0.24], no guard
  (videocall -1.75, bodycam -1.37, static +0.23, drone +0.84). Slow pins 0.35 (not screened).
- **TU16 off in Fast** (7156455ab; k 0.6). Callgrind (20 f, three CTC 720p clips, QP 32 / 40 / 800 kbps):
  -0.4 to -7.3 %, mean -3.3 %. L1 -3.09 %, L2 -3.49 %, L3 (ladder) -3.10 % [-3.41, -2.81], quality alone
  -1.12 %, no guard. Keys every 2 s (6 static + 6 moving, 600 f): means better, but
  `pool_otw_homes_00004` loses late keys (frame 540 -2.1 / -2.5 dB at 150 / 300 kbps with half the key
  bits; P frames unchanged): rate control's key budget on static content (ledger follow-up "key budget
  swings on static clips"). Faster codes 16x16 at most, so the heuristic does nothing there.
- **Deblocking +2 / +2 in the Default** (ce3952b8d; k 0.1). On 8b817102: L1 -0.06 %, L2 -0.10 %, L3 -0.57 %
  [-0.83, -0.31], every class better; the long-window pulse guard (+0.47 dB) is one drone clip whose J is
  -2.4 % and one key at one rung 0.5 dB lower (judged, not a block). Keys every 2 s: pulse -0.04 dB,
  worst-1 % Y -3.1 %. Fast, Faster and Slow pin 0.
- **The moving-camera key is the engine default** (`rate.fixed_qp_moving_key` 6, 585a09daf): VVC fixed-QP
  adopt (draw fixedqp-2026-11-19, n 48) J -0.8 [-1.2, -0.5]; H.264 -0.9 [-1.8, -0.3] (n 47). The codecs'
  own settings are gone; every preset not screened pins 0.

Owed: the long final-checks of TU16-off Fast and deblocking +2 / +2 (stopped under load).

## Shared SAO decision, band offset, every-frame search (2026-11-18, `feature/sao-full`)

SAO decisions for HEVC and VVC now come from one engine module, `nc_encoder::sao`,
which follows HM's `TEncSampleAdaptiveOffset`:
- statistics per CTB, gathered only when needed;
- HM offset estimation (rounded mean, then shrink while D + λ·bits falls);
- band offset with a search over all 32 band positions (including wrap-around);
- four edge classes; luma and chroma decided separately;
- merge left/up priced against the CTB's own parameters;
- rates from each codec's two SAO contexts, followed CTB by CTB (unit tests: equal to the
  writers' bits); HEVC chroma λ = λ·2^((QpC − QpY)/3), as HM and VVC.

nc-dsp gained `sao_band_stats_sampled` (one scalar kernel for every ISA: a 32-bin histogram
does not vectorise). VVC gained band-offset syntax, apply and fast-decoder support.

Measured (VC-1K 6 worst clips, fixed QP, 150 f, paired):
- SAO on vs off at head: J −4.3 [−6.0, −2.6]; with the shared decision −5.7. x265
  `--no-sao` costs x265 +7.9 [+5.0, +11.0]: SAO explains at most a few points of the
  +31..+37 J gap to x265 medium.
- Band offset: J −0.0 [−0.3, +0.3] (Fast −0.3) for +2.6 % instructions: `hevc.sao_band` /
  `vvc.sao_band` default 0.
- Searching types every picture: J −0.6 [−1.0, −0.1] for +4.7 % instructions:
  `hevc.sao_search_interval` default 4 (as before).
- Bundle (shared decision, band off, interval 4): gap to x265 +31.1 → ~+29.8; callgrind
  (KristenAndSara 720p, 12 f, QP 38) HEVC Default +0.15 %, Fast −0.7 %, VVC −0.2 %.
  Pool L3 (HEVC Default): J −0.12 % [−0.36, +0.13], BETTER, no guards (PSNR −1.3 %,
  VMAF +0.6 %).

Ruled out for the HEVC-vs-x265 gap on the same clips: x265 `--no-weightp` −0.2,
`--ref 1` −0.0. Our P frames code 14–20 % intra CUs (x265 1–4 %), but taking DC intra
away (`decision.intra_test_dc` 0) costs +3.1 J. Sub-pel biases at 1.0 gave −1.2 J
(engine-wide; the RD agent's area). `hevc.lambda_scale` 0.7: −0.4.

## Directional P-frame intra estimate (p-intra, 2026-11-10)

The Default turns on the engine's directional intra estimate
(`decision.intra_directional` 1, `decision.intra_directional_dc_ratio` 2)
with HEVC's SATD fallback (`backend/intra.rs` `inter_fallback`): J_real
TRAIN BETTER (J -0.1%, quality -0.4%), cost-clip P frames +1.8%;
HEVC `fast` keeps it off. Details and the other codecs:
[h264.md, "P-frame intra: directional estimate"](h264.md).

## HEVC CPU: exact cuts, luma-decided inter split, Fast levers (2026-11-09, worktree `hevc-cpu`)

Tools in `~/nanocodec-data/work/hevc-cpu/`: `ident.sh A B` (byte identity
of streams and reconstructions, HEVC Default + Fast x crowd09/pan0117 x
QP 32/47 + CBR 600, 30 f), `prof/prof.sh` + `prof/pk.sh` (callgrind 13 − 1
frames: key and per-P-frame instructions), `prof/pdiff.py` (function
diff), `prof/lines.py --fn` (per-line self cost with the inlining function).
On the Jetson: `~/nanocodec-data/work/hevc-cpu/jab.py OUT A B` (Default
and Fast, A vs B and SVT M12, crowd09 + bodycam_bc1, rate-matched QP 47,
core 3, rotated rounds; `B_ARGS` adds encoder args to B), always under
`jetson-timed.sh`.

**Exact cuts (landed, byte-identical Default and Fast):**

| commit | change | x86 Fast P (callgrind, crowd09 QP 47) |
|---|---|---|
| `e4385dbf` | intra reference availability: one z-scan test per neighbouring region (`Grid::reference_availability`, unit-tested against `Grid::available`) | −1.0% (key −3.8%) |
| `b2e86706` | block copies / reconstruction bounds-checked once per block (`block_mut`) | −1.9% (key −2.5%) |
| `1ccdb570` | one vectorisable `scan::sub_block_coded` for residual coder, sign hiding, shaving | −2.2% (key −2.8%) |
| `e3676ab7` | merge + AMVP share one neighbour/temporal derivation (`mvpred::candidate_lists`) | −1.2% |
| total | | P 59.73M → 56.06M (−6.1%), key 312M → 284M (−8.9%) |

Jetson (`b24f626e` → `e3676ab7`, 150 f, QP 47): Fast −2.8% crowd09 /
−2.8% bodycam_bc1; Default −2.2% / −2.7%. Callgrind overstates these
(bounds checks and short copies are cheap on the A78).

**Luma-decided inter TU split (Default; landed
with this note):** the inter tree is decided on luma only, chroma coded
once along the leaves, the spread gate only on coded nodes. Default P
instructions vs the 3-plane trials −6.0% crowd09 / −5.0% bc1 (QP 42);
Jetson −4.0% / −1.9%; weighted 2:1 −3.8%. The split now costs +3.9% / +2.1%
P instructions over no split (was +10.2% / +7.5%). J_real full TRAIN:
quality +0.0% / +0.0%, no guard, BETTER; 300 f single key (homes390,
crowd09, pan0223): −0.1% / −0.1%, BETTER. Logs:
`work/hevc-cpu/screens/luma-split{,-long}.{log,json}`.

**Fast levers (registered, default off, streams identical):**
- `hevc.inter_intra_dc_only` (`e564cf39`): P-frame intra CUs coded with DC,
  no mode search. Fast QP 47 P instructions −5.4% crowd09 / −4.6% bc1, +0.9%
  / +0.3% bytes at the same QP. Preset agent: class J_real vs SVT still
  −9..−35%, but bodycam worst-1% Y +29.9% vs shipped Fast's +24.7% (fails
  the +5 allowance).
- `hevc.inter_intra_dc_only_max_log2` 3..6 (`fdd2016a`): only CUs up to
  that size are DC-only. Max 4: −4.8% / −2.4%. Handed to the preset agent.

Before/after Jetson (ms/frame, core 3, ratio to SVT M12 in the same run):

| row | before (`b24f626e`) | after exact (`e3676ab7`) | after luma split |
|---|---|---|---|
| Fast crowd09 | 13.78 (1.006x) | 13.39 (0.977x) | same streams |
| Fast bc1 | 19.22 (1.057x) | 18.68 (1.027x) | same streams |
| Default crowd09 | 17.91 (1.307x) | 17.52 (1.279x) | −4.0% |
| Default bc1 | 22.21 (1.221x) | 21.60 (1.188x) | −1.9% |

**Fast at `e523a2cc` (DC-only + exact-rank 1.1) vs SVT M12 on the Jetson** (3 clips,
150 f, simd2 rate-matched QPs, core 3, 3 rotated rounds; `jfast.py`, `t5.log`):
lowlight_city_night 11.03 vs 9.23 ms/f = **1.196x** (bytes −3.4% vs SVT's),
crowd09 0.936x (bytes +4.3%), bodycam_bc1 0.990x (+1.3%); mean 1.041x. The CPU
bar holds on crowd and bodycam, **not on lowlight**. There a Fast P frame is
only 33.5M instructions (x86, QP 43) while the key frame is 348M (about 6.5% of
150 frames), and SAO decision is about 11% of the P frame. Lowlight is the
next HEVC Fast target.

**Lowlight Fast levers (landed, default off, byte-identical):**
- Where lowlight goes (x86, Fast QP 43): P frame 33.5M, key frame 348M
  (choose_intra_mode 111M, CABAC writing 93M, luma tree 62M). On the Jetson
  (`ll-report.txt`): `staged16_bounded` (16-point forward) 9.0%, SAO stats
  4.5%, `__memcpy_generic` 4.5%, `code_residual` 3.9%.
- `hevc.sao_skip_unchanged` (`4ec13a89`): CTBs whose CUs are all skipped get
  SAO off without statistics (merged from an off neighbour where possible);
  their classes from the last search are kept. Fast P instructions −8.4%
  lowlight / −2.5% bc1 / −2.8% crowd09 (x86); Jetson −2.4% / 0.0% / −1.9%.
  J_real in Fast (vs Fast, same binary, x86 dCPU −4.6 entered): proxy-4
  −0.3% / −0.2%; proxy-6 Q +0.0% / −0.1%, worst-1% Y +0.6% (bodycam_antare
  Y +1.1%, NEG +2.2%), periodic-key pulse −0.00 dB, BETTER. Log:
  `work/hevc-cpu/screens/saoskip.log`.
- `hevc.key_intra_coarse` (`3acdc703`): key frames use the coarse intra mode
  search. Key instructions −19% lowlight / −26% bc1 / −24% crowd09, key bytes
  +1.6% / +2.4% / +8.8% at the same QP. Not screened alone.
- Jetson, Fast at `3acdc703` vs SVT M12 (3 clips, `t7.log`): without levers
  1.178x / 0.938x / 0.955x, mean 1.024x; **with both 1.141x / 0.908x / 0.929x,
  mean 0.993x**. Lowlight alone stays over SVT (next: its 16-point forward
  transforms and the SAO/whole-plane copies).
- Fast preset unchanged: the preset agent runs the 150 f Fast-bar check vs
  SVT (bodycam worst-1% is the risk) for both levers and for SAO skip alone.

**Fast preset now skips SAO in unchanged CTBs (`05b3166a`).** The preset
agent's Fast bar vs SVT (CBR train6, 150 f) passed for SAO skip alone
(quality-neutral, balanced J-full −9.4 vs −9.1) and for SAO skip + coarse key
intra. The 300 f single-key check (lowlight, crowd09, homes390) passed for SAO
skip alone (Q −0.1% / +0.1%) but failed with `key_intra_coarse` (lowlight
Q_low +3.8%, guard), so only SAO skip ships. Jetson, Fast at `05b3166a` vs SVT
M12 (`t8.log`): lowlight 1.154x, crowd09 0.916x, bodycam_bc1 0.950x, **mean
1.007x** (target ≤ 1.0). `hevc.fast_forward32_columns` (SIMD agent,
`fc1895ea`) passes the Fast bar but measures −0.1% / +0.1% / −1.0% on the
Jetson (mean 1.003x) and +0.2% x86 instructions: within noise, not applied.
Lowlight (16-point forward 6.5–9%, SAO copies, `extend_borders`) is still the
gap.

**DC-fit gate for DC-only (not landed; branch `hevc-dc-gate`, `acbd8460`):**
`hevc.inter_intra_dc_max_sse` keeps the coarse intra search where DC's luma
SSE exceeds the value in λ per sample. At 0.5 it gives back +1.0% bc1 / +1.9%
crowd09 of the P-frame instructions DC-only saved (x86, QP 47). J_real in
Fast (anchor: Fast at `e523a2cc`, dCPU +1.4 entered at k 0.6): proxy-4 quality
−0.2% / −0.1%; proxy-6 −0.1% / −0.0%, and bodycam worst-1% Y **+2.4%** (NEG
−2.0%). No quality to win back for its CPU cost: J +0.8%, stopped at proxy-6.
The bodycam worst frames are not DC-misfit intra CUs, so this gate is not the
lever for them.

Notes:
- The intra restructure (`1aeb9460`..`2e687d70`) cost Fast +1.0% P instructions (59.11M →
  59.73M at `1b5414e1` vs `66f8237b`, identical streams): diffuse inlining
  changes plus +0.3M memset of per-call `[0u8; MAX_COEFFS]` buffers in
  `choose_intra_mode`/`code_luma_tree`. The cuts above more than recover
  it; no single cause was worth a targeted fix.
- What remains in Fast P frames (x86): `code_residual` ~19M inclusive (mostly
  transforms and the residual/SAD kernels; codec glue ~2.5M spread thinly),
  `write_transform_node` 3.6M (real CABAC work), P-frame intra ~7M
  (→ the DC-only lever), deblock/SAO control (SIMD agent's area).
- Next: a residual-energy gate for DC-only (keep the coarse search where the
  inter residual is large); reuse the chosen intra prediction and refs from
  `choose_intra_mode` in `code_luma_tree` (~0.3M); scratch buffers instead
  of zeroed stack arrays in the intra search.

## Decoder conformance (2026-11-09, worktree `hevc-dec`)

`nc_hevc::Decoder` is now a full **HEVC Main / Main Still Picture** decoder
(H.265 A.3.2, A.3.5: any 8-bit 4:2:0 stream; Main 10 and RExt are rejected as
unsupported). It replaced the subset decoder (`decoder*.rs`, deleted); code in
`crates/nc-hevc/src/dec/` (module map in `dec/mod.rs`). Shared with the
encoder: intra prediction (`predict.rs`, which gained `predict_smoothed` for
`strong_intra_smoothing_enabled_flag`), scans, residual context selection,
transforms and the nc-dsp kernels (MC, inverse transforms, deblocking, SAO
edge). Encoder output is unchanged (byte-identical; it never uses the new code).

**Conformance:** `tools/ci/hevc_conformance.sh` (the generic runner
`tools/ci/conformance.py --suite hevc-v1`) decodes the 147 Main, Main Still
Picture and Main 10 streams of the JCT-VC HEVC_v1 set and compares the MD5 of
the output (output order, conformance window applied; 16-bit little-endian
samples for Main 10), whole and per picture, with HM's: **147/147 pass**
(2026-11-15; before Main 10, 136/136 of the 8-bit ones). Streams:
`~/nanocodec-data/conformance/hevc/streams/<name>/` (untrusted data, one
directory per zip); `tools/dev/conformance_fetch.py --suite hevc-v1`
downloads and extracts, `tools/dev/conformance_manifest.py --suite hevc-v1`
probes each SPS (profile, chroma format, depths), selects, and writes
`tools/ci/hevc_conformance_v1.json` with HM's MD5s (HM's agrees with the MD5
shipped in every zip). Main 10: `docs/handoff/high-bit-depth.md`.
Levels in the set reach 6.1 (PICSIZE 8440x1056 etc.); all decode.

Gap table (features each conformance group exercises; streams before → after):

| Feature | streams | before | after |
|---|---|---|---|
| B slices: bi-pred, full merge (combined/zero), AMVP, TMVP, MV clipping | 19 | 0 | 19 |
| SAO (all types, across slices/tiles) | 10 | 0 | 10 |
| POC, RPS (inter-RPS prediction), list modification | 9 | 0 | 9 |
| cabac_init_flag / initType | 8 | 0 | 8 |
| Transform trees and TU sizes | 8 | 0 | 8 |
| Parameter sets (ids, repeats, HRD, filler, extensions) | 8 | 0 | 8 |
| Deblocking control, offsets, disable flags | 7 | 0 | 7 |
| Output: bumping, no_output_of_prior_pics, pic_output_flag | 6 | 0 | 6 |
| WPP entropy sync | 6 | 0 | 6 |
| AMP partitions | 5 | 0 | 5 |
| PCM with loop-filter bypass | 5 | 0 | 5 |
| cu_qp_delta, init QP | 4 | 0 | 4 |
| Picture sizes (non-CTB multiples, 8x8 CBs, level-6 sizes) | 4 | 0 | 4 |
| Scaling lists (SPS/PPS/default, prediction) | 4 | 0 | 4 |
| Constrained intra prediction | 3 | 0 | 3 |
| Dependent slice segments | 3 | 0 | 3 |
| Entry points, slice header extension | 3 | 0 | 3 |
| Intra prediction (strong smoothing, NxN) | 3 | 0 | 3 |
| CABAC worst case (max bins) | 3 | 0 | 3 |
| NAL types, CRA/BLA/RASL/RADL, EOS | 3 | 0 | 3 |
| Lossless (cu_transquant_bypass) | 2 | 0 | 2 |
| Tiles | 2 | 0 | 2 |
| Temporal sub-layers | 2 | 0 | 2 |
| Weighted prediction | 2 | 0 | 2 |
| Coding structures | 2 | 0 | 2 |
| Long-term refs, sign hiding, multiple slices, transform skip, conformance window | 1 each | 0 | 5 |

**API:** `push_nal` / `push` (Annex B) feed NAL units in decoding order,
`next_output` returns pictures in output order (bumping, C.5.2), `flush` ends
the stream. `decode(packet)` keeps the old low-delay use (one access unit in,
its picture out, decoding order; nothing queued). `nanocodec decode --codec
hevc` now streams NAL units and writes output order, so it decodes any Main
stream.

**Speed on our own streams** (after the follow-up speed work, against the
subset decoder at 137c6413, which already had efc4a26d's speedups):

| Stream | Subset decoder | Main decoder | Change |
|---|---|---|---|
| crowd 720p QP32 Default, 30 f (callgrind Ir) | 1.750G | 1.600G | −8.6% |
| crowd 720p QP32 Fast, 30 f | 1.656G | 1.507G | −9.0% |
| crowd_pp22 1080p QP32 Default, 30 f | 3.263G | 3.022G | −7.4% |
| crowd 720p 1200k CBR, 150 f (WASM harness stream) | 4.900G | 4.444G | −9.3% |
| WASM decode (`tools/web/bench.py` streams, nc-web, interleaved best of 3) 720p | 57.45 ms | 49.32 ms | −14% |
| WASM 360p | 10.43 ms | 9.59 ms | −8% |

What made the difference (in order of effect): uni-prediction straight
into the picture (`inter::predict_into`, no buffer + row copies); output
pictures recycled (`Decoder::recycle`, `nc_common::PictureRecycler`; the CLI
hands them back, nc-web can too) and every per-picture/per-block buffer
pooled (reconstructions, motion fields, block state, CTB layout, block
scratch, MC sources); the deblocking strength pass on row slices with a
single-slice fast path and per-slice β/tC tables; SAO from a reused
deblocked copy; availability shortcuts (left/above need only the slice
test); merge lists built only up to `merge_idx`; a 64-sample border (80
was rounded up to 128 by the row alignment, doubling `extend_borders`).
Bi-prediction and explicit weighting use the new nc-dsp kernel
`Dsp::hevc_weighted_prediction` (`nc-dsp/src/hevc_weight/`, checkasm on
AVX2, NEON and SIMD128).

**Implementation notes / gotchas:**
- CABAC engine (`dec/cabac.rs`) reads bytes exactly as HM does; PCM samples
  and the next WPP/tile substream start at the next unread byte. Entry point
  offsets are parsed and skipped (substreams are contiguous).
- Availability (§6.4.1) is one function: same slice (dependent segments share
  their slice), same tile, earlier in decoding order (CTB tile-scan order,
  then z-order of 4x4 blocks inside the CTB). No progressive marking.
- Deblocking: the q side's slice decides disable flag, offsets and
  `slice_loop_filter_across_slices_enabled_flag` (as HM); PCM/lossless
  samples are restored after the nc-dsp kernels ran. SAO: at a slice boundary
  the later slice's flag decides.
- After EOS the next CRA discards every picture still waiting
  (NoOutputOfPriorPicsFlag is 1 for CRA, C.5.2.2); NoOutPrior_A and RAP_B
  depend on it.
- The DPB latency limit (`SpsMaxLatencyPictures`) is not applied: it only
  makes output earlier, never changes its order.
- Missing references are generated as grey pictures without motion (§8.3.3).

**Next steps:** the 14-bit interpolation of bi-predicted and weighted
blocks (`dec/mc.rs` `interpolate`) is still scalar: an nc-dsp kernel with
checkasm would make B-frame streams fast (our own streams never use it).
The deblocking strength pass is now the largest decoder-only cost
(per 4x4 segment; the subset decoder worked per 8x8 cell).

**Fuzzing:** `decode_hevc` seeded with the 96 conformance bitstreams under
256 KiB (corpus `~/nanocodec-data/fuzz/hevc-dec/corpus`), 2 x 15 min, 4
workers. Found and fixed one panic (eager `then_some(rs - 1)` underflow in
the SAO merge-candidate test at CTB 0). The only other artifact was a
timeout: a 36 KB multi-picture mutation that takes 17 s in the unoptimised
sanitizer build and 0.36 s in release. With whole-stream seeds, use
`-timeout=60`.

## Intra NxN, transform trees and planned key CUs (2026-11-09, worktree `hevc-tools`)

**Adopted in HEVC Default** (intra bundle: `intra_leaf_cost` 1,
`intra_nxn` 1, `intra_tu_depth` 2; Fast pins all three to 0, streams
unchanged). J_real full TRAIN (18 clips, CBR ladder, 150f, frozen
`c89c0ac`): Q_full −1.1%, Q_low −0.8% class-balanced; per class lowlight
−1.8, static −2.6, pan −1.2, texture −0.7, crowd −0.4, bodycam +0.1%; worse
on 5/18 (worst homes432 +1.4%, tunnelflag +1.0%); worst-1% Y −1.2%, NEG
−1.0%; flicker +0.00 dB; periodic-key pulse +0.25 dB (exactly at the
guard); buffer 0 non-compliant (anchor 0), overrun frames 10 vs 20. dCPU
+2.9% per frame (keys 2.2x: 750M vs 341M on crowd09 Q42, ≈8x a P frame):
J_real −0.4% at k 0.2, BETTER (WORSE at the screen's default 0.6 weight,
+0.8%). Long GOP (300f, single key, 3 long TRAIN clips, fixed QP, full
gate): PSNR-YUV −2.7% (static −8.3, pan +0.6, crowd −0.4), VMAF v1 −0.3%.
CBR turns most of the fixed-QP key gain (−7%) into key quality (+0.22 dB
first key) rather than bits, so the CBR win is much smaller. Syntax stress
seeds 1–120 (480 streams) and the conformance matrix pass.

Inter TU split (`hevc.inter_tu_split` 1, spread 2): **not adopted**,
default off (Pareto arm). On top of the adopted Default (`2e687d70`):
J_real full TRAIN quality −1.1% full / −0.8% low (17/18 clips better;
lowlight −1.8, static −2.2, crowd −1.1, pan −0.9, bodycam −0.7, texture
−0.3%), no guard, but P instructions +10.2% crowd09 / +7.8% bc1 (Q42), so J
+0.8% at k 0.2: WORSE. homes390 (VAL) J_real −0.6% / −0.1%, no balloon
(fixed QP 32: P +3.4% bytes for +0.11 dB). AV1's regression cause is
guarded: a TU the unsplit path zeroed is never split, and a split must beat
min(coded, uncoded). It would pay at about a third of its cost: the trials
code every candidate node fully (three planes, CABAC estimates); a cheaper
pre-decision (e.g. luma-only trials, chroma following) is the lever.

Open: with the tools off, the restructured intra path costs about +0.8%
instructions (crowd09 Q42, byte-identical streams; mostly inlining
changes, `code_residual` +3M per 9 frames). P-frame intra keeps the coarse
2Nx2N search (the trials there cost +10.9% P instructions); with
`planner.inter_min_log2` 3, P-frame 8x8 intra could use NxN, untested.

Diagnosis (HEVC pan agent): our intra was 11–14% worse than x265
superfast's at matched key bits. Key frames were coded as fixed 16x16 CUs
(`--block`, `planner.intra_plan` 2 applied only to AV1), with no NxN and no
intra transform splits. Four registered tools, each byte-identical when off. Each is in the encoder and our subset decoder:
- `hevc.intra_leaf_cost` (`backend/key_cost.rs`): HEVC's
  `CodecBackend::intra_leaf_cost`. It lets the engine's key planner choose
  key CU sizes from 64x64 down to 8x8. The cost is luma only: DC from the
  source neighbours, DCT, quantiser, CABAC estimate, with the distortion
  measured on the coefficients (gain `2^(7−log2 n)`, unit-tested).
- `hevc.intra_nxn` (+ `_min_cost` 2 λ/sample): `PART_NxN` on 8x8 intra CUs
  (§7.3.8.5), with four modes, per-unit MPM through the grid's per-quadrant
  modes, 4x4 DST, and chroma after the fourth block. The unit mode search
  is seeded by the 2Nx2N mode instead of the angle sweep.
- `hevc.intra_tu_depth` 0..2 (+ `_split_spread`, `_min_cost` 1 λ/sample):
  intra transform splits by RD (SSE + λ·CABAC bits), luma decided first and
  chroma along the tree. Not tried on P-frame intra CUs while
  `coarse_inter_intra` is on (crowd09 P instructions +10.9% → +2.0%).
- `hevc.inter_tu_split` (+ `_spread`, `_min_cost`): RD inter transform
  trees for every CU size down to 8x8 (4x4 inter TUs would need 4-sample
  deblocking strengths). A node is never split when the unsplit TU coded no
  residual, and a split must beat min(coded whole, uncoded).
- Rate estimates: `rate.rs` (`BinSink`; residual writer generic). Estimate
  vs coder within 3% (unit test).
- Conformance: `nanocodec_conformance.sh` HEVC rows `intra`/`inter`/`all`;
  decoder test `intra_and_inter_coding_tools_decode_exactly`; stress hooks
  (NxN, 4x4 intra TUs) in `backend/stress.rs`. Spot streams bit-exact with
  HM, ffmpeg and our decoder.

Key-frame BD-YUV (frame 0 only, QP 22–37, 6 clips: 3 texture, pan, crowd,
bodycam; `keybd.py` in session scratch) and key instructions (crowd09 QP 42,
base 341M):

| Tools | Key BD-YUV | Key instr |
|---|---|---|
| plan | −4.55% | 597M |
| plan + NxN | −5.38% | 625M |
| plan + NxN + TU depth 1 | −6.48% | 773M |
| plan + NxN + TU depth 2, split gate 1 | −6.94% | 750M |
| plan + NxN + TU depth 2, no gate | −7.54% | 915M |

Per clip (depth 2 ungated, before the speedups): texture −3.1/−5.6/−8.1%,
pan −4.4%, crowd −9.1%, bodycam −9.6%.

## Defaults chosen on VMAF, rechecked under J_real (2026-11-09, vmafneg-recheck agent)

Metric: J_real (`nceval.screen` real-use CBR ladder; PSNR-YUV, VMAF NEG
and MS-SSIM BD, plus the worst-1%, flicker and pulse guards), staged on
TRAIN. The fixed-QP proxy was skipped because it scores VMAF v1. Values are
class-balanced J_real / PSNR-YUV / NEG / MS-SSIM; PSNR-Y is luma-only BD
from the same points. Binaries: 9b55ae3 (old) or 644e8c1 (new), one binary
per screen. dCPU is callgrind on 20 frames at qp36 (crowd_mot17_09 /
bodycam_airport). No HEVC default changed.

- **`hevc.inter_rounding` 128** (adopted 954ad5e on legacy NEG):
  - → 85 (old, proxy-4): +1.5 / +0.6 / +3.8 / +0.5. Every clip is worse
    and worst-1% Y is +6.2%. KEEP.
  - → 160 (old, proxy-4): +0.3, NEG −1.6, but worst-1% Y +12.8% and
    worst-1% NEG +2.5% (guards); +1.8% / +2.0% instructions. KEEP.
- **`hevc.chroma_qp_offset` −3:** the trade is chroma bits against luma.
  KEEP −3.
  - → 0 (old, proxy-4): +1.6 / +6.5 / −1.5 / −1.2, PSNR-Y −1.1%. Guards:
    pan class Q_low +3.4, worst-1% Y +3.9.
  - → −6 (new, proxy-6): +1.4 / −2.4 / +3.4 / +2.9, PSNR-Y +3.5%. Guards:
    bodycam class and worst-1% Y/NEG.
  - +3 queued, not run.
- **`hevc.sao_luma` 1 → 0** (old, proxy-4): +4.4 / +13.7 / −6.6 / +10.6,
  worst-1% Y +25.9%. NEG prefers no luma SAO, but everything else loses
  heavily. KEEP on.
- **`hevc.sao_chroma` 1 → 0** (new, proxy-6): −0.2, every term within
  ±0.4, no guard. Instructions −1.6% / −3.2%: quality-neutral, so a
  Fast-preset speed candidate. Default stays on.
- **`hevc.shave_gap` 8 → 0** (new, proxy-4): +1.7 / +1.0 / +2.6 / +1.3.
  Guards: pan class Q_low, worst-1% NEG. KEEP 8.

## Texture / VMAF NEG vs x265 superfast (2026-11-09)

Pristine texture clips (adv12 held-out: Riverbed, TreesAndGrass,
MountainBike 1080p), fixed QP with x265's key offset, P-frame BD vs x265
superfast over 4 QPs, 40 frames: luma +23 / +17 / +18%, NEG +12 / +28 /
+17%. x265's settings (from its SEI): psy-rd 2, aq-mode 0, rdoq 0, no
SAO, CTU 32 / min CU 8, TU depth 1 intra and inter.
- **Structure is the gap.** On TreesAndGrass x265 puts 47% of the P area in
  8x8 CUs and 36% in 16x16; we code ~90% as 32x32. Riverbed is 44% intra
  for us, 69% for x265. Our HEVC has no NxN (4x4) intra PUs, no intra TU
  split and an inter TU split only for 32x32 CUs; x265 uses all three (4x4
  intra PUs: 20% of a bdd key's area). With 8x8 inter allowed
  (`planner.inter_min_log2` 3) the new 8x8 blocks go to coarse intra and
  lose (Riverbed +10%, pan_bdd +8%). A separate agent owns these features.
- Ablations vs Default (Y / NEG BD): `hevc.sao_luma` 0 Y +2..+16%, NEG
  -2..-5%; `hevc.shave_gap` 0 NEG +2..+8%; `hevc.chroma_qp_offset` 0 Y
  and NEG -2..-4%, YUV +1..+7%; `planner.distortion_cap_per_lambda` 1
  -1.2..-1.6% (Trees, MountainBike); exact transforms, pre-transform zero
  1, full P intra, `planner.lambda_scale` 1, size cap off: within ±0.5%.
- **Depth removal off** (`planner.depth_removal_th_32_16` = `_16_8` = 0):
  TreesAndGrass -8.9% Y / -6.1% NEG at fixed QP, but J_real TRAIN
  (18 clips incl. texture) WORSE: quality -1.3% full / +0.4% low (texture
  low +2.8%), +3.1% instructions (AV1 +4.4 / +10.2%, not screened). It
  helps at high rates and hurts low ones. **Landed instead:**
  `planner.depth_removal_min_quantizer` (relative quantizer below which
  removal is skipped; default 0), HEVC Default 0.86 (no removal at QP <= 43),
  Fast 0. Fixed-QP proxy (8 clips incl. texture, 60f): off -3.23%, 0.86
  -2.52%, 0.78 -0.78%, 0.70 -0.06% PSNR-YUV. J_real TRAIN at 0.86: BETTER,
  quality -1.7% full / -0.0% low (texture -2.1 / +1.4%), no guards.
  AV1 Default 0.8 (no removal at base_q_idx <= 204; fixed-QP proxy: off
  -3.47%, 0.8 -3.00%, 0.7 -0.97%, 0.6 -0.07%): J_real TRAIN BETTER,
  quality -3.5% full / -1.5% low, every class better, +4.6 / +9.7%
  instructions (crowd09 / bc1 q160); AV1 Fast 0.
- **Block QP (cu_qp_delta) not implemented** (AQ failed J_real on H.264, so
  no proven payoff yet). Where it plugs in: `FrameQuantization` (λ, dead
  zones, quantizers for one QP per frame) needs a per-QP cache and
  `BlockDecision::qp_offset` routed into the CU records; PPS
  `cu_qp_delta_enabled_flag` (headers.rs, now false) and
  `diff_cu_qp_delta_depth`; `cu_qp_delta_abs`/sign in the first coded TU of
  each quantization group (§7.3.8.12, §7.3.8.14) with qPY_PRED from
  left/above in the CTB, else the previous QP in decoding order (§8.6.1);
  deblocking per-edge QP average of QpP/QpQ (§8.7.2.5.3; deblock.rs uses one
  `strength.qp` now); our decoder's cu()/tu() and grid must track QpY; the
  random-decision stress already sends `qp_offset` once `SUPPORTS_BLOCK_QP`.

## Pan vs x265 superfast: diagnosis and Default cheap-vector refinement (2026-11-09)

J_real board: HEVC Default loses pan to x265 superfast CBR (+8.4% full). The
loss is `pan_bdd_00cef86b` (dashcam, Q +22.6%); `pan_jaad_0101` wins on
PSNR-YUV. Reproduced with the harness's x265 4.2 at board settings (BD
PSNR-YUV +15.9% vs board +17.0%). Scripts and data: session scratch
`pan/` (fq.sh fixed QP, cbr.sh CBR, bd.py/cbd.py BD, custat.py CU stats from
a temporary decoder print, diag.patch). Causes, largest first:
- **Key overspend in CBR** (routed to the RC key-pulse agent): our key is
  5x x265's (600k: 287 vs 56 kbit; QP 33 key, QP 47-50 P). A dashcam's key
  quality is gone in a few frames. `rate.first_key_boost_scale` 1 alone:
  bdd BD Y +27.5 -> +23.2, YUV +15.9 -> +11.8, worst-1% Y +38.8 -> +17.0.
  `hevc.key_qp_offset_delta` has no effect in CBR.
- **QP-51 rate floor** (routed to the floor agent): at 150/300 kbps every P
  frame sits at QP 51 (12 kbit) and we land at ~370-387 kbps; x265 reaches
  159. x265's RC QP keeps rising past 51 (mean 54.9) with coded QP clipped;
  at fixed QP 51 its P frames are 6.9 vs our 10.7 kbit.
- **Luma vs chroma**: at fixed QP with matched key offset, P-frame BD vs
  x265 is PSNR-YUV +6% / -3% (bdd / jaad) but luma +15% / +3%. The chroma
  offset moves bits to chroma that VMAF NEG and MS-SSIM do not see (routed
  to the NEG re-check agent).
- **Vectors**: refining the merge/AMVP predictor to sub-sample precision
  (`decision.refine_cheap_vector`, gate 0.05) plus the integer probe
  (`decision.codec_fullpel_probe`) gives P-frame BD -3.1/-4.5% on the pan
  clips, -1.6/-2.9% handheld/airport. **Landed in HEVC Default**
  (`DEFAULT_PARAMS`): J_real TRAIN BETTER, quality -2.4% full / -2.5% low,
  pan -3.7%, worst-1% Y -3.3%, no guard, for +11% instructions
  (refine +9.3%, probe +1.4-2.4%; crowd09/bc1 Q42); dCPU entered as 3.7 =
  k 0.2. Fast pins both to 0 (streams identical to before).
- Rejected: HME vertical range ±32 (bdd -2.5%, antare +2.1%, other pans
  +0.2-0.4%); minimum inter CU 8x8 (bdd +8%); `hevc.lambda_scale` 0.7/1.4;
  `decision.subpel_walk` 1; refine gate 0.5 (half the gain for +4.3%).
- Mode mix at QP 42 (bdd P frames, area): ours skip 30 / merge 30 / AMVP 26
  / intra 14%, no 8x8 CUs; x265 skip 9 / merge 39 / AMVP 27 / intra 25%,
  34% of the area in 8x8 CUs. Our AMVP header bits are 18% of P bits
  (median |MVD| 2-4 samples); intra concentrates at the picture edges.

## homes390 key sizing, key offsets and parked reuse QP (2026-11-08)

Scoreboard outlier `static_otw_homes390` (VAL): HEVC trails SVT M12 by
+11.3% (Default) and +23.3% (Fast). Work dir
`~/nanocodec-data/work/homes390/`.

**Diagnosis** (VAL-150 per-frame data in results.sqlite):
- The scene is still and noisy. P frames are 60–700 bytes and sit at a
  ~33 dB luma noise floor whatever the QP. The key frame carries 60–76% of
  all bits.
- At the same QP SVT's key is bigger and better (QP 42: 117 KB / 40.0 dB vs
  ours 87 KB / 38.1 dB). Per-bit key efficiency is about equal.
- SVT's P frames stay ~0.25 dB higher on half the bits, because they
  inherit a better key.

**Fast's +23% predates the chroma QP change.**
- Bisecting the Fast overrides at head c7ee085 (vs Default): chroma QP −3
  makes Fast beat Default on homes390, −6.4% / −15.3%. Without it Fast is
  +8.7% / +0.2%.
- `sao_stats_row_step` 4 costs ~7.5% on this clip.
- The other overrides are within ~1%.

**SAO row step 2 for Fast: rejected.** Staged TRAIN gave −0.45% / −0.75%
(ambiguous at proxy-4) for +4.7% city / +3.3% crowd instructions, so
J ≈ +1.8.

**Key offsets**, all at fixed QP with a 10 s intra period. HEVC's key
offset is already 15 QP at that period.

| Change | 150f staged TRAIN, PSNR / VMAF v1 | Full length (300f single key, 6 clips) |
|---|---|---|
| homes390 alone, Default +2 / +4 | −23.3% / −20.3%, −46.8% / −25.3% | — |
| Default `key_qp_offset_delta` +2 / +4 | +1.73 / +2.96, +4.70 / +7.00 | — |
| Fast +2 / +4 | +5.70 / +6.15, +5.62 / +7.86 | — |
| Default −2 | −0.41 / −1.55 | +0.30 / −1.37 (worse) |
| Fast −2 | −3.50 / −5.00 | −0.36 / −1.49 |
| AV1 `keyframe_step_permille` 191 / 151 / 300 (default 240) | +0.82 / +1.56, +2.60 / +3.82, +0.48 / +0.06 | — |

- Finer keys help only the noisy-static homes390 and hurt every TRAIN
  clip.
- At full length, coarser keys help low-motion lowlight/pan but cost
  static and city 1.5–4.7% PSNR.
- 150f screens are biased towards coarser keys: one key amortised over half
  a real GOP. The Fast −2 gain mostly evaporates at 300f.
- Nothing landed. Key sizing should be content-adaptive (key share, noise
  floor, motion), which the rate-control agent took on under CBR.
- AV1's default key step is near-optimal on average.

**Temporal-reuse block QP: parked on branch `reuse-qp-parked`
(fdc006a), not integrated.**
- `nc-encoder/src/reuse_qp.rs` with `reuse.*` params.
- Blocks that have just become still get a finer block QP once. "Still"
  means pre-analysis static, or motion search no better than zero under a
  noise SAD cap: pre-analysis calls only 36% of homes390 static.
- H.264 only, since HEVC/AV1 lack block QP.
- homes390: strength 6 gave −0.2% / −1.6% at +3.9% bits; 10–12 was worse.
  Staged TRAIN strength 6: +0.26% / +1.03%.
- H.264's key is already ~11 QP finer than its P frames, so refinement adds
  little.
- If revived, the rate-control agent asks that the expected area-weighted
  block-QP offset feed the CBR model, with feedback normalised by the
  effective step (recorded in the branch's commit message).

## HEVC Default CPU, chroma offsets and homes390 (2026-11-08, late)

**HEVC Default CPU** (cap: ≤1× SVT M12 native; was 1.33×). Fast settings moved
to the defaults, each judged by J = dBD + 0.6·dCPU (host callgrind, crowd09 Q47
/ city Q42); landed via `tools/dev/land.sh`:

| Change | BD PSNR / V1 | Instructions | J | Confirmation |
|---|---|---|---|---|
| `decision.codec_subpel_seed_lambdas` .05 (HEVC `DEFAULT_PARAMS`) | +0.87 / +0.97% (full TRAIN) | −6.7% | −3.1 | VAL +0.91/+0.99, long-GOP +0.99/+0.52 |
| `hevc.sao_stats_row_step` 4 | +0.51 / +0.75% (proxy-6) | −2.7% | −1.0 | VAL (with fwd) +1.24/+0.94, J −1.07; static class ≈+2.5% |
| `hevc.fast_forward16/32` 1 | +0.00 / −0.18% (full TRAIN) | −0.9% | −0.6 | long-GOP −0.01/+0.12 |
| `hevc.coarse_inter_intra` 1 (P intra: planar/DC/H/V + MPMs) | +0.09 / +0.35% (full TRAIN) | −2.1% | −1.0 | — |

Default host instructions fell from 75.5/59.8M to about 65/54M per frame
(≈−14%); not yet timed natively. Early merge .03 on Default (J −4.2) was
rejected: crowd class ≈+4.4% (crowd027 +6.2/+8.0%) breaks the class cap.
Coarse intra exists because the DC-aware intra test with gate 0 made the full
angular P-frame intra search ~9M instr/frame on crowd09.

**Chroma QP offsets** (VMAF v1 includes a chroma feature, so V1 gains are
real): HEVC Fast −6, HEVC Default −6, H.264 −3 (new `h264.chroma_qp_offset`,
PPS §7.4.2.2, JM/ffmpeg bit-exact), AV1 `chroma_delta_q` −32. Steps (proxy-6 /
VAL-150 PSNR/V1 BD): HEVC Fast 0→−3 −4.84/−4.71 (VAL −4.50/−5.03), −3→−6
−2.82/−2.00; Default 0→−3 −4.97/−4.87, −3→−6 −3.25/−2.45; H.264 0→−3
−2.56/−2.17 (VAL −4.71/−7.24, +1.15% instr); AV1 −24→−32 −2.10/−1.50 (VAL
−1.34/−1.92). Fast −9 reverted (full TRAIN J −0.26; bodycam_airport spends
+29% bits at matched QP and leaves the legal range). No adaptive chroma rule:
no source statistic predicted per-clip gains (`work/hevc-outliers/screens/`).

**homes390 vs our VP9 (−31% PSNR / −12% V1 for VP9).** Bit accounting (Default
Q39 P frame): SAO 16 B, splits 16, CU syntax 107, residual 367 (VP9 378 total).
Luma SAO off saves 2.5% with +0.31 dB late frames, but the costly offsets sit
in coded CTBs (skip-gated SAO and skip-scaled SAO λ do nothing). Inter rounding
85 saves 17% on homes390 at equal quality, but globally loses TRAIN V1 +4.25%
(texture). The analyser noise σ is 0 on homes390 and the pre-analysis static
map flags almost none of it, so a still-block dead zone does not fire.
**Candidate signal if revisited:** the rate-control still-block σ (median
zero-vector SAD, rate log) reads 1.7 on homes390 vs ≤0.9 elsewhere. Shelved
patches in `work/hevc-outliers/`: `still-dead-zone.patch` (BlockDecision
`still` + `hevc.still_inter_rounding`), `sao-skip-lambda.patch`,
`bits-acct.patch` (scratch syntax bit accounting), `coarse-inter-intra.patch`
(landed version differs).

**Other outliers:** handheld_mot17_10 now beats SVT on native VMAF (+2–4
points at matched rate). bodycam_airport still trails SVT ~1.2 dB luma at
equal rate (motion-segment luma deficit; texture retention 0.89 vs SVT 0.93
on frames 100+; not a skip freeze, not re-interpolation; dead zone and integer
probe screens rejected). Tools: `work/hevc-outliers/airport/{trend,retain,skipmap}.py`,
`work/hevc-outliers/static/cmp.py`.

## DC-aware intra test, default on (2026-11-08)

Root cause of the `bodycam_antare_0815` outlier (+30% PSNR BD vs SVT, also
bad on AV1): the engine compared intra against the inter residual's
*mean-removed* variance. Under exposure jumps, flashes and fades (antare mean
luma 73→43→97, 110→144→69, fades 56→28) the residual is mostly DC, its
variance stays small, intra is never tried; SVT codes 40–64% intra there.
Per-frame evidence: we match SVT on steady frames, lose 1–2 dB luma on jump
frames; chroma decays (U 45→40.5 vs SVT 45→43). The H.264 agent found the
same cause (long-skipped areas drifting by a DC offset below the inter dead
zone: our DC error 8× openh264's). SAO, early merge, chroma QP, dead-zone
knobs, larger HME range and pure SSE ranking were ruled out.

`decision.intra_test_dc` (default 1) adds the winner's DC error
(`sse − n_variance`) to the intra gate and cost; ranking returns the winner's
statistics (no re-measure on the exact path). HEVC/AV1 also default
`decision.intra_gate_variance` 0. TRAIN screen (6 clips × 4 QPs, 150f,
streamed engine, PSNR/V1 BD vs off): H.264 −5.96/−3.07% (+4.6% instr), HEVC
Fast −5.46/−3.67% (+2.2%), AV1 Fast −4.68/−0.92% (−0.4%); antare HEVC
−20.4/−12.3%. Whole single-key clips hold (results in
`work/hevc-outliers/{dcscreen,longgop}/`).

VAL-150 (nceval.screen, natural VAL, full gate; `work/hevc-outliers/val150/`):
H.264 BETTER −6.07/−3.69% (no clip loses); HEVC Fast BETTER −3.76/−0.84%
(V1 losses lowlight_bdd_00ce95b0 +2.05%, homes390 +0.61%, airport +0.57%).
AV1 WORSE on V1 in both arms (dc+gate0 val-proxy-5 −8.20/+6.06%, airport
+24.5% V1; dc alone −0.92/+0.26%), so AV1 defaults the test off.

## Rejected: dead zone re-check and gated integer probe (2026-11-08)

`hevc.inter_rounding` 150/171 re-checked under VMAF v1 (TRAIN proxy-6, 150f):
WORSE (+0.72/−1.18% and +2.50/−1.41% PSNR/V1). `decision.codec_fullpel_probe`
on HEVC Fast: ungated −1.44/−1.60% for +3.1% instructions (J +0.34); only
min_lambdas .3 passed J on TRAIN (−0.18/−0.52%, +0.3%, J −0.16) and landed
briefly (7afd9d5), but the long-GOP confirmation was WORSE (crowd027 +0.35/
+0.96%, antare +0.07/−0.04%) and val-proxy-5 slightly worse (+0.15/+0.24%), so
it was reverted. Airport texture analysis: `work/hevc-outliers/airport/`.

## HEVC speed agent (2026-11-08, worktree `hevc-speed`)

Goal: HEVC Fast ≤1.0× SVT M12 RTC CPU (native15: geomean 1.117×, worst
`lowlight_city_night` 1.36×). Work dir `~/nanocodec-data/work/hevc-speed`
(`exact.sh` checks stream/recon hashes against the certified native15 points
plus own decode).

**Host callgrind profile** (HEVC Fast, 150f, M instructions/frame incl. key
frame; SVT M12 RTC at the native15 QPs): city Q42 ours 54.1 vs SVT 28.3,
crowd09 Q47 62.6 vs 41.9. Within each encoder the city/crowd instruction ratio
matches the native time ratio (SVT 0.68/0.68, ours 0.86/0.88), so instructions
are a usable proxy. City breakdown: code_residual 17.1 (8.1k TU-plane calls per
frame; 80% of P area ends skip, ~7.5% coded), choose_inter_mode 9.0 (Measurer
5.4), prediction 3.6, planner 2.6, filters 8.3 (deblock 3.9, SAO decide 3.3,
apply 1.1; SVT runs no deblocking, CDEF 3.6), analysis 6.6 (SVT ME+PA 3.1),
entropy 2.8 (SVT 2.3).

**Exact savings landed:** per-cell deblocking strengths with a table tC and a
whole-direction skip; inlined `Plane::view`; bounded shave zeroing; fixed-width
zero-TU copies on all targets. City 8.109G → 7.632G (−5.9%), crowd 9.391G →
8.950G (−4.7%) host instructions; streams/recons identical (`4584eff`). Part of
the x86 gain (zero-TU copies) was already present on AArch64.

**Jetson stack profile** (no perf/valgrind there and `ptrace_scope=1`, so
`gdb` hosts the encoder and a timer SIGUSR1 samples stacks;
`work/hevc-speed/pmp-*.txt`, ~850 samples per clip, current Fast at
`a105d93`). City self-time: staged16 forward 8.3%, code_residual 7.0%,
subpel variance 6.2%, memcpy 6.0% (SAO apply's deblocked plane copy 1.6%,
analyzer ingest copy 1.0%, encode_block 0.8%, border extension 0.7%), MC
predict 4.7%, analysis 4.6%, input read() 4.6%, SAO stats 3.8%, an out-of-line
`row_mut` 3.5%, variance 3.2%. Inclusive: code_residual 25%, analysis 16%,
choose_inter_mode 16%, filters 11.5%. Crowd is similar with less
code_residual and more SAD/variance.

**Second exact batch:** shave scan skips empty sub-blocks; inlined
`PlaneView::row`/`row_mut`; the CLI reads frames straight into the analyzer
buffer (`Encoder::source_mut` + `encode_written`; `encode()` unchanged;
that interface was removed 2026-12-03, frames are read in place:
docs/handoff/zero-copy-input.md).
Host instructions now city 7.511G (−7.4% vs start), crowd 8.772G (−6.6%).
Early-merge skipped CUs then reuse the fixed-width copies: city 7.493G
(−7.6%), crowd 8.732G (−7.0%). Tried and dropped (exact but no gain): copying
only the rows SAO-filtered CTBs read (most CTBs filter; +1% instructions), and
a CU-level SAD bound proving every TU zero (passes for <1% of TUs).

**`early_merge_lambdas` .06 BD screen** (6 TRAIN clips × 4 QPs, 150f, all
gated, vs cached fulltrain21 Fast): PSNR-YUV +2.55%, VMAF v1 +1.43% mean;
crowd027 +5.45%/+6.87%. Not adopted (`work/hevc-speed/em06/summary.json`).

**Shared analysis (same agent, 2026-11-08):** callgrind analysis per frame,
150f: H.264 crowd Q36 7.66M, HEVC Fast city 6.42M, AV1 Fast crowd 8.23M. Self
time is spread thin (no line above 0.2M); kernels ≈3.6M (moments 0.74, SAD
grid 0.6, quads 0.49, 16x16 scan 0.34, borders 0.31, downscale 0.22). Exact
batch (global-fit integer texture test, lazy mixed-motion candidates,
row-wise field stores): 7.20M / 5.81M / 7.67M, all codecs byte-identical
(`work/analysis-speed/ident.sh`, `ainstr.sh`).
Effort knobs (total instructions H.264/HEVC/AV1; fixed-QP bytes): mixed_motion=0
−0.06/+0.35/−0.01% (+0/+0.1/+0.3%); hme_level1=0 −0.4/+0.16/+0.01%
(+0.8/+0.1/+0.6%); window_half_height=0 −0.6/−0.06/−0.27% (+1.8/+0.5/+2.2%);
window_half_width=2 −0.5/−0.26/−0.55% (+0.8/+0.9/+1.4%). Analysis is only
10–14% of total and worse vectors cost more downstream: not a CPU lever.

**Screened and rejected (decision-changing):** all ~1% PSNR-BD per 2–3%
instructions (fixed-QP points vs the cached fulltrain21 Fast curves at equal
rate): post-search zero-residual gate (t=.1: −1.5%/−1.8% instructions, too
little); SAO off without statistics on all-skip CTBs (−3.3%/−2.7%, rate
+1.1%/+1.3%, crowd −0.064dB); `pre_transform_zero_scale` 3 (−3.1%/−2.1%,
≈+1.6%/+3.8% BD); `early_merge_lambdas` .06 (−6.0%/−4.1%, ≈+1.6%/+1.7%
PSNR BD, V1 unmeasured, parked). SAO fully off saves only 7.0%/5.3%; HEVC
deblocking can only be disabled per slice.

## Current speed work (2026-11-08)

Accepted Fast now has a five-class native CPU/SVT geometric mean of 1.15273,
with three balanced rounds and all rates within 10%. This includes the .05 seed
and exact ARM copy changes. See STATUS.md and
`work/av1-post-demo-speed/current-fast-reference-native/` for the current table.

Ordered cheap fractional cap1 was rejected: combined with seed .2 it costs
8.58% V1 BD-rate on TRAIN, and even seed .05/cap1 costs 4.97% across the four
worst clips. The default-off prototype stays private. A proxy prefilter oracle
also offers too little maximum work reduction to justify its added work.

Decoder-only tracing of retained streams matches certified reconstructions.
PP22 and MEVA use much more 32×32 CU area than SVT; compare uncoded luma area,
not HEVC skip_flag directly with AV1 transform skip. On PP22, most root splits
are cost-selected; on MEVA the hard spread cap also matters. Existing
planner.bias_base=1000 reduces P-CU counts about one-third but increases TU work.
Three native pairs save 1.06% CPU on PP22 and 3.00% on MEVA. Matched-rate pilot
V1 costs are 0.217/0.435 points; full curves are pending, so no preset change.
Evidence: `work/overnight/hevc-structure-stats/` and `hevc-cheap-rank-cap/`.

## Earlier nearby-rate CPU comparison (2026-11-07)

Frozen native `94c3975` includes adopted prezero2, guarded SAO and exact
whole-pel dot-product variance. Three balanced 150-frame rounds on Jetson
core3 at 1.728 GHz compare HEVC Default/Fast with SVT M12 RTC:

| TRAIN clip | Default kbps / ms per frame | Fast kbps / ms per frame | SVT kbps / ms per frame | Paired CPU ratio Default / Fast |
| --- | --- | --- | --- | --- |
| bodycamBC1 | 346.613 / 21.982 | 346.779 / 20.974 | 325.305 / 17.337 | 1.2684 / 1.2061 |
| crowd09 | 428.200 / 17.301 | 429.314 / 16.516 | 450.901 / 13.528 | 1.2789 / 1.2209 |

HEVC Q48/Q47 and SVT Q58/Q56 were chosen from cached rates; no corrective
QP sweep was needed. Rates differ by at most6.61%. This is nearby-rate CPU,
not matched-quality or broad-suite parity, and not an isolated measurement of
the latest kernel's HEVC saving. No quality metrics were recomputed.
All four HEVC warmups pass ffmpeg/HM/own against encoder reconstruction;
SVT matches prior two-standard-decoder certificates and all18 timed hashes
match. Evidence `work/overnight/cdef-agent/hevc-current-svt-native/`
(`manifest.json`, `results.json`, `summary.json`); candidate SHA256
`0723af511d47932df398d39c24192ecdf050fd8d5815294906103ef2cbb169af`.

## Adopted pre-transform skip default (2026-11-07)

The default changes only `hevc.pre_transform_zero_scale` from1 to2.
This empirical inter-residual L1 bound skips more near-zero detail before the
transform; intra coding is unchanged. Set1 explicitly to recover the exact
bound. Current-build native timing and the full TRAIN/held-out checks below support
this default. It is an empirical speed/quality tradeoff, not an exact-zero proof.

Full21 TRAIN (15 natural,6 noise) gives natural mean PSNR/VMAF v1 BD-rate
-0.01677%/+0.33824% versus scale1. Supported12 held-out VAL gives
+0.03856%/+0.12947%. Positive BD-rate means a quality cost. Current source3de594b native150-frame three-pair timing saves3.5635% bodycam
and4.1631% crowd CPU (median paired differences); all six pairs improve.
Timed streams match the standard-decoder certificates, and fresh own-decoder
outputs match reconstruction. Timing excludes reconstruction-file writes.
Evidence: external `work/overnight/hevc-packed-prezero-agent/trial2-fulltrain/`
and `trial2-val/`, plus `trial2-current-native/results.json`.

Unspecified HEVC parameters inherit this default, including ordinary CLI/library
and browser configurations. HEVC `fast` already explicitly sets2 and is unchanged;
no frozen candidate or preset values were edited.

## Optional transform-size control (2026-11-07)

`hevc.max_transform_log2=4` caps TUs at16; default5 retains TU32. The SPS
signals the cap, transform trees support forced64→32→16 splits, and parent
chroma flags follow the tree. Default CU records keep four inline TUs; only
optional64-CU/TU16 spills to one allocation.

Native CPU falls20.64%/9.95% on bodycam/crowd, but full21 TRAIN curves cost
4.886% PSNR BD and improve0.673% historical VMAF-NEG BD overall. Bodycam PSNR class loses
14.19%; strict noise no-loss fails. This is an explicit optional tradeoff,
not a new default or validated preset. TU16+SAOrow2 saves25.67%/15.04% CPU
with historical TRAIN +5.035%PSNR/-0.344%VMAF-NEG. These are not current V1 results.

33 HEVC tests, strict lint,36 native synthetic decoder/recon gates, and
real-clip default parity pass. Evidence: external
`work/overnight/hevc-tu16-agent/train-screen/summary.json` and
`native-hevc-tu16{-sao,}-timing.json`.

## Current Fast interaction pilots (2026-11-07)

Two fresh 150-frame TRAIN TU16 points use current Fast settings plus
`hevc.max_transform_log2=4`. Compared with cached current Fast curves at each
candidate's actual rate (interpolation, no extrapolation): bodyBC1 Q48,
354.663kbps, PSNR-YUV−.40546dB/VMAF v1−1.86831points; crowd09 Q47,
429.224kbps, −.09520dB/−.34463points. This is a material bodycam cost, not a
no-loss improvement. Current TU32 controls match the native reference run's
certified streams/reconstruction. Both new TU16 streams pass own/ffmpeg/HM
against reconstruction. Evidence `work/overnight/hevc-tu16-current-pilot/`
(`run.py`, `results.json`, retained streams). No new BD or VAL claim.

Separately, fixed `decision.codec_subpel_seed_lambdas=.05` on current Fast
has small point-quality changes: body+.01335dB/−.06653V1, crowd−.00570dB/
−.01154V1. Default interaction is less neutral: body−.0814dB/−.4204V1,
crowd−.0419dB/+.0644V1. All four points pass fresh own/ffmpeg/HM/reconstruction
checks. Evidence `work/overnight/cdef-agent/hevc-seed005-current/`.
The same-binary Fast baseline/seed.05/TU16 native comparison is complete:
three balanced150f rounds using1176c9b/core3 at1.728GHz. Seed.05 saves6.9407%
body CPU and8.7295%crowd; all pairs improve, rates change−.031%/−.094%.
TU16 saves11.6265%/4.7873%, rates+2.273%/−.0209%. All six warmups match
host-certified packets/reconstruction and fresh own decode;18 timed packet
hashes match. Evidence `work/overnight/cdef-agent/hevc-fast-controls-native/`.
Fast+seed.05 full21 TRAIN is complete:84legal/gated points (83fresh+1pilot
reuse), all15 natural comparisons reliable. Mean PSNR/V1 BD cost+.8356%/
+1.0111%; V1 class costs+.5781% to+1.4695%, worst MEVAclip+3.9384%.
Worst fixed noise loss is.04031dB PSNR and1.18087V1points (pan-low200);
best-quality noise has no material loss. The CPU gain supports evaluating this
disclosed tradeoff on held-out data. Unchanged.05 is authorized for70 fresh VAL
points at cached Fast grids/lengths; no parameter retuning or preset promotion.
Evidence `work/overnight/cdef-agent/hevc-fast-seed005-train21/completion.json`. TU16 remains an
explicit optional speed/quality tradeoff, especially costly on bodycam.

## Where things are

- **Worktree:** `~/nanocodec-data/worktrees/hevc-r2` (detached; rebase on
  `phase0-harness`, land on variance-integration with `merge --ff-only` from its worktree (see PROCEDURES)).
  The old `work/hevc-wt3` is removed.
- **Builds:**
  - `CARGO_TARGET_DIR=~/nanocodec-data/targets/hevc` is the measured binary
    (`NC_NANOCODEC_BIN=.../targets/hevc/release`).
  - `.../targets/hevc-prof` is for callgrind (`CARGO_PROFILE_RELEASE_DEBUG=line-tables-only`).
- **Mini-eval:** `~/nanocodec-data/work/hevc-exp/mini_eval.py <label> <binary> <ip-seconds> [--flag=v] [ENV=v]`.
  - Covers 3 quick clips (bodycam, crowd, static) at 5 QPs and reports PSNR-YUV BD-rate against the DB's
    openh264-baseline and svtav1-m12 curves.
  - It deletes its YUVs, uses 6 workers and takes about 5 minutes; a quick decision check, not a substitute for a sweep.

## Stream and coder

- **Stream:**
  - Main 8-bit 4:2:0, CTU 64, CU 8..64 (2Nx2N), TU = CU up to the signalled16/32 cap (default32).
  - IDR_W_RADL + TRAIL_R P slices, one reference (POC-1), RPS in the SPS.
  - Merge (2 candidates) / skip / AMVP, TMVP, quarter-pel MC via `Dsp::predict`.
  - Intra: planar/DC/angular luma chosen per CU by SATD + √λ·bits (planar, DC,
    every 4th angle and the MPMs, then ±2/±1 around the best angle; about 16
    predictions); chroma DM; MPM/rem coding; mode-dependent scans for 4x4/8x8.
  - Deblocking and SAO edge offset; sign data hiding.
- **Entropy coding:**
  - Deferred: the backend records `Item`s and `end_frame` codes the slice after
    the in-loop filters (deblock, SAO decide/apply), so SAO syntax can precede each
    CTU. The filters run behind coding (`backend/loop_filter.rs`, the engine's
    `RowFilter`, lag 1): a CTB row is deblocked once the row below is coded, its SAO
    decided one row later and applied two rows later; streams are those of the
    whole-picture filter.
  - CABAC and residual coding are ported from kvazaar (`THIRD_PARTY.md`).
- **Key frames:** QP − `key_frame_qp_offset(intra_period)`: 12 at 60 frames, 15 at
  300, 3 QP per factor of 5, clamped to 9..=15. Override with `--key-qp-offset D`.
- **λ:** HM's 0.57·2^((QP−12)/3), SSE units (the engine uses the same units).

## Numbers

**Current (`d0f98c8`, full quick suite, 2026-11-06 18:10):**

| Intra period | vs openh264-baseline PSNR | vs svtav1-m12 PSNR | VMAF-NEG | XPSNR-Y |
|---|---|---|---|---|
| 10 s | −38.3% | **−1.2%** | +19.5% | −7.2% |
| 2 s | −44.0% | **+2.6%** | +8.1% | −5.8% |

Per class vs svtav1-m12, PSNR-YUV (bodycam / crowd / lowlight / pan / static):
10 s: −0.1 / −4.5 / +20.1 / −1.5 / −20.2; 2 s: +3.8 / −4.2 / +11.8 / −0.0 / +1.5.
Angular intra moved 2 s from +10.4% to +2.6% (VMAF-NEG +16.5% → +8.1%) and
10 s from +0.7% to −1.2% (measured against the tip just before it).

**Speed (`d0f98c8`):**
- callgrind, crowd 720p 20 frames QP 36, IP 300: 134M instructions/frame (tip before: 127M;
  angular search first cost 153M, then made cheaper). Key frame alone: DC-only 252M → angular 414M.
- Wall, PC core 6, 3 runs, ~400 kbps, machine at load ~6 (rough): bodycam 9.04 ms (2.34×
  openh264-baseline's 3.87, SVT M12 4.01); crowd 7.11 ms (3.28× openh264's 2.16, SVT 3.17).
- Flat profile per P frame: forward transforms ~17M (fdct32 ~11M), SAO ~12M, engine measurer
  ~13M, residual writing ~10M, analysis ~10M, deblock ~7M.

**Earlier (for history)** — **BD-rate**, full quick suite, PSNR-YUV, at `baeb4ec` (SAO fix, before the
adaptive key offset):

| Intra period | vs openh264-baseline | vs svtav1-m12 | vs svtav1-m12, XPSNR-Y | vs svtav1-m12, VMAF-NEG |
|---|---|---|---|---|
| 10 s | −39.0% | **+1.8%** | −5.7% | +19.8% |
| 2 s | −40.3% | +10.3% | +0.9% | +16.3% |

Per class vs svtav1-m12 (PSNR-YUV, bodycam / crowd / lowlight / pan / static):

| Intra period | bodycam | crowd | lowlight | pan | static |
|---|---|---|---|---|---|
| 10 s | +0.7 | −4.1 | +17.6 | +3.6 | −8.9 |
| 2 s | +12.3 | +0.5 | +20.2 | +9.8 | +8.6 |

Weak spots are low-light, and VMAF-NEG on bodycam (+45–49%).

Since then (mini-eval only, mean of 3 clips vs svtav1-m12 at 10 s):
- the 15 key offset at 10 s and the engine's no-split-static commit give −3.9%;
- 2 s is unchanged.
A full sweep at the current tip is still owed.

**Speed:**
- **Instructions:** crowd 720p, 20 frames, QP 36, intra period 300, per
  `callgrind`:

  | Stage | Instructions |
  |---|---|
  | Before the dsp kernels | 6.50G (2.48G for 4 frames earlier) |
  | SIMD SAO | 3.99G |
  | Sign-hiding gate | 3.82G |
  | Residual via nc-dsp | 2.98G |
  | Raster sub-block flags | 2.87G |
  | Loop-filter SIMD (`5c2927a`, not re-counted) | lower still |

- **Wall time:** 2026-11-06, quiet machine (load ≈ 6), one pinned core, 3 runs, the point nearest 500 kbps:

  | Clip | nanocodec-hevc | openh264-baseline | kvazaar-ultrafast | svtav1-m12 |
  |---|---|---|---|---|
  | bodycam | 7.39 ms/frame | 2.28 | 17.2 | 2.60 |
  | crowd | 7.44 ms/frame | 2.64 | 16.6 | 7.02 |

  So about 3× openh264-baseline.

**Conformance:** `tools/ci/nanocodec_conformance.sh` is bit-exact with HM and ffmpeg (HEVC
intra and inter matrices).

### Exact-filter candidate ranking (2026-11-06 night, AV1 agent)

nc-hevc opts into the engine's SVT light-PD1 flow (`CodecBackend::luma_filter` =
`HevcLuma`): candidates are ranked by the variance of the real 8-tap prediction, not the
bilinear estimate. Fast check (`tools/dev/fastbd.py hevc svtav1-m12`, quick clips, 10 s IP,
PSNR-YUV): **−3.0% → −4.9% vs svtav1-m12**; official harness at `ad1b23c`: −6.3% PSNR-YUV / +13.3% VMAF-NEG; at `c7f19fd` (engine NEW refinement on distortion only): **−7.7% PSNR-YUV, +12.6% VMAF-NEG** vs svtav1-m12. VMAF-NEG trails on bodycam (+40%) and low-light (+28%) while PSNR wins: worth checking SAO/deblock strength and the deadzone on flat areas (static −18.8%, crowd −7.8%, dashcam −5.5%,
bodycam −7.4%, low-light +15.0%). Conformance: the full HEVC matrix plus bodycam and crowd
(40 frames) bit-exact with HM and ffmpeg. Cost: the AV1 equivalent was +7.8 M
instructions/frame on crowd 720p.

### Perceptual tuning (2026-11-06 late, `954ad5e`)

HEVC beat svtav1-m12 on PSNR but trailed on VMAF-NEG (official at `c7f19fd`:
−7.7% / +12.6%; bodycam +40%, low-light +28%).

**Diagnosis:**
- **Bodycam, per-frame data vs SVT at about 190 kbps:**
  - equal luma PSNR, but VMAF-NEG about 2.5 lower in every 20-frame segment after the first;
  - no DC bias;
  - we overspend on chroma (2–3.5 dB above SVT).
- **Luma SAO** holds PSNR up over long P chains (luma SAO off: PSNR +48% on fastbd, bodycam
  +149%) without changing bodycam VMAF.
- **The lever is the inter dead zone.** HM's 85/512 drops small texture coefficients that SVT
  keeps (its zbin is about 0.66 step).

**fastbd screen** (vs svtav1-m12, quick clips, 10 s IP, full length; PSNR-YUV / VMAF-NEG; baseline −5.3 / +13.0):

| Setting | PSNR | VMAF-NEG |
|---|---|---|
| sao off / luma SAO off | +71.6 / +48.5 | +5.0 / +5.2 |
| luma SAO λ×4 / ×2 | −0.3 / −4.2 | +8.1 / +10.7 |
| deblock beta,tc −2 / +2 | −5.2 / −4.5 | +13.4 / +13.0 |
| chroma QP offset +3 / +6 | −0.3 / +6.2 | +10.8 / +9.5 |
| inter rounding 128 / 171 | −4.0 / +0.7 | +10.3 / +10.7 |
| intra rounding 220 | −4.4 | +13.6 |
| key offset −3 / +3 | −4.0 / −4.1 | +11.2 / +17.2 |
| λ×0.7 | −5.2 | +16.2 |
| **shave_gap 8** | **−5.8** | **+11.0** |
| **shave 8 + inter 128 (new default)** | **−4.9** | **+8.3** |
| shave 8 + inter 150 / 171 | −3.2 / −1.0 | +7.7 / +8.0 |
| shave 8 + inter 128 + luma SAO λ×2 | −3.7 | +6.4 |
| shave 8 + inter 128 + key −3 | −2.3 | +7.1 |

**Official at `954ad5e`** (quick suite, 10 s IP) vs svtav1-m12:
- **PSNR-YUV −6.4%:** bodycam −13.1, crowd −12.2, low-light +12.7, pan −10.6, static −8.9.
- **VMAF-NEG +8.1%** (was +12.6%): bodycam +29.1, crowd +1.5, low-light +22.5, pan −5.5,
  static −7.2.
- **XPSNR-Y −15.2%.**

Against openh264-baseline: PSNR-YUV −43.1%, VMAF-NEG −44.8%.

**Parameters now registered** (`nanocodec params | grep hevc`):
- `chroma_qp_offset`, `intra_rounding`, `inter_rounding`;
- `sao_luma`, `sao_chroma`, `sao_luma_lambda_scale`;
- `deblock_beta_offset`, `deblock_tc_offset`;
- `lambda_scale`, `shave_gap`, `key_qp_offset_delta` (removed 2026-12-02, param purge round 2).

Every non-default combination tried is bit-exact with HM and ffmpeg.

**Remaining VMAF gap:** bodycam and low-light. Options:
- luma SAO λ×2 (−1.2 PSNR, −1.9 VMAF);
- a smaller key-frame offset;
- something texture-aware (deadzone by block energy or noise level);
- the per-class tuner (`eval/nceval/tune.py`).

## History worth knowing

- **SAO reuse bug (fixed in `336527d`).**
  - SAO classes are searched on key frames and every 4th frame (then `SEARCH_INTERVAL`, now `hevc.sao_search_interval`) and reused in between. On reuse frames only the reused class's statistics were gathered, so a merge-left/up candidate with a *different* class was costed against all-zero stats (zero distortion change) and won on rate. Its offsets raised SSE on every reuse frame.
  - On static content the reference drifted from 47 to 35.7 dB, 2–3 dB *worse than repeating the key frame*. The static class was +254% vs SVT.
  - The fix gathers missing class stats on demand when costing merges (`cost_with`). Static went to −7% (mini-eval). This logic must survive any SAO speed work.
  - **Diagnosis tip:** log luma SSE before/after `sao::apply` per frame; SAO must never increase it.
- **Key-QP offset sweep** (mini-eval, mean vs svtav1-m12, after the SAO fix):

  | Offset | 6 | 9 | 12 | 15 | 18 |
  |---|---|---|---|---|---|
  | 10 s | +17.7 | +4.6 | −2.3 | **−5.2** | −4.8 |
  | 2 s | +13.3 | +8.7 | **+5.9** | +7.7 | +12.4 |

  Static wants 18, bodycam 9. Content adaptation needs lookahead or
  history (only one key frame per 10 s clip), so the offset is period-only.
- **Tried and rejected:**
  - **RD zero-out of inter TUs** (SSE + λ·bits vs uncoded, crude bit estimate): crowd +6–9%, no net gain.
  - **Engine `skip_residual`** (`bb5cd71`, since removed in `ac3cd9d`): bodycam +30 points at 10 s. Its λ/8-per-sample floor was far too lax at HEVC λ.
  - **Energy early-out before the transform:**
    - per-sample SSE < t·Qstep² costs +30–110% BD, because structured residuals concentrate energy in one coefficient;
    - the whole-block version is near exact but saves only 1.6%.
  - About 60% of forward transforms still quantise to all zero; no cheap exact predictor was found.

## Next steps

0. **(From the perceptual round)**
   - **H.264 dead zone:** `H264Quantizer` uses 1/6-step inter rounding (wider than HEVC's new
     128/512 ≈ 1/4). The same texture loss likely costs H.264 VMAF-NEG. Try 1/4–1/3 inter
     rounding plus an equivalent of `shave_gap`, measured with `tools/dev/fastbd.py` (both
     metrics, `FASTBD_FRAMES=150` to screen).
   - **HEVC bodycam/low-light VMAF-NEG** (+29% / +22% vs SVT): try luma SAO λ×2, a
     noise/energy-aware dead zone, and the tuner over the new `hevc.*` params.

1. **Low-light** (+12–20% vs SVT) and **bodycam VMAF-NEG** (+33–50%): AMVP/merge search beyond
   the engine's vector, RDOQ-lite, chroma-specific handling; check per-frame data first.
2. **Speed (~2.3–3.3× openh264):**
   - about 60% of forward transforms quantise to all zero; a cheap accurate predictor (e.g.
     from the engine's residual variance per TU) is the biggest nc-hevc lever;
   - SAO statistics (~12M/frame; loop-filter handoff has an 8-bit-lane plan);
   - the shared half-pel planes / measurer work is the engine owner's.
3. Intra search cost on key frames (414M): fewer rough modes (e.g. step 8 + MPM) — measure BD.
4. Table-driven sig-ctx was judged not worth it: the per-coefficient context match costs about
   as much as building a per-sub-block table (≤16 visits per coded sub-block either way).

## Gotchas

- The shared tree is never checked out or reset; land with `merge --ff-only` into the variance-integration worktree only.
- `pkill -f` patterns can match your own shell (exit 144). Use exact process matches.
- `targets/hevc/release` is the measured binary. Don't rebuild it while a sweep that uses it is running.
- `cargo` is not on PATH: `export PATH=$HOME/.cargo/bin:$PATH`.
- Clip widths need not be multiples of 64 (static is 1080 wide). Edge CTUs force 8x8/16x16 CUs.

## Fast subpel gate .05 — completed TRAIN and held-out validation

Fast adds `decision.codec_subpel_seed_lambdas=.05`: skip bilinear refinement
when the existing seed residual is small relative to lambda and block area.
Exact codec-filter ranking, intra and residual decisions still run. This is
an empirical speed/quality tradeoff, not a proof of equal decisions.

Full21 TRAIN:84 legal points (83 fresh, one certified pilot reuse), natural15
mean PSNR/VMAF-v1 BD+0.8356%/+1.0111% versus previous Fast. Worst fixed noise
loss is1.1809 V1 points on pan-low; best noise has no material loss. Supported12
VAL:70 fresh fixed points at300/240/250frames, all own/ffmpeg/HM/reconstruction
gates pass. Natural10 mean PSNR/V1 BD+0.8772%/+0.7229%, all reliable; worst
V1 clip crowd+1.4700%. Worst VAL noise loss.00856 V1 points at fixed rate;
best noise is unchanged. No held-out retuning or hidden QP expansion.

Three native150f paired rounds against previous Fast save6.9407% bodycam and
8.7295% crowd CPU, with every pair faster and rates−.0313%/−.0935%. All warmups
match certified host streams/reconstructions and fresh own decode;18 timed
stream hashes match. These are fixed-QP speed results, not matched quality.
Integrated CLI preset reproduces the certified150f bodycam/crowd streams and
reconstructions exactly (`work/overnight/fast-presets-browser/cli-parity.json`).

Evidence under `work/overnight/cdef-agent/`:
`hevc-fast-seed005-train21`, `hevc-fast-seed005-val12`, and
`hevc-fast-controls-native`. Direct VAL versus current Default: PSNR/V1 BD+2.6936%/+2.1726%;
versus SVT M12 RTC:−4.2517%/−10.6940%. All comparisons reliable. Final audit
checks70 stream hashes and certificates; .05 is adopted in Fast only.
Browser source4e06a4e is built and served;8 WASM/native/standard cases pass.

## Exact ARM zero-residual reconstruction copies

Prototype5d4b881 specializes4/8/16/32-byte prediction row copies, removing
the dynamic per-row memcpy call for zero-residual TUs. Three native150f pairs
against91d385b currentFast save.7571%body/.9811%crowd/.7014%lowlight CPU;
all9pairs improve, all6warmups match cached standard/own/reconstruction
certificates with fresh native own decode, all18timed hashes match. Assembly
removes the zero-TU memcpy call; coefficient-store memcpy remains. Function
size grows2780bytes. Production restricts specialization to measured AArch64;
x86/WASM retain their prior code. Production conditional wrapper not separately
retimed. Host46HEVCtests and strict host/ARM all-target lint pass. Evidence:
`work/overnight/hevc-copy-fixed-native/`. No threshold or quality change.

## Cached-inter early merge pilot — 2026-11-08

Private source34f2b47 adds registered `early_merge_lambdas`, default0. At .03,
the cached integer candidate can bypass remaining motion ranking; full-plane
prediction and U/V SSE checks then decide whether to bypass TU/residual work.
A failed chroma check follows normal residual coding. This is empirical and
can change the selected MV; it is not an exact-zero proof.

Three 150-frame TRAIN points pass own/FFmpeg/HM reconstruction checks. Native
three paired rounds save1.518% PP22,3.829% MEVA,5.764% crowd; all nine pairs
are faster. Rates change +.109/−.148/−.561%; matched-rate point V1 differences
are −.304/−.355/−.617, PSNR −.0167/−.0068/−.0352dB. Default-off outputs match
cached Fast. Six warmups and18 timed packet hashes pass. Source remains private;
four-QP curves for these three clips are the next selection check, reusing the
three certified pilot points. Evidence `work/overnight/hevc-early-merge-pilot/`.

The three four-QP curves completed: incremental PSNR/V1 BD means+.5760%/
+2.0494%; PP22+1.5063/+2.6236%, MEVA−.1610/+1.9890%, crowd+.3827/+1.5357%.
All six comparisons reliable (minimum overlap99.258%). Nine fresh points plus
three exact pilot reuses; no noise/VAL yet. Fixed .03 now proceeds to full21 TRAIN,
reusing these12points and reporting source-cap exclusions separately.


Private integration bb7f3d5 applies the control and comment cleanup onto72552ce;
no preset change. Formatting,28 encoder tests and48 HEVC tests pass (one
pre-existing ignored test), plus strict all-target host/ARM/WASM SIMD128 lint.
Evidence `work/overnight/hevc-early-merge-integration/checks.json`.


Full21 TRAIN completed:84 requested/84 legal scored/0 excluded,12 exact pilot
reuses and72 fresh points. Root independently verified packet hashes, source and
clean fingerprints, parameters, metric protocol and decoder certificates.
Natural15 mean incremental PSNR/V1 BD+1.5246%/+1.1609%, all comparisons reliable.
Worst crowd class+4.2733%/+3.8607%; worst clip crowd027+9.8850%/+7.9755%.
Noise worst fixed−.32576dB/−2.47581V1 at crowd-low200kbps; worst best V1−.07514,
all baseline-covered fixed rates retain candidate coverage. These are disclosed
tradeoffs, not a noise-guard pass. Direct candidate TRAIN versus SVT:
PSNR−.5033%/V1−9.9714% (medians−4.4648%/−9.8216%), all15 reliable.
Evidence `hevc-early-merge-pilot/fulltrain21/{root-verification,reference-report}.json`.
Two missing native classes (body/pan) are running before fixed.03 held-out
validation. No new threshold selection or preset promotion yet.


Additional native classes: body CPU−1.192%, pan−3.085%, all six pairs faster.
Across the five measured clips, mean of clip median savings is3.0777%; all15
pairs improve. These are same-QP timings, not matched-quality parity. Fixed.03
VAL now runs the unchanged12-clip/70-point baseline grid at240/250/300frames.
The integrated source reproduces all three150-frame pilot streams/recons exactly
with fresh own decoding (`hevc-early-merge-integration/parity.json`).

Independent TRAIN threshold bracket (.01/.1, body49/MEVA47/crowd02744) completes
six fresh gated points without changing the frozen.03 VAL study. At .1,
matched-rate V1 loses1.411/1.841/6.745points; crowd PSNR loses.957dB. At .01,
V1 differences+.439/−.368/+.243; crowd PSNR−.074dB. These are individual points,
not BD-rate. No CPU result for these thresholds yet. Evidence
`work/overnight/hevc-early-merge-threshold-screen/`. Existing .03 validation
continues; do not select from held-out outcomes or silently substitute thresholds.


## Early merge .03 adopted in Fast — 2026-11-08

Accepted source ddb8305 (source e4fdc93, measured-comment cleanup a6cf39a).
Held-out12 completed70 requested/70 legal points, no exclusions: natural10 mean
PSNR/V1 BD+.77107%/+.01146% versus prior Fast, all reliable. Worst V1
OTW390+1.42787%, crowd051+.90199%, PP22lowlight049+.65974%; worst PSNR
BDDlowlight+2.32369%. Both held-out noise families retain coverage and have no
negative best/fixed PSNR or V1 deltas. TRAIN crowd/noise losses above remain
part of the disclosed tradeoff. Native all15 pairs improve; mean clip median
CPU saving3.0777%. This is selected for Fast; Default stays off.

Direct candidate held-out versus SVT: PSNR−3.3638%/V1−10.5956%, medians
−4.8804%/−10.0383%. TRAIN direct−.5033%/−9.9714%. These use the frozen
certified curves without re-encoding or rescoring. Independent70-point audit:
`hevc-early-merge-pilot/val12/{root-verification,reference-report}.json`.
Actual integrated `--codec hevc --preset fast` reproduces all three150-frame pilot
packets/recons exactly, plus fresh own decoding. CLI parameter tests, formatting
and release build pass; code previously passed76 unit tests and strict
host/ARM/WASM lint. `hevc-early-merge-integration/preset-parity.json`.
Browser update is underway separately; no residual/fractional experiments land.

Lower integer .01 native pilot saves .630% body,1.411% MEVA,2.969% crowd027;
all nine pairs faster and six warmups/18 timed hashes pass. It remains a separate
TRAIN option with only point quality evidence, not the selected preset.
`hevc-early-merge-pilot/native-lower001-prepared/results.json`.

Private source0d3a757 separates motion threshold from residual confidence using
`early_merge_residual_scale` default1. Fixed mode.03, residual scale0 or1/3 does
not fix crowd027 (matched-rate V1 about−2.15, PSNR−.445dB, nearly original.03).
Thus early MV choice dominates that loss. Body V1 improves+.744/+ .446 versus
+.221 at scale1; MEVA−.127 versus−.355. Three scale1 streams/recons are exactly
prior certified.03; three focused tests/strict host lint pass. No native result,
full curves or promotion. Evidence `work/overnight/hevc-early-merge-residual/`.


Browser20cdd65 is deployed (tree exactly acceptedddb8305). Eight CPU-only
AV1/HEVC × Default/Fast × CQP/CBR cases reproduce native packets and pass
WASM/native own plus two-standard reconstruction checks. Served HTML/JS/WASM
hashes match verified artifacts; Pause and30-second keyframe control remain.
No GPU/browser automation or experimental thresholds. Evidence
`work/overnight/hevc-early-merge-browser/{identity,verified,served}.json`.

## Second reference (`refs.second`), 2026-11-14

36baf76c: the last high-quality frame (key or cadence base, the engine's long-term slot) is a second
short-term entry of the slice RPS and list (`ref_idx_l0` 1, num_ref_idx override 2, `collocated_ref_idx` 0),
chosen per PU by the engine (`select_reference`). `mvpred.rs` carries reference indices (merge zero
candidates step through both, AMVP scales the other reference's neighbours, TMVP scales by the collocated
block's own reference distance), deblocking gives bS 1 across references, and `collocated::scale_mv` is shared
with our decoder with HM's/ffmpeg's equal-distance shortcut (the formula alone scales by 257/256 at td = tb = 72:
our decoder was wrong there for far same-picture neighbours). Off by default; rejected with temporal layers and
intra refresh (engine). Conformance with it on: 12/12 supported landing cases + 8 extra (CBR, starved CBR with keys,
fixed QP, 720p/1080x720, cheap and full) bit-exact in HM, ffmpeg and ours.

| Measure (HEVC Default) | cheap (`refs.second 1`) | full (`+ refs.second_full 1`) |
|---|---|---|
| Fixed QP (`nceval.fixedqp ab`, quick draw, n=23) | J −2.4% [−3.7, −1.1] | J −2.7% [−4.4, −1.2] |
| CBR L1 (n=24) | −1.60% [−2.77, −0.92] | −2.40% [−3.25, −1.61] |
| CBR L2 (n=48) | −1.08% [−1.65, −0.54] | −1.49% [−2.15, −0.85] |
| CBR L3 (L2+L3 pooled, n=126) | −1.28% [−1.83, −0.85] BETTER | −1.65% [−2.25, −1.16] BETTER |
| x86 instructions (31 f crowd 720p CBR 600) | +13.1% | +24.1% |
| Jetson cycles (same, min of 5) | +16.9% | +24.8% |
| J per 1% Jetson cycles (L3) | 0.076 | 0.067 |

No guards. At Default's k 0.1 neither pays for its cycles yet (cheap nets about +0.4%, full +0.8%): the
statistics-based gating being built in the engine (second-ref-gate) is what can make it a Default. Off path (refs.second
0): streams identical for every codec at Default and Fast (`offpath_ab.sh`), HEVC instructions +0.09% (reference
indices in the merge list and PU bookkeeping; the single-reference AMVP keeps its old fast path).

## HEVC/H.264 speed agent state (feature/hevc-h264-speed, 2026-11-16)

Goal: `docs/analysis/zen5-fixed-qp-goal.md` (back ahead on the Zen 5 Fixed QP chart). Work dir
`~/nanocodec-data/work/hevc-h264-speed/` (callgrind profiles in `prof/`, box stage profiles in
`stage/`, `stages.py`, lens runs in `lens-box/`, screens `screen-*.log`).

**Exact landings (identity on every HEVC and H.264 preset):**
- b7efba30b: intra mode search filters the references once per block (`predict::SearchRefs`), the
  writer uses the decoder's tabulated `sig_coeff_flag` contexts (`residual::sig_contexts`), and
  `intra_refs` gathers with `Sides::Uniform` and one range check per left run.
- be728bbde: `residual_coding()` is written through `CabacWriter::with_local` (registers in
  machine registers, as H.264's `code_run`).
- Callgrind (30 f 720p, fixed QP): these two cut HEVC Default 0.7-1.0 % and Fast 0.75-0.92 %,
  then 0.23-0.41 %.

**Fast preset (6c208433e):**
- The Default's depth removal (thresholds 0) and inter transform tree, with Faster's CBR-harmless
  settings (inter rounding 85, SAO chroma off, partial forward and zero scales 3 / 4).
- A pool L1 split of Faster's groups against Fast (quality J): motion +7.4 %, max transform 16
  +2.1 %, planner pair +2.0 %, coarse key intra +1.2 %. These are what makes Faster lose in CBR,
  where the lens rates Faster + depth + tree well.
- Lens +7.9 -> -3.1 Weighted. CBR L3 J -1.31 %. Chart (Zen 5) -44.16 % at 315.5 fps -> -43.61 %
  at 308.9 fps. The final-check's long key-pulse guard was missed by 0.004 dB on one lowlight
  clip, where every frame got better; kept by judgement.

**Where HEVC Fast's time goes against SVT-AV1 M12** (box callgrind, CTC Johnny and WestWindEasy,
60 f; `stages.py`):
- Per P frame we take 1.29-1.32x M12's instructions: Johnny 33.8 M against 26.1 M, WestWindEasy
  96.7 M against 73.4 M.
- Ours: mode decision (`choose_inter_mode`) 21 %; block coding (`encode_block`) 26-38 %, of which
  `code_residual` is 14-24 % and the inter transform tree (`code_luma_node`) 12-18 %; the planner
  6-12 %; CABAC writing 3-9 %.
- M12 codes every superblock in light PD1; its CDEF is 7-18 % and its entropy coding 3-13 %.
- **Conclusion: the gap to SVT's M10-M12 line is per-P-frame work, in block coding (the
  transform tree above all) and mode decision.** Preset re-mixes cannot close it:
  - The line allows about 0.22 Weighted points per 1 % of speed near 309 fps.
  - Light superblocks (no tree, old depth removal, Faster's motion) cost 0.58-0.96 points per 1 %.
  - Of the Default groups, only merge (0.31) and structure (0.28) beat the line's rate; motion is
    0.17, trellis 0.05 and intra 0.07.
  - The next lever is exact work in HEVC block coding: the transform tree's trials and
    `code_residual`.

**Merge + structure step on Fast: measured, not landed.** It drops Fast's pins of
`hevc.merge_candidates`, `hevc.early_merge_lambdas`, `structure.*`, `rate.prekey_quiet`,
`rate.period_ceiling`, `rate.fixed_qp_profile` and `rate.key_still_boost`.
- Lens -3.1 -> -5.4 Weighted.
- x86 instructions at CBR 600 kbit/s: +8.4 % crowd09, -1.8 % bodycam_bc1, +13.4 %
  lowlight_city_night.
- CBR pool against Fast (k 0.6, dCPU +6.7 %): L1 -3.56 %, L2 -2.85 %, L3 -1.41 % [-2.11, -0.72]
  BETTER.
- final-check: J -5.75 % [-6.86, -4.58], but WORSE on the key-pulse guards (+0.60 / +0.58 dB
  against +0.50, two clips).
  - On pool_pan_bdd100_bdd_00d7268f_fd4487be (CBR 1000 kbit/s) the key at 300 gains +0.66 dB
    while its neighbours stay within ±0.4 dB. Its jump over its predecessors grows from 3.68 to
    4.49 dB: a real increase in key pulsing, so it was not kept on judgement.
  - The likely source is the structure group's key-frame settings (key still boost, the quiet
    second before a key): **[inferred]**, not split.
- Merge alone (lens -1.2 at +3.9 %, the better rate per instruction) is the untested half.

## HEVC speed agent 2 (feature/hevc-speed2, 2026-11-16)

Work dir `~/nanocodec-data/work/hevc-speed2/` (screens, final-check, c8a timing, `stage-prof.sh` box callgrind
of HEVC Fast on Johnny / WestWindEasy 60 f and key-only, `fnself.py FULL KEY [N] [--incl]` per-P-frame
instructions by function, `hot.py` line costs from box `callgrind_annotate --auto=yes` output).

**Merge alone on Fast (`hevc.merge_candidates` 4, `hevc.early_merge_lambdas` 0): measured, not landed.**
- Lens (box, 12 AOM CTC sequences, Weighted / J against x264 medium): -3.1 / -11.9 -> -4.3 / -13.4.
- c8a chart-path timing (3 chart clips, chart QPs, 2 repeats): 318.7 / 315.3 -> 308.1 / 305.2 fps, time
  against M13 1.432 -> 1.483 (+3.5 %); M12 425.9 / 426.7 in the same session. Against the SVT line's
  0.22 points per 1 % of speed it gains 0.34 per 1 %.
- x86 callgrind, CBR 600 kbit/s, 90 f: +6.1 % crowd09, +2.1 % bodycam_bc1, +8.1 % lowlight_city_night
  (mean +5.4 %).
- CBR L1 (2026-11-16 draw, k 0.6): quality J-full -2.3 %, J-low -3.2 %, no guard; J_real -0.42 %
  [-1.36, +0.25] at dCPU 3.9, +0.48 % [-0.46, +1.15] at the measured dCPU 5.4.
- final-check (600 f, keys every 10 s, 28 clips, no dCPU): J -2.17 % [-2.78, -1.61] but WORSE on the
  periodic-key pulse: pool_external_meva_admin_720p_536p +1.98 dB (and J +10.3 % on that clip),
  long_static_chirla_s024c2 +1.46 dB. So merge alone also raises the key pulse on static clips; the
  structure group was not the only source. Why meva_admin loses 10 % is not known yet (next: per-frame
  PSNR of old/new Fast on it, CBR at its rung, 600 f).

**Exact landing 916c569eb** (preset_identity 36/36 HEVC streams identical): a DC-only block dequantises its
DC alone and reconstructs as a constant; residuals reconstruct through the shared `Dsp::reconstruct_i16`
(the HEVC-local scalar `reconstruct_square` is gone); intra reference substitution fills each missing run
whole. Box callgrind, Fast QP 37, 60 f, per P frame: Johnny -0.15 %, WestWindEasy -1.11 %; key -1.5 % / -1.1 %.

**Where HEVC Fast P frames go now** (WestWindEasy, Fast + merge, box callgrind, per P frame 98.8 M;
inclusive): `code_residual` 24 % (self 7.8 %; 649 k calls a run, about 700 instructions of glue each),
`choose_inter_mode` 22 % (of which `refine_codec_seed` 8.9 %, engine), inter TU tree `code_luma_node`
17 %, P-frame intra CUs 15 % (`code_luma_tree` 9 %, `intra_refs` 2.1 %, about 1,350 instructions a
call), CABAC writing (`end_frame`) 8.8 %, `write_transform_node` self 5.9 %. Line attribution in the
profiling build covers only ~39 % of instructions, so smaller targets need a perf/objdump view.
Candidates not yet done: a DC-only shortcut in `write_residual` / `levels_bits` (each scans every
sub-block of the block: ~0.3 %), DC-only P-frame intra references (only 2n + 1 samples needed),
the zeroed `[0u8; MAX_COEFFS]` prediction in `code_luma_tree` (memset ~0.12 %).

## HEVC speed agent 3 (feature/hevc-speed3, 2026-11-16)

Exact work only. Work dir `~/nanocodec-data/work/hevc-speed3/`:
- `stage-prof.sh TAG`: box callgrind of HEVC Fast at QP 37 on Johnny and WestWindEasy, 60 frames and key-only. Run it
  with `nc-remote run --sync <script> --fetch remote-out/stage-TAG`. Per P frame = (60 f − 1 f) / 59.
- `instr-prof.sh TAG`: an instruction-level (`--dump-instr=yes`) run that keeps the binary.
- `fnself.py` from speed agent 2.
- The scratch `instr.py CG BIN FUNCPAT [MIN]` puts self Ir per instruction against `objdump -l`. It is a copy of this
  session's scratchpad script, so re-create it if it is missing. Use it where line attribution fails: callgrind
  attributes about 39 % of the profiling build by line.

**Landed (preset_identity 36/36 HEVC streams identical each).** Box callgrind, per P frame, WestWindEasy / Johnny:
- 33e91b4a2: `CodedSubBlocks` (bit i: the i-th sub-block in scan order is coded) is found once per coded block and
  stored with its levels in `syntax::LevelStore`. `PlaneResidual` keeps only an entry index: putting the u64 in
  `PlaneResidual` grew `TransformUnit` and cost more in copies than it saved on Johnny. Sign hiding,
  `levels_bits` and the syntax writer no longer test every sub-block. Result: 95.64 -> 94.55 M (-1.14 %) /
  33.69 -> 33.63 M (-0.19 %).
- d05c55863: shaving searches only the coded sub-blocks (VVC's `CodedGroups` pattern), with the set trimmed
  after the shave and found again after the trellis. Result: 94.55 -> 93.59 M (-1.01 %) / 33.63 -> 33.60 M
  (-0.07 %); key frames -0.6 %.

- b7567d0ff: one `nc_encoder::CodedGroups` (scan-order u64 set) for HEVC and VVC. HEVC keeps `scan::coded_sub_blocks`
  (exact) and `trim_sub_blocks`; VVC keeps `recon::coded_groups` (may go stale). preset_identity HEVC + VVC
  63/63. Result: -0.05 % / 0.0 %.
- 89e62e4ec: `Refs::gather_into` copies the block's own left rows as one run when one availability answer covers
  them (encoder and decoder). Result: 93.54 -> 93.42 M (-0.13 %) / -0.01 %; key frames -0.3 %.

- (this branch, after 89e62e4ec) inter transform tree: inside a split trial the detail gate (leaf cost per sample) is
  tested before the spread, whose quadrant SSEs are then skipped for cheap leaves. Result: 93.42 -> 93.31 M
  (-0.11 %) / 33.59 -> 33.51 M (-0.25 %).

**Tried, not landed (measured the same way):**
- An out-of-line `transform_block` behind the SAD zero test, so the zero path does not pay the transform's
  spills: Johnny -0.21 %, WestWindEasy +0.13 %.
- A band-OR `CodedSubBlocks::of` (VVC's layout) with a raster-to-scan bit fold: +0.6 % / +0.13 %. The 64-step
  fold costs more than the four-row tests it replaces.
- Indexed reads instead of `step_by` for the left column of `Refs::gather_into`: -0.02 % P, +0.15 % key.

**Where P frames go now** (WestWindEasy, self per P frame of 93.6 M):
- `code_residual` 5.6 M. About 200 instructions run on every call, before the zero bound returns: plane and view
  set-up, bounds checks and spills. About 2/3 of its ~10 k calls a frame return there.
- `write_transform_node` 5.0 M: CABAC bins of the level coding.
- `intra_refs` 2.7 M: the left-column gather loop.
- `CodedSubBlocks::of` about 1 M: not inlined.

**Looked at and set aside (coordinator's list, 2026-11-16):**
- A cheaper zero path in `code_residual`: the only lever found was the out-of-line split above, which loses on
  WestWindEasy. The rest of the zero path is view and bounds set-up in nc-common views and in `Dsp::sad`.
- The zeroed `[0u8; MAX_COEFFS]` prediction in `code_intra_block`: its memset is 3.8 M Ir over the whole 60-frame
  WestWindEasy run, under 0.1 % of P-frame instructions. A scratch buffer would cost a new `RefCell` field.

**Next candidates:**
- Mode decision's per-candidate work: `choose_inter_mode` and `refine_codec_seed` (engine code, shared): profiled
  and partly done by feature/md-exact, see [mode-decision.md](mode-decision.md). Recent edits to `nc-encoder/src/decision.rs`: a1aea090a, 02780e233,
  49cf1149f.
- In the inter tree (`code_luma_node`, about 17 % inclusive), `code_residual` of the nodes is about 80 % of the
  cost; then come `quadrant_sse` (the spread), `residual_bits` and `block_sse` (the leaf cost), each 0.5-1 M per
  frame.

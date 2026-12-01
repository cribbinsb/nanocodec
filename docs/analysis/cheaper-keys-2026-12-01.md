# Cheaper keys: per-bit efficiency of key frames (2026-12-01)

**Question (owner).** Smaller key caps cost J on still content (cap 7 failed at +0.3..+1.1). Can
key frames be made **cheaper rather than smaller**: fewer bits at the same quality, so the first
key (about 2.7x the references, 0.42 of the 1 s buffer) and periodic keys cost less?

**Answer.**

- **H.264 had a real gap, and it closes with settings.** x264 medium codes a key with 7.9 % fewer
  bits at equal J than our H.264 medium, at 0.6x our key's CPU time. Three things made it: our
  `I_NxN` gates shut finer intra out of most macroblocks (2.5 %), intra macroblocks were never
  trellised (3.5 % at the right lambda; the earlier "no effect" verdicts used lambda ratio 1), and
  the key's deblocking was too strong (0.7 %). We also overspent: `Intra_4x4` modes by coded cost
  with 5 candidates buy 0.5 % for 19 % of the key's time. Re-spent the x264 way (block modes by
  SATD over all nine, macroblock type by RD, trellis once on `Intra_8x8` blocks, a looser gate on
  keys), the key is **7.8 % cheaper at 1.05x its present CPU** (8.5 % at 1.22x with the
  `Intra_4x4` trellis; 4.7 % at 0.90x with no trellis at all). Section 4.
- **AV1, HEVC and VP9 keys are level with their references** at equal CPU (section 3). Their
  key-trellis lambda is at its optimum (section 4.4).
- **Our AV2 and VVC keys are behind our own older codecs:** AV2 medium needs 3.6 % more bits than
  our AV1 medium key, VVC medium 4.1 % more than x265 slow (HEVC). VVenC medium is 18 % cheaper
  than our VVC medium at 21x the CPU. Not yet decomposed (section 6).
- **Three new ideas were tested with free oracles and killed** (section 5): a causal temporal
  filter on the periodic key's source (key bytes x1.00: the dev clips carry no temporal noise), a
  noise floor on the key step (same reason), and a reduced-width (superres) AV1 key (worse at our
  key sizes; at most -5 % at reference-parity sizes in libaom's hands).
- **The key RD partition search is not worth a re-screen:** at today's key sizes its cheapest
  form saves 1.2-2.5 % of key bits for 1.4-1.7x key CPU (section 3).

Everything here is free evidence (PC and the shared build box): keys coded alone, and CBR windows.
Nothing is adopted; the screens are the coordinator's call.

## 1. What had been tried (inventory, 358 ledger ideas and five studies)

**The per-bit ceiling was known to be small.** Our medium key against the best intra encoders of
the same standard: 11-21 AV1 -17 % (SVT still M2, 38x key CPU), HEVC -12 % (x265 slow, 9x), H.264
-8..-11 % (x264 medium / slow, 0.7-1.7x); after the 11-28 AV1 bundle SVT v4.3 preset 8 is level
with our medium key.

**Why "key efficiency gains nothing" was the usual verdict** (`key-frame-rdo-2026-11-21.md`
section 7): rate control plans the key's quantizer from a size model that does not know the key
got cheaper. The cheaper key came out *smaller* at the same quality and the saved bits went to P
frames, where a bit buys less. Judged on stream J that read as -0.2..-0.9 %. Under the owner's
2026-11-29 position (a smaller key at equal quality has value in itself) those results were never
re-judged; under the 12-frame first-key cap the saving now also shows as a finer key at the same
size.

| group | ideas | verdict |
|---|---|---|
| A. The idea's fault | bit allocation inside the key (hindsight MB-tree oracle under 1 %; variance AQ +3..+38 %; key AQ neutral in six codecs twice); key quantization settings (at optimum); coarse key plus refinement in every form (a P refinement costs 11-17 % more than one fine coding); AV1 transform split, linear rates, plan corrections, flat and leaf exits | do not repeat |
| B. CPU pricing or the objective, not the idea | key RD partition search (-3.6..-10.4 % key bits at 1.3-3x, reverted at medium on measured chart timing); AV1 key rectangles, type search, trellis states | reopen only in a cheaper form (section 3 re-sizes it) |
| B'. A parameter problem | **H.264 intra trellis** (11-21 +0.9..+1.9, 11-28 -0.03 / -0.38, 11-29 +0.10 / +0.05): every test ran at lambda ratio 1 (or 0.98); at 0.4 it is -3.5 % (section 4) | reopened here |
| C. Never built | VVC MIP, dual tree, CCLM, LFNST, MRL, intra MTT (decoder only); AV1 intra edge filter, 4x4 blocks, AB partitions; encoder palette and intra block copy (no backend has them; camera content is the target) | section 6 |

## 2. Method

- **Key loop** (`kloop6.py`, after the 11-28 AV1 loop): frame 0 of each of the 30 history clips
  (`bench/bp4-fasthist-2026-11-29-c8i`: bodycam 5, crowd 4, drone 4, lowlight 3, static 5,
  texture 4, videocall 5) coded alone at 8 quantizers by our encoders (main c12fbec3) and by the
  anchors' reference builds, one thread.
- **Scores:** PSNR-YUV (6:1:1), VMAF v1 (`vmaf_v1.0.16_3d0h`), MS-SSIM (luma, in dB). Bits at
  equal quality per metric, averaged over the quality range where the base's key is between 0.15
  and 0.5 of the clip's 1 s buffer at its ladder rates (the sizes we code). J is the mean of the
  three. Tables give the median over clips; negative means the arm needs fewer bits.
- **CPU** is the whole one-frame process's user + system time on a shared machine: ratios within a
  run, not timings.
- **Windows** (`run3.py`): the benchmark's CBR argv (strict 1 s buffer, key every 150), 150 frames,
  4 ladder rates per clip, scored on the encoder's reconstruction with the same three metrics
  (MS-SSIM every 8th frame); BD-rate per metric and their mean.
- References run at fixed quantizer with `--tune psnr` (x264, x265); x264's version SEI is not
  counted.

## 3. Today's per-bit gap, six codecs

| codec | our slowest rung | references | key RD search, merge-only + leaf-first |
|---|---|---|---|
| H.264 | slower -2.9 at 1.3x | x264 medium **-7.6 at 0.72x**; veryslow -11.5 at 1.67x | n/a |
| HEVC | veryslow -3.9 at 2.8x | x265 medium -1.7 (mean +0.3) at 1.4x; slow -5.3 at 2.2x | on at medium |
| VVC | veryslow -5.9 at 3.3x | VVenC medium -18.3 at 21x; x265 slow -4.1 at 1.6x | -2.2 at 1.63x |
| AV1 | slower -4.8 at 3.7x | SVT-AV1 p8 +3.6 at 0.86x; p4 -5.5 at 3.1x; libaom allintra 6 +1.0 | -1.3 at 1.52x |
| VP9 | slower -5.7 at 6.4x | libvpx good 2 -0.5 at 2.5x | -2.5 at 1.70x |
| AV2 | slower -4.4 at 2.6x | SVT-AV1 p4 -10.6; **our AV1 medium -3.6 at 1.13x** | -1.2 at 1.43x |

- x264 medium's lead is mostly in the luma-only metrics (PSNR-YUV -2.7, VMAF -12.5, MS-SSIM -9.8).
- The key RD search (`planner.key_rd_split` 1, deeper 0, shallower 2, margin 1.2, leaf first)
  gains less than on 11-21 (3.7-5.3 % at 1.3-1.4x): keys are larger and finer now and medium has
  gained tools since. At about 6.6 % of a 150-frame encode's time, it is about +3-4 % encode CPU
  for about 2 % of the key.

## 4. H.264: where x264's lead lives, and the fix

### 4.1 x264 medium, one tool off at a time (J % lost)

| x264 switch | J % | note |
|---|---|---|
| no 8x8 transform / `Intra_8x8` | +9.7 | we have it |
| trellis off | +5.2 (VMAF +12.3) | 1.27x its key time; runs on the final coding, intra included |
| no RD macroblock decision (`subme` 2) | +3.4 | we have it |
| no deblocking | +2.9 | we have it |
| psy-RD on | +2.0 | off under `--tune psnr` |
| JVT quant matrices | +9.1 | |
| chroma QP offset -3 | -0.0 | |

### 4.2 Ours, one switch at a time against medium

| switch | J % | key CPU |
|---|---|---|
| scaling lists off | +1.1 | 1.03x |
| chroma QP offset 0 (ours is -3) | +0.6 | 0.99x |
| intra trellis, lambda ratio 1.0 (`h264.trellis_i16x16/i8x8/i4x4`) | -0.9 (MS-SSIM +3.0) | 2.12x |
| intra trellis, ratio 0.6 / **0.4** / 0.25 | -3.4 / **-3.5** / -2.8 | 2.0x |
| ... `Intra_8x8` only / `Intra_4x4` only / `I_16x16` only, ratio 0.4 | -2.4 / -1.1 / -0.1 | 1.13x / 1.73x / 1.16x |
| ... with 4 trellis states / with chroma AC | -3.6 / -3.8 | 3.5x / 2.09x |
| `I_NxN` gates open / lambda gate 0.3 (medium: 0.651) | -2.5 / -2.5 | 1.38x / 1.14x |
| key deblock offsets -1 / **-2** / -3 (+2) | -0.5 / **-0.7** / -0.6 (+2.2) | 1.00x |
| `Intra_8x8` modes by coded cost, 5 | -2.9 | 1.26x |
| `Intra_4x4` RD candidates 3 / 2 / 1 (medium: 5) | +0.1 / +0.2 / +0.5 | 0.92x / 0.85x / 0.81x |
| no intra RD at all | +3.3 | 0.55x |

- Scaling lists and the chroma offset are right for J.
- The trellis lambda matters: at the inter lambda it drops too many intra levels (MS-SSIM loses);
  at 0.4 of it every metric gains. x264 is documented to trellis intra blocks at a lower lambda
  than inter ones. HEVC's and VVC's key trellis already run at 0.5.
- `I_16x16` trellis is worthless, and 4 states buy nothing.

### 4.3 Combinations

| set | J % | PSNR-YUV / VMAF / MS-SSIM | still / moving | key CPU |
|---|---|---|---|---|
| A: `Intra_4x4` modes by SATD (candidates 1), all nine modes ranked in 4x4 and 8x8 | -1.1 | -0.3 / -1.1 / -1.8 | -0.9 / -1.2 | 0.81x |
| B: A + gate 0.3 | -3.6 | -2.4 / -4.1 / -4.8 | -4.5 / -3.4 | 0.90x |
| L: B + deblock -2 (no trellis) | -4.7 | -2.5 / -5.0 / -6.2 | -5.3 / -4.2 | 0.90x |
| C: B + `Intra_8x8` trellis 0.4 | -7.1 | -3.8 / -8.9 / -7.1 | -6.9 / -6.4 | 1.05x |
| **K1: C + deblock -2** | **-7.8** | -3.7 / -9.6 / -8.3 | -7.5 / -7.0 | **1.05x** |
| K2: K1 + `Intra_4x4` trellis | -8.5 | -4.5 / -11.1 / -8.5 | -8.4 / -7.9 | 1.22x |
| K2 with gate 0.15 / 0.45 | -8.6 / -7.3 | | | 1.29x / 1.16x |
| K2 with trellis ratio 0.3 / 0.6 | -7.8 / -7.8 | | | 1.21x |
| K2 without the full mode ranking | -6.5 | | | 1.20x |
| K2 + `Intra_8x8` RD 2 / 3 | -9.4 / -9.6 | | | 1.48x / 1.67x |
| everything (gates open, RD 5 + 5, all trellis) | -10.3 | -7.3 / -13.0 / -9.5 | | 3.35x |
| x264 medium / veryslow | -7.9 / -11.5 | -2.7 / -12.7 / -9.8 | -9.7 / -7.8 | 0.60x / 1.81x |

### 4.4 The shared key-trellis lambda in the other codecs

`quant.trellis_key_lambda_scale` 0.35 / 0.5 / 0.7 / 1.4 against 1 at medium, J %:
HEVC +0.6 / +0.2 / -0.1 / +0.9; AV1 +1.9 / +0.8 / +0.3 / +1.2; VP9 +1.8 / +1.0 / +0.3 / +1.0;
AV2 -0.3 / -1.1 / -1.0 / +2.1 (means +0.2 / -0.5 / -0.6 / +2.1); VVC unchanged (its own
`vvc.trellis_key_lambda_scale` 0.5 applies). All at their optimum; AV2 may take 0.6 for about
0.5 %.

### 4.6 Every rung, and the carry-over to the other codecs

The final arm (K1 with the estimate at 0.0664) on 150-frame windows, J median [mean], first key
share: veryfast -0.32 [-0.99], 0.59 -> 0.62 (K1 without the estimate change: -0.62 [-0.81],
0.59 -> 0.58; this rung has no first-key cap, so it keeps its estimate); faster -0.64 [-0.83],
0.43 -> 0.44; fast -0.38 [-0.64], 0.43 -> 0.44; medium -0.91 [-0.89], 0.43 -> 0.43; slow
-0.60 [-0.70], 0.41 -> 0.42; slower -0.53 [-0.86], 0.42 -> 0.42.

The same three findings looked for in HEVC, AV1 and VP9 (keys alone, J %, key CPU; AV2 and VVC
are another agent's):

| codec | finer-intra gate on keys | key deblocking | key RD candidates |
|---|---|---|---|
| HEVC | `PART_NxN` gate 1 / 0.5 / 0 (medium 2): -0.1 / -0.0 / -0.2 | offsets -1 / -2 / +1: -0.1 / -0.1 / +0.1 | `hevc.intra_rd_candidates` 2 / 3 (medium 1): -0.6 at 1.11x / -1.4 at 1.15x |
| AV1 | n/a (planned partitions) | level scale 0.6 / 0.8 / 1.2, sharpness 2: within 0.1 | 1 / 2 / 5 (medium 3): +0.4 at 0.91x / +0.2 at 0.94x / -0.2 at 1.03x |
| VP9 | n/a | n/a | 1 / 2 / 5 (medium 3): +3.7 at 0.71x / +0.8 at 0.89x / -1.0 at 1.20x; trellised trials -0.5 at 1.19x |

Nothing carries over: these codecs' key gates, filters and candidate counts are where they should
be. HEVC's three RD candidates (-1.4 % of the key for 15 % of its time) is the only candidate and
is about 0.1 % of a stream: not worth a screen on its own.

## 5. New ideas tested and killed (free oracles)

**A causal temporal filter on the periodic key's source.** The references' strongest key tool is
temporal filtering with lookahead; a periodic key has history instead. Oracle: frame K's source
replaced by a per-8x8 mean of frames K-6..K where the block stayed within three times the clip's
measured noise, spliced into the input, scored against the original. 30 clips x 4 rates, keys
every 150 (75 on the 150-frame clips).
- H.264: periodic key bytes x1.002, stream PSNR BD +0.29 % mean (median +0.09). HEVC: x1.003,
  +0.07 % (median +0.02).
- Why: the clips carry no temporal noise. Noise variance on unchanged blocks is 0.0-0.9 on every
  static, videocall and bodycam clip (the sources were compressed once already). A key at
  40-45 dB is not coding noise. A noise floor on the key step would sit near 48 dB and not bind.
- Not tested: a raw noisy sensor (the 11-14 webcam captures, sigma 1.2-1.9), a product case.

**A reduced-width (superres) first key.** Our AV1 encoder has superres (`av1.superres_denom`,
whole stream, no loop restoration under it); AV2 has none. Key alone against the full-size key,
J %:

| key size (share of buffer) | ours, denominator 10 / 12 / 16 | libaom allintra 6, 12 / 16 |
|---|---|---|
| 0.15-0.5 (today) | +1.5 / +4.1 / +28.6 | -2.4 / +6.9 |
| 0.08-0.2 (cap 5-7) | +0.0 / +1.3 / +15.3 | -4.5 / +1.4 |
| 0.05-0.12 | -0.9 / +3.6 / +11.5 | -5.7 / -1.8 |

At most 5 % at reference-parity key sizes, nothing at cap 12, before the cost of refining a
narrower key.

**The fireworks clip** (`wm_night_shanghai_bund`, the record's open item) is allocation, not
coding. H.264 at 424 kbit/s: first key 49.5 dB, the stream 37.8 dB ten frames later; the key at
frame 450 is 49.7 dB against 42.4 dB for the P frame before it and 42.5 dB ten frames after. One
clip; the 11-27 study found no rule that shrinks such keys without losing where keys are
inherited.

### 4.5 In the stream (150-frame CBR windows)

The key set **K1**, key-scoped (P frames untouched):
`key.h264.intra_rd_candidates 1`, `key.h264.intra4x4_all_modes 1`, `key.h264.intra8x8_all_modes 1`,
`decision.intra_split_key_scale 0.46` (the gate at 0.3 λ on keys), `key.h264.trellis_i8x8 1` with
`key.h264.trellis_intra_lambda_ratio 0.4`, `key.h264.deblock_alpha_offset -2`,
`key.h264.deblock_beta_offset -2`. **KL** is K1 without the trellis. **K2** adds the `Intra_4x4`
trellis. "+ estimate" lowers H.264's first-key estimate (`rate.first_key_bits_per_pixel` 0.072) by
the key loop's saving (K1 0.0664, KL 0.0686), so the key spends its cap again.

30 clips x 4 rates, the benchmark's CBR argv, against the same build without the settings. J is
the mean of the PSNR-YUV, VMAF v1 and MS-SSIM BD-rates, median [mean]. Time is the rate log's
encode time on the shared box (noise of a few percent).

| rung, frames | arm | J | PSNR / VMAF / MS-SSIM | still / moving | first key share | key PSNR | time |
|---|---|---|---|---|---|---|---|
| medium, 150 | K1 | -0.35 [-0.26] | -0.07 / -0.20 / -0.52 | -0.07 / -0.36 | 0.43 -> 0.41 | -0.05 dB | x1.006 |
| medium, 150 | KL | -0.45 [-0.31] | -0.11 / -0.30 / -0.53 | -0.13 / -0.40 | 0.43 -> 0.42 | -0.03 | x0.999 |
| medium, 150 | K2 | -0.33 [-0.41] | -0.19 / -0.35 / -0.70 | -0.31 / -0.46 | 0.43 -> 0.41 | +0.03 | x1.008 |
| medium, 150 | **K1 + estimate** | **-0.91 [-0.89]** | -0.55 / -0.54 / -1.57 | -1.26 / -0.70 | 0.43 -> 0.43 | +0.31 | x1.027 |
| medium, 150 | KL + estimate | -0.59 [-0.55] | -0.32 / -0.37 / -0.95 | -0.42 / -0.61 | 0.43 -> 0.43 | +0.17 | x0.984 |
| medium, 450 (12 clips, keys at 150 and 300) | K1 | -0.70 [-0.69] | -0.40 / -0.72 / -0.95 | -0.33 / -0.72 | 0.45 -> 0.42; periodic keys x0.975 | -0.05 | x1.080 |
| medium, 450 | KL | -0.50 [-0.56] | -0.33 / -0.48 / -0.88 | -0.47 / -0.57 | 0.45 -> 0.43; periodic x0.989 | -0.04 | x1.094 |
| medium, 150 | `Intra_4x4` RD candidates 1 on every frame | +0.30 [+0.30] | +0.34 / +0.27 / +0.29 | | unchanged | | x0.992 |

- **Two ways to take the saving.** As it is, rate control codes the key at about the same quantizer
  and it comes out 5 % smaller (share 0.43 -> 0.41) with J 0.3 % better. With the estimate
  recalibrated the key keeps its size, is 0.3 dB better, and J is 0.9 % better (still clips
  -1.3 %).
- **Periodic keys** are planned against the inter level's quality, so they take the saving partly
  as size (-2.5 %) and partly as quality.
- **The `Intra_4x4` overspend is a key-frame finding only:** candidates 1 on P frames loses 0.30 %
  for 0.8 % of the time.

## 6. What was built (landed 441d56b0d, default off, 387/387 preset streams identical)

- **`decision.intra_split_key_scale`** (default 1): the key frames' multiple of the shared intra
  split gate (`IntraGate::scaled`), read by the gate's two users, H.264 (`I_NxN`) and HEVC
  (`PART_NxN`). A `key.decision.*` value cannot do this: engine groups are not re-read per key.
- **The H.264 intra trellis has a key-only scope.** `h264.trellis_i16x16 / i8x8 / i4x4` act in key
  frames under `quant.trellis_key` whether or not `quant.trellis` is on
  (`TrellisSettings::configured`, `H264Trellis::serves`), so veryfast and faster, which leave the
  trellis off their P frames, take the same key values as the other rungs.
- Everything else in K1 is existing `key.h264.*` role values. One value per parameter on every
  rung; no on/off difference along the ladder.

## 7. Proposal

**H.264, every rung, key-scoped (K1 with the estimate recalibrated; owner decision 2026-12-01:
keep the first key's share and bank the efficiency as J):**

```
key.h264.intra_rd_candidates = 1        # block modes by SATD; RD stays at the macroblock type
key.h264.intra4x4_all_modes = 1
key.h264.intra8x8_all_modes = 1
decision.intra_split_key_scale = 0.46   # the I_NxN gate at 0.3 lambda on keys
key.h264.trellis_i8x8 = 1
key.h264.trellis_intra_lambda_ratio = 0.4
key.h264.deblock_alpha_offset = -2
key.h264.deblock_beta_offset = -2
H.264 RateModel first_key_bits_per_pixel 0.072 -> 0.0664   (veryfast's pin 0.08 -> 0.0738)
```

**Adoption screens** (`nceval.quick`, commit 441d56b0d, draw 2026-12-01, c8i / c8g, about $1.1):

| rung | verdict | score [upper bound] | dJ | dCPU c8i / c8g | k |
|---|---|---|---|---|---|
| medium, 60 clips | IMPROVES THE FRONT | -0.31 [-0.10] | -0.54 % | +1.11 / +0.95 % | 0.218 |
| slower, stage 1 (16 clips) | STAGE 1 PASS | -0.20 [+0.05] | -0.22 % | +1.49 / +1.00 % | 0.012 |
| veryfast, stage 1 (16 clips), without the estimate change | DOES NOT IMPROVE | +0.29 [+0.51] | -0.30 % | +1.32 / +2.04 % | 0.349 |

**Landed for medium, slow and slower** (H.264 `DEFAULT_PARAMS` and `RATE_MODEL`; slow lies between
two passes). Veryfast, faster and fast pin their earlier key until the key path is cheaper
(monotone: on from medium to the slow end). `preset_identity` against main: 360/387 identical,
the 27 that differ are H.264 medium, slow and slower.

**The key's CPU was mis-measured by the single-frame loop** (whole-process time hides it). From
the rate log's frame 0 the key frame is about 2 % of a 150-frame encode at every rung, and K1
makes it x1.3 at medium and x1.56 at veryfast, which has no RD work to give back. Per component
at veryfast (3-frame CBR runs, 118 points; key bits at equal J from the key loop):

| veryfast, key-scoped | key bits at equal J | key time |
|---|---|---|
| deblock -2 | -0.8 % | x1.01 |
| all nine modes ranked | -3.0 % | x1.08 |
| `Intra_8x8` trellis 0.4 | -1.5 % | x1.28 |
| gate scale 0.7 / 0.46 | -0.6 / -0.4 % | x1.07 / x1.17 |
| deblock + trellis + all modes | -5.5 % | x1.36 |
| K1 | -5.4 % | x1.56 |

At faster and fast (key RD on, so candidates 1 gives time back): K1 -7.7 % at x1.28-1.32; without
the trellis -5.5 % at x1.14-1.18; with the gate at 0.7 -6.4 % at x1.08-1.18.

**Callgrind of one veryfast key** (960x540, QP 32, instructions): base 82.9 M, K1 131.6 M. Of the
+48.7 M: the trellis 21.7 M (`TrellisQuantizer::quantize`, the shared search and its level
rates), the all-mode ranking about 11 M (per-mode predict and SATD calls), the opened gate the
rest. In every arm `satd_8x8_tiles` is the largest single kernel (8.5-12.9 M: the `Intra_16x16`
and chroma mode SATDs) and CABAC residual writing next (10 M).

**Not proposed:** the key RD search re-screen (section 3), the temporal filter, the noise floor
and superres (section 5), `Intra_4x4` RD candidates 1 on P frames (section 4.5).

**The fast end, stage-1 screens** (`nceval.quick --stage1-only`, commit 121a74dcd, draw
2026-12-01, 16 clips, c8i / c8g, about $1):

| rung, arm | verdict | score [upper] | dJ | dCPU c8i / c8g | k |
|---|---|---|---|---|---|
| veryfast: deblock -2 + all modes ranked (no trellis, gate as the stream's) | STAGE 1 PASS | -0.05 [+0.11] | -0.19 % | +0.17 / +0.65 % | 0.349 |
| faster: K1 + estimate | DOES NOT IMPROVE | +0.43 [+0.74] | +0.10 % | +1.13 / +1.16 % | 0.285 |
| faster: the same with the gate scale at 0.7 | DOES NOT IMPROVE | +0.34 [+0.65] | +0.12 % | +0.74 / +0.74 % | 0.285 |
| fast: K1 + estimate | DOES NOT IMPROVE | +0.22 [+0.55] | -0.08 % | +0.70 / +1.40 % | 0.276 |
| fast: the same with the gate scale at 0.7 | DOES NOT IMPROVE | +0.06 [+0.31] | -0.05 % | +0.47 / +0.27 % | 0.276 |

- Faster and fast fail on the key's CPU at either gate; their quality change on 16 clips is
  within noise of zero (the 30 history clips' windows said -0.4..-0.8 %).
- Veryfast's cheap form passes stage 1 by 0.05 with one chip above zero: not an adoption, and not
  worth its stage 2 (the full rule needs each chip below zero). Nothing changes on the fast
  rungs: they keep their earlier key until the kernel work makes the key path cheaper (a fused
  nine-mode predict-and-SATD, the Hadamard-linearity SATD for `Intra_16x16` and chroma, an
  integer trellis fast path and trellising only the winning type: another agent's from
  2026-12-01), then full K1 is re-screened from veryfast up.

**Exact speed-ups of the key path** (2026-12-01, streams identical, 54/54 H.264 preset streams;
instructions of one 960x540 key at QP 32, same-machine builds): with one RD candidate per block
(the key setting) the ranked choices are scanned for their cheapest instead of sorted by value,
and `Intra8x8Rdo::best_mode` takes its squared error from the nc-dsp kernel and codes every mode
without ranking when all are candidates (as `Intra_4x4` does). Medium key 206.7 M -> 202.0 M
(-2.3 %), slower 394.2 M -> 386.5 M (-2.0 %), fast with K1 185.0 M -> 180.8 M (-2.3 %); arms
that do not take these paths move within +-0.5 %. Two ideas measured and dropped: sorting indices
instead of choices (+2.4 % at medium: the comparator's indexed loads cost more than the moves it
saves), and skipping a mode whose signalling alone cannot beat the best cost (exact, but it
almost never fires at key quantizers and its test cost +1.1 % of a veryfast all-modes key).

**After the key-path kernels (2026-12-01 pm).** Callgrind of the same veryfast key (960x540, QP 32,
instructions) on main 0a6ef70e2, which has the fused 4x4/8x8 SATD (05ea832cf, 77539527e), the
deferred trellis (91dfb53f7) and the Hadamard SATD (819f41a98); every stream unchanged, so the key
bits at equal J above still hold:

| arm (key-scoped, deblock -2 and all nine modes ranked in each) | veryfast | faster | fast |
|---|---|---|---|
| base | 78.8 M | 163.4 M | 163.3 M |
| K1 (candidates 1, gate 0.46, `Intra_8x8` trellis 0.4) | x1.40 | **x0.955** | **x0.955** |
| K1 without the trellis | x1.10 | x0.81 | x0.81 |
| K1 with the gate at 0.7 | x1.33 | x0.89 | x0.89 |
| K1 without the trellis, gate 0.7 | **x1.04** | x0.75 | x0.75 |

At faster and fast, K1's single RD candidate now gives back more than the trellis and the opened
gate cost: the K1 key is cheaper than their current one (K1's streams are the same at both rungs).
Veryfast has no key RD to give back; its cheapest form (no trellis, gate 0.7: about -4 % key bits
at equal J from the per-component table) is x1.04. Whether this passes in the stream is open: the
11:xx stage-1 screens failed faster and fast mostly on CPU (+0.7..+1.4 %) with dJ within +-0.1 %
on 16 clips, against -0.4..-0.8 % in the 30 history clips' windows; the key is about 2 % of a
150-frame encode, so the kernels move the whole-encode CPU by roughly -0.7..-0.9 % from those
screens. No screen submitted (owner, 2026-12-01: only on a clear free pass).

## 8. Open

- **Our H.264 key still takes 1.6x x264 medium's CPU** for the same efficiency. Where the time
  goes was not profiled here.
- **AV2 and VVC keys** (section 3) are with another agent from 2026-12-01.
- **The key-size trade** (a smaller cap paid for by the cheaper key) is a separate owner
  question: K1 without the recalibration is the first point on it (share 0.43 -> 0.41 at J
  -0.3 %).
- A raw noisy sensor for the temporal filter (section 5).

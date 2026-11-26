# H.264 vs openh264-baseline: work budget side by side

## Current scoreboard (2026-11-08, VAL, native VMAF v1)

`nceval sweep --gate full` on VAL, 10 s GOP, structure `ip10s-tl1-vmaf-v1n`,
H.264 head `d3093a9` (variance-integration `a019f6c` plus an off-by-default
commit), every stream decoded by the standard decoders. BD-rate vs
openh264-baseline (negative = fewer bits). bodycam_airport has no anchor in
this structure, and the noise clips are not in the report.

| Class | PSNR-YUV | VMAF v1 |
|---|---|---|
| bodycam (n=1) | −17.4% | −31.5% |
| crowd | −19.5% | −28.0% |
| lowlight | −16.2% | −30.0% |
| pan | −24.1% | −29.2% |
| static | −51.3% | −52.7% |
| **overall** | **−29.1%** | **−36.4%** |

Weakest clips on PSNR: crowd_mot20_06 −11.4%, lowlight_bdd_00ce95b0 −13.7%
(long-GOP drift; see `h264.md`). static_london_bus and static_otw_homes390
overlap the anchor's rate range only 0.5–0.65.

Native Jetson CPU (head `f2e87a4`, core 3 at 1.728 GHz) vs openh264:
static 1.16×, bodycam 0.96×, lowlight 1.10×, crowd 1.14× (`h264.md`).

## Work budget (historical analysis)

2026-11-06, branch tip `c55f189`. Analysis only; nothing implemented.

## Method

- **Encode:** 20 frames of `crowd_mot17_09` (720p30, 1 IDR + 19 P), QP 36,
  intra period 300, callgrind (instruction counts) for both encoders.
  - openh264: `openh264-harness` with the PROCEDURES.md flags (medium complexity, CAVLC, background detection on).
  - nanocodec-h264: the same tip built with line tables.
  - Output sizes: openh264 157.8 KB, ours 165.1 KB.
- **Per-function self cost:**
  - openh264's NASM kernels are named via `nm` of the harness.
  - Our inlined driver code (`encode_block`, `code_node`, the analyser) is split by the source file of the inlined line.
  - Shared kernels (SATD, SAD, memcpy, …) are charged to their callers' categories.
- **Script:** `tools/dev/h264-vs-openh264/classify.py`.
- **Caveat:** categories are approximate at the edges. They separate
  "structurally more work" from "slower work" well enough to rank the gaps;
  the per-call costs and operation counts below are exact.

## Instructions per frame (millions), by category

| Category | openh264-baseline | nanocodec-h264 | ratio |
|---|---|---|---|
| frame ingest/padding | 0.5 | 1.0 | 2.1× |
| pre-analysis | 1.1 | 4.8 | 4.3× |
| motion search (integer) | 5.7 | 6.7 | 1.2× |
| sub-pel | 5.8 | 5.9 | 1.0× |
| mode decision / cost estimation | 5.2 | 19.8 | 3.8× |
| intra search | 11.3 | 5.0 | 0.4× |
| prediction/MC | 1.2 | 13.3 | 11.3× |
| residual + transform + quant | 3.8 | 13.8 | 3.6× |
| inverse + recon | 2.6 | 1.8 | 0.7× |
| entropy coding | 2.0 | 7.0 | 3.5× |
| deblocking | 4.9 | 8.0 | 1.6× |
| bookkeeping/overhead | 0.1 | 2.7 | — |
| **total** | **44.3** | **89.8** | **2.0×** |

## Operation counts (per frame, and per macroblock: 3600 MB/frame)

| Operation | openh264 | nanocodec |
|---|---|---|
| Integer ME | `MotionEstimateSearch` 1.50/MB, diamond 1.19/MB; SAD 16×16 2.33/MB + SAD×4 16×16 0.69/MB, SAD 8×8 3.68/MB + SAD×4 8×8/8×16/16×8 2.02/MB | Analysis grid 1.06 positions-calls/MB (all 85 block sizes per call) + scan 0.73/MB; pre-analysis SAD rows 3.85/MB |
| Sub-pel | `MeRefineFracPixel` **0.34/MB** (1,219/frame); half-pel filters 1.60/MB, PixelAvg 1.49/MB; SATD 16×16 2.78/MB | **5.39 bilinear sub-pixel variances/MB** (19,401/frame); refinement runs on nearly every MB |
| Candidate costing | SATD 8×8/16×8/8×16 2.65/MB (partitions) | `Measurer::measure` **6.93/MB** (24,950/frame: 1.54 whole-sample + 5.39 sub-pel); SATD 8×8 tiles 2.49/MB, 4×4 tiles 3.08/MB (partition + intra) |
| Skip decisions | `WelsMdPSkipEnc` 0.50/MB, background-MB path | provable-zero test only, after ranking and MC |
| Intra | I16 MD 0.60/MB (Combined3 0.58/MB), I4×4 MD 0.15/MB, SATD 4×4 11.4/MB, SATD three 4×4 2.08/MB | gated: 4×4 intra coding 1.43/MB (most from the I frame) |
| MC (coding) | McChroma 2.35/MB, McCopy 0.68/MB; **luma prediction reused from the refinement buffers** | `mc::predict` **2.99/MB** (10,780/frame, every MB: luma + 2 chroma) + 0.69/MB in partition search; luma 16-wide **956 instr/call**, 8-wide 839, chroma 384 |
| Forward transform | DCT four 4×4 4.46/MB + DCT 4×4 2.23/MB (~20 4×4 blocks/MB) | forward 8×8 1.91/MB + 4×4 0.94/MB (~8.6 4×4-equivalents/MB) |
| Quantise | QuantFour4x4Max 3.59/MB at **~46 instr per call** (64 coefficients) | `quantize` 3.25/MB at **~300 instr per call** (64 coefficients) |
| Entropy | CAVLC: 2.11 blocks/MB written | CABAC: **10.1 decision bins/MB + 2.35 bypass/MB**; ~59 instr/bin (`renormalize` out of line); `write_residual` 918 calls/frame at ~5,860 instr per coded MB |
| Deblocking | per-MB filtering with BS shortcuts | luma 1.42 edge calls/MB |

## Biggest structural differences, ranked by estimated saving

### 1. We cost and refine every MB; openh264 decides skip first (≈ 10–14M)
- **openh264:**
  - background detection (pre-analysis) plus `WelsMdPSkipEnc` (skip SAD against the neighbours' predicted SAD) decide skip *before* any refinement;
  - only 0.34 sub-pel refinements per MB happen.
- **Us:**
  - every MB is ranked (6.9 measurements/MB) and refined (5.4 bilinear sub-pel variances/MB);
  - then exact MC, then the zero test.
  - Yet most P MBs end up skipped anyway. P-frame MB types from `ffmpeg -debug mb_type`:

    | Encoder | P_Skip | inter | intra |
    |---|---|---|---|
    | ours | ~65% | ~30% | ~5% |
    | openh264 | ~62% | ~24% | ~14% |
- **Fix:** an early skip gate in the engine before candidate ranking.
  - Compute the codec's skip/merge vector's whole-sample (or exact) SAD and accept skip when it is below openh264's predicted-SAD bound (median of the neighbours' final SADs ×0.9) or the provable-zero bound.
  - The static map plus chroma guard is a second route, as in openh264's background MB.
  - Only non-skipped MBs go on to ranking, sub-pel and partitions.
- **Not the old forced skip:** this is a *rate-free* skip decided from the codec's own skip vector with openh264's proven rule. The removed forced static skip forced zero-vector skip on static blocks regardless of the skip predictor, and hurt bodycam.
- **Estimated saving:** if about 60% of MBs exit early, ~60% of measure + sub-pel + partition + transform work goes: 10–14M. Must be validated on BD (bodycam especially).

### 2. Two motion-compensation pipelines (≈ 6–8M)
- **openh264:**
  - the sub-pel refinement builds exact half-pel buffers (6-tap) on the fly;
  - the winning buffer *is* the final luma prediction;
  - coding MC is only chroma plus copies (1.2M).
- **Us:**
  - the engine ranks on approximate bilinear predictions (5.9M);
  - then the backend recomputes the exact 6-tap luma (and chroma) for the chosen vector (13.3M, 956 instr per 16×16 luma call).
- **Fix (H.264-specific, exact):** H.264 quarter-pel samples are, by the standard, rounded averages of two integer/half-pel samples.
  - Precompute the three half-pel planes (b, h, j) of each reference once per frame (~1–2M), as openh264 does per refinement.
  - Every H.264 luma prediction becomes a copy or a `pavgb` of two planes (~60–100 instr per 16×16).
  - Rank sub-pel candidates on those exact predictions instead of bilinear ones. It may also help BD, since we'd stop deciding on an approximate filter.
- **Applicability:** this is the plane idea rejected for the shared bilinear ranking, and it works for H.264 because its quarter positions *are* averages. HEVC/AV1 would keep bilinear ranking.
- **Estimated saving:** 6–8M (MC down to ~3M, sub-pel unchanged or cheaper).

### 3. Transform/quant work per block is 4–6× openh264's per call (≈ 6–8M)
- **openh264:** transforms *more* blocks (~20 4×4/MB) and costs 3.8M.
- **Us:** ~8.6 4×4-equivalents/MB cost 13.8M.
  - **Quantise:** 300 instr per 64 coefficients vs openh264's 46 (`QuantFour4x4Max`: fused quant + max/nonzero in one pass).
  - **`transform_macroblock` self:** 4.0M of scalar logic (layout, zero tests, coefficient-cost elimination, copies).
- **Fix:**
  - a fixed-size fused SIMD quantise (+ nonzero count + elimination score) for 4×4×4 and 8×8;
  - move the per-coefficient scalar logic (coefficient cost, scans) into kernels;
  - fuse residual → forward transform per 8×8 (openh264 `WelsDctMb` / `DctFourT4`).
- **Estimated saving:** 6–8M.

### 4. CABAC cost per bin and syntax preparation (≈ 3–4M)
- **Not like-for-like:** openh264-baseline is CAVLC, so part of the 7.0 vs 2.0M is inherent to CABAC (10.1 decision bins/MB + 2.35 bypass).
- **But the implementation is heavy:**
  - ~59 instructions per bin, with `renormalize` an out-of-line call (1.2M) — tight CABAC encoders are ~10–20;
  - `write_residual` self 2.8M (about 5,900 instr per coded MB) builds the syntax before coding.
- **Fix:**
  - an inlined, branch-light renormalisation (count-leading-zeros shift, bulk byte output);
  - context/state tables as `u8` LUTs;
  - significance-map/level coding straight from the quantiser's output (scan order known in the kernel);
  - skip-run fast path.
- **Reference:** openh264-high (CABAC) should be profiled the same way to separate CABAC's inherent cost from ours.
- **Estimated saving:** 3–4M.

### 5. Pre-analysis and deblocking (≈ 4–5M together)
- **Pre-analysis:** 4.8 vs 1.1M.
  - We compute 4×4 sub-SADs for every 8×8 (`sad_quads_8x8_row`, 2.7M), plus moments and downscale, every frame.
  - openh264's VAA computes one SAD per 8×8 (+ `VAACalcSadBgd`, 0.4M).
  - **Fix:** 8×8 SADs only (`psadbw`); compute sub-SAD spread only where the 8×8 SAD is near the static threshold; reuse the downscale for the pyramid only.
  - **Estimated saving:** 2–3M (shared by all three codecs).
- **Deblocking:** 8.0 vs 4.9M.
  - **Fix:** openh264-style per-MB strength classes (whole-MB bS=0 skip for skipped MBs with equal vectors, which matters once 1. raises the skip rate), and fewer edge-kernel calls by filtering a whole MB edge (16 lines) per call.
  - **Estimated saving:** ~2M.

## Expected total

1–5 together: roughly 27–36M off 89.8M, i.e. **~54–63M/frame**. That's
1.2–1.4× openh264-baseline's 44.3M, before entropy parity (CABAC).

Where we are cheaper: intra search (gated) and inverse/recon.

## Suggested order

1. Early skip (1): largest, and it multiplies the others.
2. H.264 exact half-pel planes (2).
3. Fused quant/transform kernels (3).
4. CABAC (4).
5. Pre-analysis and deblocking (5).

Measure BD on the quick clips after 1 and 2, since both change decisions.

## Chroma pixel subtraction and forward transform

The NEON chroma encode and chroma trellis paths now subtract prediction
pixels directly into the existing two-block forward butterfly. The
transform reads each 8×8 pixel region once and stores the four transform
blocks in the order the quantizer expects. OpenH264's
`WelsDctFourT4_AArch64_neon` provides the fused structure. Chroma scratch on
other ISA tiers follows the existing residual and transform passes.

A native Jetson probe matched all 1,536 coefficient fixtures with independent
source and prediction strides. The same core and five rotating 2C−C rounds
gave 94–97 cycles for the split path, 69–70 for OpenH264, and 52–53 for the
Rust fused path. These are four-block forward-transform measurements. The
final disassembly eliminates the residual stores, uses 144 instructions
against 416 in the split path, and has no vector spills.

NEON checkasm passed 1,843,782 cases on Jetson. SVE2 under QEMU passed
1,406,160. Native AVX2 and AVX-512 checkasm passed 1,812,781 cases each.
All 54 H.264 preset streams were byte-identical on Jetson across crowd,
static and pan, at fixed QP and two CBR settings, 45 frames each.

## Inverse transform and predictor addition

OpenH264 keeps its inverse transform and prediction addition in the same
register schedule. The NEON reconstruction now does this for H.264 coded
AC blocks in both encode and decode. A deinterleaving load transposes the
scaled coefficients. Both butterflies use 32-bit lanes through the second
pass and finish by rounding, adding and clipping two output rows at a time.
The shared block drivers retain their zero and DC-only paths.

In a matched four-block probe at coefficient magnitudes up to 1,024,
the old path took 586 executed Arm instructions, OpenH264 took 125,
and the full-range Rust path took 289. A guarded two-block prototype took
188 but required its bounds check and wide fallback. All 1,536 common-range
fixtures matched OpenH264, and another 4,608 scaled fixtures matched the
existing full-range path. Instruction counts came from single-instruction
QEMU traces, with the same harness overhead across candidates.

The full-register path passed all 54 H.264 preset stream comparisons on
Jetson. NEON and emulated SVE2 checkasm passed 1,843,782 and 1,406,160 cases.

## AVX2 chroma forward path

The same chroma and chroma-trellis call sites now use the packed four-block
transform on x86. Each YMM holds rows four scanlines apart. The widening
shuffle arranges the pixels for the horizontal butterfly, avoiding a
residual buffer and a separate transpose. The chroma quantizer reuses the
existing shared DC and AC calculations.

For independent source and prediction strides the probe matched all 1,536
coefficient cases against OpenH264. The fused Rust kernel uses 122 executed
instructions per 8×8 region against 678 in the split path and 115 in
OpenH264, via matched Callgrind slopes. There are no hot calls or spills.
AVX2 and AVX-512 checkasm passed 1,812,781 cases each. All 54 H.264 preset
streams were identical on each x86 tier.

## AVX2 inverse transform and predictor addition

AVX2 and AVX-512 ICL now use register-only H.264 4×4 reconstruction for
encoder and decoder AC blocks. Two adjacent AC blocks in one block row
share a YMM register. An isolated AC block uses a single XMM tile. The
butterflies handle the full scaled i16 coefficient range. Empty and
DC-only blocks retain their shortcuts. The linked x86 kernel bodies
contain no vector spill or reload traffic and no normal-path calls.

On the 12-frame 720p Crowd Faster encode at QP32, release AVX2 Callgrind
instructions fell from 770,681,623 to 767,369,324 (0.43%). Decoding the
45-frame Crowd stream fell from 839,769,941 to 838,442,418 (0.16%).
Baseline and candidate frame hashes match on both x86 tiers. Each tier
passed 54 preset stream comparisons and 1,812,781 checkasm cases.

## Four-by-four luma forward and coefficient reuse

The 16×16 luma macroblock uses the same fused four-block subtraction and
transform as chroma. The driver visits four 8×8 groups and writes their
4×4 blocks in macroblock raster order. The luma scratch keeps the
unquantized coefficients for the 4×4 trellis and rate trimming. Its
8×8 mode keeps the existing residual scratch and fused quantizer.

The linked AVX2 kernel holds the butterflies in registers. In the 12-frame
720p Crowd Faster encode at QP32, 5,138 calls to the new luma entry account
for 2.09M instructions, including public dispatch. The previous transform
body alone accounted for 6.95M instructions over the same calls, plus the
separate pixel subtraction. Whole release AVX2 instructions fall 0.76% in
Faster (770,681,623 to 764,810,358) and 0.58% in Fast (975,350,821 to
969,672,994). Each x86 tier passed 54 preset stream comparisons and
1,813,113 SIMD checkasm cases.

The NEON kernel's only vector stack traffic is its ABI save and restore.
NEON checkasm passed 1,844,118 cases on Jetson, SVE2 passed 1,260,017
under QEMU, and SIMD128 passed 1,813,113 under Node.

# Shared engine (`crates/nc-encoder`) — handoff

Last updated 2026-11-10 early morning (rectangular partitions: off-path cost, `planner.rect_rd`; earlier: lever round, tip `4528531`).

Several agents edit the engine: the AV1 agent (this note's original author), the H.264 agent, and the speed agents. Announce any edit to `decision.rs`, `encoder.rs` or `partition_plan.rs` to the others first, and rebase rather than overwrite.

## Structure

- `encoder.rs`: the frame loop.
  - Analysis runs on every frame; the `FrameAnalysis` supplies `motion` and `pre`.
  - Key frames: fixed-size partition walk.
  - Inter frames: the VLPD0 planner per superblock, then `choose_inter_mode` per leaf, then `CodecBackend::encode_block`.
- `partition_plan.rs`: SVT-AV1 "very light PD0".
  - Size cap from the 8×8 cost spread.
  - Depth removal from `me_dist`.
  - Leaf cost = whole-sample prediction variance capped at λ/8 per sample + λ·partition bits; parent bias 900–1200‰.
  - **Fully static nodes are never split** (all covered 8×8s `is_static` in pre-analysis).
  - Leaves carry their measured residual statistics (`LeafStats`) for reuse.
- `decision.rs`: mode decision.
  - Candidates (zero, codec-cheap vectors, motion search) ranked by residual variance + λ·bits.
  - Sub-pel refinement on the winning vector only (SVT fixed-stage cross, 110% bias).
  - DC intra when the inter variance is above 64 per sample.
  - `Measurer` measures one block's residual statistics at many vectors (the planner shares one per leaf).
- `backend.rs`: the `CodecBackend` trait. Distortions are in sample-domain squared error, `lambda()` is per bit.

## Rectangular partitions (engine-rect agent, 2026-11-09 night)

Design (slices 1-2 landed with the capability off: byte-identical):

- **Blocks.** `Block` is `{x, y, log2_width, log2_height}`; quadtree nodes
  stay square (`Block::square`, `log2_size()`/`size()` debug-assert a
  square), leaves may be rectangles (`width()`, `height()`, `area()`).
  Backends that declare no shapes only ever see squares.
- **Capability.** `CodecBackend::partition_shapes(node) -> ShapeSet`
  (`shape.rs`: `Horizontal`/`Vertical` binary halves,
  `HorizontalTriple`/`VerticalTriple` quarter-half-quarter; AV1's 4-way and
  T-shapes can be added as further variants), `shape_bits(node, shape)` for
  planning, `write_shape(node, shape)` instead of `write_partition` for a
  shaped node, then `mv_candidates`/`mode_bits`/`encode_block` per
  rectangular leaf in `PartitionShape::parts` order. The backend says what
  is legal at a node (VVC: §6.4.2/§6.4.3 allowed splits given its SPS);
  the engine never decides syntax. Leaves of shapes are depth 1 (no
  further split), matching VVC MTT depth 1 and AV1's rectangular leaves.
- **Planner (cheap, SVT rtc style).** At a node the planner may code as a
  leaf (`partition_plan.rs` "Rectangular shapes"): skip static nodes,
  shapes with leaves below `planner.rect_min_log2`, and (gate
  `planner.rect_motion_gate`) shapes whose leaves have the same
  motion-search vectors (tiling squares of the leaf's short side,
  `encoder::search_vectors`). A measured shape costs Σ leaf capped
  prediction variance (best tiling vector or zero) + λ·(shape bits + leaf
  bits per leaf), stops early once it exceeds the competitor, and wins
  against a leaf with the parent bias, or against the quad split by cost.
  No measurement at all for backends without shapes.
- **Decision.** `Measurer` works on width x height; the planned
  `LeafStats::search_mv` carries a rectangle's chosen vector into
  `choose_inter_mode`. Rectangular leaves are inter only (the engine never
  offers intra for them; refresh windows disable shapes). `sub_block_motion`
  (H.264) is square only. Pre-analysis energy (square) falls back to a
  variance pass for rectangles.
- **Stress test.** `debug.random_decisions` draws a random declared shape for
  half the inter leaves of shape-capable backends (no extra draws for
  others, so their stress streams are unchanged).

### Results and state (2026-11-10 ~03:00)

- **Off-path cost: zero within noise (`d662c852`, engine-rect2 agent).**
  The first try (generic `Measurer<B>`, `#[inline(always)]` helpers) left
  h264-faster +0.17% x86 instructions, +0.7% Jetson cycles: a generic
  Measurer had every method inlined into its single caller per backend
  (ARM `nm`: no out-of-line `measure`, `new`, `allows`...). Now `Measurer`
  is not generic (only `Measurer::new::<B>` is), the leaf tests read the
  constant (`decision::{leaf_extent, is_square_leaf, leaf_area,
  leaf_log2_min_side}`), `search_vector::<B>`, and H.264's
  `try_static_skip` has an `#[inline]` hint. Baseline = tip with the rect
  commits reverted (`worktrees/engine-rect2-base`). Jetson jperf
  (h264-faster QP 39, 60 f, min of 7): cycles +0.08% crowd / +0.09% bodycam
  (identical binaries spread ~0.3%), instructions +0.09% / +0.23%. x86
  callgrind (crowd 720p 13 f): h264-faster +0.03%, H.264 Default +0.07%,
  HEVC Default +0.16%, hevc-fast +0.11%; HEVC Jetson cycles -0.1/-0.3%
  (instructions +0.35%). Tried and worse: guarding the shape arm of
  `code_node` (no effect), `#[inline(never)]` on `decide_inter_leaf` (x86
  +0.21%, Jetson cycles -0.1%), on `measure_four`, `#[inline]` on
  `Dsp::prediction_variance_x4` (all worse). Inlining here is fragile:
  measure both platforms (`work/engine-rect2/{cg/cgrun.sh,jship.sh}`;
  `jship.sh` must touch the sources after `git archive` or cargo reuses the
  old build).
- **Planner knobs** (all default to the first behaviour): `planner.rect_min_log2`
  3, `planner.rect_motion_gate` 1 (whole samples every leaf's search vectors
  must differ by), `planner.rect_bias` 1000‰, `planner.rect_against_leaf` 1.
- **`planner.rect_rd` (default 0): the coded cost confirms shapes.** The
  variance model proposes a shape, then `CodecBackend::inter_leaf_cost`
  (VVC: luma prediction at the leaf's search vector refined to sub-sample
  by `decision::refined_vector`, quantised and priced TUs, mode bits)
  decides it against the square plan (the leaf, or a split into four
  leaves). Finds: whole-sample RD pricing is worse than none (a fractional
  motion splits into two whole-sample halves); the sub-sample refinement
  makes it pay; variance-only proposals cost far less than RD-pricing every
  shape and lose nothing. VVC results in `vvc.md` "Multi-type tree": best
  MTT so far, but not adopted for CPU.
- **AV1/AV2 not started**: their encoders code square blocks with square
  transforms only (AV1 `Partition::Horz` appears only at the frame edge), so
  a screen needs rectangular prediction/transform/mode-info support in each
  backend first; given the VVC result, fix the shape cost model on VVC first.

## Findings

- **2026-11-06 late (AV1 agent, round 6, in progress; details in `av1.md` "Round 6"):**
  new engine params (historical note: subsequently integrated as `e23eaa5` from
  `av1-round6-wip`; defaults intended to be
  bit-exact with the old behaviour, still to verify):
  - `decision.subpel_move_bias_nonzero` (1.1): sub-pel margin when not moving off zero.
    SVT applies its 110% only around (0,0). 1.0 wins the AV1 screen (−3.0 PSNR-YUV, −0.8
    VMAF-NEG points); HEVC/H.264 pending.
  - `planner.intra_plan`/`intra_bias`/`intra_min_log2`: key-frame partition planning by
    source variance (`Planner::plan_intra`; uncapped — the inter cap kept textured SBs at
    64x64, −6.5 dB on a low-light KF). AV1 screen mixed; pending.
  - `decision.lambda_scale`, `base_period`, `base_lambda_scale`: per-frame decision/planner λ
    cadence (encoder copies the params per frame). AV1 neutral.
  - `decision.new_rate_scale`: NEW's bits scaled in the luma_filter ranking. AV1 worse.
- **2026-11-06 evening (AV1 agent):**
  - `CodecBackend::subpel_skip_variance()` replaces the fixed sub-pel early exit (was 10/sample):
    default 0, nc-h264 returns 10. AV1 bodycam vs SVT ~+690% → +280%; HEVC −1.1 points;
    H.264 BD unchanged but +6 M instr/frame, hence its override.
  - Partition planner uses `PLAN_LAMBDA_SCALE = 2` × the mode-decision λ for bits and the
    distortion cap: AV1 −3.2, HEVC −3.2 points (HEVC then −3.0% vs svtav1-m12, fast check).
    ×4 measured the same.

- **The forced static skip was REMOVED** (`ac3cd9d`). It forced zero-vector skip on blocks that were static in pre-analysis with prediction error ≤ λ/8 per sample, and it hurt bodycam on every codec:

  | Codec | Bodycam without skip | Bodycam with skip |
  |---|---|---|
  | AV1 vs openh264 | −23.8% | −7.9% (SSE variant), +2.8% (variance variant) |
  | H.264 vs openh264 | +14.2% | +67.3% |
  | HEVC vs SVT | +12% | +45% |

  Static gain was little (about 7 points on AV1) or none (H.264, HEVC). Clean, well-predicted content is coded to a higher quality than such a floor allows. A noise-tied floor didn't help either: the noise estimator reads σ ≈ 0 on both the static and bodycam clips (both are clean, already-compressed sources). If static skipping comes back, it needs a real rate-distortion test (coded SSE + λ·bits vs skip SSE) inside each backend, restricted to static blocks.
- **λ:** a larger engine λ (×2, ×4) was worse for AV1 (see `av1.md`). HEVC uses HM's λ; H.264 uses its own.

## Speed (engine speed round, 2026-11-06 evening)

Measured with callgrind, 20 frames of crowd_mot17_09 at 720p, IP 300 (AV1
qindex 180, HEVC/H.264 QP 36). The tip before this round (2b78b74) measured
AV1 123M, HEVC 127M, H.264 96M instructions/frame (openh264-baseline 44.3M,
SVT M12 57M).

- **`39d6511`: variance kernels with constant width, one up-front check.**
  The row slices were bounds-checked per row: 22 instructions/row in the
  AVX2 16-wide loop, of which 7 were SIMD. Now about 9.5 per row, unrolled.
  - variance 16×16: ~370 → ~190 instructions;
  - sub-pixel variance 16×16: ~500 → ~340.
  - Bit-identical on all three codecs; checkasm passes (AVX2 PC, NEON Jetson).
  - AV1 120.3M, HEVC 123.4M, H.264 92.1M instructions/frame.
- **Shared half-pel planes per reference: analysed, not built.**
  - The ranking is mean-removed *variance* of libaom's two-pass bilinear
    prediction. Its quarter positions are not averages of half-pel samples,
    so bit-identical planes need all 15 (fx, fy) combinations: 15 passes of
    0.92M samples per reference, about 2.5–3M instructions/frame, plus 14 MB
    of plane traffic per frame.
  - It would turn ~19,400 sub-pixel calls/frame (~340 instructions each
    after 39d6511) into plain variance (~190 each): a saving of about 2.9M,
    i.e. break-even with the plane cost.
  - Half-pel planes alone (3 planes, bit-exact for offsets 0/4) save about
    1.5M for about 0.6M: roughly 1M net, not worth the memory and code.
  - openh264's version pays off because its measure is SAD/SATD on the
    planes, not a variance needing every quarter position exactly.
  - A metric change (SAD/SATD at sub-pel) failed earlier on BD (h264.md).
- **Where the engine and analysis time goes now** (H.264, per frame):
  - `Measurer::measure` inclusive 12.1M: sub-pixel variance 6.6M (19,400
    calls), whole-sample variance about 1.1M, and about 3.1M of per-call
    overhead (region/window set-up, offset maths).
  - Analysis 9.5M:
    - inlined motion and pre-analysis code 2.8M;
    - `sad_quads_8x8_row` 2.7M (pre-analysis);
    - `sad_grid_best_64x64` 1.8M;
    - `satd_8x8_tiles` 1.5M and `satd_4x4_tiles` 1.2M (callers not traced;
      may be backend);
    - `sad_scan_16x16_even_rows` 1.2M.
  - About 2.0M of `memcpy` per frame, caller not attributed (likely frame
    ingest or reference copies: nc-cli calls `analyze()`, which copies, not
    `next_frame_mut` + `analyze_written`).

### Lever round (2026-11-06, after 1d1bd2c)

Every step is bit-identical on all three codecs, passes conformance, and
passes checkasm on AVX2 (PC), NEON (Jetson) and SIMD128 (node).
Instructions/frame, callgrind, 20 frames crowd 720p:

| Commit | Step | AV1 | HEVC | H.264 |
|---|---|---|---|---|
| (2b78b74) | before this work | 123 | 127 | 96 |
| `39d6511` | const-width variance kernels | 120.3 | 123.4 | 92.1 |
| `75132ca` | Measurer: one padded view, `Dsp::prediction_variance` (one check per call) | 120.3 | 123.4 | 91.6 |
| `e2f5ba9` | bilinear taps as `a + mulhrs(b - a, f1 << 8)` (new `I16Lanes::mul_q15_round`) | 119.6 | 122.7 | 90.9 |
| `4528531` | const-width residual / add_residual | 118.6 | 121.5 | 89.8 |

Findings that corrected the earlier estimates:

- **Measure overhead (estimated 3M) gave 0.5M.** The ~150 instructions per
  call left are dispatch asserts, the kernel's own `covers` asserts, the
  indirect call and offset maths, not window construction.
  `Measurer::measure` self is still ~3.6M/frame on H.264 (25k calls).
- **The `memcpy` (estimated 2M) is mostly the H.264 backend, not ingest.**
  Biggest callers are `macroblock::residual_of`, `encode_block`,
  `Mv`/struct moves, `predict_inter` and `write_residual`: about 1.2M/frame.
  Frame-level copies (`extend_borders`, `read_frame`, `copy_from`, the
  analyser ingest) are only about 0.5M/frame together, so lever (2) was not
  done.
- **`pmaddubsw` for the first pass gains nothing at 16 wide** (also found by
  the H.264 agent). The Q15 multiply-high rewrite of *both* passes is what
  saved instructions (five ops to three per tap pair).
- **SATD tiles (2.7M) are all H.264 backend:**
  - Intra 4×4 choice (`intra4x4.rs`) ~1.8M;
  - partition SATD (`partition.rs`, `QuadrantCosts::satd_of`) ~1.3M;
  - Intra 16×16 mode choice ~0.7M.
  - Nothing in the engine or analysis calls SATD.
- **Analysis (~9.5M/frame on H.264) has no single hot spot:**
  - kernels: `sad_quads_8x8_row` 2.7M (pre-analysis, already tight: 2
    checks per call), `sad_grid_best_64x64` 1.5M + `keep_min` 0.3M,
    `sad_scan_16x16_even_rows` 1.2M, `moments_8x8_row` 0.7M,
    `downscale_2x` 0.2M;
  - the ~2.8M of "inlined" self cost is spread thinly over motion.rs, grid
    access and statistics, with no line above ~0.05M/frame.

### Next levers, measured basis
1. **Dispatch overhead per kernel call (~100–150 instructions).** Measured
   by the Measurer (25k calls/frame) and SATD (~20k calls). Options:
   - a per-block kernel bundle resolved once (function pointers fetched
     once per block), with the assertions done once per block instead of
     per call;
   - or batch APIs, e.g. measure 4 cross positions in one call (the sub-pel
     cross search always asks for 4).
2. **The sub-pel cross as one 4-position kernel:** shares the source loads
   and the first pass rows between positions with the same `fy`.
3. **Backend copies (~1.2M on H.264):** H.264 owner.

## Gotchas

- **`is_static` comes from pre-analysis against the previous *source* frame.** There is none on the first inter frame, so `pre` is `None` then.
- **`residual_variance`/`residual_stats` remove the mean.** A uniform brightness change has zero variance. Use `Variance::sse` when DC matters.

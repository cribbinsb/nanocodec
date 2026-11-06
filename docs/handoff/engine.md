# Shared engine (`crates/nc-encoder`) — handoff

Last updated 2026-11-06, at branch tip `89d325d`.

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
  - `residual_stats` is a per-block measurer.
- `backend.rs`: the `CodecBackend` trait. Distortions are in sample-domain squared error, `lambda()` is per bit.

## Findings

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

### Next levers (engine/analysis), estimated
1. **Measure overhead (~3M):** set up the reference window once per block
   and step offsets; avoid `region()` per call.
2. **`memcpy` (~2M):** ingest frames straight into the analyser's padded
   buffer (`next_frame_mut`/`analyze_written`) and avoid copying references.
3. **The sub-pixel first pass with `pmaddubsw` (x86) / `vmull_u8` (NEON)**
   on interleaved byte pairs (taps ≤112 fit i8, sum ≤32704 fits i16;
   bit-exact): about −70 instructions/call, ~1.4M/frame.
4. **The same const-width / up-front-check treatment** for the `residual`
   and `add_residual` kernels and the pixel kernels used by analysis.

## Gotchas

- **`is_static` comes from pre-analysis against the previous *source* frame.** There is none on the first inter frame, so `pre` is `None` then.
- **`residual_variance`/`residual_stats` remove the mean.** A uniform brightness change has zero variance. Use `Variance::sse` when DC matters.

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

## Gotchas

- **`is_static` comes from pre-analysis against the previous *source* frame.** There is none on the first inter frame, so `pre` is `None` then.
- **`residual_variance`/`residual_stats` remove the mean.** A uniform brightness change has zero variance. Use `Variance::sse` when DC matters.

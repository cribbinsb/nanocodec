# Rate control, AQ, frame planning and pre-analysis review (2026-12-01)

Triage of Gemini's review of the shared frame-level control and pre-analysis code
(`rc_analysis_review.md`, conversation `94cc5bac`): `nc-encoder` rate control, in-frame rate,
block AQ, temporal structure, partition planning, reuse, and `nc-analysis`. Every finding was
checked against `main` at `fbbaacdf4`. Verdicts:

- **real**: the code does what the finding says, on a reachable path; fixed with a
  regression test unless noted.
- **harden**: the arithmetic is as described but no shipped caller reaches it (stated why);
  made robust where it is free and stream-identical.
- **intended / not a bug**: the code is right, or the finding misreads it.

## 1. Correctness findings

> **Historical, removed 2026-12-03.** This section predates the one-path bundle and names what it deleted: source analysis and its switch (`analysis.recon_reference`, `ReferenceSource`, the kept source frames), row sampling (`analysis.frame_sample_rows`), even-row statistics (`analysis.preanalysis_rows`), the non-mean pyramid levels (`analysis.pyramid_downsample`), the search's own zero-vector SADs (`analysis.zero_sads_from_pre` is now the only behaviour) and the two-path scene fit. Every codec and preset now analyses against the reconstruction, whole frame, on 2x2-mean levels (docs/handoff/static-detect.md, "One path: built").

| # | Finding | Verdict | Evidence | Action |
|---|---|---|---|---|
| 1.1 | `InFrameRate::finish` keeps a discarded coding's history when the re-code is unwatched | **real** | `finish()` returned early on `coding == None` without clearing `finished`, so `commit()` installed the discarded first coding as `past[kind]` (a frame whose overflow re-code `watches()` refuses, or whose in-frame control is skipped). | `finish()` now always replaces `finished` (None for an unwatched or incomplete coding). Test `a_discarded_coding_is_not_kept_when_the_kept_one_is_unwatched`. Stream-changing (rare frames). |
| 1.2 | `PeriodLedger::plan` float boundary gives `left = 1` on a period's first frame | **real** | Summing `1/30` gives 4.999999999999992 at frame 150 and 9.999999999999975 at frame 300: simulated, 48 such frames in 20 000. On a 5 s ledger (no periodic key, or a key period not on the boundary) the period's first inter frame was planned as the last of the old one, its room cut to `MIN_ROOM`. | `TIME_EPSILON` (1e-9 s, as `rate_window.rs`) added before `rem_euclid`. Test `a_period_summed_from_frame_intervals_starts_whole`. Stream-changing (single-key and ledger runs). |
| 1.3a | `overflow_recode` NaN slope sends the frame to `max` | **harden** | `0/0` needs two codings of equal size at equal steps; the AV1 and VP9 AC tables, the QP curve and the AV2 steps (qindex 1 up) are strictly increasing (checked), so a second re-code always has a larger step. | The measured slope is dropped when NaN (the first-recode exponent is used). Test `a_second_recode_at_a_repeated_step_is_not_sent_to_the_largest_quantizer`. Identical on shipped tables. |
| 1.3b | negative `strict_room` re-codes a 0-bit frame | **harden / unreachable** | A coded frame always has header bits (`bits > 0`); a negative room with a real frame re-codes as intended (the room floor is the channel drain for inter frames). | None. |
| 1.4 | `reconfigure` leaves `debit_credit` in the old buffer's bits | **real** | Stored pre-multiplied by the initial capacity; `reconfigure` rescales the buffer but not it. Only mid-stream bitrate/buffer changes reach it. | Stored in buffers, multiplied at use (bitwise the same product). Test `debit_credit_follows_a_reconfigured_buffer`. Identical without reconfigure. |
| 1.5 | `feedback` reschedules a refined frame's key loan one frame long | **real (small)** | `reschedule_key_loan` divides the loan by `repay_frames - frames_since_key`; `feedback` called it before counting the frame, `record_loss_coded` after. The frame's own repayment is already taken, so the loan is the later frames': the post-increment count is right. Effect ~1/F on the repayment rate (F = 150-300). | Rescheduled after the count. Test `a_refined_frames_extra_is_repaid_by_the_frames_after_it`. Stream-changing (first-key refinement presets). |
| 1.6 | `QpCadence::cycle(0)` underflow | **unreachable** | `distance = index - last_key_index` is ≥ 1 for every inter frame (the first frame is always a key, `last_key_index` is set at each key); `cycle`, `role` and `span` document `distance >= 1`. | None. |
| 1.7a | `apply_first_key_mc_refine` never sets `bit_weight`/`total_weight` | **real** | After a `plan()` that exited early (no heuristic term, no reuse offset: most presets), `bit_weight` is empty or a past frame's and `total_weight` stale or 0. No panic (`offset_cells` is not read on that path; `block_weight` returns 0 on an empty grid), but the realised offset rate control reads back is wrong on the refinement frames. | Shared `finish_offsets` (rebuild `nonzero`, this frame's weight for every offset cell) used by all three `apply_*`; the refinement sets the frame's total weight. Test `offsets_added_after_an_empty_plan_carry_this_frames_weights`. Stream-changing. |
| 1.7b | `apply_base_mc_concentration` / `apply_periodic_key_aq` keep stale weights | **real** | They wrote `bit_weight[i]` only where it was 0, so cells weighted on an earlier frame (reuse cells, an earlier heuristic plan) kept that frame's weight. Reached on HEVC/VVC/VP9 rungs with `rate.base_mc_aq_qp` / `rate.key_aq_qp`. | Same `finish_offsets`. Same test. Stream-changing. |
| 1.7c | `apply_first_key_mc_refine` skips the `offset_step` rounding | **real, not fixed** | True, and on VP9 (8 segments) the continuous refinement offsets exceed the segment budget. But rounding the zero-centred deltas breaks their centring (cells off the refinement round `-mean` to 0 or a whole step), which the frame shift (`apply_first_key_mc_frame_shift`) relies on. Needs a design: round the final per-cell offsets and derive the shift from the rounded mean. | Follow-up (VP9 refinement-frame screen). |
| 1.7d | `reuse_only()` omits `propagation.is_none()` | **intended in effect** | With layer propagation the heuristic path computes the total weight; the encoder then overwrites it with the complexity pass's `hint.temporal`/`spatial`, the same sum (`1 + sqrt(activity)` per cell) in f64 instead of f32. Harmless; the name is the only problem. | None (noted). |
| 1.7e | `plan_reuse_only` re-pools a square whose offsets cancel, duplicating `nonzero` | **real (minor)** | A held (+) and a refined (−) cell in one square average to 0; the next reuse cell of the square re-pooled it and pushed its cells again; `active` became true with all-zero offsets. | A zero-mean square is skipped. Test `a_reuse_square_whose_offsets_cancel_carries_none`. Stream-changing only where such squares occur. |
| 1.8 | `TemporalStructure::observe` damps a signal absent from the first observation | **real** | One `seen` flag started every average; a signal missing on the first observed frame (`compensable` at distance > 1, after a held frame 1) then started at 0 and reached its value only at 10 %/frame. Only adaptive structures read it. | Each signal is its own running average (`Average`), started by its first value. Test `a_signal_missing_from_the_first_frame_starts_at_its_first_value`. Identical when every signal is present from the first frame. |
| 1.9 | `unless_zeroed_out` + `or_shape` compare shapes against the unbiased leaf cost | **real** | A leaf that won and is planned as its quadrants arrives at `or_shape` as `Split`, so the shapes skipped the `rect_against_leaf` gate and competed against the leaf's raw cost instead of `bias * cost / 1000`. AV1 and VVC (rectangular leaves, 64x64 nodes above the full-spectrum size). | `or_shape` takes the winner (`Winner::Leaf(cost)` / `Winner::Split`) explicitly. Test `a_zeroed_out_leaf_stays_the_rival_of_its_shapes`. Stream-changing on AV1/VVC. |
| 1.10 | `NoiseStats::blend` weights the old bins by 1 instead of `1 - weight` | **real** | The bin count decays by `1 - weight` but the strengths were averaged with the undecayed count: at weight 1 the old and new bins averaged 50/50. AV1 film grain only, off in every shipped preset. | Both sides weighted as the counts. Test `a_bin_blended_at_full_weight_takes_the_new_strength`. Identical on presets. |
| 1.11 | `NoiseStats::model` fails for lag 0 | **real** | `solve` of the empty system returned `None` (`scale <= 0`), so `av1.grain_lag 0` produced no grain model at all. | `solve` returns the empty solution for `n == 0`. Test `lag_zero_fits_a_model_without_neighbours`. Identical on presets. |
| 1.12 | HME seeds are not clamped: `i16` overflow and a collapsed window | **real (collapse) / unreachable (overflow)** | A seed rescaled to a longer distance (`hme_from_seed`, H.264 Faster/Veryfast non-base frames) or from a lower spatial layer can pass the HME reach (128): a centre past `FINE_LIMIT` (132) clamps every window position onto the limit. Overflow needs a centre near ±32 760, past any rescaled HME vector. | Seeds held within `HME_REACH` (the HME's own range). Test `an_hme_seed_past_the_search_reach_is_held_within_it` (`nc-analysis/tests/synthetic.rs`). Stream-changing where seeds pass 128. |
| 1.13 | `ZeroSads::PreAnalysis` per-pixel SAD of partial edge SBs divided by 4096 | **real** | The pre-analysis sum covers only visible 8x8 blocks (720p bottom row: 16 of 64 rows), but was divided by the full SB, so edge SBs read up to 4x (corner 64x) stiller than the measured path. Veryfast/Faster rungs (`analysis.zero_sads_from_pre`). | Divided by the visible pixels. Test `zero_sads_from_pre_analysis_are_per_visible_pixel_at_the_edge`. Stream-changing on those rungs. |
| 1.14 | `GateCell::Noise` disagrees with `all_static()` at a zero gate | **real (edge)** | With the Noise cell the worst moving cell of an all-static SB is 0, so it is still unless `static_per_pixel` is 0 (a learned/linear gate shift scaled to 0), where the doc's "an SB with no moving block is static" failed. | `all_static()` now applies to every cell, evaluated only when the SAD test fails (for the other cells it was computed on every gated SB: an exact saving). Identical except at a zero gate. |
| 1.15a | `DistanceRatio::scale` `i32` overflow | **harden** | Needs a distance ≥ 65 536 frames. | `i64` arithmetic. Test `a_ratio_far_past_any_distance_saturates_without_overflow`. Identical. |
| 1.15b | `SlotMask` shift unchecked | **unreachable** | Every caller passes a slot below `MAX_REFERENCE_SLOTS`. | `debug_assert!`. |
| 1.16a | `Analyzer::resize` keeps the old-resolution `last.pre`/`last.still` | **real (one use)** | `last.pre` is read only by the repeat test, whose length check passed for a same-area resize (1280x720 → 720x1280). `self.still` is rebuilt. | `repeats` compares the grid shape. Test `a_picture_resized_to_the_same_area_does_not_repeat`. Identical without resizes. |
| 1.17 | Boundary/empty-grid panics (`StatRows::Even` 16-row strips, `dilate` cols 0, `first_frame` empty, `update` lengths, grain `i32` at width 8192) | **unreachable**, grain **harden** | The analyzer's border is 64 samples; pictures are never empty; `update`'s grids come from the same frame. The grain row dot reaches `512² · 8192 = 2³¹` only with every sample at the clamp. | `NOISE_CLAMP` 511 (grain off in presets). Others: none. |
| 1.18 | (spatial review agent) `set_rate_control` after `set_frame_rate` builds controllers at the configured rate | **real** | Controllers created later (single-layer `set_layer_rate_control`, spatial `set_spatial_rate_control` and its combined buffer), the pre-key window and the key-interval feature read `config.frame_rate`, which `set_frame_rate` never changes; only controllers already running were told the new rate. | The encoder keeps the nominal rate in force (`nominal_rate`, set by `set_frame_rate`) and every later controller and rate-derived window reads it. Test `rate_control_started_after_a_frame_rate_change_runs_at_the_new_rate`. Identical without a rate change. |

## 2. Structural inefficiencies

| # | Finding | Verdict | Action |
|---|---|---|---|
| 2.1 | `ReuseTerm::observe_inter` tracks every held cell every frame | **not exact** | `track()` is not a no-op on held cells: it resets moved cells' history, updates `restore`/`attempt` (`follow`) and the flags (`refresh`). Filtering them out changes streams. Follow-up: a stream-changing speed candidate (screen). The unsorted `offset_cells` only splits row runs; correct. |
| 2.2 | Two `Vec`s per SB in `gate_evidence` | **exact** | Done: a fold over the candidates (bitwise the same means). |
| 2.3 | Duplicate binomial blur in `grain.rs` | exact, grain off | Follow-up (no shipped preset runs it). |
| 2.4 | Per-frame scratch `Vec`s (rate control, in-frame rate, AQ, quality cap, pre-analysis, global, still, noise) | exact, small | Follow-up: a handful of allocations per frame, each well under 0.1 % of an encode; worth doing only with the refactors below. |

## 3. Cleanups

| # | Finding | Action |
|---|---|---|
| 3.1 | `RateController` has ~100 fields | Follow-up: group the first-key/start-up refinement state (`first_key_*`, `startup_*`, `last_refine_*`) as `KeyCaps`/`KeySchedule` are. |
| 3.2 | Triplicated MC-concentration scoring in `aq.rs` | Partly: the three `apply_*` share `finish_offsets` and `coded_offset`. Follow-up: one scoring helper for the `sigma`/`mae`/`good` weight and the pool-and-centre step. |
| 3.3 | `inter_budget().max(inter_budget() * 0.25)` is a no-op | Removed (`inter_budget() > 0`). |
| 3.4 | Two `median`s with different even-length rules; `mean_variance` on an empty grid | Not changed: the grids are never empty and each median's rule is the one its caller was tuned with. |
| 3.5 | Misplaced or stale doc comments | Fixed: `native_offset`, `noise_quarters_disagree`, `set_picture_size`, `set_frame_interval`, `KeySchedule`/`KeyCaps`, `hme`/`hme_or_seed`, HME level 1, `lib.rs` (the 64x64 field); the two `impl MotionAnalysis` blocks merged. |

## Free check of the stream-changing bundle

> **Historical, removed 2026-12-03.** This section predates the one-path bundle and names what it deleted: source analysis and its switch (`analysis.recon_reference`, `ReferenceSource`, the kept source frames), row sampling (`analysis.frame_sample_rows`), even-row statistics (`analysis.preanalysis_rows`), the non-mean pyramid levels (`analysis.pyramid_downsample`), the search's own zero-vector SADs (`analysis.zero_sads_from_pre` is now the only behaviour) and the two-path scene fit. Every codec and preset now analyses against the reconstruction, whole frame, on 2x2-mean levels (docs/handoff/static-detect.md, "One path: built").

**Landed:** the exact part as `7c7746051` (preset_identity: 387/387 streams identical). The
stream-changing bundle (1.1, 1.2, 1.5, 1.7a/b/e, 1.8, 1.9, 1.12, 1.13) changes 157 of 387
preset_identity streams: every codec, nearly every rung in CBR (first-key refinement and
ledger paths), and at fixed QP only AV1 Veryfast, H.264 Veryfast and HEVC Faster (the
`analysis.zero_sads_from_pre` rungs). `static_recovery` passes (13/13).

**Free check** (build box, `nceval.screen --local --no-staged --gate off`, the benchmark's CBR
ladder, J_real; candidate = the bundle on `e6cb9d12a`'s sources, anchor = that base build;
20 TRAIN/VAL natural clips of the main set, 150 frames; 18 scored, `bodycam_airport` and
`bodycam_bc1` gave no BD in either build). Fixed clips: a regression check, not adoption
evidence.

| rung | J_real | J-full | J-low | worst-1 % Y | screen verdict |
|---|---|---|---|---|---|
| AV1 medium | +0.0 % | -0.0 % | +0.1 % | -0.0 % | neutral (WORSE by sign) |
| AV1 veryfast | +0.1 % | +0.1 % | +0.0 % | +0.0 % | neutral |
| HEVC medium | +0.1 % | +0.1 % | +0.2 % | +1.0 % (bodycam class +2.5 %) | neutral |
| HEVC faster | -0.1 % | -0.1 % | -0.1 % | -0.5 % | BETTER |
| VP9 slower | +0.2 % | +0.2 % | +0.3 % | +0.2 % | neutral |

No rung moves by more than 0.2 % J and no guard trips: no clear regression, so the
correctness fixes land (brief: report first only on a clear regression).

**Whole-clip single-key windows** (300 frames, one key: the main-set clips are 240-300 frames;
the screen takes main-set clips only, so the brief's 600-frame window was not run): six clips
(static_meva_hospital, static_london_bus, pan_jaad_0117, crowd_mot17_09, bodycam_airport,
lowlight_city_night; five scored). AV1 medium J_real +0.1 %, HEVC medium J_real +0.1 %
(HEVC: crowd -0.9 %, lowlight +1.5 % J-full); no guard tripped.

**Instructions** (callgrind on the build box, crowd_mot17_09 720p, 60 frames, CBR 800 kbps):
AV1 medium +0.11 %, AV1 veryfast +0.11 %, HEVC medium -0.10 %, HEVC faster +0.08 %, all
from the streams changing (no fix adds per-block work).

## Follow-ups

- 1.7c: VP9 refinement offsets on the segment grid (round the final offsets, derive the
  frame shift from the rounded mean); needs a VP9 screen.
- 2.1: skip held cells in `ReuseTerm::observe_inter` (stream-changing speed candidate).
- 2.3/2.4: grain blur reuse and per-frame scratch buffers (small, with the refactors below).
- 3.1/3.2: group the first-key refinement state of `RateController`; one MC-confidence
  scoring helper for the three `BlockAq::apply_*` terms.
- A sized screen of the bundle if the coordinator wants the front verdict (not run: budget).

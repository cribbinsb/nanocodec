# Engine code review triage, 2026-12-01

Gemini's review of the shared engine (`crates/nc-encoder`, written against
main d1d67e393 / 19a1aaae9) checked finding by finding against the code. Each
row: verdict, the evidence (code read; "test" names the regression test added),
and what was done. "Latent" means real code but unreachable with every shipped
preset and codec (the parameter is never set, or no caller passes the value);
those are fixed when the fix is free and stream-identical.

Verdicts: **bug** (reachable, fixed), **latent** (fixed, no stream changes),
**intended** (kept, comment corrected where it misled), **not reachable**
(no change, or hardening only).

## Section 1: bugs

| # | Finding | Verdict | Evidence | Done |
|---|---|---|---|---|
| 1.1 | Node-trial undo misses `in_frame_offsets`, `noise_skipped_area`, `rd_leaf_tally` | bug | `EngineMark` / `EngineKept` held five of the eight trial-mutated fields. A discarded candidate's leaves stayed in the in-frame realised offset, in the noise-skip share rate control observes (`observe_noise_skip`, could pass 1.0) and in the merge-skipped tally (`rd_split_merge_skipped` pruned leaf/shape after an all-skip split that a losing child leaf had "coded"). The noise share and the skip tally also feed the threshold controller's evidence. | One structural fix: `engine_trial.rs` holds every trial-mutated engine field; mark/keep/restore/undo each destructure the mark or kept state in full, so a new field does not compile until all four handle it. Tests `an_undone_trial_leaves_no_record`, `a_kept_candidate_is_put_back_whole`. |
| 1.2 | In-frame wind-back rolls back only the offsets | bug | `code_picture`'s `Verdict::WindBack` truncated `block_offsets` / `in_frame_offsets` only: the reuse term kept the first coding's blocks, evidence and the noise-skipped area counted the superblock twice, the label dump recorded it twice. | The wind-back takes an `EngineMark` and calls `undo_engine` (same code as the node trials; the label dump's superblock record is in the mark). |
| 1.3 | `noise_skipped_area` and the depth map's current frame leak across codings | bug | `noise_skipped_area` was cleared only after the frame's last coding; `DepthContext::commit` swaps the maps without clearing, so unsearched cells (picture-edge superblocks) read the frame before last, and a re-code read the discarded coding's leaves. | `begin_coding` clears both for every coding that does not replay (a replay keeps them, as it keeps the evidence). |
| 1.4 (landed 414d35564) | `set_resolution` / `set_coded_resolution` drop state | bug | `set_resolution` rebuilt from `self.config`, whose `temporal_layers` is the configured count: a preset's `layers.count = 3` (AV1/H.264/AV2 faster rungs) read as caller layers and made `set_intra_refresh` refuse adaptive layers; it also took the rate controller before the fallible refresh call, dropped `key_clock` (caller-scheduled keys, nominal rate) and `packet_loss_rate`, and sized the controller by the visible, not coded-picture, size. `set_coded_resolution` rebuilt the reuse term without `persist.reuse_keys` (default 2 silently became 1) and cloned the switch picture before the analyzer's fallible resize. | Encoder keeps `caller_temporal_layers`; the refresh check runs before anything moves; key clock and loss rate carried; `set_picture_size(next.layer.width * height)`; `ReuseTerm::restarted` keeps all settings; switch picture after the resize. The analyzer resize itself can fail only where the padding and scaler checks above it already did. |
| 1.5 | `trim_levels` whole-block rule: CSF weight, early `break`, `fill` | latent / intended / not reachable | The block rule summed unweighted distortion while the other two rules weigh it (`quant.rd_trim_csf` is 0 in every preset). The early `break` keeps a block whose leading levels pay for their bits: a heuristic, but its comment claimed a bound. Every caller passes exactly one block's levels, so `fill` zeroes only the block. | Weight added (test `block_rule_weighs_distortion_by_the_csf_tilt`); comment states the heuristic; `fill` kept with the contract stated. `abs()` → `unsigned_abs()`. |
| 1.6 | `price_close` drops priced candidates on a later `None`; `cheapest` lets NaN win | bug (rare) / not reachable | HEVC/H.264/VP9 return `None` for intra when their screened prediction is not the block's: the stage then returned the ranking winner, discarding a priced skip. NaN costs do not occur. | `None` on the winner still returns it; `None` on an alternative leaves that one out. `cheapest` never takes a NaN. Tests `an_unpriced_alternative_leaves_the_priced_ones_compared`, `a_cost_that_is_not_a_number_never_wins`. |
| 1.7 | Secondary-reference refinement cost differs from its ranking; debug assert | bug / not reachable | The refined second-reference vector was costed by `n_variance` (no `decision.rank_dc_weight`, which H.264 sets to 1) against candidates ranked by `ranking_distortion`, with a whole-sample energy for a sub-sample vector. The `debug_assert` path needs a refresh window with a second reference, which refresh suspends. | Refined vector costed with the ranking's terms (`exact_stats_and_energy`); `measure_with_energy` returns forbidden stats before its assert. |
| 1.8 | `walk_winner` prices a cheap start at the new-vector rate | latent | `decision.new_rate_scale` is 1 in every preset. | The start's rate is passed as the ranking priced it. |
| 1.9 | `predict_into` measures energy on all rows under row subsampling | latent | `decision.psy_strength` is 0 everywhere. | Same rule as `measure_with_energy`. |
| 1.10 | Beam sort unstable vs `quantize_single`'s tie order | bug (exact ties only) | `sort_unstable_by` orders equal-cost extensions arbitrarily; the single-survivor path documents the beam's order. | `sort_by` (stable; extension lists fit its stack buffer). |
| 1.11 | `random_inter_leaf` and 128x128 leaves | not reachable | The random-decision test helper; every backend's superblock is at most 64 (VVC `ctu_size` 32 or 64), so `count ≤ 64`. Guarding by `wants_sub_block_motion` would change the syntax-stress draws. | None. |
| 1.12 | `override_opens_leaf` reads the base planner parameters | latent | `planner.split_override` is set nowhere. | `leaf_split_override` holds the superblock's (frame, light class) override; the planner reads the same value. |
| 1.13 | `node_features` divides by an unguarded λ | not reachable | λ is positive for every quantizer. | Guarded as `stop_features` is. |
| 1.14 | `IntraCut::survivors` can return empty | not reachable | Stage-0 costs are nonnegative. | Band cut keeps at least the best (test `survivors_keep_the_best_below_zero`). |
| 1.15 | Coarse-to-fine angle search ignores `max_delta`; `w - 1` | not reachable | Both callers pass 3; blocks are never 0 wide. | Deltas filtered by `max_delta` (below ±2 the search is exhaustive); `saturating_sub`. Test `coarse_to_fine_stays_within_the_largest_delta`. |
| 1.16 | The non-cached exact ranking omits `allows` and `GATHER` | not reachable | Only VP9 took that path; VP9 has no refresh window, and the band is `None` without `GATHER`. | The copy is removed: VP9 ranks through `rank_cached_exact` with the psy term off (Section 3). |
| 1.17 | `ensure_winner` breaks the finalists' order | bug | Pruned candidates enter by `d · bias`, below their cost, so a full list can evict the winner; it was re-added last though cheapest. The exact re-ranking always evaluates index 0 and prunes the others by score. | `sift_up` after the insert (test `an_added_winner_keeps_the_finalists_sorted`). |
| 1.18 | `symbol_cost` unchecked subtraction; `abs()` on `i32::MIN` | not reachable | CDFs are monotone by construction (a debug build panics on a broken one, which is the wanted outcome); levels are far inside `i32`. | `unsigned_abs()` (free); subtraction kept. |
| 1.19 | Undo journal checks address only | not reachable | One journaled context per codec (AV1). | `check_context` also checks the size; `start` asserts 32-bit offsets. Test `a_part_at_the_context_address_is_not_the_context`. |
| 1.20 | Repeat frames keep the first-key refinement flag | bug (rare) | The repeat branch skipped `set_first_key_refine`: a repeat frame right after AV1's refinement frame coded its declined leaves with the refinement's tools. | Cleared on repeat frames. |

## Section 2: inefficiencies (exact)

| # | Finding | Done |
|---|---|---|
| 2.1 | Per-node `EngineKept` vectors | Pool of finished nodes' buffers (`take_kept` / `return_kept`). |
| 2.2 | `COST_Q9` 15x128 table | One 128-entry row plus whole bits (checked exact for every (shift, index); the existing test covers every probability); masked index. |
| 2.3 | Energy measured when unused | Prediction energy is already off without the psy term (every preset). `Finish::decide` now reads the source energy only for an open intra gate with `final_intra_energy_ratio` on. |
| 2.4 | Trellis double zero-fill | Measured and kept: dropping the entry fill for a store per zero-only position cost HEVC +5 M instructions (callgrind, 20 f 720p: the fill is one `memset`, the stores one per position). |
| 2.5 | Intra ranking allocations | `rank_intra` sized up front, `keep 1` takes the first minimum without sorting. `shortlist_intra`'s `Vec`s: follow-up (API of AV1/AV2). |
| 2.6 | Duplicate measurements on the final stage | Source energy as 2.3. The skip vector's re-measure without the planner's statistics: follow-up. |
| 2.7 | `log2` per level | Skipped for magnitude 1. |
| 2.8 | `RateParams` parsed 8x; loop invariants | Parsed once in `Encoder::new`; `splittable`, `shapes`, `row_watch` and the sample step hoisted out of the superblock loop. |
| 2.9 | `Encoder<B>` monomorphised 6x | Follow-up (large refactor). |
| 2.10 | `source_variance` against a zero block | `ac_energy` (one-input kernel, same value), the 4 KiB zero block removed. |

## Section 3: cleanups

| # | Finding | Done |
|---|---|---|
| 3.1 | `CodecBackend` 131 items | Follow-up. |
| 3.2 | Duplicated ranking loop | Removed (1.16). |
| 3.2 | `refine_subpel` / `refine_subpel_finalists` | One walk (`walk_subpel`) with a sink: nothing, or the finalists. |
| 3.2 | `select_survivors` / `select_forward` | One `keep_cheapest`, each supplying its state extension. |
| 3.2 | `pictures!` macro | `FramePictures::reborrow`; the other ~16 literal re-borrows in `encoder.rs`: follow-up. |
| 3.2 | Tail-SATD check twice, magic 0.75 | `parts_lose`, `TAIL_SATD_MIN_SPENT`. |
| 3.3 | 450-line functions | Follow-up. |
| 3.4 | Doc slips, unused exports | `holds` doc moved, "mode mode" fixed; `LEVEL_ONE_BITS`, `ZERO_BITS`, `EMPTY_BITS`, `ZERO_CANDIDATE_MAX_LEVEL` private. |

## Counts

20 Section 1 findings: 9 bugs fixed (1.1, 1.2, 1.3, 1.4, 1.6, 1.7, 1.10, 1.17,
1.20), 4 latent fixed (1.5 weight, 1.8, 1.9, 1.12), 1 intended heuristic
(1.5 early break, comment fixed), 6 not reachable (1.11, 1.13, 1.14, 1.15, 1.16,
1.18; 1.19 hardened as well).

## Measurements

See the commit messages for preset_identity and the free quality check.

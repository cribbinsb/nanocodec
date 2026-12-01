# HEVC, VVC and nc-common review triage (2026-12-01)

Triage of Gemini's code review of `crates/nc-hevc`, `crates/nc-vvc` and
`crates/nc-common` (review file `nc_hevc_vvc_common_review.md`, 2026-11-30).
Each finding is a **real bug**, **intended** (the code is right or the cost is
deliberate), **unreachable** (right in principle, but no stream or caller gets
there), or **false positive** (the claim is wrong). Evidence is a regression
test, a spec citation or a read of the code; "exact" means streams are
identical on every HEVC/VVC preset (`tools/dev/preset_identity.py`).

## Part A: nc-hevc

| # | finding | verdict | evidence | action |
|---|---|---|---|---|
| A1#1 | `inter_fallback` passes stride `n`, height `block.size()` | real bug | `PlaneView::new(data, stride, width, height)`; the CU prediction's rows are `block.size()` apart (as `inter_tree.rs` reads it). Only 64x64 CUs (n = 32) read wrong rows | fixed: `(block.size(), n, n)`; the only stream-changing fix (below) |
| A1#2 | stale `l1_amvp` cache across rollbacks | real bug, unreachable in shipped presets | the cache key ignores the neighbours; B slices need `decision.bi_pair` (default 0, set by no shipped preset) | fixed: dropped in `record_cu` and `restore_coded`; test `l1_amvp_cache_drops_on_grid_changes`; exact |
| A1#3 | AMVP scaled-B derivation (§8.5.3.2.7) wrong in encoder and decoder | false positive | step 7 of §8.5.3.2.7 re-derives B from B0..B2 with only the `LongTermRefPic` match, not excluding a neighbour that names the target (HM `xAddMVPCandWithScaling` likewise returns the first such neighbour, scaling only short-term pairs and taking long-term vectors as they are). Our two copies follow it. Reached by shipped presets through multi-reference P slices (`refs.second = 2`: HEVC slower, veryslow), which landing conformance decodes with HM and ffmpeg on every landing; the decoder's B-slice AMVP passes the 147-stream HEVC conformance suite against HM | none |
| A1#4 | encoder chroma deblock clips `qPi` to 0..57 | real bug, unreachable in shipped presets | §8.7.2.5.5 maps `qPi = qPL + cQpPicOffset` through Table 8-10 unclipped (the decoder does). Differs only for `qPi > 57` with a negative `tc_offset_div2` (below 0 tC is 0 either way) | fixed: `Strength::chroma_tc`; test `chroma_tc_does_not_clip_qpi`; exact |
| A1#5a | later slice segment's PPS not checked against the picture's | real bug (malformed input) | a later segment naming another PPS was parsed and addressed by that geometry, then indexed `rs_to_ts` of the picture's (out of bounds) | fixed: refused (§7.4.7.1) |
| A1#5b | `slice_index as u16` wraps at 65,536 | real bug (malformed input) | slice numbers alias, so availability admits another slice's blocks | fixed: `u16::try_from`, refused |
| A1#5c | reference geometry not checked across SPS changes | real bug (malformed input) | an SPS changes only at an IRAP that empties the DPB; a stream activating another size without one gave MC and TMVP references of another size | fixed: every reference must match the picture's size, chroma format and depths |
| A1#5d | `remaining_limited` overflow (persistent Rice + extended precision) | real bug (malformed input) | a prefix one short of the longest with an all-ones suffix exceeds 2^32 (debug panic) | fixed: computed in `u64`, refused; test `oversized_limited_remainder_is_malformed` |
| A1#5e | `cu_qp_delta_abs` prefix + EG0 suffix overflow | real bug (malformed input) | 5 + an EG0 value near 2^32 overflowed `u32` | fixed: `checked_add` |
| A1#5f | `pps.init_qp + slice_qp_delta`, `26 + init_qp_minus26` overflow | real bug (malformed input) | `read_se` reaches `i32::MAX` | fixed: `saturating_add` before the range checks; test `init_qp_is_bounded_before_arithmetic` |
| A1#5g | `PictureState::new` keeps last picture's `slice` numbers | false positive as stated | slice 1 always starts at CTB 0 (`first_slice_segment_in_pic_flag`), so its stale blocks are always overwritten before availability reads them. After a segment that failed mid-way, a later segment can read the previous picture's block data: bounded (no panic), only for an already corrupt picture | none |
| A2#1 | `Dsp::new()` 3x per frame in deblock / SAO | real (exact speed-up) | dispatch table rebuilt per call | fixed: the backend's `Dsp` passed in |
| A2#2 | per-frame / per-CU allocations | intended for the per-frame ones (a few small `Vec`s a frame, unmeasurable); key-frame ranking fixed | key CU ranking now reuses its buffer and sorts in place (stable sort: same order); decoder `exempt` / `Saved` run only for PCM / transquant-bypass blocks, which our streams never code | ranking: exact; rest none |
| A2#3 | orphaned `LevelStore` entries after rejected TU split / NxN trials | real (memory only) | rejected units' levels stayed in the store to the end of the picture, referenced by nothing | fixed: truncated to the trial's mark; exact |
| A3a | `num_long_term_pics` written only for `Explicit` | intended | no SPS we write sets `long_term_ref_pics_present_flag` without the explicit set | none |
| A3b | `begin_frame` keeps `still_skipped`, `key_luma_ranking` | real (latent) | per-CU hand-offs; a stale `still_skipped` would disable CU trials in the next picture | fixed: cleared per picture; exact |
| A3c | duplicated mvpred/deblock encoder vs decoder; `backend.rs` size | follow-up | sharing the AMVP / deblock derivations between encoder and decoder is a refactor | follow-up |

## Part B: nc-vvc

Fixed in 3d25ed1e7, d69fb3770, f65cd8f7c, 5df75f4f3 and 7c1e75f6f (VVC preset identity: 54/54
streams identical; landing conformance VVdeC + ffmpeg + ours green at 7c1e75f6f).

| # | finding | verdict | evidence | action |
|---|---|---|---|---|
| B1#1 | rectangular MTT leaf reaches the intra screen | real bug, unreachable in shipped presets (`vvc.mtt` 0, `cu_price_screen_ratio` 0 everywhere) | `cu_pricing` calls `final_intra_screen` without the square check `final_stage.rs` applies; test `cu_pricing_screens_rectangular_leaves_without_panicking` panicked before | fixed (f65cd8f7c): the VVC screen declines non-square CUs. The engine-side square check in `cu_pricing` is left to the nc-encoder owners |
| B1#2 | long-term POC LSB wrap / self-reference | real bug, unreachable in shipped presets (needs `--ltr-interval` without acknowledgements, 2+ layers, 256+ frames) | reproduced: debug panic "RPL0 entries in POC order" at base picture 256, L1T2 | fixed (d69fb3770): a long-term picture a full LSB cycle old leaves the list; test `an_unacknowledged_long_term_reference_is_replaced_at_the_lsb_cycle` |
| B1#3 | decoder rejects level -32768 | real bug | H.266 §7.4.11.11 allows -32768..32767; test `levels_span_coeff_min_to_coeff_max` failed before | fixed (3d25ed1e7): +32768 refused only once the sign is known |
| B1#4 | stale decoder state across SPS / profile changes | real for `retained` (malformed streams; a valid IDR clears it) and `alf_banks` on the profile switch; `reference_border_ready` harmless (every new reference resets it) | code read; test `a_new_sequence_size_releases_retained_long_term_pictures` | fixed (d69fb3770): one `release_references()` helper; ALF banks cleared |
| B1#5 | `repeat_block`, `final_screen.block` not cleared | unreachable (the engine codes an accepted static skip at once and prices a screen immediately) | encoder flow read | cleared in `begin_frame` as a precaution (f65cd8f7c) |
| B2#1 | zeroed `Vec` per repeat / noise-skip CU | real (exact speed-up) | an empty level list is an all-zero unit to every reader | fixed (5df75f4f3) |
| B2#2 | ALF redundant `FilterPlan`, unused weights, temporaries | real, minor (once a picture) | | `FilterPlan` only with fixed sets, weights only without exact changes (5df75f4f3); the `fixed` vec and `classify_sums` / `exact_changes` temporaries: follow-up |
| B2#3 | dep_quant `Vec` per TU | real, off in every preset | | follow-up (a scratch buffer through `quantize_into`) |
| B2#3 | ISP allocations | real where presets enable ISP | | follow-up (`reconstruct_isp` on `predict_into`) |
| B2#3 | affine `amvp_list` `Vec`, lists recomputed | real | | fixed `[Model; 2]` (5df75f4f3); list caching: follow-up |
| B2#3 | `MotionGrid::ref_indices` copies | plausible, unmeasured | | follow-up |
| B3 | stale comments; `backend.rs` size | real | | comments fixed (5df75f4f3, 7c1e75f6f); split: follow-up |

## Part C: nc-common

| # | finding | verdict | evidence | action |
|---|---|---|---|---|
| C1 | `read_uvlc` stops at the 32nd zero | real bug | AV1 §4.10.3 reads every leading zero and the one before returning 2^32 - 1; the old unit test asserted the wrong behaviour (32 zero bits alone) | fixed; test `uvlc_sentinel_consumes_its_zeros_and_one`. Our encoders never write it (AV1 timing, AV2 headers use small values) |
| C2 | `set_size_in_storage` rounds odd chroma down | real bug | `chroma_size` rounds up, as allocated; dropping an `ExtendedPicture` of an odd-sized picture shrank its chroma planes | fixed; test `extension_restores_odd_chroma_sizes`; 720p and other even sizes unaffected |
| C3 | `se_code_num(i32::MIN)` overflows `u32` | real bug (no caller passes it) | codeNum 2^32 | fixed: codeNum in `u64` for writer and reader; test `signed_exp_golomb_extremes_round_trip` |
| C4 | `fill_rect` underflows when `col >= cols` | real bug (no caller passes it) | `save_rect` / `restore_rect` already saturate | fixed; test `fill_right_of_the_grid_is_empty` |

## Stream changes and checks

Commits: nc-common 4d90d2655, HEVC decoder 556bdcc3c, HEVC encoder exact cbf9cbdce (HEVC
preset identity 54/54 identical to fbbaacdf4), the A1#1 fix in its own commit; VVC as listed above.

The A1#1 fix is the only stream change of this review: HEVC preset identity 6 of 54 streams
differ (medium, fast, slow, veryslow; veryfast, faster and slower identical). Free window check
(`nanocodec-window` job, not kept: 20 dev-pool clips, one per family across all seven content
classes, 150 frames, 4 CBR rates at 0.01-0.08 bpp capped at half the source rate, base and
candidate paired on the build box, PSNR-YUV 6:1:1 from `--sse-log`):

| rung | clips | PSNR-YUV BD mean | median | range | points identical |
|---|---|---|---|---|---|
| medium | 18 | +0.003 % | 0.000 % | -0.08 .. +0.12 | 102 of 160 points over both rungs |
| veryslow | 18 | -0.04 % | 0.000 % | -0.41 .. +0.01 | |

Two clips per rung have non-monotone curves at these rates and are left out. CPU: the fix does the
same work at another stride; the box's paired CPU-seconds (+2.7 % medium, -9.6 % veryslow) are
contention noise (the VM exposes no instruction counter). A correctness fix with no regression:
landed without a paid screen.

## Follow-ups

- Share the AMVP and deblocking derivations between the HEVC encoder and decoder (A3c); split
  HEVC `backend.rs` and VVC `backend.rs`.
- VVC: `apply_decided`'s `fixed` vec and the `classify_sums` / `exact_changes` temporaries in
  ALF; dep_quant's per-TU `Vec` (off in every preset); ISP reconstruction on `predict_into`;
  caching affine merge/AMVP lists; `MotionGrid::ref_indices` copies.
- nc-encoder (other owners): the square check before `final_intra_screen` in `cu_pricing`
  (VVC now declines non-square CUs itself).
- A2#1 carried over: no other codec builds a `Dsp` per frame outside tests.

# Review of crates/nc-av2 and crates/nc-dsp (2026-12-01)

Triage of Gemini's review (`nc_av2_dsp_review.md`, 2026-12-01) of `crates/nc-av2` and
`crates/nc-dsp`. Each finding was checked against `main` at e6cb9d12a; line numbers in the
review had drifted. Verdicts: **real** (a defect, fixed or queued), **intended** (works as
designed; the reason is given), **unreachable** (the defect exists in the code but no caller
can reach it; cleaned up where cheap).

## Part B: nc-dsp

| # | Finding | Verdict | Evidence | Action |
|---|---|---|---|---|
| B1.1 | Unchecked `(h - 1) * stride + w` before unsafe kernels | real (soundness) | About 40 checks in safe entry points and kernel preambles computed the footprint in plain arithmetic, which wraps in release builds: a stride `s` with `(h - 1) * s` wrapping to a small value passed the length test with a short slice, and the kernel then read or wrote outside it. Examples: `Dsp::av1_forward`, `Dsp::h264_forward_4x4`, `check_h264_window` (`H264Predictor::predict`), `av1_predict_compound`, `warp_compound`, the u16 AV1/VP9 MC preambles, the VP9 high-depth inverse, AV2 `itx::Block::new`. `PlaneView::new` was already checked (`nc_common::view::checked_required_len`). Not reachable from our codecs (strides come from planes), but the API is safe `pub fn`. | Landed 36041279a: new module `nc_dsp::bounds` (`rect_end`, `holds_rect`, `covers_rect`, `span_within`) is the one footprint check; the three earlier private copies (`block_copy::covers_rect`, the body of `mc::generic::check_plane`, `dispatch::square_i16_covers`) use it. preset_identity 387/387 identical; checkasm avx2/avx512 4.8M and NEON (Jetson) 4.96M cases ok. Regression tests: `crates/nc-dsp/tests/safe_api_bounds.rs` (on every supported ISA, strides whose footprint wraps to fit, which the old checks accepted, now panic) and unit tests in `bounds.rs`. |
| B1.1b | CDEF `x + SIZE + reach <= width` overflow (`cdef_filter_block_pairs`, `cdef_filter_interior`) | real (soundness) | A block at `x = usize::MAX - 2` counted as interior; paired with a real interior block it reached the two-block kernel with a wild destination pointer. `cdef_filter_interior` passed a wrapped source index to the kernel. | `span_within`; tested in `safe_api_bounds.rs`. |
| B1.2 | No disjointness check before the two-block CDEF kernel | real (soundness) | `cdef_filter_blocks` is a safe `pub fn` over any `&[CdefBlock]`; two consecutive equal blocks reached `CdefPairFn8` as two aliased `*mut u8`. | The pair guard requires the blocks 4 apart in a coordinate; otherwise they go one at a time. Test: a list that repeats a block equals filtering each block in turn. |
| B1.3 | `HighFns::for_isa` incomplete for `Avx512` / `Sve2` | unreachable | `Dsp::with_isa` builds AVX-512 from the AVX2 table (`Dsp::avx512`, then `HighFns::install_avx512`) and SVE2 from the NEON table; `for_isa` is never called with either. | Removed the dead `Isa::Avx512` arm; the doc comment says where those tiers are built. |
| B1.4 | `depth.max() as i16` wraps at 16 bits (`hevc_weight/lanes.rs`) | real (correctness, not memory) | HEVC and VVC SPS parsing accept up to 16 bits (`MAX_BIT_DEPTH = 16`); at 16 bits the SIMD clamp bound became -1, so u16 weighted prediction differed from the reference. checkasm never tested 16 bits (`14 - bits` underflowed). | 16-bit samples take the scalar reference (`i16::try_from`); checkasm checks u16 weighted prediction at 16 bits. |
| B2.1 | `Dsp` is a multi-KiB `Copy` struct | real (structural), deferred | Correct observation; moving every table to a `&'static` per ISA is a crate-wide refactor, not a bug fix. | Follow-up (coordinate with the build-speed agent, who may restructure nc-dsp). |
| B2.2 | Per-call `Vec` in `cdef_filter_block_pairs` | real (minor) | `singles` was allocated on every call with an edge or unpaired block. | Removed: unpaired blocks are filtered as they come (blocks are independent; same kernels, same output). |
| B2.3 | `is_aarch64_feature_detected!` per block | real, negligible | std caches detection in an atomic: one load and a bit test per block. | Not changed. |
| B3.1 | `#[inline(always)]` and doc comment on `av1_mixed_taps` instead of `check_covers_i16` | real | The attribute's callgrind reason names a bounds check. | Moved to `check_covers_i16`. |
| B3.2 | `av1_inverse::avx512::install` skipped on Granite Rapids | real (ISA tier not installed) | Added in 5bcb8449d ("Keep AVX2 for measured short Granite Rapids SIMD shapes"), whose measurements were of the forward transform and deblocking; no inverse measurement or comment exists. | Installed on Granite too. c8i CPU A/B (aws_cpu_ab, 4 clips, 150 frames, CBR 600, 5 rounds): AV1 medium cycles -0.06 % [-0.19, +0.08], veryfast -0.10 % [-0.24, +0.03]: neutral, not a free speed-up. Streams identical. |
| B3.3 | `dispatch.rs` organisation (8,386 lines) | real (structural), deferred | | Follow-up (split per family; coordinate with the build-speed agent). |

## Part A: nc-av2

Landed in 127a65a0d (fixes and cleanups) and 8f260f4c7 (CDEF early return); both leave every
shipped AV2 preset's streams identical (preset_identity 45/45 each), since quantizer matrices
are off in every preset. The node-trial lambda fix (62a6af408, branch `av2-review-a-lambda`)
changes faster, slow and slower (36/45 streams) and is held until it has a check.

| # | Finding | Verdict | Evidence | Action |
|---|---|---|---|---|
| A1.1 | TCQ + QM dequantizer mismatch | real, reachable only with `av2.tcq > 0` and `av2.qm_min < 15` (no preset) | A round-trip test fails on the old code (qm 4, tcq 1, frame 0): the decoder weights TCQ half-steps by the matrix, the encoder did not | TCQ dequantize, error change and search take the matrix; test `tcq_with_quantizer_matrices_reconstructs_exactly` |
| A1.2 | Inter `zero_sse` shortcut under non-flat QM | real (QM off in presets) | `inter_zero_from_sse` lacked the `qm_levels >= 15` test `Quantizer::code` has | One shared test, `sse_zero_test_applies`; unit test |
| A1.3 | Weighted dequant magnitude not clamped | real, encoder pricing only | Trellis distortion uses it | Clamped to `COEFF_MAX` |
| A1.4 | MV clamp beyond ±32766 at 4K | real at picture sides of about 4080 and up | `clamp_reference` at width 4096 gives 32896; AVM keeps 32-bit vectors, so clamping the list would break conformance | The encoder never signals an unstorable vector and skips such skip pairs (`mv_refs::is_storable`); unit test |
| A1.5 | Subset decoder rejects edge-crossing skip-mode blocks | real, other encoders' streams only | `check_block` instead of `check_origin`; the compound predictor had no crossing route | One motion prediction path with the crossing route; unit test |
| A1.6 | Lossless frames code `using_qmatrix = 1` | real, harmless (header bits) | WHT and IDTX are unweighted | Lossless frames code flat levels; test |
| A1.7a | `frame_chroma_error_ratio` not cleared per attempt | real edge case | Never reset in `begin_frame` | Cleared per attempt |
| A1.7b | `Snapshot` omits `last_inter_skipped` | unreachable | Every engine read of `last_cu_skipped` follows coding a leaf, never a restore | No change |
| A1.7c | Node-trial lambda at frame qindex under block AQ | real | In-frame rate steering moves the block qindex | Held (62a6af408): stream-changing, needs a check |
| A1.7d | `Output::Estimate` ignores QM with `trial_distortion > 0` | real (non-default combination) | | Estimates take the matrix |
| A2.1a | `start_estimate` clones CDFs while estimates are frozen | real | 0.06 % of medium instructions | Fixed, streams identical |
| A2.1b | `TileCdfs::new` per frame | real, tiny | 0.04 % of instructions | Not changed |
| A2.2 | `BlockCoder` / `TileDecoder` rebuilt per frame | real, small | `BlockCoder::new` is 0.30 % (medium) / 0.53 % (faster) of instructions, of which `BlockState::new`, which a reset would still clear, is 0.20 / 0.35 %: about 0.1-0.2 % to gain | Not done: not worth a resettable-state restructure now (follow-up) |
| A2.3 | CDEF probe copies planes on all-skip frames | real | `choose_and_filter` lacked `search_and_filter`'s early return | Fixed (8f260f4c7) |
| A2.4 | Small per-frame `Vec` / LUT allocations | real, tiny | Once per frame or plane | Not changed |
| A3 | `ToolParams::from_overrides` parsed 3x | real | | Parsed once |
| A3 | `ccso_search` height clamp asymmetric | real, cosmetic | Source and reconstruction are the same size | Fixed |
| A3 | `frame_header` error text; key frames ignore `screen_content` | real, writer only | | Separate messages; the key-frame writer refuses the flag |
| A3 | Stale comments | real | | Fixed |
| A3 | Split `block_coder.rs` | suggestion | | Follow-up |

## Counts

Part B: 11 findings. 7 real and fixed (3 soundness, 1 correctness, 1 dispatch tier, 2
cleanup or allocation), 1 unreachable (dead arm removed), 1 real but negligible (unchanged),
2 structural refactors deferred. Part A: 20 rows. 16 fixed (one of them held), 1 unreachable,
3 tiny or not worth the restructure.

## Follow-ups

1. AV2 node-trial lambda (62a6af408): an A/B at faster and slower, then land or drop.
2. AV2 faster: the CDEF probe is 8.9 % of instructions (`choose_and_filter` with
   `apply_searched`; the filtering itself 5.1 %): a speed target.
3. Quantizer matrices remain unscreened for AV2 (TCQ now handles them correctly).
4. Structural: `Dsp` as `&'static` per-ISA tables (B2.1), splitting `dispatch.rs` (B3.3) and
   `block_coder.rs`, `BlockCoder` reuse across frames (A2.2).

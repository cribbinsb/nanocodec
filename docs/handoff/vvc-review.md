# VVC experimental branch: integration review (2026-11-09)

Review of Astra's `feature/h266-experimental` (head `c5d9e58d`, 9 commits on
`8497d16e`, 75 files, +6619/-27) before landing on `variance-integration`.
Reviewer worktree `~/nanocodec-data/worktrees/vvc-merge` (branch `vvc-merge`);
Astra's worktree and branch were not touched.

**Verdict: architecture sound, checks pass; landed** (see "Landing" below).

## 1. Architecture

- **Shared engine end to end.** `VvcBackend` implements `CodecBackend` with
  `OWN_PICTURE_PIPELINE = false` (the default; `tests/roundtrip.rs` asserts it)
  and no `encode_picture`. The engine owns frame planning, temporal structure,
  partition traversal, motion estimation, inter/intra admission, rate control
  and recode (`RECODE = true`). The backend only supplies the per-codec column
  of `docs/ARCHITECTURE.md` §7 (the `CodecBackend` trait):
  - legal shapes (`superblock_log2` 5, `min_block_log2` 3, quadtree split bits);
  - MV predictors (`mv_candidates`/`skip_vector` from a §8.5.2 spatial
    merge/AMVP grid, `motion.rs`) and `mode_bits` rate estimates;
  - the intra direction set: after the engine admits intra, `encode_block`
    refines the 67 directions (and chroma) on the engine's
    `shortlist_intra` ranking, the same pattern as the HEVC/AV1
    `intra_leaf_cost` + codec-local direction search;
  - transform/quant/recon, CABAC, deblocking (`loop_filter_frame`) and SAO
    (`filter_frame`) through the engine's frame-filter hooks.
  No private ME, RC, decision loop or picture pipeline was found (searched for
  motion searches, MV loops, rate-control state and picture-level drivers).
  `rate_control` is only the engine's on/off flag for the key-QP offset.
- **Engine changes are generic.**
  - `intra_candidates.rs`: adds `shortlist_intra` (mandatory modes + the
    `extra_budget` cheapest alternatives by a caller-supplied proxy cost, stable
    ties, no proxy work when the budget covers everything). Codec-agnostic,
    unit-tested; existing functions unchanged, so other codecs are unaffected
    (confirmed byte-identical, section 5). Only VVC calls it today.
  - `config.rs`: `Codec::Vvc` and the QP 0-63 range in the doc.
  - `encoder.rs`: `max_quantizer(Codec::Vvc) = 63`.
  - `quality_cap.rs`: VVC shares the H.264/HEVC 2^(q/6) step model, which is
    the trait default `rate_control_quantizer_step`.
  These are the per-codec enumerations every codec has; no VVC special case
  in engine logic.
- **Layering:** `nc-vvc` depends on nc-common, nc-dsp, nc-encoder only;
  registered at layer 4 in `tools/ci/check_layering.py` (passes).

## 2. Code rules

- `unsafe`: none in nc-vvc (`#![forbid(unsafe_code)]`). nc-dsp's new
  `vvc_intra/` and `vvc_deblock/` lane kernels (generic `I32Lanes`, so AVX2,
  NEON and SIMD128 instantiations) allow `unsafe` per module, and every call
  site carries a `// SAFETY:` comment.
- SIMD: every kernel has a scalar reference and a checkasm test
  (`check_vvc.rs`: quant/dequant, planar/DC/axis intra, luma/chroma deblock;
  `check_vvc_angular.rs`: all angular directions).
- `//!` docs on every file; spec sections cited in most modules (H.266 §7.3.x,
  §8.4, §8.5.2, §8.7, §8.8, Table 5). Borrowed tables cite VVenC.
- Small fixes made in review (commit "nc-vvc: named CTU, deblock-reach and
  lambda constants"): literal `32`s meaning the CTU size now use
  `headers::CTU_SIZE` (backend, motion, filter, SAO); the long/short luma
  deblocking reach and the HM lambda constant are named; the CLI's VVC NAL
  type numbers carry an H.266 Table 5 comment. No stream change (VVC streams
  byte-identical before/after, section 4).
- Remaining minor items (not blocking, left for the owner):
  - `intra.rs` RD cost adds an unexplained constant `+ 3.` bits;
  - `backend.rs` decides the AMVP index by comparing bit estimates inline in
    `encode_block` (could be a small named helper);
  - nc-dsp now holds both `hevc_intra` (landed concurrently) and `vvc_intra`
    angular kernels; VVC's 4-tap cubic/Gaussian filters differ, but a shared
    reference-extension helper may be possible later.
- fmt clean; clippy `-D warnings` clean on x86_64, aarch64 and wasm32
  (+simd128); host tests and checkasm pass (land.sh `check.sh --quick`).

## 3. Licences

- THIRD_PARTY.md has a full VVenC section (BSD-3-Clause-Clear, pinned commit
  `a455d51e`), listing every nc-vvc and nc-dsp module that follows it, and
  states the CABAC byte output is adapted from our kvazaar-derived HEVC coder.
  VVdeC (`d2614690`) is used only as a test decoder.
- No GPL/LGPL code: no references to ffmpeg/libavcodec/x265 sources in the
  code; ffmpeg is only invoked as an external test decoder.

## 4. Correctness

- External decoders: the branch's harness (`eval/nceval/conformance.py`)
  pairs **FFmpeg native vvc** (PATH ffmpeg 7.1.1) with **VVdeC vvdecapp**
  (`~/nanocodec-data/work/h266/vvdec/bin/release-static/vvdecapp`, commit
  `d261469`). Run through `nceval.conformance.gate_stream` at full level
  (streamed; encoder recon MD5s vs both standard decoders and our own
  `nanocodec decode`), 30 frames, intra period 15, 720p, merged binary:

  | Clip | Rate | Bytes | Result |
  |---|---|---|---|
  | crowd_mot17_09 | QP 27 | 1181808 | pass (ffmpeg, vvdec, ours) |
  | crowd_mot17_09 | QP 40 | 255644 | pass |
  | pan_jaad_0117 | QP 27 | 2325320 | pass |
  | pan_jaad_0117 | QP 40 | 523040 | pass |
  | crowd_mot17_09 | CBR 600 kbps | 78149 | pass |
  | pan_jaad_0117 | CBR 300 kbps | 76272 | pass |

- Our decoder vs encoder recon: bit-exact on all six (part of the gate) and in
  the nc-vvc/nc-cli roundtrip tests.
- Fuzz target `fuzz/fuzz_targets/decode_vvc.rs` builds.
- **Gap (closed after landing):** `vvdecapp` was found only via PATH. VVdeC is
  now pinned in `tools/anchors/versions.env` (`d261469`), built by
  `build_anchors.sh vvdec` (opt-in, like libvpx/avm/dav2d) into
  `anchors/{x86_64,aarch64}/bin`, and the gate resolves it from the anchors
  prefix only (`config.find_anchor_tool`). The VVC fingerprint includes the
  vvdecapp and ffmpeg binaries, as VP9's does.

## 5. Other codecs: byte identity

Baseline `137c6413` (integration before the merge) vs the merged tree on it,
release builds, 30 frames, intra period 15, crowd_mot17_09 + pan_jaad_0117 at
two quantizers each (H.264/HEVC QP 26/38, AV1/VP9/AV2 qindex 100/200):
H.264 Default and h264-balanced, HEVC Default and HEVC Fast, AV1 Default and
AV1 Fast, VP9 and AV2 Default. **32/32 streams byte-identical.**

## 6. Integration

- Rebased (not merged: land.sh rebases, which would flatten a merge) onto
  `variance-integration`, twice, as it moved during the review. Conflicts:
  - `nc-dsp/src/dispatch.rs`: kept both `hevc_intra` (upstream) and
    `vvc_intra`/`vvc_deblock` tables;
  - `nc-encoder/src/lib.rs`: kept `frame_role` exports and added
    `shortlist_intra`;
  - `nc-cli/src/decode.rs`/`main.rs`: kept upstream's streaming full-HEVC
    path (`bcc00be2`) and the `Shown`/`--frame-md5` output API (`af5932ac`);
    VVC sits on the per-packet Annex-B arm with H.264, and its roundtrip test
    uses the new sink.
- `tools/dev/land_guard.py` flags `Cargo.lock` vs `532de136` as a revert. False
  positive: the candidate only appends `nc-vvc` after `nc-vp9` in nc-cli's
  dependency list, and nc-capi's list still holds the pre-532de136 text the
  content test matches. The lock diff is additions only.
- Objectives registered (Mark, 2026-11-09): docs/STATUS.md "VVC objectives",
  PROCEDURES bars, and a VVC row (`nanocodec-vvc` vs `nanocodec-hevc`) in
  `eval/nceval/rows.py`, shared by the J_real and fixed-QP boards. The board
  was not run.

## Landing

See the coordinator report for the landed hash.

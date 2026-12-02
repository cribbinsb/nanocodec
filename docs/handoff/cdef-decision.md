# CDEF strength decision: cost and the SVT-AV1 real-time scheme (2026-12-02)

Question: can the AV1/AV2 CDEF strength decision be made cheap and known before
the frame is coded (SVT-AV1's reference-strength reuse), so CDEF can run a row or
two behind coding? Outcome: **held, not built** (coordinator, 2026-12-02): CDEF is
too small a share of the encode to beat the absolute-profile audit's top defects
(`docs/analysis/`, "Absolute instruction profile", 42d6cdba3). Ledger idea
`cdef-decision-svt-rtc-reference-strengths`.

## What ours does now (read in the code, main 828ebe9fc)

- **AV1** (`crates/nc-av1/src/backend/loop_filters.rs`, `cdef.rs`): inter frames
  already run CDEF band by band, one superblock row behind coding. With
  `av1.cdef_per_superblock` (default 1) each 64x64 filter block chooses luma off
  or a strong candidate (`cdef_local_strong_*`), searched every
  `cdef_local_search_period` frames (4 at faster/veryfast) and reused between;
  chroma from the quantiser model. Keys search up to `av1.cdef_key_sets` sets on
  the whole picture at frame end (4 medium, 2 fast, 0 faster/veryfast); rows
  measured: `cdef_search_row_step` 1 medium, 4 fast, 8 faster/veryfast.
- **AV2** (`crates/nc-av2/src/cdef.rs`, `block_coder.rs` `cdef`): always whole
  frame after deblocking (no row filter). Medium (`av2.cdef = 2`): 10 luma grid
  points ({0,3,6,10,15} x {0,2}) plus the model, 5 chroma, up to 4 sets with a
  per-64x64 index; rows every 1 (key), 4 (base), 8 (non-base). Fast (`av2.cdef = 1`):
  one-set probe (off, model, 3-step ladder, one luma refinement) on every 11th
  unit row (more where few units are coded).

## Cost (tools/dev/frame_cost.py, callgrind Ir, main 828ebe9fc)

30 frames, CBR 800 kbps, `layers.count=2 layers.adaptive=0`. "CDEF" is the self Ir of
functions whose names contain "cdef" (inlined CDEF code counted in other functions is
missed: a lower bound). The key class is not attributed by the report (not known).

| run | T0 Ir/frame | CDEF % T0 | T1 Ir/frame | CDEF % T1 |
|---|---|---|---|---|
| AV1 fast wildtrack_cam1 | 96.6 M | 5.6 | 25.2 M | 1.7 |
| AV1 fast pan_jaad_0117 | 83.5 M | 8.4 | 38.6 M | 2.5 |
| AV1 medium wildtrack_cam1 | 176.7 M | 3.3 | 35.9 M | 1.4 |
| AV1 medium pan_jaad_0117 | 128.7 M | 8.2 | 48.6 M | 4.8 |
| AV2 fast wildtrack_cam1 | 167.9 M | 3.8 | 35.6 M | 4.4 |
| AV2 fast pan_jaad_0117 | 156.2 M | 7.7 | 43.7 M | 3.4 |
| AV2 medium wildtrack_cam1 | 195.1 M | 5.6 | 47.2 M | 2.3 |
| AV2 medium pan_jaad_0117 | 185.4 M | 11.3 | 59.3 M | 2.4 |

Non-base CDEF is 0.4-2.3 M Ir per frame, mostly filtering, not search (AV2 medium
pan_jaad T1: `nc_encoder::cdef_search::refine` 68 k, the 8x8 filter kernel 348 k).
Removing the non-base search entirely saves under ~1 % of the encode. Profiles:
`remote-out/prof-*` of the cdef-decision worktree (deleted with it; rerun the command
above to reproduce).

## SVT-AV1 v4.3.0 (read in `~/nanocodec-data/ext/svt-av1-v4.3.0/Source/Lib/Codec/`)

- Default path (`enc_mode_config.c` ~2160): M8 and faster use search level 7.
- **Real-time path** (`svt_aom_sig_deriv_multi_processes_rtc`, ~2364): I slices
  always level 5. Flat IPP: inter level 7 at M10-M11, and at M12 level 7 only when
  `pic_avg_variance < RTC_ULTRA_LOW_VARIANCE_TH`, else level 9. With layers: level 6
  at M8, **level 8 at M9 and faster** (so RTC M12 layered is level 8, not 7).
- Level 5: luma pf {0,7,15} x sf {0,2}, full lines; leaves add the reference's strength.
- Level 7: luma (0,0),(15,0),(0,2),(15,2); chroma pf {0,15}; lines subsampled 4x
  *inside* each 8x8 block (`cdef.c:201`, not every 4th row of blocks);
  `use_reference_cdef_fs` only on top-layer frames; `search_best_ref_fs = is_base ? 0 : 1`
  (**base frames do not add the reference strength**; middle layers search off plus
  the reference's); base frames still choose 1-8 sets (`cdef_bits` 0-3,
  `joint_strength_search_dual`, `enc_cdef.c` ~1040).
- Level 8: as 7, but every non-base frame reuses the reference strength, and chroma
  copies luma (`uv_from_y`); `qp_strength_level` UV.
- Level 9: off vs primary 15 only, no secondary. Level 10: QP-derived Y and UV
  (`svt_pick_cdef_from_qp`, our `nc_encoder::cdef_strengths_from_q`).
- Reference reuse (`md_config_process.c:695` `update_cdef_filters_on_ref_info`):
  luma = midpoint of the reference's lowest and highest strength index
  (pri*4 + sec), one set, `cdef_bits` 0; chroma from the QP model when
  `qp_strength_level >= UV`, else 0.

## Earlier evidence

- `av2-row-local-in-loop-filters-on-inter-frames` (rejected): carried sets lost
  medium dJ +0.34 %, fast +0.77 %; Jetson medium cycles +4.26 %.
- `av1-veryfast-lever-frame-level-cdef` (rejected): one frame-level strength instead of
  the per-64x64 choice lost CBR L1 +7.08 %.

## Next CDEF lever (option A)

Base frames carry most of CDEF's cost (up to 11 % of a T0 frame on AV2 medium):
screen SVT level 7's base candidate list (4 luma, 2 chroma, lines subsampled in
block) against our AV2 medium grid (11 x 5) and AV1's key search, on the local fast
loop at AV1/AV2 fast and medium, shipped and two layers; quality decides. Do not
build the non-base reference reuse (option B): at most ~1 % CPU for a measured
quality risk.

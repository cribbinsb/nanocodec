# Cross-codec speed-ups

When an exact speed-up lands for one codec, check the same pattern in the
others (CLAUDE.md "Port speed-ups across codecs") and record the verdict
here, one row per speed-up. Add rows; keep cells short.

Legend: **ported** (commit), **shared** (the code is shared, so every user
already has it), **already** (the codec already works this way), **applies**
(not done yet: a lead, with its measured size), **n/a** (why not).

## Exact speed-ups of 2026-11-08 .. 11 (survey 2026-11-11)

| Speed-up (origin) | H.264 | HEVC | AV1 | VP9 | AV2 | VVC |
|---|---|---|---|---|---|---|
| Coefficient walk reads the range-context sum only for levels that code it (AV1 55972e46) | n/a: CABAC level contexts are counters, no neighbour sums | n/a: Rice parameter adapts per sub-block, no template | origin | n/a: token context is two neighbours' energy | already: `low_range_context` only above the base levels | already: the Rice template sum only for levels ≥ 4 and bypass ones |
| Last (end-of-block) coefficient coded before the walk's loop (AV1 b5c25cf3) | n/a: CABAC codes `last_significant` per position | already: last position coded first (`write_residual`) | origin | n/a: EOB is a token inside the scan loop | **ported** 7a2f7b90 (x86 Fast -1.34 %, Default -1.16 % / -0.96 % bodycam; Jetson instructions -0.6 / -0.5 %, cycles within noise) | applies, small: the walk derives contexts for the inferred last position, then overrides them (once per block) |
| End-of-block search stops at the low-frequency forward's last kept position (AV1 a62b4297) | n/a: no low-frequency forward | n/a: low-frequency forwards removed (failed VAL) | origin | applies, small: `vp9.partial_forward` (VP9 Fast) 32x32 keeps the low 16x16, but the raster EOB search already skips zero runs of 8. The bigger cost is the forward zero-filling the other 3/4 (memset 2.6 % of VP9 Fast x86 instructions; AV1's `forward_32_low` too): a lead, measure on the Jetson (callgrind counts memset per byte) | n/a: no low-frequency forward | n/a: low-frequency forwards removed (failed VAL) |
| CDEF per-superblock search filters luma in place (AV1 b4adfafe) | n/a: no CDEF | n/a (SAO; search not compared) | origin | n/a: no CDEF | already: unfiltered planes copied once, trials into a kept buffer, final filter in place | n/a (SAO/ALF; search not compared) |
| AVX2 CDEF filters two 4x4 chroma blocks per vector (AV1 433ae2b4) | n/a | n/a | origin (encoder and decoder) | n/a | shared: `Dsp::cdef_filter_blocks` (encoder and decoder) | n/a |
| `nearest_quantizer` by binary search (nc-encoder 7ae43ea7) | shared | shared | shared | shared | shared | shared |
| Bin costs from a table instead of a logarithm per bin (VVC aed182c6) | already: `BinCosts` table | **ported** bd73ec7e (powf + log2f per bin; x86 Fast -0.39 %, Default -0.31 %) | already: per-CDF-state cost cache | already: `tables::BIT_COST` | already: libm ≤ 0.12 % of the profile | origin |
| Scratch sized to the block instead of a 32x32 zero fill per block (VP9 `emit_tokens` cache, VVC `add_plain`, VVC 988ba5a0) | not checked (no profile hit: memset ≤ 0.3 %) | not checked (memset ≤ 0.2 %) | applies, small: the coefficient `LevelMap` zeroes a 32x32 map per walk | origin (`emit_tokens`) | applies, small: `LevelMap` as AV1's (memset in the walk 0.18 %) | **ported** d3fc2e80 for the rectangular forward and inverse DCT (x86 Default -6.45 % crowd / -5.42 % bodycam, Fast -0.03 %; Jetson Default instructions -0.2 %, cycles within noise: the x86 gain is mostly callgrind counting `rep stosb` per byte); rectangular coefficient walks on a grid of their longer side: Default another -1.2 % but Fast +0.5 % (walks no longer inlined), not landed (patch in the port-speedups work dir) |
| Low-frequency forward transform (AV1 83b22efa; a lever, not exact) | n/a: transforms ≤ 8x8 | tried, failed VAL, removed | origin (`av1.partial_forward`) | has it (`vp9.partial_forward`, VP9 Fast) | not tried | tried, failed VAL, removed |
| Low-frequency forward's exact column pass computes only the kept outputs (HEVC 9b5bb36a; Jetson HEVC Faster -0.9 %, bodycam -1.3 %) | n/a: no low-frequency forward | origin | already: `forward_low` columns keep `KEEP` outputs | applies, small: `vp9.partial_forward` (VP9 Fast), not measured | n/a: no low-frequency forward | n/a: removed |
| No isolated-ones shave for a single-level block (HEVC a4fd7d66; x86 HEVC Faster -0.6 %) | n/a: no shave | origin | n/a: no shave (trellis) | applies, small: `coeff::shave_isolated_ones` has no level count at its call; `last_two_nonzero` already stops at the first two | n/a: no shave | n/a: no shave |
| Deblocking sample access checked once per edge (nc-dsp `deblock::samples`, d399843d; HEVC Faster x86 -1.8 %) | not checked: `h264_bytes` has its own access | origin | not checked: `av1_packed` has its own access | not checked | not checked | shared for chroma (`chroma_edge`); luma `inplace` already checks once |
| Prediction copies through `nc_dsp::copy_square` (HEVC 13ff4b38; x86 -1.4 %) | not checked | origin | not checked | not checked | not checked | not checked |
| Pre-transform skip's zero test only where it decides, and only before residual trials (`nc_encoder::pre_tx_skips`, vvc-enc-speed 2026-11-13; tune cost P AV2 Fast -2.6 %) | n/a: no light-PD1 skip | n/a: `pre_transform_zero_scale` is a different gate | **shared** (AV1 Default -0.9 %, Fast -0.2 %) | n/a: no light-PD1 skip | origin | n/a (as HEVC) |
| Skip syntax priced only once a residual coding competes with it (AV2 3e7af662, av2-fast-speed; x86 -0.5%) | not checked | not checked | n/a: no skip trial (skip = all-zero levels, `code_block`) | not checked | origin | not checked |
| Luma-only deblocking lever (AV2 `av2.deblock_chroma`, a566db89; AV2 Fast x86 -2.8%, Jetson -2.7%, J -1.14%; not exact) | n/a: chroma deblocking is part of the H.264 filter | n/a: chroma edges filter only at bS 2 (intra), cheap | applies: separate `filter_level_u/v`; AV1 Fast already runs no loop filter, AV1 Default a lead | n/a: one filter level for all planes | origin | not checked: VVC chroma deblocking has no separate switch (only tc/beta offsets) |
| Residual trials of one inter block leave out its shared motion syntax (AV2 `MotionSyntax`, vvc-enc-speed; -0.3 %) | not checked | not checked | not checked | not checked | origin | not checked |
| Rate control's per-frame luma MSE by one 8x8-row SSE kernel call per block row instead of a variance call per 8x8 block (nc-encoder `refinement_gain::luma_mse`, zen5-codecs 2026-11-16) | shared | shared | shared (AV1 crowd -2.4% instructions) | shared | shared | shared |
| Intra_4x4 RD distortion over source row slices, not a row lookup per sample (H.264 `intra4x4::best_mode`, zen5-codecs 2026-11-16; -2.2% crowd) | origin | not checked: HEVC/VVC use kernel distortion | n/a | n/a | n/a | not checked |

Measurement: x86 callgrind, 720p, 20 frames, CBR 600 kbps, 1 s buffer,
intra period 300, `crowd_mot17_09` (and `bodycam_bc1` where given); streams
byte-identical before and after for every row marked ported. Jetson:
`tools/dev/jperf.py`, 3 rounds, 30-40 frames, same settings. Lesson: a
zero fill that callgrind shows at several percent can be nearly free on
the Jetson; confirm memset wins there before ranking them.

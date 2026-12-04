# H.264 veryfast on moving content: where v0.11 -> main's +10 % instructions went

State 2026-12-04 (branch `work/h264-moving-cost`). Diagnostic, one clip: crowd 540p
(`pool:pool_crowd_mot20_02_540p`), the benchmark's CBR command at 474 kb/s, 150 frames
(`--intra-period 150 --temporal-layers 1`, hold on), callgrind instructions and call counts,
each binary's own `--rate-log`. Not evidence for adoption; it says what each addition costs
on a moving clip so it can be judged against what it bought.

## Landed (exact)

| commit | change | T0 instructions, crowd 540p / crowd_mot17_09 / static homes390 |
|---|---|---|
| fd61f484f | a macroblock the skip-run join declined at the zero candidate is not re-tested as a leaf (`static_skip.rs`, `EarlyStatic::run_declined`) | -0.52 / -0.17 / -0.39 % |
| f6cadbce6 | a skip run's reconstruction is one `Dsp::copy_plane` rectangle per plane (`skip_run.rs::copy_run`) | -0.28 / -0.12 / +0.06 % |

Under review: `Encoder::set_rate_trace` and `RateController::reads_spatial_hint`: the
spatial complexity hint (a `1 + sqrt` per 8x8 block) is measured for keys, for inter frames
before the inter model is observed, and on every frame while the rate trace is on. A Rust
`Encoder` keeps the trace on by default (`RatePlanTrace::spatial_hint` is public since
v0.12.0); the CLI sets it from `--rate-log`, and the C ABI and web constructors, which
expose no spatial-hint field, turn it off (test:
`rate_trace_reports_the_spatial_hint_unless_turned_off` in nc-h264). CLI without a rate log:
-0.47 % whole-encode instructions at 30 frames (733.7 M -> 730.2 M), streams and rate log
identical (apart from `encode_us`), preset_identity 198/198.

## Call counts per frame, v0.11 (c6e29916d) against main (e136715a2)

| per frame | v0.11 | main |
|---|---|---|
| instructions (M, whole encode / 150) | 21.5 | 23.6 (+10.0 %) |
| mean inter QP / total bytes | 40.19 / 352,375 | 39.61 / 346,121 |
| `code_macroblock` (rest are skip-run members in main) | 2,040 | 1,353 |
| `h264_forward_8x8` | 1,016 | 1,886 |
| `forward_quantize_mb` | 446 | 758 |
| `h264_add_inverse_8x8` | 514 | 672 |
| macroblocks deblocked with a filtered edge | 447 | 656 |
| `sad_grid_best_64x64` | 944 | 1,098 |
| HME level search | 0 | 70 |
| static skip test (replaces v0.11's `residual_skip_views` on every coded MB, 1,986) | 0 | ~2,100 |
| `moments_row`, scene strip | 68, 34 | 68, 34 |
| `quantize_chroma_words` (new kernel split, same chroma quantise count) | - | 448 |

Raw: `remote-out/diag/counts-*.txt`, `rate-*.csv` in this worktree (git-ignored).

## Settings that differ (resolved veryfast) and what each costs here

Each row: main with v0.11's value, whole-encode instructions against main (3,544 M).

| setting | v0.11 | main | main with v0.11's value |
|---|---|---|---|
| `h264.inter_zero_luma_scale` | 1.25 | 1.0 | -1.6 % (8x8 transforms -26 %, quantise -20 %) |
| `rate.cadence_scale` | 1 | 1.4 | +2.4 % (QP 39.02, more transforms) |
| the two above with `rate.first_key_bits_per_pixel` 0.0738 | | | +0.9 % |
| `analysis.static_sad_per_pixel` / `skip_hme_sad_per_pixel` / `one_position_sad_per_pixel` | 1 / 4 / 1.33 | 0.5 / 1.5 / 0.83 | -2.9 %, +1.3 % bytes at the same QP |
| `decision.early_skip` | - | 1 | off: +0.7 % |
| `planner.split_selector`, `decision.static_skip` | 0, (h264.static_skip 1) | 1, 1 | both 0: +0.7 % |
| `layers.adaptive_max_noise_residual` / `adaptive_noise_compensable` / `structure.depth_deep_max_noise` | 1.8 / 0.2 / 1.5 | 1.3 / 0.03 / 0.75 | +1.2 %; still all 150 frames T0 |
| `nonbase.h264.deblock_inter` | 0 | (removed: disposable frames deblock) | no effect here (main codes no disposable frame on this clip) |

The three values from medium (`inter_zero_luma_scale`, `cadence_scale`,
`first_key_bits_per_pixel`) came with early skip on 2026-12-04 (veryfast preset comment: c8i
screen dJ -1.72 %, dCPU -2.62 % over 63 clips).

## Deblocking: the +47 % is the number of frames filtered

A counter build of both versions (not committed) counted, over the 150 frames, every
macroblock `deblock_mb_row` reaches and its boundary strengths:

| | v0.11 | main |
|---|---|---|
| frames deblocked (macroblocks / 2,040) | 78 | 141 |
| macroblocks with any bS > 0, per deblocked frame | 892 | 728 |
| bS 1 / 2 / 3 / 4 edge segments, per deblocked frame | 1,422 / 4,493 / 2,881 / 1,512 | 1,365 / 3,727 / 1,207 / 654 |
| intra / luma-coded / 8x8-transform-coded macroblocks, per deblocked frame | 123 / 403 / 336 | 52 / 290 / 269 |

Per deblocked frame main filters fewer edges in every class (fewer intra macroblocks: bS 3
and 4 halve). The growth is that v0.11 signalled deblocking off on 72 of the 150 frames and
main on 9. What switched it off in v0.11 is not established: its rate log has no layer
column, and v0.11's layer-adaptivity values on main still code every frame as T0. The next
check is v0.11's slice headers (`disable_deblocking_filter_idc` per frame) or its
`--label-dump` frame roles.

## Files

`crates/nc-encoder/src/encoder/static_skip.rs`, `skip_run.rs`, `rate_plan.rs`, `controls.rs`;
`crates/nc-encoder/src/rate_control.rs`, `rate_control/levels.rs` (`reads_spatial_hint`);
`crates/nc-h264/src/deblock.rs` (unchanged; the counter build patched `deblock_mb_row`).

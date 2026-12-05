# Repeated frames in built clips: audit, 2026-12-05

Numbers only; no clip, frame or stream is published. Our encoder coded nothing for sections 1-4:
their figures are from stored data (the clip stores, the manifests, the BP-4 runs' stored points),
except section 2's re-cuts of two rated vcd2 windows and one amtrak window from their sources with
x264 (lossless and CRF 16, with and without the `fps` filter), made only to find what introduced
the repeats; no rated clip was changed. Section 6 coded 12 dev clips with our encoder. Tools: `eval/clipset/dupcheck.py` (a frame repeats when its mean absolute luma difference
from the frame before, at 180 lines, is under 0.05 levels or under 15 % of its neighbours'),
`tools/bench/report.py` (the published report's own code, `--exclude-clips`). Working files:
`~/nanocodec-data/scratch/repr-set/` (`repeat-audit.csv`, `repeat-sources.txt`, `audit/`).

## 1. What happened

A dev clip (VC-1K `..._3685145437`) was built at 60 fps from a ~29.99 fps phone file:
`eval/clipset/build_pool.py` took ffprobe's `r_frame_rate` (120/1 on that variable-rate file) as
the rate, halved it to 60 (above `MAX_FPS` 30), and ffmpeg's `fps` filter then duplicated every
frame (1,033 frames from a window of 517; 48 % repeats, each a near-copy after x264 at CRF 16).
The same class, in milder forms, is in four RATED clips (section 2). Fixed in the builder on
`work/repr-set`: the real rate is frames over duration (a declared rate replaces it only when
it agrees within 2 %), frames are retimed one for one on a fine timebase and never resampled up,
only sources clearly above 30 fps are halved (every other frame kept), and a build that adds
frames is refused (ffmpeg's own `dup_frames` / `drop_frames` must be zero). Repeats are
recorded per clip, not refused: the source's own are content, and a likeness test also counts
x264's near-equal frames of a near-still scene (section 2, amtrak).

## 2. The four rated "ours" clips the repeat test flagged (three build defects, one false alarm)

| clip | window | built fps | source real fps (declared) | built frames / source frames in window | repeats built | repeats in source window | repeats exact / near (median max abs diff) |
|---|---|---|---|---|---|---|---|
| ho_vcd2_9ec5e33a | 150 | 17 | 16.63 (30/1, 30/1) | 150 / ~147 | 12.1 % | 0.0 % | 0 / 18 (4 levels) |
| ho_vcd2_f62c21e3 | 150 | 23 | 22.82 (30/1, 30/1) | 150 / ~149 | 21.5 % | 0.0 % | 1 / 31 (4) |
| ho_vcd2_491c7510 | 150 | 20 | 19.93 (30/1, 30/1) | 150 / ~149 | 22.8 % | 0.0 % | 0 / 34 (13) |
| ho_wm_texture_amtrak_cascades (pulled-by) | 600 (+150 view) | 29.97 | 29.97 (30000/1001) | 600 / ~600 | 16.9 % | 2.7 % | 0 / 101 (21) |

The frame counts match the source closely. Re-cut from the source (150 frames, no rated clip
changed): ho_vcd2_491c7510 with the `fps` filter gives 22.8 % repeats stored losslessly and 22.8 %
at CRF 16, one for one gives 0.0 % both ways; ho_vcd2_f62c21e3 22.1 % vs 0.0 %. So the three vcd2
clips' repeats come from the constant-rate conversion of variable-rate files (real rate 17-23 fps,
declared 30/1): a frame repeated where a timestamp gap was long, one dropped where it was short.
The amtrak clip is NOT this defect: its rate is right, and the same window cut losslessly has
2.3 % repeats with or without the filter, 7.5 % at CRF 16; its 16.9 % are x264's near-equal frames
of a near-still scene at the stored rate, which the likeness test cannot tell from copies.
Built for the re-sealed held-out set (`heldout_2026-11-23b`, sealed log
entry 3, 2026-11-23, `eval/clipset/select_heldout.py` + `build_pool.py` camera form; the 600-frame
cut by `bench/bp4-prep/cut600.py`, 2026-11-26). None of the four is in the 30-clip history subset
(`eval/clipset/fast-subset.json`); the history series is unaffected. (A second rated amtrak
clip, `hob_wm_texture_amtrak_cascades` from the pushed-by upload, has 0.0 % repeats and is not in the
history subset either.)

## 3. Every rated clip whose built rate differs from its source's real rate by over 2 %

23 of 197 (ours 97, VC-1K 100; AOM-CTC's 34 are converted frame for frame from their Y4M at their
own rate and are not affected).

- 17 halved by the documented rule (sources at 50 or 60 fps built at 25 or 30, every other frame
  dropped by design): epic_kitchens x11, wm_city_moscow, wm_drone_bhimganj, wm_texture_limestone,
  wm_city_saint_petersburg, wm_texture_ess_na_crub_waterfall, wm_city_st_lukes.
- 6 off by 2-5 % (not by design): built ABOVE the real rate (frames repeated): wm_city_h_street_festival
  +4.6 %, vc1k android_indoor_mediummotion_lowlight +3.5 %, vc1k ios_outdoor_mediummotion_mediumlight
  +2.2 %, ho_vcd2_9ec5e33a +2.2 %, wm_night_night_of_the_living_dead +2.0 %; BELOW (frames dropped):
  ho_vcd2_38ab396 -3.0 %.
- No rated clip is halved from a ~30 fps source (the dev-B defect: 30.02 fps built at 15.01).

## 4. Effect on the published "ours" headline (BP-4, both chips)

`report.py` on the published runs reproduces the published report exactly (largest BD-J
difference 0.00).

**The three vcd2 clips (the build defects) left out** (the common set loses 3 clip-windows,
128 -> 125):

| | c8i | c8g |
|---|---|---|
| our 35 families' BD-J change | -0.25 to -0.95 (mean -0.44) | -0.24 to -0.95 (mean -0.44) |
| the 34 reference families' change | -0.96 to +1.25 (mean -0.12) | -0.96 to +1.24 (mean -0.12) |
| largest single changes | openh264-baseline +1.25, x264-ultrafast -0.96, nanocodec-vp9@veryfast -0.95 | the same within 0.01 |
| front membership | changes: svtav1-m13 and nanocodec-vp9@veryfast leave the front | unchanged |

**All four flagged clips left out** (the amtrak clip is not a build defect, section 2; kept for
comparison; 128 -> 123 clip-windows): (the common set loses 5 clip-windows, 128 -> 123):

| | c8i | c8g |
|---|---|---|
| our 35 families' BD-J change | -0.18 to -0.72 (mean -0.34) | -0.17 to -0.71 (mean -0.33) |
| the 34 reference families' change | -0.61 to +2.20 (mean -0.03) | -0.60 to +2.21 (mean -0.02) |
| largest single change | openh264-baseline +2.20 | openh264-baseline +2.21 |
| front membership | changes: nanocodec-vp9@veryfast leaves the front | unchanged |

Per family, the five removed windows' mean BD-J against the family's set mean (derived from the
two reports' log means): they are hard for us and easy for openh264. openh264-baseline +16.6 on
them against +62.4 overall; x264-ultrafast +120.2 against +104.6; nanocodec-vp9@veryfast +8.9
against -10.8; nanocodec-av1@faster -9.7 against -24.2; svtav1-m9 +7.0 against -9.0 (c8i; c8g
within 0.3).

## 5. Dev and pool clips

| set | clips | over 10 % repeats | of which build-introduced |
|---|---|---|---|
| vc1k_devrep_a | 60 | 1 | 1 (the 60 fps clip; rebuilt: 516 frames at 29.99, 0 repeats) |
| vc1k_devrep_b | 58 | 0 | (one clip halved to 15.01 fps, frames dropped; rebuilt at 30.02) |
| vc1k_subst_a/b | 22 | 0 | 0 |
| devtwin_a | 94 | 10 | 0 (UCF x7, vlog x2, lightning_safety: in the source) |
| devtwin_b | 84 | 12 | 0 (bs_amtrak: the near-still false alarm of section 2; rebuilt anyway) |
| aomctc_devrep_a/b | 20 | 2 | 0 (Noise_Ocean, MixedCoding: in the CTC source) |
| graded pool (read only) | 171 | 5 | not attributed (meva_hospital_g301 93 %, fit_pan_bdd_ce82 50 %, otw_lots_064 19 %, long_static_chirla_s024c2 18 %, otw_homes_00168 12 %) |
| rated VC-1K (read only) | 100 | 0 | - |
| rated "ours" (read only) | 97 | 14 | 4 (section 2); 10 in the source (UCF x6, vlog x4) |

## 6. Repeats in the source and the encoder's hold

Twelve dev clips whose repeats are in the source: the first 150 frames, decoded from the source
and as the encoder receives them; main 49c16816, H.264 medium, the benchmark's command (hold on,
all-skip output), held frames from `--rate-log`.

| clip | repeats in source (exact) | repeats in encoder input (exact) | input repeats: median max abs diff, mean abs diff, share of 8x8 blocks touched | frames held |
|---|---|---|---|---|
| UCF normal_877 | 115 (0) | 111 (1) | 4, 0.003, 3 % | 0 |
| UCF normal_063 stand-in | 108 (0) | 102 (4) | 4, 0.016, 14 % | 0 |
| UCF normal_683 | 89 (0) | 85 (0) | 4, 0.003, 2 % | 0 |
| UCF shooting053 stand-in | 74 (0) | 66 (0) | 7.5, 0.023, 18 % | 0 |
| UCF normal_927 | 30 (0) | 29 (0) | 6, 0.015, 6 % | 0 |
| UCF normal_283 | 25 (0) | 22 (0) | 6, 0.028, 12 % | 0 |
| UCF normal_210 | 21 (0) | 20 (0) | 8, 0.039, 17 % | 0 |
| vlog 1080p_2394 | 30 (0) | 28 (0) | 26, 0.126, 23 % | 0 |
| vlog 720p_60f8 | 25 (0) | 25 (0) | 8, 0.008, 4 % | 0 |
| lightning_safety | 20 (0) | 22 (0) | 44.5, 0.319, 32 % | 0 |
| CTC Noise_Ocean (60 fps) | 65 (54) | 65 (54) | 0, 0.000, 0 % | 0 |
| CTC MixedCoding_NewsIntroAnchor | 17 (0) | 17 (0) | 27, 0.135, 8 % | 0 |

The repeats in real low-rate camera files are near copies (the source's own compression touches
2-32 % of 8x8 blocks), not exact; the hold path takes none of them, including the 54 exact repeats
in Noise_Ocean.

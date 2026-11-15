# Adaptive resolution at starved bitrates (scaled-reference switching)

Branch `adaptive-res2` (worktree `~/nanocodec-data/worktrees/adaptive-res2`,
target `~/nanocodec-data/targets/adaptive-res2`). Scripts, streams, row JSONs
and crop sheets: `~/nanocodec-data/work/adaptive-res2/` (`pt.py` one point,
`batch.sh`, `long.py`, `sheets.py`, `sheets/KEY.md`). The superres work it
builds on was branch `adaptive-res` (d3653472), ported here.

Context: `docs/handoff/res-indep.md`. At 100 kbps 720p AV1 sits past qindex
255 (rate-control index 270-285 on Crowd Run and Park Joy) and looks worse
than 360p upscaled; Mark approved adaptive resolution for that regime.

## What it does

AV1 only (`resolution.adaptive`, on in the AV1 Default, and so in AV1 Fast
and AV1 Faster, which layer on it). While rate control plans past the
largest quantizer, frames are coded at half size per dimension (1280x720 ->
640x360, 1920x1080 -> 960x540; odd halves round up to even, as a reference may
be at most twice the frame), without a key frame, and the render size stays
the stream size so players show a constant size. It switches back up when
the rate allows.

- **Policy** (`nc-encoder/src/resolution.rs`, codec-neutral): moving average
  (`window_seconds` 1) of log2(planned step / largest step) of rate
  control's inter level. Down at `down_step_ratio` 1.25 *and* measured
  evidence that the half size wins (below, "Evidence"); up when the
  half-size level times `half_step_gain` (2) is below `up_step_ratio` 0.8 of
  the largest step, or when the evidence says the half size stopped
  winning. First decision after one window, then `dwell_seconds` 2
  between switches. Not under intra refresh (its sweep keeps the size) or
  superres (keeps its own scheme); only with rate control.
- **Engine switch** (`Encoder::set_coded_resolution`, public): keeps rate
  control (`set_picture_size`: models re-learn from their first observation),
  structure, slots, LTR, timeline. The engine pool and the analyzer's
  reference sources are resampled (scalar Lanczos, once per switch) as
  proxies for decisions; the previous reconstruction is kept so
  `reconstruction()` stays right after a switch. The source goes through
  `source_scale.rs`: exact halves use the pyramid's 2x2 box kernel
  (`Dsp::downscale_2x`, SIMD on AVX2/NEON/SIMD128, already in checkasm).
- **Backend reference store** (`nc-av1/src/reference_store.rs`): slots whose
  normative picture is not the engine's (superres upscaled pictures; slots
  coded before a size switch) are held there and predicted by §7.11.3.3
  scaled MC (`inter::predict_scaled`, scalar); everything else takes the
  normal path. The exact-luma cache, `still_skip` and the reuse copy flag
  are bypassed for held references. `CodecBackend::supports_scaled_references`
  / `set_frame_size` are the hooks.
  Either reference can be held: after a switch the primary is the new size
  while the second reference (`LAST2_FRAME`: the unified plan's
  high-quality frame, or `refs.second`) can still be a pre-switch picture,
  so `reference_held` tests both slots. Until 2026-11-15 it tested the
  primary only: blocks choosing a held second reference were predicted
  from the engine's resampled proxy, and the reconstruction left the
  decoders on the first high-quality frame after a switch
  (crowd_mot20_06 175 kbps, frame 72; AV1 Default since the unified
  plan, 6b6db264, and any `refs.second` arm with switching).
  Landing conformance's `switch` case (470x262, 41 f) reaches that frame.
- **Syntax** (`obu.rs`): `frame_size_override_flag` when the frame is not
  the stream size, `frame_size_with_refs` on inter frames (`found_ref` when
  the reference has this size, else the explicit size), `render_size` =
  stream size. Full-size frames are unchanged.
- **CLI**: `--recon` writes decoded pictures (coded size), `--display-recon`
  scales them to the stream size by the player model; the rate log has
  `width,height` columns.

Frame hold (7ee79a2f) composes: held frames show the last picture at
whatever size it was coded, and the gate accepts holds and switches together
(all Crowd Run / Park Joy points below hold 50 repeats and switch).

## Eval: scoring at the stream size

Decoders output each frame at its coded size; players scale to the render
size. The harness models the player as bilinear scaling with pixel centres
aligned, each 4:2:0 plane on its own grid, integer arithmetic
(`nc-dsp/src/display.rs` and its bit-exact twin `eval/nceval/display.py`,
pinned to one fixture by both test suites). The encoder's `--display-recon`
is scaled by it, so every metric is at 720p as displayed. The gate
(`gate_stream(coded_sizes=)`, sizes from the rate log via
`point.coded_format`) parses each decoder's variable-size output, checks the
decoders' coded frames against each other, and scales each to the stream
size to compare with the encoder's displayed reconstruction. The web
player (`web/renderer.js`) scales smaller frames to the canvas the same way
(GL: bilinear in the shader; CPU: drawImage).

## Results (AV1, 300 f at 30 fps, CBR 1 s buffer, peak 2x, one key; full gate)

PSNR-Y / MS-SSIM / VMAF v1 at 720p as displayed; adaptive's half-size frame
count in brackets. 360p is a 640x360 stream (ffmpeg bilinear down) through the
same player model.

| clip, kbps | 720p | adaptive | 360p upscaled |
|---|---|---|---|
| Crowd Run 100 | 20.40 / 0.622 / 0.1 | 20.50 / 0.636 / 0.3 (263) | 20.59 / 0.640 / 0.3 |
| Park Joy 100 | 19.86 / 0.612 / 5.4 | 20.02 / 0.625 / 2.3 (263) | 20.02 / 0.622 / 1.8 |
| Food Market 100 | 26.95 / 0.775 / 22.9 | identical (0) | 27.14 / 0.784 / 17.3 |
| Crowd Run 300 | 21.86 / 0.749 / 21.3 | identical (0) | 22.09 / 0.757 / 15.0 |
| Park Joy 300 | 21.21 / 0.732 / 28.7 | identical (0) | 21.06 / 0.727 / 17.6 |
| Food Market 300 | 30.05 / 0.880 / 57.0 | identical (0) | 29.60 / 0.883 / 47.0 |

Adaptive switches at frame 37 on Crowd Run and Park Joy at 100 kbps and
then matches 360p (the first 37 frames are 720p). Food Market at 100 kbps
plans just under qindex 255 (level 245-258) and stays at 720p: 360p would
gain 0.19 dB PSNR but lose 5.6 VMAF there. VMAF v1 is near zero at 100 kbps
on the two fast clips and favours 720p's sharper (stale) texture. Crop
sheets: `~/nanocodec-data/work/adaptive-res2/sheets/` with `KEY.md`.

Source downscaler probe (640x360 at 100 kbps, the pyramid's 2x2 box vs
ffmpeg bilinear): Park Joy 20.03 / 0.623 vs 20.02 / 0.622, Crowd Run
20.58 / 0.648 vs 20.59 / 0.640, Food Market 27.27 / 0.790 vs 27.14 / 0.784.
The box kernel is reused; no new kernel.

Long single key (`long.py`: long_crowd_mot20_02, 1500 f at 25 fps, CBR 600,
80 kbps from frame 300, 600 again from 900; full gate): switched down at 448
and back up at 906, no key frame. PSNR-Y per 100 frames, adaptive vs 720p:
equal before the drop; 26.56/26.82/26.75/26.99 vs 26.43/26.63/26.59/26.90 in
the starved stretch; 34.51/33.86/32.72/32.14/32.20/32.84 vs
34.44/33.87/32.72/32.12/32.17/32.84 after it (no drift). The down switch
comes ~6 s after the rate drop: the level climbs at rate control's level
step limit before its average passes 1.25.

## Evidence (2026-11-14)

The level alone used to decide, and it is not a quality measure: a tool
that spends a few more bits per level (`refs.second`, about 4-5 qindex
units higher at the ceiling on starved streams) tipped `pool_chad_4_109`
and `pool_pan_jaad_video_0194` (150 kbps 720p) into half size, which there
is about 2.5 dB worse (`docs/handoff/tuning.md`, second reference).

`resolution_evidence.rs` measures, at the stream size and as displayed
(player model), the luma MSE of the coded picture and the half size's
*floor*: the source halved (`source_scale.rs`) and shown upscaled, the best
any half-size picture can look. Every 8th inter frame while the rate
condition holds at full size, and always at half size; averaged (weight
0.25), at least 4 samples before it may switch. Down needs floor ≤
`down_floor_ratio` (0.3) x the full size's error; half size goes back up
when its floor reaches `up_floor_ratio` (0.4) of its own displayed error.

Measured (AV1 Default, CBR 1 s buffer; floor / full-size MSE, then full vs
forced half Y-PSNR at the same rate):

| clip, kbps | floor / error | 720p | half size |
|---|---|---|---|
| Crowd Run 100, 150 f | 123 / 630 = 0.19 | 20.15 | 20.22 |
| Park Joy 100, 150 f | 189 / 708 = 0.27 | 19.71 | 19.86 |
| `pool_pan_jaad_video_0194` 150, 150 f | 125 / 238 = 0.52 | 24.42 | 23.93 |
| `pool_chad_4_109` 150, 300 f | 311 / 235 = 1.32 | 24.61 | 22.26 |

With the evidence: Crowd Run and Park Joy still switch (116 of 150 frames
at half size, 119 before); jaad and chad stay at 720p (chad 600 f Default
24.55 → 24.77 dB, the arms of `refs.second` no longer switch). A stream
whose level never reaches the rate condition measures nothing and is
unchanged. Cost while measuring: a display upscale and two error sums over
the 720p luma (a box halving too at full size) every 8th frame.

Screen (AV1 Default vs c09528b6, `--clips adopt`, draw 2026-11-14, CBR):
L1 J −0.44% [−2.08, +0.97] n=24; L2 −0.40% [−0.68, −0.14] n=48; L3
(ladder) −0.14% [−0.26, −0.02] n=126 pooled → BETTER; 600-frame final
(keys every 10 s) −0.38% [−0.62, −0.17] n=31 → BETTER; no guards. Most clips
are byte-identical (never at the rate condition). Gains on static and crowd
content the old trigger halved (`pool_static_london_bus_540p` −5.5%,
`pool_otw_lots_064` −4.1%, `pool_fit_static_meva_school330_540p` −3.3%,
`pool_chad_4_109` −2.5%); losses on starved bodycam clips where the half
size had helped and the floor ratio sits above 0.3 (`pool_bodycam_knife_drawn_04`
+1.4%, `pool_external_antare_intruder_bwc_720p_540p` +1.3%,
`external_antare_market_720p` +1.0%): `down_floor_ratio` is a registered
parameter for the tuner. Long single key (`long_crowd_mot20_02`, 1500 f, 600
→ 80 → 600 kbps, full gate): down at 378 (347 before), up at 908 (same),
Y-PSNR 31.027 → 31.037, no drift. `static_recovery` passes.

## Cost

- Off path (`tools/dev/offpath_ab.sh --jetson`, 31 f crowd 720p CBR 600,
  every codec at Default and Fast, adaptive on: nothing switches): all
  streams identical; x86 instructions within -0.04..+0.01 % except AV1 Fast
  +0.08 % (a libc memcpy outside the encoder: I/O buffering differs; the
  encoder's own functions are unchanged); Jetson instructions +0.00..+0.02 %,
  cycles within their spread (-0.3..+0.6 %).
- Encoder while switched down: the source halving is the SIMD box kernel;
  the frame after a switch predicts scaled.
- Decoder (WASM SIMD128, node, one core, best of 5 per frame): Crowd Run
  100 kbps, switch down at frame 31: that frame 7.1 ms (neighbours 2.5 and
  0.9; 720p frames of the plain stream 3.2 median). Long run, switch up at
  frame 906 (720p from a 360p reference): 21.5 ms (neighbours 1.0 and 6.1)
  with the half-step path below, 29.6 ms before it; under the 33 ms frame
  time here, about 3.5x an ordinary 720p frame once per up-switch.
- Half-step scaled MC (`nc-dsp` `av1_mc/convolve.rs`, `predict_half_step`):
  a reference half the frame's size steps half a sample, so each output
  parity is an unscaled prediction at one fixed phase: four SIMD
  predictions interleaved, exact (blocks of 16 or more; smaller blocks keep
  4-tap kernels and stay scalar). Serves the decoder and the encoder.

## Next

- Food Market-like content at the ceiling's edge stays at full size; a
  bits-per-pixel start-up choice (code the first key at half size when the
  rate is far below what 720p needs) would save the first second on starved
  streams.
- Scaled MC other than half steps (down-switch frames: double steps; blocks
  under 16) is scalar in the encoder and decoder; SIMD for the double step
  would take the down-switch frame further, it is already cheap.

## Other codecs

The engine and policy are codec-neutral; a backend needs
`supports_scaled_references` / `set_frame_size`, a reference store, scaled
MC in its encoder and decoder, and its frame-size syntax.

- **VP9**: decoder has scaled references (`vp9_convolve_scaled`, libvpx
  vectors pass). Encoder: an own-picture-pipeline backend
  (`OWN_PICTURE_PIPELINE`): needs its own store of old-size references,
  scaled MC (the decoder's kernel), `frame_size_with_refs()` (§6.2.6:
  `found_ref` per reference, else explicit `frame_width_minus_1`), and
  `render_and_frame_size_different` + render size. VP9 allows 2x down / 16x
  up like AV1.
- **AV2** (AVM): reference scaling kept, superres dropped. `nc-av2` has no
  scaled-reference MC (decoder or encoder) and no frame-size override
  syntax: decoder scaled MC first (checked against avmdec/dav2d on a
  size-switching avmenc stream), then the encoder as VP9 (own-pipeline
  backend), explicit frame size + render size syntax.
- **VVC**: RPR. SPS `sps_ref_pic_resampling_enabled_flag` and
  `sps_res_change_in_clvs_allowed_flag`, per-PPS picture size and scaling
  window (the window keeps the display size); `nc-vvc` has no RPR at all
  (decoder or encoder), so it needs the RPR resampling filters (§8.5.6.3.2, 8-tap luma / 4-tap chroma with 1/16
  phases), and the encoder needs scaled MC. A new PPS per size; no key.
- **H.264 / HEVC**: no scaled references; switching needs a key frame and a
  new SPS (`set_resolution`), so only with strong hysteresis, if at all.

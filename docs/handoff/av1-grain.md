# AV1 film grain synthesis (experimental, `grain.enable`, off by default)

**Options (2026-11-10):** `--film-grain [STRENGTH]` in the CLI, `film_grain` /
`film_grain_strength` in the C API's `nc_encoder_config`, and a "Film grain"
checkbox for AV1 panels in the browser demo. All three go through
`nc_av1::enable_film_grain`, which refuses every codec but AV1.

Goal (Mark, 2026-11-10): at low rates our AV1 turns stochastic natural texture
(foliage, water spray, glitter, smoke) into "smoothed mush". Can AV1 film
grain synthesis put the texture impression back? This is the feasibility
probe, built cleanly enough to keep. It is **not adopted**: the result
depends on the content and needs Mark's eye (crops below).

Worktree `~/nanocodec-data/worktrees/av1-grain`, target dir
`~/nanocodec-data/targets/av1-grain`. Coordination: persist-aq works on AV1
smoothing at its source (CDEF/LR/partitions, block QP). Grain is the
decoder-side complement and touches none of that code. Its
[block-aq.md](block-aq.md) found that persistence AQ restores static
vegetation but leaves the waterfall as mush. The waterfall is exactly where
grain helps most, so the two may combine. Not yet measured together.

## Redesign 2026-11-10 (grain-fix): source noise, not coding loss

Mark found the grain far too strong. The coordinator measured midnight_sun
360p15, frame 30: the added grain was 4.68 RMS at 300 kbps and 2.74 at
1500 kbps, against ~1.4 RMS of source noise (source − hqdn3d). The first
design measured the **coding loss** (source − reconstruction) and replaced
all of it with noise. At low rates that loss is mostly lost structure, so
the grain grew as the rate fell. The model now follows libaom and measures
the **source's own noise**, so the bitrate no longer drives it:

- Denoiser: a 3x3 binomial blur of the source. The noise is what the blur
  removes, measured on flat blocks only.
- Flat blocks: the blurred 16x16 block, less a fitted shading plane, deviates
  by at most `grain.flat_structure` (2 levels) plus 0.5 × the block's noise,
  so that loud noise still counts as flat. The blur residual must also be
  near Gaussian: kurtosis ≤ `grain.max_kurtosis` (5). Thin twigs against the
  sky pass the blur as "noise" but are heavy-tailed, and this test rejects
  them. A gradient-anisotropy test (libaom's) was tried and did not
  separate them.
- Per bin: the **median** block variance. With the mean, one textured block
  that passed the tests (pan, frame 16) decided its bin and the gate.
- Cap: per bin, grain ≤ `grain.loss_cap` (1) × the noise that coding
  removed on the same blocks (the source's blur residual less the
  reconstruction's). At high rates the coded picture keeps the noise, so no
  grain is added on top of it.
- Gate: the capped value must reach `grain.min_strength` (now 1 level).
  `grain.strength` now scales the source noise (default 1, was 0.7).
- `clip_to_restricted_range` is now 0. With 1, every frame that carried
  grain also clipped source highlights above 235 (pan's sky is at about 250),
  and only those frames did, so the highlights flickered.

Model output per clip: per-bin source noise, the hqdn3d estimate for
comparison, and the grain added at 300 kbps and at the higher rate (dav1d
with grain vs `--filmgrain 0`, luma RMS over the frame at frame 30 and over
all 90 frames). Crowd and pan stop at ≤ 50 % of their source bitrate (749 and
1189 kbps), so their higher rate is 370 / 590 kbps, not 1500.

| clip | source noise, peak bin (ours) | hqdn3d est. | old grain 300 / high | new grain 300 | new grain high |
|---|---|---|---|---|---|
| midnight_sun | 1.17 (bins 0.4–1.2) | 1.38 | 4.68 / 2.74 | 0.74 (all 0.76) | 0 (capped/gated) |
| waterfall | none measurable (no flat area), 2.2–2.7 in the dark bin on some frames | 1.20 | 7.52 / 5.37 | 0 (gated) | 0 |
| crowd_mot17_09 360p30 | 2.0 (floor; others 0.35–1.6) | 1.36 | 2.85 / 2.65 | 1.22 | 1.20 |
| pan_jaad_0117 360p30 | 0.57 (sky 0.00) | 1.29 | 3.03 / 2.64 | 0 (gated) | 0 |
| smoke_sauna | 0.39 | 1.26 | 0 / 0 | 0 | 0 |

- The hqdn3d estimate also counts small-amplitude texture, so it is higher
  than ours wherever the clip has fine detail.
- Waterfall now gets no grain: its spray and rocks are texture, not noise.
  Synthesizing texture where coding smoothed it away needs a different
  (texture) model, and this design deliberately does not do that.
- Exactness: every grain stream decodes identically with dav1d, aomdec and
  ours, and dav1d `--filmgrain 0` matches our `--recon`. Off streams are
  byte-identical to the previous build.
- Encoder cost (x86 callgrind, midnight_sun, 30 frames, 300 kbps): grain
  on is +2.8 % instructions over off (3.379 G vs 3.286 G). The first model
  cost +0.9 %. The extra cost is the blur split and flatness tests on every
  16x16 block of each measured frame (key frames, every `grain.period`, and
  their recodes). Not yet measured on the Jetson.

Crops (2x nearest, frame 30, 300 kbps; source / off / new grain / old
grain / H.264) are in `~/nanocodec-data/results/av1-grain/crops-fix/`:
`waterfall_spray_2x.png`, `midnight_sun_foliage_2x.png`, `pan_jaad_2x.png`,
`crowd_2x.png`. On midnight_sun and crowd the new grain is subtle fine
noise; the old grain was coarse speckle. On waterfall and pan the new
output is identical to off.

## What it does

- `nc_analysis::grain`: a codec-neutral model of the source's noise (see
  above): the 3x3-blur residual on flat 16x16 blocks, block mean removed.
  The model has an AR filter (Yule-Walker equations on the noise's
  autocorrelation, lag ≤ 3), a chroma filter with a luma term, and per luma
  intensity bin (8 bins) the median noise std and the median std of the
  noise coding removed. It follows libaom's `noise_model.c` design,
  reimplemented and attributed. Statistics blend across frames
  (`grain.smoothing`).
- `nc_av1::grain`: model → `film_grain_params()` (AV1 §5.9.30):
  - AR coefficients quantised with libaom's shift rule;
  - scaling points from the target std (source noise capped by the loss,
    times `grain.strength`) ÷ the template's measured gain
    (`nc_dsp::av1_grain_template_rms`, averaged over 2 seeds);
  - chroma scaled as a function of luma (libaom's 128/192/256).
- Low delay:
  - a new `grain_seed` every frame (libaom's +3381 sequence);
  - new parameters on key frames and when a periodic re-measurement
    (`grain.period`, 16 frames) changes them;
  - otherwise `update_grain = 0` with `film_grain_params_ref_idx` = the
    frame's reference slot. The encoder tracks every slot's parameters, so
    temporal layers and LTR stay correct.
- RECODE: `plan` (in `filter_frame`) derives from committed state, and
  `commit` advances it.
- Content gate: no grain (`apply_grain = 0`, 1 bit) unless the capped
  luma noise std reaches `grain.min_strength` at some intensity (table above).
- Defaults when enabled: strength 1, lag 3, luma only (`grain.chroma = 0`).
  Chroma grain at full strength read as colour speckle on waterfall (old
  model).

## Exactness and identity

- Grain output is normative. Every grain stream above decodes identically
  with dav1d, aomdec and our decoder (MD5 of the grain-applied output).
- References stay grain-free.
- Default (off) streams are byte-identical to the parent build (midnight_sun
  300 kbps).
- **Harness: grain streams are scored grain-free** (2026-11-10), as in AOM's
  common test conditions and at Netflix. The nceval gate and its metrics
  decode AV1 with aomdec `--skip-film-grain`, ffmpeg-libdav1d
  `-export_side_data film_grain` (it then exports the grain and does not
  apply it) and our decoder `--film-grain 0`, so a grain stream passes the
  normal gate against `--recon`, and VMAF/PSNR measure the coded picture.
  The grain is judged by eye (crops). The verified-stream cache key carries
  `grain=off` for AV1, so hashes cached before the switch are not reused.
  The grain-applied output is still normative. Cross-check it separately
  (dav1d, aomdec and ours with grain), as the probes above do.

## Measurements of the first (coding-loss) model, superseded

360p15 lanczos from the SVT excerpts, 300 kbps CBR, 90 f.

VMAF v0.6.1 and PSNR-Y at native size, decoded with grain (dav1d).

| clip | off VMAF / PSNR | grain 0.7 | grain 1.0 | H.264 (ours) |
|---|---|---|---|---|
| midnight_sun | 58.17 / 26.09 | 56.20 / 25.61 | 54.33 / 25.17 | 53.34 / 25.32 |
| waterfall | 52.89 / 23.60 | 48.55 / 22.91 | 45.44 / 22.30 | 45.33 / 22.98 |
| lowlight_pp22 (TRAIN) | 90.96 / 38.49 | gated off | gated off | 89.79 / 37.79 |
| smoke_sauna | 91.76 / 43.75 | gated off | gated off | 90.52 / 43.13 |
| crowd_mot17_09 360p30 | 70.87 / 29.11 | 68.42 / 28.56 | | 68.85 / 28.48 |
| pan_jaad_0117 360p30 | 63.44 / 27.68 | 59.27 / 27.10 | | 58.91 / 26.96 |

- VMAF and PSNR drop, as expected for synthesized grain.
- Rate: CBR rates are unchanged. At fixed QP 200 (waterfall) the grain syntax
  cost +0.36% (17.7 B/frame), before `period` went from 8 to 16.
- Encoder CPU, Jetson jperf, 90 f: waterfall +2.55% instructions / +2.2%
  cycles; midnight_sun +1.35% / +1.6%. x86 callgrind, 30 f waterfall (period
  8): +4.9%. The cost is template generation for the gain (scalar nc-dsp code)
  plus the row correlations, and frames that rate control recodes pay it twice
  or three times.
- **Decoder CPU** (ours, Jetson, waterfall 90 f): 1.37 G → 3.71 G
  instructions, 0.53 G → 1.03 G cycles. `nc_dsp::av1_film_grain` is scalar
  and iterator-heavy. This matters for WASM decode, the primary browser path.
  It needs SIMD kernels (noise image, blend, scaling LUT apply) before grain
  can ship.

## Decoder speed implementation (2026-11-10)

The decoder now passes its existing `Dsp` instance into grain synthesis.
Templates use i16 storage with i32 AR accumulation; AR neighbourhood offsets and
nonzero coefficients are resolved once per template. Scaling tables and grain
templates were already computed once per frame. The changing `grain_seed` still
requires fresh templates; reusing a template solely because the other parameters
match would be incorrect.

Synthesis streams two reusable stripe buffers per enabled plane instead of
building three full-frame noise images. Disabled planes are copied directly.
Rows use shared scalar/AVX2/NEON/SIMD128 add-and-clip, chroma-indexing and overlap
kernels. Random draws, AR recurrence, horizontal-before-vertical overlap and
odd-size sample replication are unchanged. Kernel contracts and cross-platform
checks: [av1-grain-simd.md](av1-grain-simd.md).

Host callgrind, frozen 12-frame prefixes of the existing 360p streams:

| Stream | Before instructions | After instructions | Change |
| --- | ---: | ---: | ---: |
| waterfall grain | 648,031,753 | 295,662,578 | -54.38% |
| waterfall off | 250,045,426 | 250,043,699 | -0.0007% |
| midnight_sun grain | 630,031,343 | 276,371,187 | -56.13% |
| midnight_sun off | 231,623,826 | 231,622,497 | -0.0006% |

Against the corresponding grain-disabled streams, instruction overhead falls
from **159.17% to 18.24%** on waterfall and **172.01% to 19.32%** on midnight_sun.
These are instruction counts, not timing claims. The first 12 crowd frames do
not show an active-grain saving and are retained as an unchanged-output guard
(177,197,243 → 177,197,722 instructions).

All five prefixes match both dav1d and aomdec. Full-stream checks also match both:
waterfall/midnight_sun grain and off at 90 frames each, and crowd grain at 300
frames. The official 10-frame `av1-1-b8-23-film_grain-50` vector passes. All 80
independent libaom synthesis fixtures pass on scalar and AVX2, covering every AR
lag, overlap, chroma scaling and odd dimensions; AVX2 checkasm passes 1,071,752
cases, including 10,335 grain-row cases. All 80 full-frame fixtures and all
1,071,752 checkasm cases also pass on native NEON and Node SIMD128. Host,
aarch64 and WebAssembly clippy are clean.

Jetson hardware instruction counts over the full 90-frame streams confirm the
saving (minimum of two interleaved rounds; no timing claim):

| Stream | Before instructions | After instructions | Change |
| --- | ---: | ---: | ---: |
| waterfall grain | 3,710,305,598 | 1,771,437,725 | -52.26% |
| waterfall off | 1,371,212,773 | 1,371,214,574 | +0.00013% |
| midnight_sun grain | 3,572,082,478 | 1,622,131,146 | -54.59% |
| midnight_sun off | 1,228,925,191 | 1,228,925,786 | +0.00005% |

Native grain overhead falls **170.59% → 29.19%** on waterfall and
**190.67% → 32.00%** on midnight_sun. The latter is slightly above the
approximate 20–30% target; the primary waterfall case reaches it. Both frozen
native binaries reproduce the dav1d/aomdec output hashes. Native logs, repeated
counts and binary fingerprints are in `~/nanocodec-data/work/av1-grain-simd/` and
summarized in the linked SIMD handoff. Browser SIMD correctness is validated;
these native instruction results are not a browser timing claim.

Evidence: `~/nanocodec-data/work/av1-grain-control/{measure.json,measure.log,
full-hashes.json,full-check.log,host-check.log}`; scripts alongside reproduce
streamed output hashes and counts without decoded files. Baseline executable
SHA-256 `59a0fc8806c010bfb24d3f82d96f81729bc2b443fcacd9efe3ff2e3cf34d06b3`;
candidate `1920c8bad59070cb515521685495814aaec38c1b9716c060ff051e720a030718`,
controller/kernel commit `92f2328d`. No timing benchmarks were run.

## Visual verdict of the first model (crops in `~/nanocodec-data/results/av1-grain/crops/`)

All crops are 2x nearest. Panels: source, off, grain 0.7, (grain 1.0), H.264.

- `waterfall_spray_2x.png`, `waterfall_full_2x.png`: the clearest gain. The
  spray gets back a water-like texture where off is flat mush. The rocks pick
  up noise.
- `midnight_sun_foliage_2x.png`, `midnight_sun_water_2x.png`: mixed. The dark
  foliage gets texture but not leaves, and the water gets grain.
- `crowd_2x.png`: the floor looks closer to the source texture: good.
- `pan_jaad_2x.png`: worse. The clean sky and the buildings get noise. Grain
  is global per intensity: AV1 has no per-block grain switch, and bright sky
  shares its intensity bins with textured areas.
- Smoke and low light: gated off. At full strength, before the gate, grain
  made them noisier than the source.

My judgement: it helps the stochastic-texture case it was aimed at
(waterfall), is neutral to mixed on foliage, and hurts clean regions that
share an intensity range with lost texture. That is not "clearly better"
everywhere, so it stays off by default. Mark should look at the crops.

## Next steps (if Mark wants it)

1. Done by the redesign above (source noise on flat blocks, median per bin,
   loss cap). Open: noisy sources (real sensor noise, low light at full
   resolution) are where the model should earn its keep. The 360p test
   clips are downscaled and nearly noise-free, so no clip here has
   exercised it with real grain.
2. Harness support: done (grain-free scoring, above). Next, a long-GOP
   single-key run with grain on, for parameter churn and seed behaviour over
   900+ frames.
3. SIMD kernels in nc-dsp, each with a scalar reference and checkasm:
   - decoder synthesis (the big one);
   - the encoder's i16 row dot (`nc_analysis::grain::dot`, written to
     autovectorise for now);
   - template generation (or an analytic AR gain: the impulse-response
     energy).
4. Denoise before encoding (approved by Mark 2026-11-10): encode a
   denoised source and signal the removed noise as grain. **Probed, not
   built: no saving on the clips we have.** An offline prototype replaced
   every block the grain model calls flat (the same blur and tests) by its
   blur, then encoded at fixed QP 100 / 160 / 200, 90 frames:
   - midnight_sun: 5 % of blocks flat; size +0.04 % / +0.10 % / −0.25 %;
   - crowd_mot17_09 360p30: 15 % of blocks flat; size −0.18 % / −0.34 % /
     +0.24 %;
   - PSNR-Y against the original source moves by at most 0.13 dB.
   The 360p clips are downscaled and carry about 1 level of noise on a few
   flat blocks, so there is nothing to save. The engine plumbing (denoise in
   nc-encoder before analysis, the original passed to the backend so that
   grain is measured against it, an nc-dsp kernel with checkasm) is only
   worth building once a genuinely noisy real-time clip shows a saving,
   e.g. full-resolution low-light sensor footage. Measure that first, with
   the same prototype (`~/nanocodec-data/results/av1-grain/denoise.py`, a
   flat-block 3x3 blur on luma; `run.sh` there is the encode / decode /
   exactness / grain-RMS probe behind the redesign table).

## Carry-over

- **AV2 (AVM v1.0.0):** grain parameters move to a film grain model OBU
  (`obu_fgm.c`). It holds a list of models chosen per frame by `fgm_id`, with
  variable-width point and coefficient coding and a `block_size` flag. The
  model itself is AV1's (AR lag ≤ 3, scaling points, `cb_mult` /
  `cb_luma_mult` / `cb_offset`, overlap, restricted range).
  - Carries over: `nc_analysis::grain` and most of the AV1 conversion.
  - New work: the OBU writer and per-frame `fgm_id`, and synthesis in our AV2
    decoder, which rejects film grain today (`nc-av2/src/sequence.rs`).
- **VVC:** a film grain characteristics SEI (H.274). VVdeC applies it by
  default (`Lib/FilmGrain`, VFGS frequency and AR models; `--filmGrain 0`
  turns it off). Our VVC decoder does not, and H.274 synthesis is not
  bit-exact normative, so exactness checks would stop at the SEI syntax. The
  noise model would map onto the AR model (`model_id 1`) or onto frequency
  cut-offs.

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

## What it does

- `nc_analysis::grain`: a codec-neutral noise model of what coding removed.
  The noise is `source − reconstruction` (final, after the loop filters) on the
  16x16 blocks the reconstruction left smooth (mean |gradient| <
  `grain.flat_activity`), with each block's mean removed. The model has an AR
  filter (Yule-Walker equations on the noise's autocorrelation, lag ≤ 3), a
  chroma filter with a luma term, and a noise std per luma intensity bin (8
  bins). It follows libaom's `noise_model.c` design, reimplemented and
  attributed. Statistics blend across frames (`grain.smoothing`).
- `nc_av1::grain`: model → `film_grain_params()` (AV1 §5.9.30):
  - AR coefficients quantised with libaom's shift rule;
  - scaling points from the target std ÷ the template's measured gain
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
- Content gate: no grain (`apply_grain = 0`, 1 bit) unless the measured peak
  luma loss std reaches `grain.min_strength` (4 levels). Measured peaks:
  - midnight_sun 11.6, waterfall 14.7: grain;
  - smoke_sauna 1.6, lowlight_pp22 2.7, static_chirla, bodycam_airport: none;
  - crowd_mot17_09 and pan_jaad_0117 (360p30 at 300 kbps): grain.
- Defaults when enabled: strength 0.7, lag 3, luma only (`grain.chroma = 0`).
  Chroma grain at full strength read as colour speckle on waterfall.

## Exactness and identity

- Grain output is normative. Every grain stream above decodes identically
  with dav1d, aomdec and our decoder (MD5 of the grain-applied output).
- References stay grain-free.
- Default (off) streams are byte-identical to the parent build (midnight_sun
  300 kbps).
- **Harness gap:** `nceval`'s gate compares decoder output with our recon.
  With grain on, ffmpeg-libdav1d and aomdec apply grain, so a grain stream
  fails that gate. Before any nceval run with `grain.enable=1`, decode
  grain-free for the recon check (aomdec `--skip-film-grain`, dav1d
  `--filmgrain 0`, ffmpeg `-export_side_data film_grain`, a skip flag in our
  CLI). Separately, cross-check the grain-applied outputs of dav1d, aomdec
  and ours.

## Measurements (360p15 lanczos from the SVT excerpts, 300 kbps CBR, 90 f)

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

## Visual verdict (crops in `~/nanocodec-data/results/av1-grain/crops/`)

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

1. Gate and strength refinement. Measure how stochastic the loss is (its
   spectral flatness, or the source's local texture at that intensity), not
   just its size, and lower a bin's strength where most of its blocks are
   clean (sky).
2. Harness support (above). Then a long-GOP single-key run with grain on,
   for parameter churn and seed behaviour over 900+ frames.
3. SIMD kernels in nc-dsp, each with a scalar reference and checkasm:
   - decoder synthesis (the big one);
   - the encoder's i16 row dot (`nc_analysis::grain::dot`, written to
     autovectorise for now);
   - template generation (or an analytic AR gain: the impulse-response
     energy).
4. Optionally encode a denoised source when grain is on, so bits go to
   structure, not noise. Not tried.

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

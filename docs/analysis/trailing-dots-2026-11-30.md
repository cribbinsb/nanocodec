# "Trailing dots" on the demo's opening comparison (2026-11-30)

The owner reported visible trailing dots on the demo page's defaults; x264, at a lower
PSNR, shows fewer. This note records what plays, what was found and what was ruled out.
**The cause is not settled.** The brief's leading hypothesis was lone ±1 coefficients that
decimation removes. The evidence below rules it out, so no encoder change landed.

## What plays on load

`web/app.js` `OPENING_STREAM`: view A plays the pre-encoded x264 medium stream of
*Four People* (`xiph-four-people-x264-medium-854x480-30fps-400k`). View B is live
nanocodec **H.264 Default (medium)**, matched to it by `view-settings.js`
`matchingSettings`:

- 854x480 at 30 fps, 300 frames;
- CBR 400 kbps, peak 800, 1 s buffer;
- key interval 150;
- still-camera off, psy-rd off, BT.709 limited.

Source pixels are the hosted `clips/xiph-four-people-720p.mp4`, scaled as the page does
(`tools/web/source_frames.py`, through `make-reference-streams.py` `write_source`). The
equivalent CLI command (`web/options.js` `cliCommand`):

```
nanocodec encode --codec h264 --width 854 --height 480 --fps 30 --frames 300
  --intra-period 150 --qp 32 --bitrate 400 --peak-bitrate 800 --buffer-ms 1000
  --colour bt709
```

The deployed demo is built from c70afc70e (gh-pages `pkg/build.json`). Its native build
and HEAD 9e865dfac code **byte-identical** streams for this command (482 860 B). The
reconstruction matches ffmpeg's decode.

| stream | bytes | PSNR Y | U | V | YUV (6:1:1) |
|---|---|---|---|---|---|
| nanocodec H.264 Default | 482 860 (386 kbps) | 37.38 | 45.64 | 46.43 | 39.55 |
| x264 medium (the page's A) | 453 993 (363 kbps) | 35.41 | 42.78 | 43.64 | 37.36 |

## What the artifacts are (by inspection of local crops, never published)

Two kinds were found by viewing zoomed crops of reconstructions beside the source and x264:

1. **Speckle left behind a moving hand.** One example is the centre-left man's sweater,
   frames 171-176, macroblocks (27-29, 15-17). As the hand leaves, nanocodec leaves
   dark 1-2 pixel specks where it was. P_Skip and zero-residual macroblocks then copy them
   forward for several frames. x264 is clean there. The per-macroblock dump (a temporary
   local `NC_MB_DUMP` print, not committed) shows that the specks come from
   **Intra_8x8 macroblocks in P frames** (frames 171-174, sparse ±1-3 levels up to scan
   position 48), followed by skips. With `h264.intra8x8=1` (I_8x8 on key frames only) the
   specks at this spot are gone: +0.03 % bytes, -0.03 dB PSNR-Y on this clip. At other
   I_8x8 spots it made no visible difference.
2. **Salt-and-pepper texture on dark moving detail.** One example is hair at frame 77,
   macroblocks (34-36, 15-16). The reconstruction's high-frequency energy is above the
   source's in that region (Laplacian RMS 21.5 against the source's 14.0; x264 16.8),
   with more error (RMS 7.6 against x264's 6.4). These are dense inter blocks: many
   levels of 2-12 up to scan position 48. A lone-coefficient rule cannot touch them. No
   lever tried removed it (table below).

## Hypotheses tested

The table covers the demo encode only. A "≈" means that by eye at the crops above the
artifacts were the same as the default's.

| lever | bytes | PSNR-Y | artifacts |
|---|---|---|---|
| (a) decimation at x264/JM strength: `h264.eliminate_luma_8x8=4` | 483 103 | 37.28 | ≈ (lone-DC 8x8 blocks 33.6k → 3.2k) |
| (a) trellis off (`quant.trellis=0`) | 483 890 | 37.50 | ≈ |
| trellis on I_8x8 (`h264.trellis_i8x8=1`) | 483 467 | 37.40 | ≈ |
| CSF-weighted trellis (`quant.trellis_csf=2`) | 484 086 | 36.99 | ≈ |
| psy off (`decision.psy_strength=0`) | 483 511 | 37.40 | ≈ (hair HF 19.4) |
| variance AQ (`rate.aq_strength=1`, x264 has aq-mode 1) | 482 531 | 36.66 | ≈ |
| no QP cadence (`rate.cadence_period=1`, startup 0, leaf 0) | 491 313 | 37.20 | ≈ |
| no intra in P frames | 482 947 | 37.30 | worse (more speckle) |
| I_8x8 on key frames only (`h264.intra8x8=1`) | 482 985 | 37.35 | the sweater trail gone; hair ≈ |

- **(a) Lone small coefficients.** H.264 already has JM-style coefficient elimination,
  x264's DCT-decimate idea (`h264.eliminate_luma_8x8` 2.30, `_mb` 6, `_chroma_ac` 3.92;
  `nc-dsp` `h264_eliminate_luma_*`). Its 8x8 threshold rounds to 2; JM and x264 use 4.
  The default stream therefore keeps 33.6k lone-DC ±1 8x8 blocks (27 % of coded inter 8x8
  blocks). Raising the threshold to 4 removes 90 % of them, but the visible artifacts do
  not change. Elimination also runs before the trellis and is not re-run after it. The
  dump shows the trellis leaves lone ±1 levels behind, but they are not what is seen.
- **(b) Dirty skip.** It is real as a carrier: the specks persist through P_Skip and
  zero-residual macroblocks. However, their residual against the source is below the
  quantiser's zero bound, so an x264-style "residual quantises to zero" skip test accepts
  them too.
- **(c) Deblocking.** Default 0/0 is the same as x264's, and it is never skipped
  (`filter.deblock_skip_share` 1).
- **(d) Chroma.** No chroma speckle was seen. Chroma PSNR is 2.9 dB above x264's.

Frame-wide counts of isolated dots, made by several detectors, did **not** separate
nanocodec from x264. The detectors were:

- isolated high-pass error;
- flat-source 4x4 deviations;
- temporal dots;
- excess high frequency per 8x8 (mean 0.316 against x264's 0.288, blocks above 4: 1.73 %
  against 1.81 %).

The difference is local and is seen by eye, not in the frame-wide numbers.

## Open: what decides the fix

- **Where the owner sees the dots.** A timestamp, a region or a screenshot of the page
  would settle which of the two kinds above (or a third) is meant. Without it, a fix tuned
  to one crop risks overfitting to it.
- If it is kind 1, `h264.intra8x8` = 1 on medium is a candidate stream change. It needs
  the inclusion gate (both chips, CPU and BD-J on the CBR ladder) and a monotone ladder
  check. That requires a screen, so a budget decision.
- If it is kind 2, the lead is excess high-frequency detail in dense inter blocks at QP
  33-35 on dark texture. Next would be the 6-tap MC of a noisy reference, and inter 8x8
  levels beyond the dead zone. The levers tried here do not reach it.

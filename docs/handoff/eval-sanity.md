# Sanity report: handoff

Area: `eval/nceval/sanity/`, `eval/configs/sanity.json`. How to run it and
the rules are in `docs/PROCEDURES.md` ("Sanity report").

## State (2026-11-08)

Landed on `variance-integration` (d504c43; the streamed engine 601e12f/88085da
ported the sweep underneath it).
- Checks: ordering, outliers, tool activity (AV1 via aom-inspect; H.264 via
  libavcodec mb_type and MV export; HEVC slice headers only), key-frame size,
  per-frame decay, and harness (CBR misses, curves, anchor commands, clip caps).
- Sweep support: `--single-keyframe` (ip1key-tl1, in the long reference suite
  by default), `points_per_curve`, optional XPSNR, and a capped AV1 probe grid.
  Changed sampling is fingerprinted.

Run status (12:00): paused by the coordinator (slot contention). The default
30-minute set is `flagged-val`: the 7 flagged clips plus the natural VAL clips,
150 frames, 4 points; AV1/HEVC/H.264 defaults, SVT M12, openh264. It is
measured clip by clip, so a run that is cut short still leaves complete
comparisons. Stored so far: native-VMAF (`ip10s-tl1-vmaf-v1n`) AV1 curves for 8 clips
in `~/nanocodec-data/work/eval-sanity/sanity.sqlite`; the frozen binary
`work/eval-sanity/bin` is 4cad91d. Restart:
`work/eval-sanity/launch.sh --sets flagged-val --clip-range 1-7` (then 8-15), then
`python3 -m nceval sanity --only checks --sets flagged-val`. `long-gop` keeps
one clip (long_bodycam_airport_seg2); `short` (26 clips, Fast presets) is
over the budget on a shared machine.
The CDEF fix is now the AV1 default (AV1 Fast too), so the candidate presets
were removed.

## Findings so far (reported to the coordinator)

- AV1 bodycam_airport: Y-PSNR decays −0.028 dB/frame vs SVT's −0.016. The CDEF
  fix (now the AV1 default) brings it to −0.0155.
- AV1 key frames are ~3.4x SVT's size at the same qindex: I frames use only
  16x16 blocks.
- AV1 CDEF luma strength is 2–4 vs SVT's 10–15; chroma CDEF is nearly off. Even
  with the fix, only 16–43% of coded blocks get a non-zero strength.
- AV1 P frames have fewer 64x64/skip blocks than SVT, and less intra in P on
  moving content.
- cbr.py H.264 targets below the QP-51 floor (now excluded by b2d473a).
- long.json was stale: long_bodycam_airport contained two camera cuts.
  Regenerated as seg2/seg3.

Quick single-encode diagnostics: `work/eval-sanity/quick/quick_{decay,tools}.py`.

## Gotchas

- HEVC block-level activity needs a decoder-side parser (libavcodec exports
  none). Only SAO/deblock enables are checked.
- The decay threshold (−0.02 dB/frame) misses slower drift that the reference
  does not show. The reference-slope comparison is the stronger signal; look at
  the decay table, not only the flags.
- ffmpeg prints `-debug mb_type` maps for probe decodes too: `avc_tools`
  keeps the last N maps.

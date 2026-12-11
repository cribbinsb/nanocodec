# eval — the nanocodec evaluation library

The Python behind our measurements: clip sets, anchor configurations, the conformance gate,
the metric engine and the dev-screen helpers. Quality is scored from a decode of each stream by
one scorer, `tools/bench/score.py` (owner, 2026-12-09); the benchmark (`tools/bench`) and the
dev screens (`python3 -m nceval.quick`, which runs `tools/bench/devscreen.py`) are the tools
that measure. The encoder's reconstruction is used only for conformance identity.

```
eval/
  inventory/      scan of the source video folders (bitrates, classes)
  clipset/        selection files + extract.py: source video -> raw YUV clip set
  nceval/         the library (python3 -m nceval.quick, nceval.ctc, nceval.levers, ...)
    encoders/     one adapter per encoder configuration (the standards lens)
    conformance   two standard decoders per codec, bit-exact against the reconstruction
    metrics       the metric engine behind tools/bench/score.py (VMAF v1/MS-SSIM on VMAFx CUDA; libvmaf)
    bdj, bdrate   BD-J (the score: PSNR-YUV, VMAF v1, MS-SSIM in equal thirds), PCHIP BD-rate
    temporal      per-frame quality pulsing: flicker, worst runs, key pulses
  tests/          unit tests (python3 -m pytest tests)
```

Data lives outside the repo, under `$NC_DATA_ROOT` (default `~/nanocodec-data`).

## Methodology

The rules every measurement follows. The benchmark's are
`docs/benchmark-procedure.md`; the dev screens' are in our internal procedures ("Three-stage
checks", not published).

### Clips

- **Inventory** (`inventory/`): every source file in `/mldata/video` and
  `/mldata/tracking_original`, with its **source bitrate** and a content
  class (static, bodycam, drone, crowd, low-light, pan).
- **Clip sets** (`clipset/`): short native-fps excerpts at 360p–1080p
  (mainly 720p), balanced by class and converted once to raw YUV with a
  recorded hash.
- **Splits:** TRAIN tunes heuristics and thresholds; VAL confirms each
  change and is never screened on; the held-out set is used only for
  reported numbers. Every heuristic needs this split: early tuning overfit
  to single clips.
- **Synthetic noise:** clean clips plus calibrated sensor noise
  (`clipset/add_noise.py`), scored against the clean original
  (`docs/ARCHITECTURE.md` §1).
- **50% rule:** no test point above half the clip's source bitrate (many
  sources are already compressed).

### Anchors

Every anchor runs the same low-delay setup as ours: P frames only (no
B-frames, reordering or lookahead), one thread, fixed intra period, no
scene-cut keyframes, the same frame count, and temporal layers matched where
the anchor supports them. Each configuration is pinned explicitly in
`nceval/encoders/` (versions in `tools/anchors/versions.env`).

- **openh264-baseline** (the H.264 bar): `CAMERA_VIDEO_REAL_TIME`,
  `MEDIUM_COMPLEXITY`, Constrained Baseline / CAVLC, AQ, scene-change and
  background detection at their defaults (on), denoise and LTR off, frame
  skip off.
- **openh264-high:** the same with CABAC, `HIGH_COMPLEXITY` and all analysis
  on. openh264 has no 8×8 transform, so this is the best openh264 can do.
- **SVT-AV1 M12 `--rtc`:** the AV1/HEVC bar (`docs/ARCHITECTURE.md` §1); x264, x265,
  kvazaar, libaom and libvpx are reference points.
- **Preview operating point** (one product use case, reported separately and
  must not regress, not tuned for): openh264 `LOW_COMPLEXITY`, ≤512 px,
  about 6 fps, GOP 5, two temporal layers, 256 kbps. It needs constant
  parameter-set ids across IDRs (the CMAF writer otherwise cuts a segment
  every GOP) and no frame dropping.

### Metrics

The score is BD-J (`nceval/bdj.py`): the mean of the BD-rates on PSNR-YUV (6:1:1; each plane's
per-frame PSNR capped at 60 dB, libvmaf's 8-bit cap), VMAF v1 and MS-SSIM, in equal thirds,
over the range the two curves share. `nceval/metrics.py` documents the metric engine. No metric
is computed on a stream that failed the conformance gate.

### Diagnostics: the standard stats map

Every loss must be explainable without re-running anything heavy, so
bitstreams and per-frame data (bytes, type, layer, QP, per-frame quality) are
kept for every point. `nceval/streamstats.py` extracts a codec-neutral stats
map (bits by category, area by block size and mode, MV and transform
statistics) **decoder-side**, so it works the same for our streams and the
anchors'; usage in our internal procedures, "Inspect a stream" (not published).

## Quality under packet loss

`python3 -m nceval.losssim run|matrix|ltr|startup|checks|table` drives `nanocodec session`
(encoder + our decoder) through a lossy RTP network with receiver feedback and scores what the
viewer saw, through the shared scorer (internal notes, not published).

## Rules the harness enforces

- No test point above 50% of the clip's source bitrate (`clips.py`).
- No metric for a stream that did not pass the conformance gate.
- Fixed intra period and no scene-cut keyframes in every anchor config.

Removed on 2026-12-09 with the reconstruction-scoring path: the fixed-QP sweep, report, speed,
sanity, remeasure, scoreboard and reference commands (`python3 -m nceval sweep|...`), their
results database, and the tune studies.

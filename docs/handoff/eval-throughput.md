# Eval throughput (streamed points, CPU slots)

## State (2026-11-08)

- **Streamed point engine** (`eval/nceval/point.py`, `framepipe.py`): encoder
  `--recon /dev/fd/N` → per-frame MD5 + SHA-256 + metric sinks; each decoder
  (ffmpeg/JM/HM/dav1d/aomdec + optional our own) → `/dev/fd/N` → MD5 reader.
  No FIFOs (anonymous pipes cannot deadlock on open). No video file is written.
- **Metrics** (`metrics.py`) are streaming components (`PsnrMetric`,
  `XpsnrMetric`, `VmafV1Metric`, `NativeVmafMetric`) run by a `MetricSession`;
  the file APIs (`psnr`, `vmaf_v1`, `all_metrics`, ...) stream files through the
  same components. The reference is the clip itself (ffmpeg `trim`/`-frames:v`,
  libvmaf `--frame_cnt`, Python reads the prefix). `METRICS_REVISION` unchanged.
- **Gate** (`conformance.gate_stream`); `check_stream` remains as a file-writing
  wrapper only for `cbr.py` (rate-control agent to migrate), `decode_to_file`
  for `tune_rescore`.
- **CPU slots** (`slots.py`): flock'd slot files, all-or-nothing, memory floor.
- Ported: `tune` (measure_curve, calibration, cost preflight), `sweep`
  (recon MD5 sidecar `*.recon-md5.json` instead of `.recon.yuv`; metrics from
  the first standard decoder during the gate), `tools/dev/fastbd.py`
  (`PROTOCOL_REVISION` replaces the file hash: plumbing edits no longer
  invalidate saved anchors; saved anchors from before need regenerating once).

## Numbers (720p, 150 frames, crowd_mot17_09, load ~40-55)

| per point | old (HEAD 6fe4bdf) | streamed |
|---|---|---|
| wall | 92-126 s | 4.6-6.9 s |
| CPU (user+sys) | 16-22 s | 18-20 s (includes own-decoder gate) |
| peak RSS | 591 MB | 185 MB |
| bytes written | 2.70 GB | 1.4-2.1 MB (bitstream + logs) |

Identity: H.264/HEVC/AV1 all-metric JSON (summaries, per-frame, recon SHA)
byte-identical to HEAD with the full 300-frame clip as reference; fastbd
points identical; tune fixed-grid curves/manifests identical.

Old per-stage profile: VMAF v1 display copies 2×933 MB per point (57-130 s
wall for 9 CPU-s, all I/O), decoded/recon YUVs 3×207 MB, trimmed refs 207 MB.
ffmpeg decode is 0.35 CPU-s per point; `-threads 0` was 46 s wall under I/O.

## GPU VMAF

`anchors/x86_64/bin/vmaf-cuda` (libvmaf f85a853, CUDA 13.3, sm_120; build
dir `anchors/x86_64/build/vmaf-cuda-v3.2.1`, symlinks `src`/`include` because
its meson CUDA rules assume an in-tree build dir; needs nv-codec-headers in
`anchors/x86_64/src/nv-codec-headers`). It cannot run v1.0.16_3d0h: CUDA mode
requires every model feature to have a CUDA extractor and cambi/speed_chroma
have none. Streamed, the model features cost ~3 CPU-s and the two bicubic
upscales ~6 CPU-s per point; scale_cuda is not bit-identical. Not worth a
re-baseline.

## Later landings

- 4dda6fe: every harness subprocess at nice 19; 16 slots by default.
- 88085da: slots acquired before a point spawns its metric processes; one
  process holds at most max(2, pool/4) slots (FIFO among its threads);
  pool/2 since 2026-11-11 (one point per process had made screens serial).
- 7297311: gate policy (`gatepolicy.py`): `--gate full|sample`, the
  verified-stream cache (`~/nanocodec-data/run/verified`), gate level stored
  per result (`encodes.gate_level`, curve `gate_levels`, manifests, fastbd).
- Native VMAF v1 (METRICS_REVISION 5, `-vmaf-v1n` namespace): libvmaf on
  recon/reference at encoded geometry, no ffmpeg. `--vmaf-display` keeps the
  1080p protocol (revision 4, old namespace, identical numbers). XPSNR opt-in
  for native runs.
- Shared-cache concurrency (`cachefile.py`): two agents needing one point at
  once (a shared anchor) used to share its stream file, giving spurious
  conformance failures and missing files. Every temporary is now private
  (`sibling_temp`), every cache write atomic (`write_atomic`), and computing
  an entry holds `flock` on `<entry>.lock`, so a second requester waits and
  reuses the result (`get_or_create`, `identity_cached`): cbr/realuse points,
  rate and buffer probes, screen grids and points, fidelity caches; sweeps
  and remeasure lock per curve version (`curve_work`), and version cleanup
  skips a locked one. Rule: take an entry lock before CPU slots, never two
  in one thread. The results DB was already safe (WAL, busy timeout,
  transactions); the verified-stream cache already wrote unique temporaries.

## Next

- Shared screen runner (`nceval screen`) so agents stop copying point loops.
- cbr.py onto `nceval.point` (owner: rate-control agent).
- Calibrate slot weights (`VMAF_V1_SLOT_WEIGHT`) from measured CPU/wall.

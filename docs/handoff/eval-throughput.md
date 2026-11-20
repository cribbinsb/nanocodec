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

**Since 2026-11-12 points are scored by shared VMAFx servers from our patched
build (ext/vmafx-serve): see [vmafx-gpu.md](vmafx-gpu.md); the numbers
below are the per-process build's.**

**Default since 2026-11-11 (Mark): VMAFx on CUDA scores VMAF v1 and
MS-SSIM** (`NC_METRICS_BACKEND`, default `vmafx-cuda`;
`libvmaf-cpu` = pinned libvmaf + `nceval.msssim`). One VMAFx process per point
computes both (`metrics.VmafxMetric`): CUDA context creation costs ~0.45 s
per process. PSNR stays in numpy (exact; capped at 60 dB like VMAFx's psnr since
2026-11-20, 100 dB before). There is no fallback: a missing tool, GPU or CUDA extractor fails
the run with one message (`metrics._vmafx_self_check`, run once per process
on two synthetic frames; every report is checked for CUDA extractors, frame
count and finite scores). Concurrent GPU points are capped machine-wide by
`slots.gpu_slots` (NC_GPU_SLOTS, default 4 points). The backend is in no
fingerprint or cache key: stored values agree to their stored precision.
Real-use MS-SSIM is on every frame since 2026-11-11 (was every 4th); a
cached real-use result carries `ms_ssim_revision` and one from the old
protocol is re-measured when next used (`cbr.Bench._reusable`), never in
bulk; its key, and so every PSNR/VMAF v1 entry, is unchanged.

Parity (24 recons: H.264/HEVC/AV1/VP9, six 720p clips, two rates, 150
frames): VMAF v1 identical to libvmaf 3.2.1 at its printed 6 decimals
(24/24), float_ms_ssim within 2.2e-6 per frame, PSNR identical. Speed (720p
150 frames, loaded machine): libvmaf VMAF v1 1.97 s / 3.96 CPU-s; libvmaf
MS-SSIM every frame 26.5 CPU-s (nceval.msssim ~1/4 of that); VMAFx VMAF v1 +
MS-SSIM in one pass 1.86 s / 2.21 CPU-s. The GPU (RTX 5090) saturates at
~300 frames/s (~2 points/s) from ~4 processes; CPU per pass grows with
contention (1.0 / 1.5 / 2.8 / 4.0 CPU-s at 1 / 4 / 8 / 16 processes); VRAM
~300 MB per process.

Build (outside the repo: VMAFx is EUPL-1.2, run only as an external tool,
none of its code is in our tree; THIRD_PARTY.md):

```
git clone --depth 1 https://github.com/VMAFx/vmafx ~/nanocodec-data/ext/vmafx
# nv-codec-headers (MIT) installed into ~/nanocodec-data/ext/prefix
# meson from the venv ~/nanocodec-data/ext/mesonvenv
cd ~/nanocodec-data/ext/vmafx
CFLAGS=-I$HOME/nanocodec-data/ext/prefix/include CXXFLAGS=-I$HOME/nanocodec-data/ext/prefix/include \
  meson setup build-cuda core -Denable_cuda=true -Denable_sycl=false -Denable_zimg=false \
  -Denable_tests=false -Denable_docs=false -Denable_dnn=disabled --buildtype=release
meson compile -C build-cuda -j 8  # ~1 min; tool: build-cuda/tools/vmaf (NC_VMAFX overrides)
```

Built at VMAFx commit 1068c699 (1.0.0-rc.3), CUDA driver 13.3.

**Frame-0 fix (2026-11-12, default since):** the tool nceval runs is
`ext/vmafx-fix/build-cuda/tools/vmaf`, a git worktree of the clone at
1068c699 plus `ext/vmafx-patches/0001-cuda-wait-for-the-init-time-table-uploads-*.patch`
(branch `nc-fix-init-race`). Unpatched VMAFx scored frame 0's speed_chroma as
0 in some runs (an init-time upload raced the first frame's kernels), moving
frame 0's VMAF v1 by up to ~6.5 points and a 150-frame point's pooled VMAF v1
by up to ~0.04, run to run. Fixed frame 0 equals libvmaf 3.2.1 CPU. Build it as
above with `git -C ~/nanocodec-data/ext/vmafx worktree add -b nc-fix-init-race
~/nanocodec-data/ext/vmafx-fix 1068c699 && git -C ~/nanocodec-data/ext/vmafx-fix am
~/nanocodec-data/ext/vmafx-patches/0001-*.patch`, then `meson setup`/`compile`
in `~/nanocodec-data/ext/vmafx-fix`. Never rebuild a tool in place while runs use
it: build a new directory and switch `VMAFX_DEFAULT` (eval/nceval/metrics.py).

History: the libvmaf CUDA build (`anchors/x86_64/bin/vmaf-cuda`, f85a853)
cannot run v1.0.16_3d0h (no CUDA cambi/speed_chroma); VMAFx has them.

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
- Ungated points of our encoder never touch pixels in Python
  (`point.score_ungated`): the CLI logs per-plane SSE against the reference
  (`--sse-log`, `--sse-reference`; `EncoderPsnrMetric`, bit-identical PSNR)
  and writes `--display-recon` straight into VMAFx's stdin; no frame hashes
  without a gate. Python reader 0.5 -> 0.01 CPU-s per 720p 150-frame point.
  Gated points, Python-side metrics and pre-`--sse-log` builds keep the old
  fan-out.

## Next

- Shared screen runner (`nceval screen`) so agents stop copying point loops.
- cbr.py onto `nceval.point` (owner: rate-control agent).
- Calibrate slot weights (`VMAF_V1_SLOT_WEIGHT`) from measured CPU/wall.

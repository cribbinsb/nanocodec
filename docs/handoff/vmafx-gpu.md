# VMAFx on the GPU: throughput patches

VMAFx (EUPL-1.2, github.com/VMAFx/vmafx) scores VMAF v1 and MS-SSIM on CUDA for
nceval (`eval/nceval/metrics.py`, docs/handoff/eval-throughput.md "GPU VMAF").
We patch our local build. None of its code is in this repo (licence). The
patches live in `~/nanocodec-data/ext/vmafx-patches/`, in `git am` form, on top
of VMAFx 1068c699, and can be offered upstream as they are:

| patch | what | effect |
|---|---|---|
| 0001 | speed / cambi: wait for the init-time table uploads | **correctness**: frame 0's speed_chroma was 0 in ~10% of runs (VMAF v1 frame 0 off by up to 6.5) |
| 0002 | float_ms_ssim: per-scale term sums on the device, fixed order | MS-SSIM 5.7 s → 2.1 s per 300 frames, 4.4 → 1.0 CPU-s |
| 0003 | context-sharing runtime: no per-frame context barrier for libvmaf's own uploads, blocking sync, opt-in resource cache | needed by 0004; less CPU per run |
| 0004 | `vmaf --serve NAME` / `vmaf --via-server NAME ...` | one CUDA context for many runs: no ~1 s start-up and teardown per point |
| 0005 | CLI: raw .yuv read straight into the picture | one host copy per input frame less (user CPU 0.90 → 0.52 s per 300 frames) |
| 0006 | ADM scale-0 CM launch sized by SM count (2 rows per thread at 720p) | 0.41 → 0.10 ms per frame, exact |
| 0007 | CAMBI c-values: 2048 items per SM, 8-row chunks | 0.73 → 0.36 ms per frame, exact |
| 0008 | bounded server: ≤ 6 runs, memory gate, cache trim, drain/retire, status file | pool memory bounded (see "Server pool") |
| 0009 | server inputs passed as descriptors and relayed; heartbeats; stall timeouts | **no silent pool wedge** (see "Pool wedge, 2026-11-14") |
| 0010 | server generation (10); drains honoured only from a newer generation | **an older tree can no longer retire a newer pool** (see "Switching builds") |
| 0011 | `xpsnr` (CPU) and `xpsnr_cuda` extractors: XPSNR per frame and plane | XPSNR in the same pass, ~13 us of GPU per 720p frame (see "XPSNR") |

## Deployed builds (never rebuild one in place)

| directory | content | used by |
|---|---|---|
| `ext/vmafx` | upstream 1068c699, unpatched | nothing (kept for comparison) |
| `ext/vmafx-fix` | + 0001 (branch `nc-fix-init-race`) | default from 90ac3a80 |
| `ext/vmafx-serve` | + 0001-0004 (detached at 1766d5e) | default from c405d7ec |
| `ext/vmafx-serve2` | + 0001-0007 (detached at 7633a58) | default from fddcf433 |
| `ext/vmafx-serve3` | + 0001-0008 (detached at f649cfa) | default from 2026-11-12 |
| `ext/vmafx-serve4` | + 0001-0009 (detached at a1da8a5) | default from bfc67534 |
| `ext/vmafx-serve5` | + 0001-0010 (detached at dd65533), generation 10 | default from the 0010 landing |
| `ext/vmafx-serve6` | + 0001-0011 (detached at ae647a2), generation 10 (0011 does not touch the server) | default from the 0011 landing (`VMAFX_DEFAULT`) |
| `ext/vmafx-nc` | development tree (branch `nc-perf`) | experiments only: it is rebuilt in place |

A new build goes into a new directory and is made current by a blue-green
swap, `python3 -m nceval gpu-swap <dir>/build-cuda/tools/vmaf` (see "Blue-green
swaps" below): no restart, no idle queue. `VMAFX_DEFAULT` in
`eval/nceval/metrics.py` is only the fallback when there is no pointer file;
move it in a later commit so fresh trees agree. Build any of them with the recipe in
eval-throughput.md ("GPU VMAF"): `git -C ~/nanocodec-data/ext/vmafx worktree add
<dir> 1068c699 && git -C <dir> am ~/nanocodec-data/ext/vmafx-patches/000*.patch`,
then run `meson setup` / `meson compile` in `<dir>`.

## How nceval runs it

`metrics.vmafx_command`: each point runs `vmaf --via-server NAME <usual
arguments>` with the encoder's reconstruction on its stdin. The client passes
its stdin descriptor and arguments over an abstract unix socket to the `vmaf
--serve NAME` process (it starts that process if none is listening) and exits
with the run's status. Since 0009 the client also passes its FIFO inputs
(the reference) as descriptors. The server moves each input into its own
pipe with splice(), so the frames are still not copied in user space.

- **Server name.** NAME is `nc-vmafx-<uid>-<dev>-<inode>-<mtime>-<k>`, so a
  rebuilt binary never reaches an old server. `k` is chosen at random from
  `NC_VMAFX_SERVERS` (default 1 since 2026-11-28). Several servers once
  spread the CUDA driver's per-context launch lock; with today's kernels the
  card time-slices the servers' contexts instead, and one server scores the
  most (see "Server count, 2026-11-28").
- **Server lifetime and limits.** A server holds the device's primary
  context and caches device and pinned buffers, streams, events and modules
  across runs (`VMAFX_CUDA_RESOURCE_CACHE`). It runs at most 8 runs at once
  (about 0.4 GB of device memory each at 720p) and exits after 120 s idle.
  Its messages go to `/tmp/vmaf-serve-NAME.log`; a failing client names that
  file.
- **One process per point.** `NC_VMAFX_SERVER=0` goes back to one process per
  point (same scores).
- **GPU slots.** `NC_GPU_SLOTS` now defaults to 16 (it was 8).
- **Paths must be absolute.** Arguments must be absolute paths: the server
  does not share the client's working directory. nceval only passes absolute
  paths.

## Server pool: lifecycle, memory, failures (2026-11-12, after two GPU-full incidents)

Two incidents filled the card (32 of 32.6 GB). In both, orphaned or
long-lived servers of serve / serve2 held 4-6 GB each, because their
resource cache kept every geometry's buffers for good. Separately, metric
failures had been turning into silently missing points. The rules now
(`eval/nceval/gpuserve.py`, patch 0008):

**Pool.** One pool per build per user, `NC_VMAFX_SERVERS` servers (default
3). Concurrent points beyond what the pool runs at once wait in the
servers, so no more servers start.

**A server's limits.**
- At most 6 runs at once.
- A run starts only while the card has 1.5 GB free. Otherwise it waits (up
  to 10 min, then fails with exit 87).
- Unused cached device and pinned buffers are capped at 1 GiB each; past
  that, all of them go back to the driver.
- It exits after 60 s idle.
- Its footprint is ~0.5 GB plus ~0.2 GB per live 720p run (~0.4 GB at
  1080p), plus the cache cap: at most ~4 GB per server, ≤ 12 GB for the
  pool.

**Switching builds (one way, since 0010).** Every build has a server
generation: `vmaf --serve-generation`, the number of the patch that last
changed the server. serve5 is 10; builds without the flag (serve3, serve4)
count as 0. Servers publish it in their status file, and `gpu-status` shows
it. When a process makes its first point with the default build
(`gpuserve.drain_older_builds`):
- If a live server of a NEWER generation exists, the process fails at once
  with `MetricFailed`: "your eval tree is older than the live scoring build
  ...; rebase onto variance-integration". It never drains the newer pool.
- Otherwise it drains every server of an OLDER generation
  (`vmaf --drain-server`). A drained server finishes its runs, refuses new
  ones (exit 86, "retired: a newer VMAFx build is the default") and
  re-executes into a stub without CUDA that keeps the name for 6 h. Clients
  of the old build therefore fail loudly instead of restarting it.
- Servers of the same generation are left alone; they exit when idle.
- The server enforces the direction too. A drain request carries the
  sender's generation, and a generation-10+ server honours it only from a
  strictly newer generation. Drains from builds without a generation are
  ignored, and the refusal is logged. Old servers ignore the extra word, so
  a newer build still retires them.

Why (2026-11-14 ~16:15): a process from an eval tree older than bfc67534
(serve3 default) ran the old rule, "drain every other build". It drained the
newer serve4 pool into retired stubs, so every current-tree job failed as
retired until the coordinator killed the stubs. Trees from before 0010 still
run the old rule, but they can no longer retire a generation-10 pool. At
worst they start or drain pools of their own builds. Builds before 0008
(serve, serve2) ignore drain requests entirely: they stop after their idle
time, or are killed by hand (check `nceval gpu-status` first).
**Bumping:** a patch that changes the server or the protocol raises
`VMAF_SERVE_GENERATION` to its own patch number, in a new build directory.

**Loud failures.**
- Every metric failure is `metrics.MetricFailed`, never a `ProcessFailed`:
  a failing metric process, an out-of-memory or refused run, a broken
  report.
- A failure that shows up as the encoder dying on a broken pipe into the
  metric is converted too (`point.raise_metric_failure`).
- Before this, `realuse` counted such a point as the encoder refusing it,
  and the point went missing without an error. That is what made a block of
  tuning results inconclusive. The run that wanted the point now fails with
  the metric's message.
- Test: `test_a_metric_dying_under_the_encoder_fails_the_point_loudly`.

**Status.** `python3 -m nceval gpu-status` lists every server (any build),
with its state, runs, waits, done/failed counts, GPU MiB and idle time.
Each server publishes `/tmp/vmaf-serve-NAME.status`, and logs to
`/tmp/vmaf-serve-NAME.log`.

## Pool wedge, 2026-11-14 (patch 0009)

**What happened.** For ~15 min the whole pool scored nothing: all 16 GPU
slots were held by points waiting on their servers, and load fell to 0.5.
One client and its encoder had been stuck the same way for ~2 days. Killing
the three serve3 servers released everything.

**Root cause.** Up to 0008 the client passed only its stdin; the server
opened every other input by path, on the run's thread, when the run
started. nceval's reference is usually a FIFO (`clipframes.ClipFrames`,
`svcbase.ScaledFrames`), and opening a FIFO for reading blocks until a
writer opens it. When a point was torn down while its run was still queued
in the server (killed client, failed encoder, any exception), the server did
not notice and started the run later. Its open() of the reference FIFO then
waited for a writer that no longer existed. ClipFrames.close() stops its
writer first and deletes the FIFO up to seconds later, so the path was still
there. That thread blocked for ever and kept its slot. Each such teardown
leaked one of the server's 6 slots. Once all 6 had leaked, the accept loop
blocked in `begin_job` (it waited for slots itself), every new client
waited for a reply, its encoder blocked on a full pipe, and so on up the
chain. Two leaked threads (blocked open, no client) were seen on the live
serve3 pool while this was being diagnosed.

Reproduced with a small stress test (scratch tool; 640x360, 150 frames, 8
concurrent points, a server with 2 slots, ~1 in 3 clients killed at random
while running or queued, the FIFO kept in place): serve3 leaked both slots
(2 threads in `wait_for_partner`, running=2 with no clients) and the
following points hung. serve4 under the same load: 28/28 surviving points
correct, 4 killed, running=0 waiting=0 at the end, no thread in a FIFO
open.

**Fix (0009).**
- The client opens `/dev/stdin` and every FIFO argument itself, with
  `O_NONBLOCK` so it never waits for the writer. It passes them to the
  server as SCM_RIGHTS descriptors (argument `vmaf-serve-input:K`). The
  server never opens a FIFO by path.
- The server splices each input into a pipe of its own, which the scorer
  reads as `/dev/fd/N`. It waits for data with poll(), never in open(). The
  relay sees every byte. If the client hangs up, or no input byte moves for
  `RUN_STALL_SECONDS` = 180 s, it ends the scorer's inputs (the scorer stops
  at once) and answers status 88. The slot is freed when the scorer has
  ended.
- A queued run waits on its own thread, never in the accept loop. It is
  dropped as soon as its client is gone. Drain requests are therefore seen
  even when the server is full.
- Heartbeats every 5 s while a run waits (slot, GPU memory) or makes
  progress. A client that hears nothing for `CLIENT_STALL_SECONDS` = 240 s
  fails with status 88 and names the server and its log, so even a wedged
  server surfaces within minutes.
- `nceval gpu-status` shows each server's count of stalled runs.

**Timeouts.** 180 s is a wide margin over the longest legitimate gap
between input bytes: an encoder's start-up plus its first frame (with
lookahead), or one frame of a slow anchor, which takes a few seconds at
1080p on a loaded machine. The client's 240 s is longer than 180 s plus one
heartbeat, so a stalled run's own verdict from the server arrives first.
Both are named constants in `vmaf_serve.cpp`.

**Verified (2026-11-14).**
- Scores: 16 runs (2 main-set 720p clips x x264 CRF 30/42 x 100 frames,
  reference read directly and through a FIFO, serve3 and serve4). Every
  per-frame VMAF v1 feature and MS-SSIM value is identical.
- Stalls: a producer that stops after 10 frames (FIFO held open) fails with
  status 88 after 180 s; the server ends with running=0 and one run counted as stalled. A SIGSTOPped server's client fails with
  status 88 after 245 s.

**Build.** `git -C ~/nanocodec-data/ext/vmafx worktree add --detach
../vmafx-serve4 f649cfa`, then `git am` 0009 (serve5: `../vmafx-serve5
a1da8a5`, then 0010; or start from 1068c699 and
`git am 000*.patch`). Then the meson setup / compile from eval-throughput.md
"GPU VMAF".

## Results are unchanged

Test set: 12 clips (main set, including 1080/1030/960x720) x 3 rates (x264
CRF 26/34/42) x 150 frames, every per-frame VMAF v1 feature and MS-SSIM
(`scratchpad .../bench/verify.py`).

- **Patched builds agree with each other.** `vmafx-serve` through 4 and
  through 8 concurrent server runs, and `vmafx-serve` direct, are all
  bit-identical to `vmafx-fix` on every value of every frame of all 36
  streams. The fixed-order MS-SSIM sums happened to round identically here;
  the contract is determinism (fixed order) plus a match to the raster-order
  sum within double rounding.
- **0001 against unpatched VMAFx.** Frames 1 and later are identical. Frame 0
  now equals libvmaf 3.2.1 CPU at 6 decimals on all 36 streams, and 10 runs
  gave zero variation. Before the fix, 15 of 144 stream-runs had frame 0
  wrong. The pooled VMAF v1 shift was at most 0.044 per 150-frame point, and
  J_real of the old runs against the fixed tool was between -0.002 % and 0.
  Cached points stay valid.

## Throughput (RTX 5090 shared with other jobs; load average 40-58 on 32 threads)

| 720p, 300 frames, one process | before (vmafx-fix) | after (vmafx-serve) |
|---|---|---|
| VMAF v1 | 2.34 s, 2.7 CPU-s | 2.54 s, 2.8 CPU-s |
| MS-SSIM | 5.68 s, 6.2 CPU-s | 2.13 s, 2.8 CPU-s |
| VMAF v1 + MS-SSIM | 7.03 s, 7.4 CPU-s | 2.46 s, 2.5 CPU-s |

| aggregate, 720p VMAF v1 + MS-SSIM | before | after |
|---|---|---|
| 8 processes / runs (CLI, 300 frames) | 164 fps | 440-473 fps (4 servers) |
| 16 runs (CLI) | n/a | 586-600 fps (4 servers) |
| nceval point, 150 frames, alone | 4.6 s (34 fps) | 0.85 s (142 fps) |
| nceval, 8 points at once | 127 fps, 8.6 s per point | 414 fps, 2.4 s per point |
| nceval, 16 points at once | n/a | 550 fps, 4.0 s per point |

With CUDA MPS and 8 servers, 32 concurrent runs reached 945-1646 fps (noisy).
MPS is not enabled by default; see "Next" below.

## Where the time goes (nsys, 2026-11-12)

Before the patches, one 720p VMAF v1 + MS-SSIM pass per frame cost:

- ~2.3 ms of kernels;
- 24 MB of MS-SSIM terms read back to the host (7.1 GB per 300 frames), plus
  ~10 ms of host time adding them up;
- one `cuCtxSynchronize` per frame;
- ~124 kernel launches.

Each process also paid ~0.85 s to start (context, modules, pinned pool) and
~0.4-1 s to tear down: `cuMemFree` / `cuMemFreeHost` take 10-40 ms each
because they synchronise the device. On a 150-frame point, those fixed costs
were larger than the scoring itself. Separate processes also time-slice the
GPU (one context at a time), which is why 4-8 processes saturated at about
300 fps.

After the patches, the GPU still does not limit throughput:

- **The kernels are serial and latency-bound.** These kernels dominate the
  time, and they use 30-120 blocks on 170 SMs:
  - `adm_cm_line_kernel_8` and `adm_cm_aim_line_kernel_2` (ADM scale 0):
    ~0.4 ms each;
  - `cambi_cvals` x5: ~0.7 ms in total;
  - `speed_linalg`: ~0.2 ms.

  One run therefore manages about 400 frames/s of GPU work at about 2%
  occupancy. In a server with 16 runs the kernels overlap only ~2x (sum of
  kernel time / union-busy time = 2.05), and the GPU is busy 57% of the
  time.
- **Kernel launches are the limit.** There are ~124 per frame. With 16 runs
  sharing one context's driver lock, each launch averaged 58 µs of host time.
  That is why more servers (separate contexts) help, and MPS helps more.
- **Rough roofline.** VMAF v1 + MS-SSIM at 720p is a few hundred MFLOP and
  some tens of MB per frame. At 5090 rates that is about 20 µs per frame, so
  the card could reach tens of thousands of frames/s. The achieved ~600 fps
  is about 1-2% of that. Launch overhead and serial kernels set it, not
  bandwidth or compute.

## Step 2 (2026-11-12): wider kernels, direct reads

Per-frame GPU kernel time of one 720p VMAF v1 + MS-SSIM run, measured with
nsys on one process: 2.39 → 1.71 ms in total (union 2.05 → 1.43 ms). The
remaining large kernels are:

- `adm_cm_aim_line_kernel_2`, 0.46 ms. Fewer rows per thread do not help;
  its per-thread column loop is the cost, so it needs a column split with a
  second, exact reduction pass.
- `cambi_cvals`, 0.36 ms.
- `speed_linalg`, 0.22 ms (4 blocks).

Results are bit-identical to `ext/vmafx-fix` on all 36 verification streams,
both direct and through servers at 4 and 8 concurrent runs. Throughput on the
loaded, shared machine:

| | serve (0001-0004) | serve2 (0001-0007) |
|---|---|---|
| CLI, 16 runs over 4 servers (median of 3) | 716 fps | 851 fps |
| one process, 300 frames | 2.46 s | 1.77 s |
| nceval, one 150-frame point | 0.85 s | 1.10 s (noise) |
| nceval, 8 / 16 points at once | 414 / 550 fps | 630 / 786 fps |

### Tried and not adopted

The diff is in `ext/vmafx-patches/experiments/frame-graphs-and-stream-per-thread.diff`.

- **Per-frame CUDA graphs** (stream capture of submit-all, then
  `cuGraphExecUpdate` and one `cuGraphLaunch`). This needed:
  - capture-scope tracking of events and streams;
  - dropping waits on events of earlier frames;
  - a copy kernel in place of 2D device copies, because 2D memcpy nodes
    cannot be updated;
  - a reader/writer lock against `cuCtxSynchronize`, which invalidates
    other threads' captures.

  The results were identical and there were 2 instantiations per run, but
  capture plus update cost 11-13 ms of host CPU per frame under 16
  concurrent runs, against 3.5-4.3 ms with plain launches. Throughput did
  not change (578-607 vs 596-632 fps).
- **One stream per run** (all of a run's streams aliased) and
  **`CUDA_DEVICE_MAX_CONNECTIONS=32`**: no measurable change.
- **Server CPU per frame** at 16 runs is about 4 ms.

What limits throughput now:

- Long, serial kernels.
- The GPU is time-sliced with the other jobs' CUDA contexts. Pre-server
  per-process VMAFx runs and ubon_workerd were active during every
  measurement, so absolute fps here is a lower bound.

## Open ticket: run-to-run non-reproducibility (2026-11-13)

The independent re-run found the GPU scorer not reproducible on 8 of 144 chart points: sequence VMAF moved by up
to 0.037 and single frames by up to 5.5 between runs on bit-identical pictures (against stock libvmaf 3.2.1 on CPU
it otherwise agrees exactly on 200 points: VMAF diff 0, PSNR-YUV 7e-15 dB, MS-SSIM 3.9e-6;
`work/independent/gpu-check/gpu_check.csv`). Suspect a reduction-order or init race in a CUDA extractor; until
fixed, public text says scores are reproducible to about 0.04 VMAF at sequence level.

## XPSNR (patch 0011, 2026-11-17)

**What.** `--feature xpsnr=fps=F` adds `xpsnr_y`, `xpsnr_cb`, `xpsnr_cr` per
frame (dB, capped at 100). `fps` is required: it picks the temporal high-pass
(first order up to 30 Hz, second order above). nceval pools a sequence as the
paper does, the square-mean-root of eq. (10) (`metrics.sequence_xpsnr`), and
combines the planes 6:1:1 (`xpsnr_yuv`).

**From the definition, not from ffmpeg.** Helmrich et al., "A study of the
extended perceptually weighted peak signal-to-noise ratio (XPSNR) for video
compression with different resolutions and bit depths", ITU Journal: ICT
Discoveries 3(1), 2020. FFmpeg's xpsnr filter is LGPL: none of its code was
read or used. The details the paper leaves open were measured with that
filter as a black box, on synthetic pictures (flat frames, single pixels,
checkerboards at chosen positions), and follow its behaviour:
- block size N = 4 round(32 sqrt(W H / (3840 x 2160))) (44 at 1280x720, 64 at
  1080p, 20 at 640x360);
- the picture's outermost row and column are not filtered, and a block's
  activity is averaged over its filtered samples only;
- frames before the first count as black (frame 0's temporal term is |s|);
- activity floor 1 (eq. (8)'s a_min at H_s's 4x scale), a_pic of eq. (12);
- each block weight rounded to 0.01; eq. (16)'s smoothing (in place, raster
  order) for pictures of at most 640x480 samples.
Scope: 8-bit 4:2:0 up to 2048x1280; larger pictures (the paper's
downsampled high-pass, eq. (14)) are refused at init.

**Structure.** `feature/xpsnr_score.h` holds all the scoring (weights,
smoothing, per-plane dB) for both extractors. Each backend only reduces a
frame to per-block integer sums (activity, filtered samples, SSE per plane):
`feature/xpsnr.c` on the CPU, one kernel per frame on CUDA
(`cuda/xpsnr/xpsnr_score.cu`, one CUDA block per XPSNR block, no atomics, a
3-slot luma history ring on the device). The CPU and CUDA twins are
bit-identical (every value, 4 clips plus a 150-frame 720p clip).

**Validation against ffmpeg 7.1.1 (8.0.1 gives identical output).** x264
QP 34, 30 frames of crowd_mot17_09 (1280x720, 30 fps), crowd_mot20_04
(1030x720, 25), texture_aerial3200_720p (1280x720, 59.94),
texture_stockholm_360p (640x360, 59.94; smoothing), and 150 frames of
crowd_mot17_09: per-frame max |difference| 0.0047 dB (y, u, v), sequence
(pooled) at most 0.0011 dB. The residual is not systematic in sign; its
cause is not known (likely the weight rounding or float order).

**Cost.** nsys, 150 frames at 720p with VMAF v1 and MS-SSIM: the XPSNR kernel
takes 12.8 us per frame against 1.59 ms of all kernels (0.8 %), plus one
~20 KB copy per frame; host CPU rose by ~0.5 ms per frame (0.07 s per
150-frame point, noisy: load ~55 on the PC). VMAF v1 and MS-SSIM
values are identical with and without it, and identical to serve5. The CPU
extractor (the lens workers' scorer) takes ~8 ms per 720p frame.

**Backfill (2026-11-18, after release 0.3.0).** The 0.3.0 refresh re-measured
only the families whose build changed, plus the zero lines; every other family
(kept builds, all reference encoders and their tuned twins) kept pre-XPSNR points,
and a family's BD-XPSNR is shown only when every clip it counts carries XPSNR
(`chart.reported_pair`). On the held-out charts no family at all got it: the
cloud sessions scored a few families each and judged which clips need low rungs
on those alone, so the other clips' low rungs (of the zero lines too) were scored
by `chart render`, which did not record XPSNR. Fixed: `aws_heldout_chart.py
score-cloud --record` scores every family on its recorded build and judges low
rungs on the whole chart, and `chart render` records XPSNR on any point it has to
measure (`Bench.stored_xpsnr`). Backfilled: the dev chart by `chart measure` at the
recorded builds (frame bits identical to the stored points) and the fresh held-out
chart from its kept streams on rented c7a.metal (references re-encoded there, bits
identical too). The held-out "all" chart was finished the same day (one more `score-cloud --record`
session, with the plotted tuned twins).

**Fixed QP views (2026-11-19).** The held-out fresh Fixed QP view's 14 reference
families had pre-XPSNR points: `nceval.fixedqp gap --clipset` re-measured them (cached
rate probes give the same quantizers; points without XPSNR are re-measured) and `site`
rebuilt the record from the 0.4.0 gap files plus that run: every earlier figure came out
identical, the 14 gained BD-XPSNR. The CTC lens (`qp`, the headline chart) never scored
XPSNR: its runs were on the build box, which has no VMAFx, and the worker deletes each
stream once scored, so nothing could be re-scored. Every lens curve was coded again on
the build box with the CPU XPSNR extractor (the serve6 tool and its two libraries
copied to `~/nanocodec-data/xpsnr-cpu-serve6` and synced; `NC_VMAFX` points at it), HM-19.0
and VVenC v1.14.0 built there from their tags (`~/nanocodec-data/ctc-refs`, passed as
`local --references`), HM's WestWindEasy QP 22 left out (`--skip`: the stored curve never
had it). `lens-rows --reported-only` then adds XPSNR (and `xpsnr_clips`, the sequences
it is over) to each row whose other figures the re-run reproduces. Every point's rate
matched the stored one except HM (4 of 71 points, rates within 0.1 %; figures unchanged
at the data's rounding) and VVenC (12 of 72 points, within about 1 %; PSNR-YUV -48.5
became -48.6), whose row was re-measured whole (`--remeasured`). H.264 Slow ran from the
release tree (`nc-remote run --worktree`): its preset changed after 0.4.0 (e866fbaa3), and
the harness takes preset values from the tree, not the binary.

**Clip subset (owner, 2026-11-18).** On a few clips a strong encoder's XPSNR curve
does not overlap the zero line's at all (x264 medium `--tune psnr` scores several dB
lower on XPSNR). BD-XPSNR therefore averages the clips where it can be computed and
reports how many (`chart.reported_pair`, CSV `xpsnr_clips`, the explorer's "over
N/M clips"); BD-J stays over all its clips.

## Next (in expected order of gain)

1. **CUDA graphs per extractor and frame**, or batching several frames per
   launch. This cuts the ~124 launches per frame, which are the cap of one
   server.
2. **Spread ADM scale-0 CM over rows/columns.** It is exact: the per-row sums
   are integers, so a second pass can round them. Add more chunks for
   `cambi_cvals`, and parallelise `speed_linalg`. This lowers the latency of a
   single run.
3. **MPS** (`nvidia-cuda-mps-control -d` with a short pipe directory such as
   `/tmp/...`; the socket path must stay under 108 characters). It lets the
   servers' kernels run concurrently; it measured 2-3x at 32 runs. It is
   machine-wide state, so it was left off.
4. **Fuse the MS-SSIM reduction into `ms_ssim_vert_lcs`.** This drops the term
   planes altogether.

## Server count and the frame fan-out, 2026-11-28

**One server beats several.** VMAFx alone (720p VMAF v1 + MS-SSIM, 900-frame
runs through `--via-server`, idle card): 1 run 697 frames/s; 4-6 runs on one
server 1464-1487; 24 runs on one 1498, on three 1275, on eight 1193. At 540p
(600 frames): 24 runs on one 1628, on eight 1412. The card saturates at
about 4-6 concurrent runs of one context; more contexts only time-slice.
End to end, `tools/bench/score.py` direct mode on 180 bench streams (540p,
six codecs, 24 workers, our decoder): 8 servers 997-1001 frames/s (108 s),
1 server 1344 (80 s), every score identical. `gpuserve.POOL_SIZE` is now 1,
and `fleet.py score` (localscore) always runs the service's server count
(`gpuscore.VMAFX_SERVERS`), not an inherited `NC_VMAFX_SERVERS`.

**Frame fan-out (eval/nceval/framepipe.py).** Scoring prebuilt streams pumps
each decoded frame through Python. A fresh 1-3 MB buffer per frame plus a
`bytes()` copy (page faults on every allocation) and a second xxh3 of each
frame in `HeldFrameSink` were most of the Python CPU. Frames are now lent
(one reused buffer, a read-only view released after each frame; a sink that
keeps one copies it), `HeldFrameSink` is the gate's hash sink, and a raw clip
from a rotated start reaches its FIFO by `sendfile`. 164-point VVC quick
batch (53,300 frames, 4 points at once): Python 174 -> 116 CPU-s, wall
113 -> 102 s, every per-frame score identical.

**What bounds a quick now.** One point runs at about 90 frames/s (median):
its single-thread decode (ffmpeg VVC ~200 frames/s alone), its window's
shared source decode and the fan-out, while the card can take ~1500. Four
GPU slots therefore use ~35 % of the card; eight points in one process gave
595 frames/s against 520 (GIL and CPU contention). The remaining levers are
CPU per point (decoder threads, a native fan-out), not the GPU.

## Blue-green swaps, 2026-11-29

Owner, 2026-11-29: a new scoring build never waits for an idle queue. The build
new points score on is named by `~/nanocodec-data/ext/vmafx-current` (one line,
the tool's absolute path; `gpuserve.CURRENT_BUILD`), which `metrics.vmafx_tool`
reads for every point: `NC_VMAFX` (a pin) first, then the pointer, then
`VMAFX_DEFAULT`. A point is one VMAFx run whose command, and so its build and
server, is fixed when it is built, so no point is ever scored half on one build
and half on the other. Points already running finish on the old server, which
exits once idle.

    python3 -m nceval gpu-swap NEW/build-cuda/tools/vmaf [--pair REF DIST WxH FPS]...

1. **Identity first.** A built-in synthetic pair (640x360, 24 frames: gradient,
   moving noisy texture, blocking and banding, so every feature, CAMBI and
   SpEED included, scores non-zero) and each `--pair` (real decoded streams) are
   scored with the production arguments (VMAF v1 with CAMBI's options, MS-SSIM,
   XPSNR, `--precision max`) by the current build and by the new one, directly
   and through the new build's server. `frames`, `pooled_metrics`,
   `aggregate_metrics` and `feature_backends` must be equal; any difference
   refuses the swap and leaves the pointer alone. About 5 s.
2. **Generation.** A new server generation is refused without `--allow-drain`:
   its first point drains the old pool, so a job pinned to the old build would
   fail as retired. A kernel-only change keeps the generation and drains nothing.
3. **Swap:** the pointer is replaced atomically (write, then rename).

Bench passes (`tools/bench/localscore.py`) are pinned: a run resolves its build
once, checks it against `proven-scorers.json` (D19) and gives every pass
`NC_VMAFX` set to it, so a swap never moves a pass. A run started after a swap
to a build not yet in `proven-scorers.json` is refused, as before; run
`verify_scorer.py` for the new build (cloud spend) or decide whether a swap's
bit-identity to a proven build counts as proof (owner decision, open).

After a swap: add the new build directory to `tools/dev/retention.toml` and mark
it (`retention.py mark`); keep the old build until no job pins it.

## GPU code audit, 2026-11-29

Question (owner): are there obvious bottlenecks in the VMAF / MS-SSIM / PSNR GPU
code? nsys on one direct 720p run (FourPeople, 150 frames, x264 CRF 34, the
production arguments with XPSNR; card otherwise ~5 % busy), plus code reading.

Per 720p frame: 1.72 ms of kernels, 127 launches, one H2D upload of each
picture (2.76 MB: reference + distorted, pinned, ~14 GB/s), 22 KB read back,
~1.2 stream syncs.

| kernel group | us/frame | share | launches/frame |
|---|---|---|---|
| ADM CM (`adm_cm_aim_line_kernel_2` 462, `i4_..._aim_..._fused` 158, `adm_cm_line_kernel_2` 147, `i4_adm_cm_line` 27) | 794 | 46 % | 8 |
| CAMBI (`cambi_cvals` x5 342, radix hist/scan x25 19, the rest 49) | 410 | 24 % | 65 |
| SpEED (`speed_linalg` 219: 4 blocks of 64 threads, the eigenvalues on one thread) | 276 | 16 % | 7 |
| MS-SSIM (`vert_lcs` 76, decimate 33, reduce 30, horiz 23) | 170 | 10 % | 22 |
| motion, XPSNR, ADM DWT/CSF | 71 | 4 % | 25 |

Findings, in order of what they could buy:

1. **The GPU does not bound today's scoring.** One run keeps the card "busy"
   (any kernel running) 82 % of the time at ~600 frames/s while using a few of
   its 170 SMs: `nvidia-smi` utilisation of 80-90 % means one or two runs in
   flight, not a full card. One server saturates at ~1500 frames/s (4-6 runs,
   2026-11-28) while a quick point runs at ~90 frames/s, bound by its CPU decode
   and fan-out (section above). GPU kernel work raises the ceiling, not today's
   throughput.
2. **ADM CM is half the kernel time** (0.79 ms). `adm_cm_aim_line_kernel_2`
   loops over columns per thread; a column split with a second integer pass
   is exact ("Next" item 2). Expected: ~0.3 ms (~20 %) off a run's latency,
   more ceiling if the server is SM-bound at saturation. Needs a VMAFx patch,
   the identity check, then `gpu-swap`.
3. **CAMBI is half the launches** (65 of 127; 25 are radix hist/scan steps of
   ~0.8 us each). The server's ceiling at ~1500 frames/s is ~190k launches/s
   through one context, so launches are the likely ceiling: fusing CAMBI's
   radix passes per scale (-20 launches) would lift it by up to ~15 %.
   Per-frame CUDA graphs were tried (2026-11-12) and cost more host CPU.
4. **SpEED's `speed_linalg`** (0.22 ms, 4 blocks) runs the eigen solve on one
   thread to keep speed.c's operation order; a parallel solver changes the
   order, so it cannot stay bit-identical. Leave it.
5. **Reference-side reuse is not worth it.** CAMBI is no-reference (distorted
   only; FR-CAMBI is out of scope in VMAFx). The reference-only work is the
   motion kernel (9 us), the reference half of SpEED's channels, ADM's
   reference DWT and CSF denominators and MS-SSIM's reference pyramid: about
   150 us (~9 %) of kernel time, and it shares launches with the distorted
   side, so caching it saves neither launches nor latency, only SM time, at
   the cost of a cross-run cache in the server.

No waste found in transfers: each picture is uploaded once, from pinned memory;
MS-SSIM and XPSNR read the same device pictures as VMAF (no re-upload).
**PSNR is not on the GPU**: dev points take it from the encoder's `--sse-log`
or Python (`PsnrSink`); only `score.py`'s direct mode asks VMAFx for it.
**NVDEC** gave identical frames but no less CPU (aws-cost-guide.md, score.py
OURS_DECODER_ENV): the frames still cross to the host for the FIFO into VMAFx.
It only pays with decode to device memory handed to VMAFx's device import
(`core/src/cuda/import_*.c`), a larger change.

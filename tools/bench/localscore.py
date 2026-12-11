"""Score a bench run's streams on this PC's GPU (`fleet.py score`, BP-4.0 D16, T25).

The scoring is `score.py` itself, with its `vmafx` backend: the same decodes, V9/V10/V23
checks and record layout as a scoring box. VMAF v1 and MS-SSIM come from the existing GPU
scoring service of the dev tools (`nceval.metrics`, `nceval.gpuscore`), or, with
NC_SCORE_BACKEND=libvmaf, from score.py's `libvmaf` backend on this PC's CPUs (the scoring
boxes' backend, the same numbers; no GPU guard or service place, the same workers and memory
caps); nothing here scores.
What this module adds is where and how that runs:

  - the standard decoders (JM, HM, VVdeC, dav1d, vpxdec, aomdec, avmdec: for a stream ours
    refuses; score.py `decode` picks) and `vmaf` are this PC's own x86_64 builds
    (LOCAL_DECODERS), not the run's `stage/bin`, which holds the timing machine's encoders
    (aarch64 for a Graviton series); the pinned ffmpeg 8.0.1 is first on PATH for ffprobe's
    packet sizes only, never a scoring decode;
  - the GPU's guards (`nceval.gpuscore`): a place in the one scoring service, free GPU memory
    to start, the service's CPU and memory slice; a guard that fails refuses the pass, saying how to fix it,
    never a fallback to the cloud;
  - as many scoring workers as the PC can take now (`nceval.scoringspeed.scoring_workers`:
    min(24, free cores), at least 4; NC_LOCAL_SCORE_WORKERS overrides), each pass reporting
    its rate against the PC's reference rate (owner, 2026-12-10);
  - the clips a pass needs are decompressed into the pass's own directory, deleted after it;
  - `--follow MINUTES`: passes repeat while streams still arrive (scoring beside encoding),
    and stop once a pass finds nothing new for that long;
  - Scoring is not verification (D18, D19): verifying a VMAFx build (V27: a sample scored
    again by libvmaf 3.2.1 on a cloud CPU box, compared per frame) is the separate procedure
    tools/bench/verify_scorer.py, which records the build in PROVEN_SCORERS. A pass no longer
    refuses an unrecorded build (owner, 2026-12-03: "just delete the fucking 'verified
    scorer' bollocks check entirely if it takes more than 5 minutes to fix 'properly'"; a
    rebuilt VMAFx had stopped every pool_ab scoring chunk).
"""

from __future__ import annotations

import argparse
import copy
import json
import math
import os
import random
import re
import shutil
import subprocess
import sys
import time
from collections import defaultdict
from pathlib import Path
from typing import Callable

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "eval"))
from nceval import gpuscore, perframe, scorerphases  # noqa: E402
from nceval.gpuserve import POOL_SIZE_ENV  # noqa: E402
from nceval.metrics import REAL_METRICS_REVISION, VMAFX_ENV  # noqa: E402
from nceval.scoringspeed import (PROCESSES_ENV, REFERENCE_FRAMES_PER_S, rate_line,  # noqa: E402
                                 scoring_workers)
from score import DECODE_IN_MEMORY_ENV, MEMORY_BUDGET_ENV  # noqa: E402  (the pass's scorer)

#: The pinned ffmpeg 8.0.1 (procedure section 7): ffprobe's packet sizes, no scoring decode.
PINNED_FFMPEG_DIR = Path(os.environ.get("NC_DATA_ROOT", Path.home() / "nanocodec-data")) / \
    "anchors" / "x86_64" / "build" / "ffmpeg-n8.0.1"
#: The PC's decoders for every run, whatever the timing machine's architecture (decoding is
#: deterministic: a Graviton series' streams decode the same here).
LOCAL_DECODERS = Path(os.environ.get("NC_DATA_ROOT", Path.home() / "nanocodec-data")) / \
    "anchors" / "x86_64" / "bin"
#: The in-memory decodes a pass holds at once (score.py's MEMORY_BUDGET_ENV, its ByteBudget;
#: NC_LOCAL_SCORE_DECODE_BUDGET overrides), sized from the work (coordinator, 2026-12-10: a
#: budget of half the available memory over two passes, 8.1 GiB, held 9 of 20 workers waiting
#: for memory, 1,015 frames/s against 1,482 at 20 GiB): every worker can hold the pass's
#: largest decode at once, capped at DECODE_BUDGET_CAP_SHARE of the memory available at the
#: pass's start (a pass already running has taken its share from it). When the cap binds, the
#: workers are cut to fit (`pass_budget`). History: 2026-11-29 two unbounded passes pushed the
#: PC into the memory pressure systemd-oomd kills at, so the decodes stay bounded, and the
#: pass's scope cap (`pass_memory_max`) is the budget plus PASS_OVERHEAD_BYTES.
DECODE_BUDGET_ENV = "NC_LOCAL_SCORE_DECODE_BUDGET"
DECODE_BUDGET_CAP_SHARE = 0.6
#: A pass's memory beyond its decodes: the interpreters, the decoders' working memory, the
#: VMAFx client and the staged clips' page cache (the 2026-11-29 cap less its budget).
PASS_OVERHEAD_BYTES = 3 << 30


def available_bytes(meminfo: str | None = None) -> int:
    text = meminfo if meminfo is not None else Path("/proc/meminfo").read_text()
    mem = dict(line.split(":", 1) for line in text.splitlines())
    return int(mem["MemAvailable"].split()[0]) * 1024


def pass_budget(workers: int, largest_decode: int,
                meminfo: str | None = None) -> tuple[int, int, str]:
    """(decode budget, workers, a one-line reason) for a pass whose largest stream decodes
    to `largest_decode` bytes: each worker holds one decode and score.py's per-worker
    allowance, so `workers` of them at once; capped at DECODE_BUDGET_CAP_SHARE of
    MemAvailable, the workers cut to fit when the cap binds. DECODE_BUDGET_ENV overrides."""
    from score import PC_WORKER_OVERHEAD_BYTES  # noqa: PLC0415  (the pass's scorer)
    per_worker = largest_decode + PC_WORKER_OVERHEAD_BYTES
    if os.environ.get(DECODE_BUDGET_ENV):
        budget = int(os.environ[DECODE_BUDGET_ENV])
        return budget, workers, f"decode budget: {budget / 2**30:.1f} GiB ({DECODE_BUDGET_ENV})"
    cap = int(available_bytes(meminfo) * DECODE_BUDGET_CAP_SHARE)
    need = workers * per_worker
    if need <= cap:
        return need, workers, (f"decode budget: {need / 2**30:.1f} GiB = {workers} workers x "
                               f"{per_worker / 2**30:.2f} GiB (the largest decode and its "
                               f"worker), within {DECODE_BUDGET_CAP_SHARE:.0%} of available "
                               f"memory ({cap / 2**30:.1f} GiB)")
    fit = max(1, cap // per_worker)
    return fit * per_worker, fit, (f"decode budget: {fit * per_worker / 2**30:.1f} GiB, "
                                   f"workers cut {workers} -> {fit}: {workers} x "
                                   f"{per_worker / 2**30:.2f} GiB is over "
                                   f"{DECODE_BUDGET_CAP_SHARE:.0%} of available memory "
                                   f"({cap / 2**30:.1f} GiB)")


def cpu_decode_bytes(encodes: list[dict], sizes: dict[str, int], run: Path, tool: Path) -> int:
    """The largest decode the pass's CPU path holds (I420 bytes; `sizes`: pixels per stream):
    streams NVDEC decodes inside the scorer (score.py `nvdec_eligible`) hold none, so only the
    others count. A stream NVDEC refuses is decoded on the CPU instead: within the budget, or
    alone when it is larger (ByteBudget), inside the scope's PASS_OVERHEAD_BYTES."""
    from nceval import gpudecode  # noqa: PLC0415  (the PC only)
    from nceval.codecs import Codec  # noqa: PLC0415
    jobs = {j["id"]: j for j in json.loads((run / "jobs.json").read_text())}
    on_device = on_gpu() and gpudecode.enabled() and gpudecode.tool_decodes_bitstreams(tool)
    cpu = [sizes.get(r["id"], 0) for r in encodes
           if not (on_device and gpudecode.nvdec_codec(Codec(jobs[r["id"]]["codec"])))]
    return max(cpu, default=0) * 3 // 2


def pass_memory_max(budget: int) -> int:
    """The pass's scope cap: its decodes and PASS_OVERHEAD_BYTES."""
    return budget + PASS_OVERHEAD_BYTES


#: Passes scoring at once on the PC: the scoring service's memory cap is raised to hold them
#: and a quick's command (`gpuscore.ensure_slice`). A pass beyond them waits for a place
#: (`pass_places`) instead of being OOM-killed. Four, as many as the scorer's turns
#: (pool_ab.TURNS): at two, two of the four turns waited for a pass place, and each small
#: pass's CPU phase (staging its clips, decoding VVC/AV2) left the GPU under 40 % between
#: passes (2026-12-11, the progress check's BOTTLENECK); the server's run cap (six) still
#: bounds the GPU work.
LOCAL_PASSES = int(os.environ.get("NC_LOCAL_SCORE_PASSES", "4"))
#: A new pass is admitted only while the PC has this much memory available: four passes'
#: decodes and clip staging must not push it into the pressure systemd-oomd kills at
#: (coordinator, 2026-12-11: 12 GB; about 32 GB is available on a working day).
PASS_MIN_AVAILABLE_BYTES = 12 << 30
#: Seconds between the memory checks of a pass waiting for that memory.
PASS_MEMORY_POLL_S = 15
#: The passes' places, beside the scoring service's own places (gpuscore.queue_dir).
PASS_PLACES_DIR = "local-passes"
#: A pass whose score.py was killed (a signal: the OOM killer or systemd-oomd) is scored again
#: from the stored streams up to this many times in all; it never re-encodes anything.
PASS_ATTEMPTS = 3
PASS_RETRY_S = 30
#: V27's sample: this share of a pass's scored streams, at least V27_MIN, every codec in it.
V27_SHARE = 0.01
#: Scorer builds (the VMAFx tool's SHA-256) already shown to agree with libvmaf 3.2.1 on CPU
#: (V27, D19): {sha256: the proof's file}. Kept durable beside the bench runs.
PROVEN_SCORERS = Path(os.environ.get("NC_DATA_ROOT", Path.home() / "nanocodec-data")) / \
    "bench" / "proven-scorers.json"
V27_MIN = 20
#: V27's tolerances: VMAF v1 per frame at libvmaf's printed precision (6 decimals); MS-SSIM
#: per frame within 1e-5; PSNR per plane per frame within 1e-4 dB (exact sums against
#: libvmaf's).
V27_VMAF_DECIMALS = 6
V27_MS_SSIM_TOLERANCE = 1e-5
V27_PSNR_TOLERANCE_DB = 1e-4
#: The V27 cloud box's limits (one small Graviton scoring box per pass).
V27_BUDGET_USD = 0.5
V27_LIFETIME_MIN = 40
#: Seconds between `--follow` polls for newly settled streams.
FOLLOW_POLL_S = 60


class ParityFailure(SystemExit):
    """V27 refused a pass: its scores are not merged."""


class PassKilled(SystemExit):
    """A pass's score.py ended on a signal (killed for memory): the streams are still stored,
    so the pass is scored again (`score_local`)."""


def stream_codec(rec: dict, jobs: dict[str, dict]) -> str:
    return jobs[rec["id"]]["codec"]


def unscored(base: Path, scored: set[str], ids: set[str] | None, rescore) -> list[dict]:
    """The series' encode records to score now: one per id, with a stream, not yet scored
    (or exactly `ids`)."""
    records = []
    path = base / "encodes.jsonl"
    if path.exists():
        records += whole_records(path.read_text())
    # A running series keeps its records per machine until `merge` at the run's end; reading
    # them here lets `--follow` score beside encoding (`stream_src` names the stream in its box).
    for box in sorted(b for b in base.glob("box*") if (b / "encodes.jsonl").exists()):
        for r in whole_records((box / "encodes.jsonl").read_text()):
            if "stream" in r and (box / r["stream"]).exists():
                records.append({**r, "stream_src": f"{box.name}/{r['stream']}"})
    encodes = list({r["id"]: r for r in records
                    if "stream" in r and "canary" not in r and "reference" not in r
                    and "check" not in r}.values())  # BP-4 check sets are timing checks only
    if ids is not None:
        return [r for r in encodes if r["id"] in ids]
    return [r for r in encodes if rescore(r, scored)]


#: A series-long cache of decompressed source clips (owner, 2026-11-26: decompressing every
#: pass's clips again, 6.5 GB for a VC-1K pass, held each pass for minutes). Unset: per pass.
CLIP_CACHE_ENV = "NC_BENCH_CLIP_CACHE"
#: The clip cache's size, least recently used out (owner, 2026-12-10: it had grown to 76 GB of
#: raw YUV): a few passes' clips. A clip used within CLIP_CACHE_IN_USE_S is never removed (a
#: pass running beside this one links it).
CLIP_CACHE_CAP_BYTES = 8 << 30
CLIP_CACHE_IN_USE_S = 3 * 3600
#: The PC's metric backend (score.py's): `vmafx` (the GPU scoring service, the default) or
#: `libvmaf` (libvmaf 3.2.1 on this PC's CPUs, the scoring boxes' backend: the same numbers,
#: procedure section 7, V27). An explicit choice, never a fallback (owner, 2026-12-10: the GPU
#: may belong to another project's job); a pass's records name the backend that scored them.
SCORE_BACKEND_ENV = "NC_SCORE_BACKEND"


def score_backend() -> str:
    """The metric backend the PC's passes score with (SCORE_BACKEND_ENV)."""
    from score import LIBVMAF_BACKEND, VMAFX_BACKEND
    backend = os.environ.get(SCORE_BACKEND_ENV, VMAFX_BACKEND)
    if backend not in (LIBVMAF_BACKEND, VMAFX_BACKEND):
        raise SystemExit(f"refused: {SCORE_BACKEND_ENV}={backend!r}: expected "
                         f"{LIBVMAF_BACKEND} or {VMAFX_BACKEND}")
    return backend


def on_gpu() -> bool:
    """Whether the PC's passes score on the GPU scoring service (`score_backend`)."""
    from score import VMAFX_BACKEND
    return score_backend() == VMAFX_BACKEND


TWIN_CHIP = {"c8i": "c8g", "c8g": "c8i"}


def twin_streams(run: Path, base: Path) -> dict[str, Path]:
    """sha256 -> stream file in the same run of the other chip (bp4-x-c8i <-> bp4-x-c8g), for
    the streams that exist there."""
    chip = run.name.rsplit("-", 1)[-1]
    if chip not in TWIN_CHIP:
        return {}
    twin_run = run.with_name(run.name[: -len(chip)] + TWIN_CHIP[chip])
    twin_base = twin_run / "series" / TWIN_CHIP[chip]
    out: dict[str, Path] = {}
    files = [twin_base / "encodes.jsonl", *twin_base.glob("box*/encodes.jsonl")]
    for f in files:
        if not f.exists():
            continue
        root = f.parent
        for r in whole_records(f.read_text()):
            if "stream" in r and "stream_sha256" in r:
                for path in (root / r["stream"], twin_base / r["stream"]):
                    if path.exists():
                        out.setdefault(r["stream_sha256"], path)
                        break
    return out


def twin_shas(run: Path) -> set[str]:
    """The stream SHA-256s the other chip's run recorded (whether or not its files are here)."""
    twin_base = twin_series(run)
    if twin_base is None:
        return set()
    return {r["stream_sha256"] for f in [twin_base / "encodes.jsonl",
                                         *twin_base.glob("box*/encodes.jsonl")] if f.exists()
            for r in whole_records(f.read_text()) if "stream_sha256" in r}


def whole_records(text: str) -> list[dict]:
    """The JSON lines of `text` that parse; a line still being copied from a machine, or cut
    short by a killed writer, is left out (it is read again on the next pass)."""
    out = []
    for line in text.splitlines():
        if line.strip():
            try:
                out.append(json.loads(line))
            except ValueError:
                continue
    return out


def stage_clips(run: Path, clips: set[str], target: Path) -> None:
    """The pass's clips, decompressed from the run's stage: into the series' clip cache
    (CLIP_CACHE_ENV, linked from `target`), else into `target` itself."""
    target.mkdir(parents=True, exist_ok=True)
    cache = Path(os.environ[CLIP_CACHE_ENV]) if os.environ.get(CLIP_CACHE_ENV) else None
    for name in sorted(clips):
        out = target / f"{name}.yuv"
        if out.exists():
            continue
        prepared = run / "stage" / "clips" / f"{name}.yuv"
        if prepared.exists():  # a raw reference the caller prepared (pool_ab, refcache)
            out.symlink_to(prepared.resolve())
            continue
        source = (run / "stage" / "clips" / f"{name}.yuv.zst").resolve()
        if cache is None:
            subprocess.run(["zstd", "-d", "-q", "-f", str(source), "-o", str(out)], check=True)
            continue
        # keyed by the compressed source, so two runs' different cuts of one name never mix
        kept = cache / f"{name}-{source.stat().st_size:x}-{source.stat().st_mtime_ns:x}.yuv"
        if not kept.exists():
            cache.mkdir(parents=True, exist_ok=True)
            partial = kept.with_suffix(f".part{os.getpid()}")
            subprocess.run(["zstd", "-d", "-q", "-f", str(source), "-o", str(partial)], check=True)
            partial.rename(kept)
        os.utime(kept)  # used now: evicted last
        out.symlink_to(kept)
    if cache is not None:
        evict_clip_cache(cache)


def evict_clip_cache(cache: Path, cap: int = CLIP_CACHE_CAP_BYTES,
                     in_use_s: float = CLIP_CACHE_IN_USE_S) -> None:
    """The least recently used clips out of `cache` until it is under `cap`; a clip used in
    the last `in_use_s` stays (another pass may be reading it)."""
    clips = []
    for path in cache.glob("*.yuv"):
        try:
            st = path.stat()
        except FileNotFoundError:
            continue
        clips.append((st.st_mtime, st.st_size, path))
    total, now = sum(size for _, size, _ in clips), time.time()
    for used, size, path in sorted(clips):
        if total <= cap or now - used < in_use_s:
            break
        path.unlink(missing_ok=True)
        total -= size


def link_stream(source: Path, target: Path) -> None:
    """`target` names the stream file `source`: a hard link, so the pass keeps its streams when
    a running series' merge moves them out of their box directory (2026-11-27: bp4-fasthist-c8i
    merged mid-pass; every later stream's symlink dangled, was refused and was listed as a
    decoder bug); a symbolic link across file systems."""
    try:
        os.link(source.resolve(), target)
    except OSError:
        target.symlink_to(source.resolve())


def one_per_stream(todo: list[dict], keys: dict[str, str]) -> list[dict]:
    """One record per score key (`score_keys`: the stream against its own reference and
    window; the first): many history days' builds code byte-identical streams for unchanged
    presets (bp4-fasthist-c8i: 38,949 distinct streams of 60,059), and a pass scores them all at
    once, before `copy_known` can see the first one's score. The others are copied on the next
    round, after this pass merges. A record without a key is always scored."""
    seen: set[str] = set()
    out = []
    for r in todo:
        key = keys.get(r["id"])
        if key in seen:
            continue
        if key:
            seen.add(key)
        out.append(r)
    if len(out) < len(todo):
        print(f"{len(todo) - len(out)} streams are copies of another in this pass (same stream, "
              f"reference and window): copied once it is scored", flush=True)
    return out


#: Streams per pass at most (unset: all): a pass merges its scores only at its end, so a long
#: backlog in one pass held every score (and the twin chip's copies) back for hours, and a
#: killed pass lost them.
PASS_STREAMS_ENV = "NC_LOCAL_SCORE_PASS_STREAMS"


def pass_share(todo: list[dict]) -> list[dict]:
    """The first PASS_STREAMS_ENV streams of `todo`, grouped by clip (a clip is then read from
    disk in one pass, not in several)."""
    most = int(os.environ.get(PASS_STREAMS_ENV, 0))
    if not most or len(todo) <= most:
        return todo
    return sorted(todo, key=lambda r: r["id"].split("|")[1])[:most]


def gpu_refusal() -> str | None:
    """Why the GPU may not score a pass now (gpuscore's start guard), or None."""
    return gpuscore.wait_for_gpu(gpuscore.START_FREE_MIB)


def score_command(run: Path, out: Path, clips: Path, workers: int,
                  budget: int) -> list[str]:
    """score.py with the PC's backend (`score_backend`): the vmafx backend in the GPU scoring
    service's slice; the libvmaf one in a scope of its own (`workers` single-threaded libvmaf
    runs, the same memory cap)."""
    slice_ = [f"--slice={gpuscore.SERVICE_SLICE}"] if on_gpu() else []
    return ["systemd-run", "--user", "--scope", "--quiet", *slice_,
            "-p", f"MemoryMax={pass_memory_max(budget)}",
            sys.executable, str(REPO / "tools" / "bench" / "score.py"),
            "--encodes", str(out / "encodes.jsonl"), "--jobs", str(run / "jobs.json"),
            "--clips", str(clips), "--out", str(out), "--workers", str(workers),
            "--bin", str(LOCAL_DECODERS), "--metrics-backend", score_backend()]


def local_env(tool: Path, budget: int) -> dict[str, str]:
    """The scoring processes' environment; `tool` pins the VMAFx build (the one the
    pass checked), so a blue-green swap (nceval.gpuswap) never moves a pass mid-way."""
    env = dict(os.environ)
    env[VMAFX_ENV] = str(tool)
    env["PATH"] = f"{PINNED_FFMPEG_DIR}{os.pathsep}{env.get('PATH', '')}"
    # The scoring service's VMAFx server count (one; NC_GPU_SCORE_SERVERS overrides), not
    # an inherited NC_VMAFX_SERVERS: every server is a CUDA context of its own, and the
    # card time-slices contexts. 180 bench streams (540p, 6 codecs, 24 workers,
    # 2026-11-28): 8 servers 997-1001 frames/s, 1 server 1344 (scores identical); VMAFx
    # alone at 720p, 24 runs: 1193 over 8 servers, 1498 on one.
    env[POOL_SIZE_ENV] = str(gpuscore.VMAFX_SERVERS)
    env["PYTHONPATH"] = str(REPO / "eval")
    # in-memory decodes bounded inside the scope's cap (`pass_budget`); score.py
    # has the budget since 2026-11-26, but nothing set it, so a pass's decodes were unbounded
    env[MEMORY_BUDGET_ENV] = str(budget)
    # decodes in memory on the PC whichever backend scores (score.py sets it only for vmafx)
    env[DECODE_IN_MEMORY_ENV] = "1"
    return env


def pass_places() -> gpuscore.GpuQueue:
    """The LOCAL_PASSES places a pass holds while it scores, in arrival order."""
    return gpuscore.GpuQueue(gpuscore.queue_dir() / PASS_PLACES_DIR, places=LOCAL_PASSES)


def wait_for_pass_memory(wait_s: float = gpuscore.QUEUE_WAIT_MINUTES * 60,
                         available: Callable[[], int] = available_bytes,
                         sleep: Callable[[float], None] = time.sleep) -> str | None:
    """None once the PC has PASS_MIN_AVAILABLE_BYTES available, else why not after `wait_s`
    (a pass is not admitted below it)."""
    waited = 0.0
    while True:
        have = available()
        if have >= PASS_MIN_AVAILABLE_BYTES:
            return None
        if waited >= wait_s:
            return (f"{have / 2**30:.1f} GiB available, under the "
                    f"{PASS_MIN_AVAILABLE_BYTES / 2**30:.0f} GiB a new pass needs, for {waited / 60:.0f} min")
        if waited == 0:
            print(f"memory: {have / 2**30:.1f} GiB available, waiting for "
                  f"{PASS_MIN_AVAILABLE_BYTES / 2**30:.0f} GiB before the pass starts", flush=True)
        sleep(PASS_MEMORY_POLL_S)
        waited += PASS_MEMORY_POLL_S


def run_pass(run: Path, base: Path, encodes: list[dict], work: Path, workers: int,
             tool: Path) -> Path:
    """One local scoring pass over `encodes` on the VMAFx build `tool`; returns its
    scores.jsonl."""
    context = {"run": run.name, "pass": work.name, "streams": len(encodes)}
    linking = time.time()
    out = work / "out"
    (out / "streams").mkdir(parents=True, exist_ok=True)
    encodes = list({r["id"]: dict(r) for r in encodes}.values())  # a merged and a box record
    # grouped by clip, the largest clips first and each clip's longest streams first: a clip is
    # then read from disk once while its streams score (2026-11-26: the PC's disk, ~40 MB/s
    # under load, held scoring at ~300 frames/s when streams of many clips interleaved); the
    # shards take every n-th stream, so they work on the same clip at the same time
    sizes = {j["id"]: j["frames"] * j["w"] * j["h"]
             for j in json.loads((run / "jobs.json").read_text())}
    clip_size: dict[str, int] = {}
    for r in encodes:
        clip = r["id"].split("|")[1]
        clip_size[clip] = max(clip_size.get(clip, 0), sizes.get(r["id"], 0))
    encodes.sort(key=lambda r: (-clip_size[r["id"].split("|")[1]], r["id"].split("|")[1],
                                -sizes.get(r["id"], 0)))
    twins: dict[str, Path] | None = None
    kept, lost = [], []
    for r in encodes:
        source = base / r.pop("stream_src", r["stream"])
        if not source.exists():  # a box's stream merged into the series since it was listed
            source = base / r["stream"]
        if source.exists() and r.get("bytes") and source.stat().st_size != r["bytes"]:
            # not this record's stream: a failed attempt's partial file under the same name
            # (2026-11-26: a full box disk left 86 such files; V23 refused them every pass)
            source = base / "streams" / "nonexistent"
        if not source.exists():
            # the stream never reached the PC (2026-11-26: a full box disk at 16:25 lost 5,526
            # of ours-ours-c8i's streams): the other chip's run holds the byte-identical
            # stream when the SHA-256 matches (ours is bit-exact across chips)
            twins = twin_streams(run, base) if twins is None else twins
            twin = twins.get(r.get("stream_sha256", ""))
            if twin is not None and r.get("bytes") and twin.stat().st_size != r["bytes"]:
                twin = None
            if twin is None:
                lost.append(r["id"])
                continue
            source = twin
            r["stream_from_twin"] = str(twin)
        target = out / r["stream"]
        if target.is_symlink() or (target.exists() and not target.samefile(source)):
            target.unlink()  # an earlier pass's link (reused dir), or one to another file
        if not target.exists():
            link_stream(source, target)
        kept.append(r)
    encodes = kept
    if lost:  # never a failed pass: listed, and the rest scored
        (work / "missing-streams.json").write_text(json.dumps(lost))
        print(f"{len(lost)} streams missing on the PC and on the twin chip, not scored "
              f"(listed in {work / 'missing-streams.json'})", flush=True)
    if not encodes:
        (out / "scores.jsonl").write_text("")
        return out / "scores.jsonl"
    (out / "encodes.jsonl").write_text("\n".join(map(json.dumps, encodes)) + "\n")
    if not (PINNED_FFMPEG_DIR / "ffmpeg").exists():
        raise SystemExit(f"refused: the pinned ffmpeg 8.0.1 is missing ({PINNED_FFMPEG_DIR})")
    gpu = on_gpu()
    scorerphases.record("link_streams", linking, time.time(), **context)
    with scorerphases.phase("gpu_memory_wait", **context):
        reason = gpu_refusal() if gpu else None
    if reason:
        raise SystemExit(f"refused: {reason}; free the GPU (or start the scoring service) "
                         f"and run again, or score on this PC's CPUs with "
                         f"{SCORE_BACKEND_ENV}=libvmaf (the same numbers); nothing falls back "
                         f"on its own")
    # a pass's memory place first, then a place in the scoring service: a pass waiting for
    # memory never holds a service place that a quick's command could use
    with scorerphases.phase("memory_wait", **context):
        why = wait_for_pass_memory()
    if why:
        raise GpuBusy(f"the PC has too little memory for another scoring pass: {why}")
    places = pass_places()
    with scorerphases.phase("pass_place_wait", **context):
        why = places.acquire(progress=lambda line: print(f"memory: {line}", flush=True))
    if why:
        raise GpuBusy(f"the PC's scoring passes are all running: {why}")
    queue = gpuscore.GpuQueue() if gpu else None
    with scorerphases.phase("service_place_wait", **context):
        why = queue.acquire() if queue else None
    if why:
        places.release()
        raise GpuBusy(f"the GPU scoring service is busy: {why}")
    clips = work / "clips"
    budget, workers, why = pass_budget(workers, cpu_decode_bytes(encodes, sizes, run, tool))
    print(why, flush=True)
    started = time.time()
    try:
        with scorerphases.phase("stage_clips", **context):
            stage_clips(run, {r["id"].split("|")[1] for r in encodes}, clips)
        if gpu:
            gpuscore.ensure_slice(LOCAL_PASSES * pass_memory_max(budget)
                                  + gpuscore.COMMAND_MEMORY_BYTES)
        with scorerphases.phase("score", **context):
            codes = run_shards(run, out, clips, workers, encodes, tool, budget)
    finally:
        if queue:
            queue.release()
        places.release()
        shutil.rmtree(clips, ignore_errors=True)  # decoded clips: never kept
    scores = out / "scores.jsonl"
    from_twin = {r["id"]: r["stream_from_twin"] for r in encodes if r.get("stream_from_twin")}
    if from_twin and scores.exists():  # recorded: the scored stream file came from the twin
        recs = whole_records(scores.read_text())
        for rec in recs:
            if rec.get("id") in from_twin:
                rec["stream_from_twin"] = from_twin[rec["id"]]
        scores.write_text("".join(json.dumps(rec) + "\n" for rec in recs))
    print(throughput_line(scores, time.time() - started), flush=True)
    if any(code < 0 for code in codes):  # a signal: killed, not a scorer's refusal
        raise PassKilled(f"refused: local score.py killed {codes}")
    if any(code not in (0, 1) for code in codes):  # 1: some streams refused, in scores.jsonl
        raise SystemExit(f"refused: local score.py exited {codes}")
    return scores




def run_shards(run: Path, out: Path, clips: Path, workers: int, encodes: list[dict],
               tool: Path, budget: int) -> list[int]:
    """score.py over `encodes` in PROCESSES_ENV processes at once (each `workers` threads),
    each in its own directory beside `out` (sharing its streams); their scores are appended to
    out/scores.jsonl as each process ends. Returns the exit codes."""
    processes = max(1, min(int(os.environ.get(PROCESSES_ENV, 1)), len(encodes)))
    if processes == 1:
        return [subprocess.run(score_command(run, out, clips, workers, budget),
                               env=local_env(tool, budget)).returncode]
    running = []
    for old in sorted(out.parent.glob("shard*")):  # a killed pass's shares: keep their scores
        if (old / "scores.jsonl").exists():
            with open(out / "scores.jsonl", "a") as merged:
                merged.writelines(json.dumps(r) + "\n"
                                  for r in whole_records((old / "scores.jsonl").read_text()))
        shutil.rmtree(old)
    for k in range(processes):
        shard = out.parent / f"shard{k}"
        shard.mkdir()
        (shard / "streams").symlink_to((out / "streams").resolve())
        (shard / "encodes.jsonl").write_text(
            "\n".join(json.dumps(r) for r in encodes[k::processes]) + "\n")
        running.append((shard, subprocess.Popen(score_command(run, shard, clips, workers,
                                                              budget),
                                                env=local_env(tool, budget))))
    codes = []
    with open(out / "scores.jsonl", "a") as merged:
        for shard, proc in running:
            codes.append(proc.wait())
            if (shard / "scores.jsonl").exists():
                merged.writelines(json.dumps(r) + "\n"
                                  for r in whole_records((shard / "scores.jsonl").read_text()))
            shutil.rmtree(shard)
    return codes


def throughput_line(scores: Path, seconds: float) -> str:
    """The whole pass's rate, its clip staging included (score.py reports its own as it runs)."""
    recs = [json.loads(line) for line in scores.read_text().splitlines()] if scores.exists() else []
    frames = sum(len(perframe.frames(r).get("vmaf_v1", [])) for r in recs)
    reference = REFERENCE_FRAMES_PER_S if on_gpu() else None
    return f"local pass {rate_line(len(recs), frames, seconds, reference)}"


def v27_sample(records: list[dict], jobs: dict[str, dict], seed: str) -> list[str]:
    """V27's ids: V27_SHARE of the pass's scored streams, at least V27_MIN, every codec."""
    scored = [r for r in records if "per_frame" in r]
    if not scored:
        return []
    rng = random.Random(seed)
    by_codec: dict[str, list[str]] = defaultdict(list)
    for r in scored:
        by_codec[stream_codec(r, jobs)].append(r["id"])
    chosen = {rng.choice(sorted(ids)) for ids in by_codec.values()}
    want = min(len(scored), max(V27_MIN, math.ceil(V27_SHARE * len(scored))))
    rest = sorted({r["id"] for r in scored} - chosen)
    chosen |= set(rng.sample(rest, max(0, want - len(chosen))))
    return sorted(chosen)


def parity_mismatches(local: dict, cloud: dict) -> list[str]:
    """V27 for one stream: why `local` (vmafx) and `cloud` (libvmaf) differ, if they do."""
    why = []
    if local["stream_sha256"] != cloud["stream_sha256"]:
        why.append("stream SHA-256 differs")
    lf, cf = perframe.frames(local), perframe.frames(cloud)
    if len(lf["vmaf_v1"]) != len(cf["vmaf_v1"]):
        return why + [f"frames {len(lf['vmaf_v1'])} vs {len(cf['vmaf_v1'])}"]
    # packed per-frame PSNR and VMAF are hundredths (nceval.perframe): two values within the
    # tolerance can round one step apart, so a packed side widens it by that step; the
    # pooled values, kept at full precision, are compared at the tolerance itself
    step = 1 / perframe.SCALE if any(isinstance(r.get("per_frame"), str)
                                     for r in (local, cloud)) else 0.0
    for metric in ("vmaf_v1", "psnr_y", "psnr_u", "psnr_v") if step else ():
        tolerance = 10 ** -V27_VMAF_DECIMALS if metric == "vmaf_v1" else V27_PSNR_TOLERANCE_DB
        a, b = local["pooled"].get(metric), cloud["pooled"].get(metric)
        if a is not None and b is not None and abs(a - b) > tolerance:
            why.append(f"pooled {metric}: {a} vs {b}")
    for i, (a, b) in enumerate(zip(lf["vmaf_v1"], cf["vmaf_v1"])):
        if (abs(a - b) > step + 10 ** -V27_VMAF_DECIMALS if step
                else round(a, V27_VMAF_DECIMALS) != round(b, V27_VMAF_DECIMALS)):
            why.append(f"VMAF v1 frame {i}: {a} vs {b}")
            break
    for i, (a, b) in enumerate(zip(lf["ms_ssim"], cf["ms_ssim"])):
        if abs(a - b) > V27_MS_SSIM_TOLERANCE:
            why.append(f"MS-SSIM frame {i}: {a} vs {b}")
            break
    for plane in ("psnr_y", "psnr_u", "psnr_v"):
        for i, (a, b) in enumerate(zip(lf[plane], cf[plane])):
            if abs(a - b) > step + V27_PSNR_TOLERANCE_DB:
                why.append(f"{plane} frame {i}: {a} vs {b}")
                break
    return why


def read_records(path: Path) -> dict[str, dict]:
    if not path.exists():
        return {}
    return {r["id"]: r for r in map(json.loads, path.read_text().splitlines()) if r}


def check_parity(local: dict[str, dict], cloud: dict[str, dict], ids: list[str]) -> dict:
    """V27's verdict over `ids`: a stream missing from either side counts as a mismatch."""
    bad = {}
    for i in ids:
        if i not in local or i not in cloud or "per_frame" not in cloud[i]:
            bad[i] = ["no cloud score" if i not in cloud or "per_frame" not in cloud[i]
                      else "no local score"]
            continue
        why = parity_mismatches(local[i], cloud[i])
        if why:
            bad[i] = why
    return {"checked": len(ids), "mismatched": bad}


def run_parity(a, base: Path, scores: Path, jobs: dict[str, dict], index: int,
               cloud_score: Callable[[argparse.Namespace], None]) -> None:
    """V27 for one pass: the sample scored on a cloud CPU box, compared per frame; refuses on
    any mismatch."""
    local = read_records(scores)
    ids = v27_sample(list(local.values()), jobs, f"v27-{a.series}-{a.tag}-{index}")
    if not ids:
        return
    tag = f"{a.tag}v27-{index}"
    ids_file = base / f"v27-{tag}-ids.json"
    ids_file.write_text(json.dumps(ids))
    cloud = copy.copy(a)
    # the sample on a cloud CPU box (5c06c8679 renamed `local` to `cloud` but kept False here,
    # which sent V27's sample back to this GPU)
    cloud.cloud, cloud.ids, cloud.tag, cloud.no_merge, cloud.boxes = True, ids_file, tag, True, 1
    cloud.budget, cloud.lifetime = V27_BUDGET_USD, V27_LIFETIME_MIN
    cloud_score(cloud)
    import fleet  # beside this file (it imports this module: imported here, when it is loaded)
    cloud_records = {}
    for box in fleet.pass_dirs(base, tag):  # the sample's box and any replacement
        cloud_records.update(read_records(box / "scores.jsonl"))
    verdict = check_parity(local, cloud_records, ids)
    (base / f"v27-{tag}.json").write_text(json.dumps(verdict, indent=1))
    if verdict["mismatched"]:
        raise ParityFailure(f"refused: V27: {len(verdict['mismatched'])} of {len(ids)} sampled "
                            f"streams differ between the GPU and libvmaf (v27-{tag}.json); the "
                            f"pass is not merged")
    print(f"V27: {len(ids)} sampled streams agree with libvmaf 3.2.1 on CPU", flush=True)


def scorer_tool() -> Path:
    """The scoring program the passes run, resolved: the VMAFx tool the GPU service runs now
    (nceval.metrics: NC_VMAFX or the current build), or, on the CPU, the PC's libvmaf `vmaf`."""
    if not on_gpu():
        return (LOCAL_DECODERS / "vmaf").resolve()
    from nceval import config, metrics
    return metrics.vmafx_tool(config.load_paths()).resolve()


def scorer_identity(tool: Path) -> str:
    """The SHA-256 of the scoring program `tool`."""
    import hashlib
    return hashlib.sha256(tool.read_bytes()).hexdigest()


def record_proven(identity: str, proof: str) -> None:
    table = json.loads(PROVEN_SCORERS.read_text()) if PROVEN_SCORERS.exists() else {}
    table[identity] = proof
    PROVEN_SCORERS.write_text(json.dumps(table, indent=1) + "\n")


def merge_pass(base: Path, scores: Path, keys: dict[str, str] | None = None) -> int:
    """A passed pass's records appended to the series' (a later record for an id wins), each
    stamped with its `score_key` from `keys` (what `copy_known` may later reuse it for), and a
    scored one with the metrics' revision (what the other chip's run reuses it under,
    `reference_twin`)."""
    import fcntl
    lines = [stamp_revision(line) for line in scores.read_text().splitlines() if line.strip()]
    if keys:
        lines = [stamp_key(line, keys) for line in lines]
    with open(base / "scores.jsonl", "a") as out:
        fcntl.flock(out, fcntl.LOCK_EX)  # passes of one series may merge at once (pool_ab)
        out.write("\n".join(lines) + "\n")
    return len(lines)


#: Cross-series dedupe (owner, 2026-11-26): a stream already scored in any BP-4 series (same
#: SHA-256: ours is bit-exact across chips, history c8g = c8i, references where their builds
#: agree) against the same reference and window (`score_key`) is not scored again; its record
#: is copied into the series that has it, marked `copied_from`. The index (score key -> file,
#: offset) lives in this directory, refreshed from the
#: new bytes of every score file under the bench root before each pass.
SCORE_INDEX_ENV = "NC_BENCH_SCORE_INDEX"
#: The tree whose score files the index covers (default: the bench directory above the run);
#: pool_ab names its own runs' root, so a base arm scored by one run is copied into the next.
SCORE_ROOT_ENV = "NC_BENCH_SCORE_ROOT"


#: What a stream's score depends on besides its bytes (external review, 2026-12-04): two clips
#: can code to identical bytes (flat or heavily quantised content) while each scores against
#: its own reference, so a score is reused only for the same stream, reference content,
#: window, display size, frame rate, drop handling and scorer build (VMAFx scores are not
#: shown to be bit-identical across builds). Raise the version when the key's inputs change:
#: an index of another version is emptied and read again (`drop_unkeyed_rows`), and records
#: without the current key never match.
SCORE_KEY_VERSION = 1


def reference_identity(run: Path, clip: str, hashes: dict[tuple, str]) -> str | None:
    """The content key of the reference the scorer reads for `clip` (`stage_clips`): a
    prepared raw window (refcache names it by its source's content key and byte count) or the
    staged compressed clip, hashed once per file version in `hashes`; None when not staged."""
    import refcache
    for kind, suffix in (("raw", ".yuv"), ("zst", ".yuv.zst")):
        path = run / "stage" / "clips" / f"{clip}{suffix}"
        if not path.exists():
            continue
        path = path.resolve()
        known = refcache.identity(path)
        if known:
            return known
        st = path.stat()
        version = (str(path), st.st_size, st.st_ino, st.st_mtime_ns)
        if version not in hashes:
            hashes[version] = refcache.content_key(path)
        return f"{kind}:{hashes[version]}"
    return None


def score_key(job: dict, stream_sha256: str, reference: str, scorer: str) -> str:
    """The key a score record is reused under (SCORE_KEY_VERSION)."""
    import hashlib
    from score import DROP_SUFFIX
    what = {"version": SCORE_KEY_VERSION, "stream": stream_sha256, "reference": reference,
            "first_frame": 0, "frames": job["frames"], "windows": job.get("windows"),
            "size": [job["w"], job["h"]], "fps": job.get("fps"),
            "drop": job["family"].endswith(DROP_SUFFIX), "backend": score_backend(),
            "scorer": scorer}
    return hashlib.sha256(json.dumps(what, sort_keys=True).encode()).hexdigest()


def score_keys(run: Path, todo: list[dict], scorer: str,
               hashes: dict[tuple, str]) -> dict[str, str]:
    """id -> score key of each `todo` record that has a stream hash, a job and a staged
    reference; the others have none (scored, never copied)."""
    path = run / "jobs.json"
    jobs = {j["id"]: j for j in json.loads(path.read_text())} if path.exists() else {}
    refs: dict[str, str | None] = {}
    keys = {}
    for r in todo:
        job, sha = jobs.get(r["id"]), r.get("stream_sha256")
        if not job or not sha:
            continue
        if job["input"] not in refs:
            refs[job["input"]] = reference_identity(run, job["input"], hashes)
        if refs[job["input"]]:
            keys[r["id"]] = score_key(job, sha, refs[job["input"]], scorer)
    return keys


def stamp_key(line: str, keys: dict[str, str]) -> str:
    """`line` (a score record) with its id's `score_key`, if it has one; an unreadable line is
    kept as it is."""
    try:
        rec = json.loads(line)
    except ValueError:
        return line
    key = keys.get(rec.get("id")) if isinstance(rec, dict) else None
    if not key or rec.get("score_key") == key:
        return line
    return json.dumps({**rec, "score_key": key})


#: A score record's metrics revision (nceval.metrics.REAL_METRICS_REVISION; a record without
#: it predates the field: revision 1).
REVISION_FIELD = "metrics_revision"
FIRST_REVISION = 1


def stamp_revision(line: str) -> str:
    """`line` with the current metrics revision if it is a scored record without one (a record
    copied or referenced keeps the revision it was scored at)."""
    if '"per_frame"' not in line or f'"{REVISION_FIELD}"' in line:
        return line
    try:
        rec = json.loads(line)
    except ValueError:
        return line
    return json.dumps({**rec, REVISION_FIELD: REAL_METRICS_REVISION})


def score_files(bench: Path) -> list[Path]:
    # not the shards' files: they are merged into out/scores.jsonl and removed at a pass's end;
    # a pass directory itself is removed once merged (score_local)
    pats = ("bp4-*/series/*/scores.jsonl", "bp4-*/series/*/score*local-*/out/scores.jsonl",
            "bp4-*/runs/*/series/*/scores.jsonl",
            "bp4-*/runs/*/series/*/score*local-*/out/scores.jsonl",
            # the dev screens' runs (tools/bench/devscreen.py): a base stream scored once
            "devscreen/runs/*/series/*/scores.jsonl",
            # the fast front's runs (tools/bench/fastfront.py)
            "fastfront/runs/*/series/*/scores.jsonl",
            # pool_ab's runs (tools/dev/pool_ab.py, SCORE_ROOT_ENV its root)
            "*/series/pc/scores.jsonl")
    return sorted({p for pat in pats for p in bench.glob(pat)})


#: The index's tables: each score file's bytes read so far, and where each stream's full score
#: record is. SQLite, updated incrementally: until 2026-12-03 a 55 MiB JSON of 310,321 hashes
#: was parsed (0.46 s), rewritten (0.19 s) and held under an exclusive lock on every refresh.
INDEX_DB = "index.sqlite"
INDEX_SCHEMA = ("CREATE TABLE IF NOT EXISTS seen (file TEXT PRIMARY KEY, offset INTEGER)",
                # before 2026-12-04 keyed by the stream's SHA-256 alone (`score_key`)
                "DROP TABLE IF EXISTS sha",
                "CREATE TABLE IF NOT EXISTS keyed (key TEXT PRIMARY KEY, file TEXT, "
                "offset INTEGER, length INTEGER)",
                "CREATE INDEX IF NOT EXISTS keyed_file ON keyed (file)",
                "CREATE TABLE IF NOT EXISTS key_version (version INTEGER)")
#: Seconds a refresh waits for another pass's refresh (writers take turns; readers never wait).
INDEX_BUSY_S = 600


class ScoreIndex:
    """score key (`score_key`) -> [file, offset, length] of a full score record
    (`refresh_index`), read from the database on lookup."""

    def __init__(self, db) -> None:
        self.db = db

    def get(self, key: str, default=None):
        row = self.db.execute("SELECT file, offset, length FROM keyed WHERE key = ?",
                              (key,)).fetchone()
        return list(row) if row else default

    def __getitem__(self, key: str) -> list:
        hit = self.get(key)
        if hit is None:
            raise KeyError(key)
        return hit

    def __contains__(self, key: str) -> bool:
        return self.get(key) is not None


def open_index(index_dir: Path):
    import sqlite3
    index_dir.mkdir(parents=True, exist_ok=True)
    db = sqlite3.connect(index_dir / INDEX_DB, timeout=INDEX_BUSY_S, isolation_level=None)
    db.execute("PRAGMA journal_mode=WAL")
    for statement in INDEX_SCHEMA:
        db.execute(statement)
    drop_unkeyed_rows(db)
    return db


def drop_unkeyed_rows(db) -> None:
    """An index of another SCORE_KEY_VERSION is emptied and every score file read again: only
    records stamped with the current key are indexed, so an older record never matches."""
    db.execute("BEGIN IMMEDIATE")
    try:
        row = db.execute("SELECT version FROM key_version").fetchone()
        if row is None or row[0] != SCORE_KEY_VERSION:
            db.execute("DELETE FROM keyed")
            db.execute("DELETE FROM seen")
            db.execute("DELETE FROM key_version")
            db.execute("INSERT INTO key_version VALUES (?)", (SCORE_KEY_VERSION,))
        db.execute("COMMIT")
    except BaseException:
        db.execute("ROLLBACK")
        raise


#: A record's score key in its raw line: the index reads only this, not the record's
#: per-frame arrays (2026-12-10: a first build parsed 31.7 GB of records, about 13 minutes
#: single-threaded, to take one field of each).
SCORE_KEY_FIELD = re.compile(rb'"score_key": ?"([0-9a-f]+)"')


def record_score_key(raw: bytes) -> str | None:
    """The score key of one score record line; parsed in full only when the field is not
    found exactly once as written (a hand-edited or differently spaced record)."""
    found = SCORE_KEY_FIELD.findall(raw)
    if len(found) == 1:
        return found[0].decode()
    try:
        return json.loads(raw).get("score_key")
    except ValueError:
        return None


def refresh_index(index_dir: Path, bench: Path) -> ScoreIndex:
    """The index, updated from the bytes each score file gained since the last refresh (one
    write transaction: passes run side by side)."""
    db = open_index(index_dir)
    files = score_files(bench)
    db.execute("BEGIN IMMEDIATE")
    try:
        seen = dict(db.execute("SELECT file, offset FROM seen"))
        gone = set(seen) - {str(f) for f in files}
        for name in gone:  # a merged pass's directory, removed: its entries point nowhere
            db.execute("DELETE FROM seen WHERE file = ?", (name,))
            db.execute("DELETE FROM keyed WHERE file = ?", (name,))
        for f in files:
            try:
                size = f.stat().st_size
            except FileNotFoundError:
                continue  # removed since the glob
            start = seen.get(str(f), 0)
            if size < start:
                # rewritten (a pass directory reused by a later pass): its entries are stale
                start = 0
                db.execute("DELETE FROM keyed WHERE file = ?", (str(f),))
            if size == start:
                continue
            # a series' own scores.jsonl is append-only, so an entry there is preferred over one
            # in a pass directory (2026-11-26: pass directories are reused, and stale entries
            # sent 8,372 already-scored streams back to the GPU)
            stable = f.name == "scores.jsonl" and f.parent.parent.name == "series"
            verb = "INSERT OR REPLACE" if stable else "INSERT OR IGNORE"
            with open(f, "rb") as fh:
                fh.seek(start)
                offset = start
                for raw in fh:
                    if not raw.endswith(b"\n"):
                        break  # a line still being written: next refresh
                    if b'"per_frame"' in raw and b'"refused"' not in raw:
                        key = record_score_key(raw)
                        if key:
                            db.execute(f"{verb} INTO keyed VALUES (?, ?, ?, ?)",
                                       (key, str(f), offset, len(raw)))
                    offset += len(raw)
            db.execute("INSERT OR REPLACE INTO seen VALUES (?, ?)", (str(f), offset))
        db.execute("COMMIT")
    except BaseException:
        db.execute("ROLLBACK")
        raise
    return ScoreIndex(db)


def copy_known(base: Path, series: str, todo: list[dict], keys: dict[str, str]) -> list[dict]:
    """Copy the records of `todo`'s already-scored streams (by score key, `score_keys`: the
    same stream against the same reference content, window and scorer) into the series, marked
    `copied_from`; returns the streams still to score."""
    index_dir = os.environ.get(SCORE_INDEX_ENV)
    if not index_dir or not todo:
        return todo
    root = os.environ.get(SCORE_ROOT_ENV)
    bench = Path(root) if root else next(p for p in base.parents if p.name == "bench")
    known = refresh_index(Path(index_dir), bench)
    copies, left = [], []
    for r in todo:
        key = keys.get(r["id"])
        hit = known.get(key) if key else None
        if not hit:
            left.append(r)
            continue
        try:
            with open(hit[0], "rb") as fh:
                fh.seek(hit[1])
                rec = json.loads(fh.read(hit[2]))
            if rec.get("score_key") != key or rec.get("stream_sha256") != r.get("stream_sha256"):
                raise ValueError("the indexed line moved")
        except (OSError, ValueError):
            left.append(r)  # the indexed record is gone or moved: score it
            continue
        source = Path(hit[0])
        origin = next((p for p in source.parents if p.parent.name == "series"), source.parent)
        rec.update(id=r["id"], family=r.get("family", rec.get("family")), series=series,
                   copied_from=f"{origin.parent.parent.name}/{origin.name}")
        copies.append(rec)
    if copies:
        path = base / f"scores-copied-{os.getpid()}-{int(time.time())}.jsonl"
        path.write_text("".join(json.dumps(c) + "\n" for c in copies))
        print(f"copied {merge_pass(base, path)} scores by score key (dedupe)", flush=True)
        path.unlink()
    return left


def twin_series(run: Path) -> Path | None:
    """The other chip's series of `run` (bp4-x-c8i <-> bp4-x-c8g), or None for a run with no
    twin."""
    chip = run.name.rsplit("-", 1)[-1]
    if chip not in TWIN_CHIP:
        return None
    return run.with_name(run.name[: -len(chip)] + TWIN_CHIP[chip]) / "series" / TWIN_CHIP[chip]


def reference_twin(run: Path, base: Path, series: str, todo: list[dict]) -> list[dict]:
    """Record each of `todo`'s streams that the twin run already scored as a reference to that
    record (owner, 2026-12-10): the twin's record of the same id and stream SHA-256, at the
    current metrics revision, without its per-frame metrics and naming where they are
    (nceval.perframe.REFERENCE). Its pooled and window means are the twin's, so the reports
    read it as they read a full record. Returns the streams still to score.

    Until 2026-12-10 the twin's record was copied in full through the score index, keyed by the
    scorer binary's hash too: a scorer build swapped between the two chips' passes (proven equal
    by gpu-swap) made every copy miss and the streams were scored again. The streams are
    bit-exact across ISAs, so the stream hash and the metrics revision are the key."""
    twin = twin_series(run)
    if twin is None or not todo or not (twin / "scores.jsonl").exists():
        return todo
    wanted = {r["id"]: r.get("stream_sha256") for r in todo}
    found: dict[str, dict] = {}
    with open(twin / "scores.jsonl", "rb") as fh:
        for raw in fh:
            if not raw.endswith(b"\n") or b'"refused"' in raw or b'"per_frame"' not in raw:
                continue
            try:
                rec = json.loads(raw)
            except ValueError:
                continue
            if (rec.get("id") in wanted and rec.get("stream_sha256") == wanted[rec["id"]]
                    and "window_pooled" in rec
                    and rec.get(REVISION_FIELD, FIRST_REVISION) == REAL_METRICS_REVISION):
                found[rec["id"]] = rec  # a later record for an id wins, as in the report
    if not found:
        return todo
    origin = f"{twin.parent.parent.name}/{twin.name}"
    references = []
    for r in todo:
        rec = found.get(r["id"])
        if rec is None:
            continue
        rec = {k: v for k, v in rec.items() if k not in ("per_frame", "copied_from")}
        rec.update(id=r["id"], family=r.get("family", rec.get("family")), series=series,
                   **{perframe.REFERENCE: origin, REVISION_FIELD: REAL_METRICS_REVISION})
        references.append(rec)
    path = base / f"scores-twin-{os.getpid()}-{int(time.time())}.jsonl"
    path.write_text("".join(json.dumps(c) + "\n" for c in references))
    print(f"{merge_pass(base, path)} scores referenced from the twin run {origin}", flush=True)
    path.unlink()
    return [r for r in todo if r["id"] not in found]


def defer_to_twin(run: Path, series: str, todo: list[dict]) -> list[dict]:
    """A c8g stream whose identical copy (same SHA-256) is coded in the c8i twin run is left for
    the c8i pass: it is scored there once and referenced here by `reference_twin` on a later
    pass, so
    the two chips' passes never score the same stream twice (c8i is queued first)."""
    if series != "c8g" or not todo or not os.environ.get(SCORE_INDEX_ENV):
        return todo
    twin = twin_shas(run)
    keep = [r for r in todo if r.get("stream_sha256") not in twin]
    if len(keep) < len(todo):
        print(f"{len(todo) - len(keep)} streams left for the c8i twin (scored there once, then "
              f"referenced)", flush=True)
    return keep


class GpuBusy(RuntimeError):
    """The shared GPU scoring service did not take this pass within its queue wait."""


def score_local(a, scored: Callable[[Path], set[str]], needs_score,
                cloud_score: Callable[[argparse.Namespace], None]) -> None:
    """`fleet.py score` (the default, on the PC): passes until nothing is left (or, with --follow, until nothing
    new has arrived for that long); each pass is checked by V27, then merged."""
    tool = scorer_tool()  # one build for the whole run: passes are pinned to it (local_env)
    scorer = scorer_identity(tool)
    reference_hashes: dict[tuple, str] = {}
    run = a.run
    base = run / "series" / a.series
    jobs = {j["id"]: j for j in json.loads((run / "jobs.json").read_text())}
    ids = set(json.loads(a.ids.read_text())) if a.ids else None
    # a fresh pass directory each pass, never one an earlier process used: a reused directory
    # re-merged its old scores into the series every pass (2026-11-26: ours-ours-c8i's
    # scores.jsonl grew to 4.8 GB, 297k lines for 13k ids)
    used = [int(p.name.rsplit("-", 1)[1]) for p in base.glob(f"score{a.tag}local-*")
            if p.name.rsplit("-", 1)[1].isdigit()]
    quiet_since, index = time.monotonic(), max(used, default=-1) + 1
    killed = 0
    context = {"run": run.name, "tag": a.tag}
    while True:
        planned = time.time()
        todo = unscored(base, scored(base), ids,
                        lambda r, done: needs_score(r, done, a.rescore))
        keys = score_keys(run, todo, scorer, reference_hashes)
        if not a.verify_scorer:
            todo = reference_twin(run, base, a.series, todo)
            todo = copy_known(base, a.series, todo, keys)
            todo = defer_to_twin(run, a.series, todo)
            if ids is None:  # the rest is scored by the next rounds of this loop
                todo = pass_share(one_per_stream(todo, keys))
        scorerphases.record("plan", planned, time.time(), streams=len(todo), **context)
        if todo:
            work = base / f"score{a.tag}local-{index}"
            # sized for each pass from the PC's load now (a --follow run lasts hours; an
            # explicit --score-workers wins)
            workers, why = scoring_workers()
            if a.score_workers:
                workers = a.score_workers
                why = f"scoring workers: {workers} (--score-workers)"
            print(why, flush=True)
            try:
                scores = run_pass(run, base, todo, work, workers, tool)
            except PassKilled as why:
                # the streams are stored: keep what the pass scored and score the rest again
                # (2026-11-29: a killed pass failed its screen, which re-encoded 368 jobs)
                kept = work / "out" / "scores.jsonl"
                if not a.verify_scorer and not a.no_merge and kept.exists():
                    # whole records only: the kill can cut the last line short
                    kept.write_text("".join(json.dumps(r) + "\n"
                                            for r in whole_records(kept.read_text())))
                    print(f"merged {merge_pass(base, kept, keys)} records of the killed pass",
                          flush=True)
                killed += 1
                if killed >= PASS_ATTEMPTS:
                    raise
                print(f"{why}: scoring the rest again in {PASS_RETRY_S} s "
                      f"(attempt {killed + 1} of {PASS_ATTEMPTS})", flush=True)
                shutil.rmtree(work, ignore_errors=True)
                index += 1
                time.sleep(PASS_RETRY_S)
                continue
            except GpuBusy as why:
                # The GPU is shared (other projects too): a follower waits its turn instead
                # of ending, which left a run's streams unscored until someone restarted it.
                if not a.follow:
                    raise SystemExit(f"refused: {why}") from None
                print(f"{why}: trying again in {FOLLOW_POLL_S} s", flush=True)
                time.sleep(FOLLOW_POLL_S)
                continue
            if a.verify_scorer:  # tools/bench/verify_scorer.py, not a benchmark run
                run_parity(a, base, scores, jobs, index, cloud_score)
                record_proven(scorer_identity(tool), str(base / f"v27-{a.tag}v27-{index}.json"))
                return
            if not a.no_merge:
                with scorerphases.phase("merge", **context):
                    print(f"merged {merge_pass(base, scores, keys)} records", flush=True)
                # merged: the pass directory's stream links and score copy are dead weight
                # (owner, 2026-11-28: 2.5-3 GB a pass were left behind, ~11 GB a series)
                shutil.rmtree(work, ignore_errors=True)
            index += 1
            quiet_since = time.monotonic()
            if ids is not None:
                return
            continue
        if not a.follow or time.monotonic() - quiet_since >= a.follow * 60:
            return
        time.sleep(FOLLOW_POLL_S)

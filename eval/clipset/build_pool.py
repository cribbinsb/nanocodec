#!/usr/bin/env python3
"""Build the rotating clip pool's new clips as high-bitrate encodes (no raw YUV).

    python3 clipset/build_pool.py clipset/pool.json
    # -> ~/nanocodec-data/clips/pool/<clip>.mp4 and ~/nanocodec-data/clips/pool.json

The stored file IS the clip: the harness decodes it on the fly
(nceval.clipframes) and its bitrate is the clip's source bitrate, so the
"test at <= 50% of source bitrate" rule applies as to any camera stream,
which also arrives compressed. The pool (nceval.pool) is these clips plus
the usable raw clips of the existing sets.

Forms, all H.264 (x264 preset medium, closed 1 s key intervals so a
rotated start frame decodes from a key at most one second earlier):

  camera     <= 720p (360p as a second form of pristine sources): CRF 16
             capped at CAMERA_KBPS_720P scaled by pixel count (720p 8 Mbps,
             360p ~2 Mbps): a camera's own encode. Its source kbps is the
             stored rate, or the original's (scaled to the output pixel
             rate) if lower.
  pristine   lossless excerpts only: near-lossless CRF NEAR_LOSSLESS_CRF at
             the excerpt's size. Source kbps = stored rate (no practical cap).

Camera entries cut `seconds` from `start` of a /mldata source (whole 20-60 s
clips, so the pool's daily start-frame rotation has room), at most
`height` lines (default MAX_HEIGHT; a mediocre source is stored downscaled
2-3x, eval/clipset/grade.py); pristine entries use the whole excerpt.
After a build, run clipset/grade.py pool: ungraded clips are not used. Frame rates above MAX_FPS are halved (dropping
frames, never duplicating them). Every output is checked for scene cuts
(ffmpeg scdet, as extract.py): a clip with one is cut short before it, or
dropped if what is left is under MIN_SECONDS. Outputs whose recorded
selection and SHA-256 still match are not rebuilt. Never writes under /mldata.
"""

from __future__ import annotations

import argparse
import fcntl
import hashlib
import json
import math
import os
import re
import shutil
import stat
import subprocess
import time
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

sys.path[:0] = [str(Path(__file__).resolve().parent), str(Path(__file__).resolve().parents[1])]
import dupcheck  # noqa: E402
from nceval import sourcetime  # noqa: E402

DEFAULT_DATA_ROOT = Path(os.environ.get("NC_DATA_ROOT", Path.home() / "nanocodec-data"))
DEFAULT_INVENTORY = DEFAULT_DATA_ROOT / "inventory" / "inventory.json"
PARALLEL_ENCODES = 6
ENCODE_THREADS = 2  # 6 x 2 threads: inside one agent's 8-worker share, plus decode
MAX_HEIGHT = 720
SECOND_FORM_HEIGHT = 360  # pristine sources also get a camera-like 360p form
MAX_FPS = 30.0
CAMERA_KBPS_720P = 8000
CAMERA_CRF = 16
NEAR_LOSSLESS_CRF = 6
PIXELS_720P = 1280 * 720
MIN_SECONDS = 4.0  # ~120 frames at 30 fps: short pristine excerpts with a cut keep their first shot
SCENE_CUT_THRESHOLD = 12  # as extract.py
CUT_MARGIN_SECONDS = 0.2
#: Selection fields copied onto the clip set's entry (grade.py adds `dataset` to others; a
#: selection's `split` overrides the default TRAIN).
CARRIED_FIELDS = ("dataset", "stratum", "split")
_SCDET_TIME = re.compile(r"lavfi\.scd\.time:\s*([\d.]+)")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("selection", type=Path)
    parser.add_argument("--data-root", type=Path, default=DEFAULT_DATA_ROOT)
    parser.add_argument("--inventory", type=Path, default=DEFAULT_INVENTORY)
    parser.add_argument("--workers", type=int, default=PARALLEL_ENCODES,
                        help="parallel encodes (each ENCODE_THREADS threads)")
    args = parser.parse_args()
    selection = json.loads(args.selection.read_text())
    inventory = {r["path"]: r for r in json.loads(args.inventory.read_text())["clips"]}
    clips_root = args.data_root / "clips"
    out_dir = clips_root / selection["name"]
    out_dir.mkdir(parents=True, exist_ok=True)
    set_path = clips_root / f"{selection['name']}.json"
    jobs = [job for spec in selection["clips"] for job in forms(spec)]
    names = [job["name"] for job in jobs]
    if len(names) != len(set(names)):
        # two parallel encodes into one file corrupt it (2026-11-23)
        raise SystemExit("duplicate clip names: "
                         f"{sorted({n for n in names if names.count(n) > 1})}")

    # one writer per clip set: a second build of the same set is refused, so publication and
    # retirement never race another writer's
    lock = open(clips_root / f"{selection['name']}.lock", "w")
    try:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError as why:
        raise SystemExit(f"refused: another build of {selection['name']} is running") from why
    # the previous manifest is read under the lock: what this build may retire
    previous = ({c["name"]: c for c in json.loads(set_path.read_text())["clips"]}
                if set_path.exists() else {})
    failures: list[str] = []
    # every new output is made and checked in a staging directory first; nothing the current
    # clip set lists is touched until every job has passed
    staging = out_dir / f".staging-{os.getpid()}-{int(time.time())}"
    staging.mkdir()

    def build(job: dict) -> tuple[dict, Path | None] | None:
        job = {**job, "recipe": BUILD_RECIPE,
               "source_id": sourcetime.fingerprint(job["source"])}
        old = previous.get(job["name"])
        live = clips_root.parent / old["yuv"] if old else None
        # a stored clip is reused only when the same recipe made it from the same source bytes
        if old and live.exists() and old.get("job") == job and old.get("sha256") == sha256(live):
            return old, None
        try:
            return encode(job, staging, inventory)
        except IntegrityError as why:
            failures.append(f"{job['name']}: {why}")
            print(f"{job['name']}: REFUSED: {why}", flush=True)
            return None

    try:
        with ThreadPoolExecutor(args.workers) as pool:
            results = [r for r in pool.map(build, jobs) if r is not None]
        if failures:
            # a failed integrity check is not a selection choice: nothing is published; the
            # current clip set and every file it lists stay byte for byte as they were
            print(f"{len(failures)} clips failed an integrity check; {set_path} unchanged:\n  "
                  + "\n  ".join(failures), flush=True)
            return 1
        entries = publish(results, out_dir, clips_root.parent)
    finally:
        shutil.rmtree(staging, ignore_errors=True)
    # the selection's own notes (strata, licence, samples) travel with the clip set
    notes = {k: v for k, v in selection.items() if k not in ("name", "clips")}
    fresh = set_path.with_name(f"{set_path.name}.{os.getpid()}.new")
    fresh.write_text(json.dumps({"name": selection["name"], **notes, "clips": entries},
                                indent=1) + "\n")
    fresh.replace(set_path)  # the manifest changes in one step
    retire(previous, entries, clips_root.parent, out_dir)
    size = sum((clips_root.parent / e["yuv"]).stat().st_size for e in entries)
    print(f"wrote {set_path}: {len(entries)} clips, {size / 2**30:.2f} GiB")
    return 0


def publish(results: list[tuple[dict, Path | None]], out_dir: Path,
            data_root: Path) -> list[dict]:
    """Move each staged output to its content-addressed name (`<clip>.<sha256[:12]>.mp4`: a
    file the current set lists is never overwritten) and point its entry there."""
    entries = []
    for entry, staged in results:
        if staged is not None:
            final = out_dir / f"{entry['name']}.{entry['sha256'][:12]}.mp4"
            staged.replace(final)
            entry = {**entry, "yuv": str(final.relative_to(data_root))}
        entries.append(entry)
    return entries


def retire(previous: dict[str, dict], entries: list[dict], data_root: Path,
           out_dir: Path) -> None:
    """After the new manifest is published: remove each file the PREVIOUS manifest listed that
    the new one does not, by its listed directory entry, never what it points to (Astra round
    5: a listed symlink to an unlisted file deleted that file). Only a file this builder
    published is retired: a regular file (not a link, a directory or anything else) directly in
    the set's own directory, under a name the builder gives that clip (`published_name`); any
    other listed path is left in place and reported. A file no manifest of this set listed is
    never touched."""
    kept = {os.path.normpath(data_root / e["yuv"]) for e in entries}
    owned = out_dir.resolve()
    for old in previous.values():
        listed = Path(os.path.normpath(data_root / old["yuv"]))
        if str(listed) in kept:
            continue
        try:
            mode = listed.lstat().st_mode
        except FileNotFoundError:
            continue
        why = ("not a regular file" if not stat.S_ISREG(mode) else
               "not in the set's directory" if listed.parent.resolve() != owned else
               "not a name the builder publishes" if not published_name(old["name"], listed.name)
               else None)
        if why:
            print(f"not retired: {listed} ({why})", flush=True)
            continue
        listed.unlink()


def published_name(clip: str, name: str) -> bool:
    """Whether `name` is a file name this builder publishes for `clip`: its content-addressed
    name (`publish`), or the plain `<clip>.mp4` of builds before it."""
    return re.fullmatch(re.escape(clip) + r"(\.[0-9a-f]{12})?\.mp4", name) is not None


def forms(spec: dict) -> list[dict]:
    """The stored forms of one selection entry."""
    spec = {**spec, "source": os.path.expanduser(spec["source"])}
    if not spec.get("pristine"):
        return [{**spec, "form": "camera", "max_height": spec.get("height", MAX_HEIGHT)}]
    return [{**spec, "form": "camera", "max_height": MAX_HEIGHT},
            {**spec, "name": f"{spec['name']}_360p", "form": "camera",
             "max_height": SECOND_FORM_HEIGHT},
            {**spec, "name": f"{spec['name']}_pristine", "form": "pristine",
             "max_height": MAX_HEIGHT}]


#: Two frame-rate readings that differ by more than this share disagree.
RATE_TOLERANCE = 0.02


def ratio(text: str | None) -> float:
    num, _, den = (text or "0/1").partition("/")
    try:
        return float(num) / float(den or 1)
    except (ValueError, ZeroDivisionError):
        return 0.0


def probe(path: str) -> dict:
    """The displayed size and the REAL frame rate: frames over duration, with the average rate
    as its cross-check. r_frame_rate is not a rate: a variable-rate phone file reads 120/1 there
    (2026-12-05: a ~30 fps VC-1K call was built at 60 fps from it, every other frame invented).
    `vfr`: the file's base rate differs from its average, so its frames are taken one for one."""
    out = subprocess.run(["ffprobe", "-v", "error", "-select_streams", "v:0",
                          "-show_entries", "stream=width,height,r_frame_rate,avg_frame_rate"
                          ":stream_side_data=rotation",
                          "-of", "json", path],
                         capture_output=True, text=True, check=True).stdout
    data = json.loads(out)
    stream = data["streams"][0]
    rotation = next((int(d["rotation"]) for d in stream.get("side_data_list", [])
                     if "rotation" in d), 0)
    # ffmpeg applies a phone's display rotation before the scale filter: size it as shown
    width, height = ((stream["height"], stream["width"]) if rotation % 180
                     else (stream["width"], stream["height"]))
    times = sourcetime.frame_times(path)
    frames, duration = len(times), sourcetime.span(times)
    fps, vfr = frame_rate(frames, duration, ratio(stream.get("avg_frame_rate")),
                          ratio(stream.get("r_frame_rate")), path)
    return {"width": width, "height": height, "fps": fps, "vfr": vfr, "duration": duration}


def frame_rate(frames: int, duration: float, average: float, base: float,
               label: str = "") -> tuple[float, bool]:
    """(the real rate, whether the file's declared rates disagree with it): frames over
    duration, the one reading a variable-rate file cannot misstate (2026-12-05: vcd2 calls of
    226 frames in 15.03 s declare 30/1 average and base). A declared rate (average, then base)
    replaces it when it agrees (an exact rational such as 30000/1001); a file with no frame
    count or duration is refused."""
    if not (frames > 1 and duration > 0):
        raise RateError(f"{label}: no frame count and duration to take a rate from "
                        f"({frames} frames, {duration:.3f} s)")
    counted = frames / duration
    declared = [r for r in (average, base) if r and abs(r - counted) <= RATE_TOLERANCE * counted]
    fps = declared[0] if declared else counted
    return fps, not declared or abs(base - fps) > RATE_TOLERANCE * fps


class RateError(RuntimeError):
    """A source whose frame rate cannot be established: refused, never guessed."""


def output_size(width: int, height: int, max_height: int) -> tuple[int, int]:
    """Never upscale; keep the aspect ratio; even dimensions."""
    out_h = min(height, max_height)
    out_w = round(width * out_h / height / 2) * 2
    return out_w, out_h - out_h % 2


class IntegrityError(RuntimeError):
    """A clip the builder cannot vouch for: no frame rate it can establish, a duplicated or
    dropped frame, an incomplete progress record. The build fails (main returns 1)."""


#: The build recipe: a stored clip made by another recipe is rebuilt, never reused
#: (2026-12-05: the earlier builder took r_frame_rate and resampled; Astra's review).
BUILD_RECIPE = "camera-1to1-sourcetrim-2026-12-05"


#: Scene-cut retries a clip may take: each must shorten the window.
MAX_CUT_RETRIES = 3


def encode(job: dict, staging: Path, inventory: dict, seconds: float | None = None,
           retries: int = 0) -> tuple[dict, Path] | None:
    """One clip, made in `staging`: the source window [start, start + seconds) cut in SOURCE
    time, its frames taken one for one (every other one for a source above MAX_FPS) and
    retimed to a constant rate. Returns (entry, staged file), or None for a deliberate exclusion
    (too short, a scene cut too early); raises IntegrityError for a clip the builder cannot
    vouch for. Its staged file is removed on every path but success."""
    try:
        source = probe(job["source"])
        times = sourcetime.frame_times(job["source"])
    except (RateError, sourcetime.SourceTimeError, subprocess.CalledProcessError,
            KeyError, IndexError, ValueError) as why:
        raise IntegrityError(f"the source cannot be read: {why}") from why
    width, height = output_size(source["width"], source["height"], job["max_height"])
    native = source["fps"]
    # a selection's counted rate (select_heldout.py) may stand for the probed one only where the
    # two agree
    if job.get("source_fps"):
        if abs(job["source_fps"] - native) > RATE_TOLERANCE * native:
            raise IntegrityError(f"source_fps {job['source_fps']} disagrees with the real "
                                 f"rate {native:.3f}")
        native = job["source_fps"]
    halve = native > MAX_FPS * (1 + RATE_TOLERANCE)
    step = 2 if halve else 1
    fps = native / step
    start = float(job.get("start") or 0.0)
    seconds = seconds or job.get("seconds")
    exact = job.get("exact_frames")
    if exact:
        # a rated clip rebuilt for the next measurement: its first `exact` frames from its
        # start, one for one (the source window ends where the last one's display ends)
        try:
            _, _, end = sourcetime.taken_interval(times, start, int(exact), step)
        except sourcetime.SourceTimeError as why:
            raise IntegrityError(str(why)) from why
        seconds = end - start
    if not (math.isfinite(start) and start >= 0 and (seconds is None or
                                                     (math.isfinite(seconds) and seconds > 0))):
        raise IntegrityError(f"window start {start} / seconds {seconds} invalid")
    # the frames the cut reads and keeps, in source time: the stored clip must hold the kept
    # ones, one for one; the seal covers every frame read
    consumed = sourcetime.window(times, start, seconds)
    kept = consumed[::step]
    if not kept:
        raise IntegrityError(f"no source frame in [{start}, {start} + {seconds})")
    keyint = round(fps)
    # trimmed on SOURCE time first (after the input seek, the source window starts at 0), so a
    # variable-rate window holds exactly the frames of [start, start + seconds); then every
    # other frame for a halved source; then retimed one for one on a fine timebase
    # ffmpeg's trim counts its duration from the first frame it receives (the first frame at or
    # after `start`), and it ends halfway between the last frame read and the next one, so a
    # seek's rounding of frame times can neither add nor lose a frame at the boundary
    after = sourcetime.display_end(times, consumed[-1])
    trim = (consumed[-1] + after) / 2 - consumed[0] if seconds else None
    filters = ([f"trim=duration={trim:.6f}"] if trim else []) + \
        (["select=not(mod(n\\,2))"] if halve else []) + \
        ["settb=1/1000000", f"setpts=N/({fps:.6f}*TB)", f"scale={width}:{height}:flags=lanczos"]
    if job["form"] == "camera":
        cap = round(CAMERA_KBPS_720P * width * height / PIXELS_720P)
        rate = ["-crf", str(CAMERA_CRF), "-maxrate", f"{cap}k", "-bufsize", f"{cap}k"]
    else:
        rate = ["-crf", str(NEAR_LOSSLESS_CRF)]
    staged = staging / f"{job['name']}.{retries}.mp4"
    cmd = ["ffmpeg", "-nostdin", "-v", "error", "-y",
           *(["-ss", f"{start:.6f}"] if start else []), "-i", job["source"],
           # the stream probed and timed (v:0) is the one encoded
           "-map", "0:v:0", "-an", "-vf", ",".join(filters), "-fps_mode", "cfr",
           "-r", f"{fps:.6f}",
           "-c:v", "libx264", "-threads", str(ENCODE_THREADS), "-preset", "medium", *rate,
           "-g", str(keyint), "-keyint_min", str(keyint), "-sc_threshold", "0",
           "-pix_fmt", "yuv420p", "-movflags", "+faststart",
           "-progress", "pipe:1", "-nostats", str(staged)]
    try:
        progress = subprocess.run(cmd, capture_output=True, text=True)
        if progress.returncode:
            raise IntegrityError(f"ffmpeg exited {progress.returncode}: "
                                 f"{progress.stderr.strip()[-200:]}")
        # the build may not add or drop frames (coordinator, 2026-12-05): ffmpeg's final
        # progress record must report both counts, both zero, and the stored clip must hold
        # exactly the frames the source-time cut keeps
        counts = resampled(progress.stdout)
        if counts["dup_frames"] or counts["drop_frames"]:
            raise IntegrityError(f"the encode duplicated {counts['dup_frames']} and dropped "
                                 f"{counts['drop_frames']} frames")
        frames = count_frames(staged)
        if frames != len(kept):
            raise IntegrityError(f"{frames} frames stored, {len(kept)} in the source window")
        if exact and frames != int(exact):
            raise IntegrityError(f"{frames} frames stored, {exact} wanted")
        if frames < MIN_SECONDS * fps:
            print(f"{job['name']}: only {frames} frames from {start}s, dropped", flush=True)
            staged.unlink()
            return None
        # a rated clip's window is fixed: a cut in it is recorded, never cut away
        cuts = [] if exact else scene_cuts(staged)
        if cuts:
            staged.unlink()
            # the cut is found in the stored clip's (retimed) time: its frame's SOURCE time
            # bounds the shorter window
            frame = min(int(cuts[0] * fps), frames - 1)
            keep = kept[frame] - start - CUT_MARGIN_SECONDS
            current = seconds if seconds else kept[-1] - start
            if keep < MIN_SECONDS or keep >= current - 1e-6 or retries >= MAX_CUT_RETRIES:
                print(f"{job['name']}: scene cut at source {kept[frame]:.2f}s, dropped",
                      flush=True)
                return None
            print(f"{job['name']}: scene cut at source {kept[frame]:.2f}s, cut to "
                  f"{keep:.2f}s", flush=True)
            return encode(job, staging, inventory, keep, retries + 1)
        # repeats are recorded, not refused: the source's own (low-rate CCTV, held frames) are
        # content the rated sets hold too; measured over the same source frames
        built_share, _ = dupcheck.repeat_share(str(staged))
        source_share, _ = dupcheck.repeat_share(job["source"], start, frames * step)
        digest = sha256(staged)
    except BaseException:
        staged.unlink(missing_ok=True)
        raise
    stored_kbps = stored_rate(staged, frames, fps)
    source_kbps = stored_kbps
    original = inventory.get(job["source"])
    if job["form"] == "camera" and original and original.get("source_kbps"):
        ratio = min(1.0, width * height * fps /
                    (original["width"] * original["height"] * original["fps"]))
        source_kbps = min(stored_kbps, original["source_kbps"] * ratio)
    entry = {"name": job["name"], "yuv": "", "width": width, "height": height,
             "fps": round(fps, 3), "frames": frames,
             "source_kbps": round(source_kbps, 1), "stored_kbps": round(stored_kbps, 1),
             "content_class": job["content_class"], "split": "train",
             "family": job.get("family") or job["source"], "form": job["form"],
             "source": job["source"], "start": start,
             # the source times of the first and last frame kept, and where the last one's
             # display ends: the interval the seal checks (benchwindows.problems)
             "source_first": round(kept[0], 6), "source_last": round(kept[-1], 6),
             "source_end": round(sourcetime.display_end(times, consumed[-1]), 6),
             "sha256": digest, "cut_checked": True, "recipe": BUILD_RECIPE,
             "repeat_share": round(built_share, 3),
             "source_repeat_share": round(source_share, 3),
             **{k: job[k] for k in (*CARRIED_FIELDS, "origin_asset", "origin_offset")
                if k in job}, "job": job}
    print(f"{job['name']}: {width}x{height} {frames} frames, {stored_kbps:.0f} kbps stored, "
          f"source {source_kbps:.0f} kbps", flush=True)
    return entry, staged


def stored_rate(path: Path, frames: int, fps: float) -> float:
    """A stored clip's bitrate (kbps): its file's bits over its frames' duration."""
    return path.stat().st_size * 8 / (frames / fps) / 1000


def resampled(progress: str) -> dict[str, int]:
    """ffmpeg's dup_frames and drop_frames from the FINAL record of its `-progress` output (the
    block ending `progress=end`); an incomplete or malformed record is an IntegrityError."""
    blocks, current = [], {}
    for line in progress.splitlines():
        key, _, value = line.partition("=")
        current[key.strip()] = value.strip()
        if key.strip() == "progress":
            blocks.append(current)
            current = {}
    if not blocks or blocks[-1].get("progress") != "end":
        raise IntegrityError("ffmpeg's progress output has no final record")
    final = blocks[-1]
    try:
        return {k: int(final[k]) for k in ("dup_frames", "drop_frames")}
    except (KeyError, ValueError) as why:
        raise IntegrityError(f"ffmpeg's final progress record lacks a count: {why}") from why


def count_frames(path: Path) -> int:
    out = subprocess.run(["ffprobe", "-v", "error", "-select_streams", "v:0", "-count_packets",
                          "-show_entries", "stream=nb_read_packets", "-of", "csv=p=0",
                          str(path)], capture_output=True, text=True, check=True).stdout
    return int(out.strip() or 0)


def scene_cuts(path: Path) -> list[float]:
    log = subprocess.run(["ffmpeg", "-hide_banner", "-nostdin", "-i", str(path),
                          "-map", "0:v:0", "-vf",
                          f"scdet=threshold={SCENE_CUT_THRESHOLD}", "-f", "null", "-"],
                         capture_output=True, text=True, check=True).stderr
    return [float(t) for t in _SCDET_TIME.findall(log)]


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


if __name__ == "__main__":
    sys.exit(main())

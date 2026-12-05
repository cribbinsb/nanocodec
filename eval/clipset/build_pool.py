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
import hashlib
import json
import os
import re
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import dupcheck  # noqa: E402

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
    previous = ({c["name"]: c for c in json.loads(set_path.read_text())["clips"]}
                if set_path.exists() else {})
    jobs = [job for spec in selection["clips"] for job in forms(spec)]
    names = [job["name"] for job in jobs]
    if len(names) != len(set(names)):
        # two parallel encodes into one file corrupt it (2026-11-23)
        raise SystemExit("duplicate clip names: "
                         f"{sorted({n for n in names if names.count(n) > 1})}")

    failures: list[str] = []

    def build(job: dict) -> dict | None:
        job = {**job, "recipe": BUILD_RECIPE, "source_id": source_id(job["source"])}
        out = out_dir / f"{job['name']}.mp4"
        old = previous.get(job["name"])
        # a stored clip is reused only when the same recipe made it from the same source file
        if old and out.exists() and old.get("job") == job and old.get("sha256") == sha256(out):
            return old
        try:
            return encode(job, out, inventory, clips_root.parent)
        except IntegrityError as why:
            failures.append(f"{job['name']}: {why}")
            print(f"{job['name']}: REFUSED: {why}", flush=True)
            return None

    with ThreadPoolExecutor(args.workers) as pool:
        entries = [e for e in pool.map(build, jobs) if e is not None]
    if failures:
        # a failed integrity check is not a selection choice: nothing is published, and the
        # previous clip set (and every file it lists) stays as it was
        print(f"{len(failures)} clips failed an integrity check; {set_path} not written:\n  " +
              "\n  ".join(failures), flush=True)
        return 1
    # the selection's own notes (strata, licence, samples) travel with the clip set
    notes = {k: v for k, v in selection.items() if k not in ("name", "clips")}
    set_path.write_text(json.dumps({"name": selection["name"], **notes, "clips": entries},
                                   indent=1) + "\n")
    size = sum((clips_root.parent / e["yuv"]).stat().st_size for e in entries)
    print(f"wrote {set_path}: {len(entries)} clips, {size / 2**30:.2f} GiB")
    return 0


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
    frames, duration = video_span(path)
    fps, vfr = frame_rate(frames, duration, ratio(stream.get("avg_frame_rate")),
                          ratio(stream.get("r_frame_rate")), path)
    return {"width": width, "height": height, "fps": fps, "vfr": vfr, "duration": duration}


def video_times(path: str) -> list[float]:
    """The video frames' times (s) on ffmpeg's `-ss` timeline, sorted: packet presentation
    times less the file's start time (ffmpeg adds the start time to a seek position)."""
    out = subprocess.run(["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries",
                          "packet=pts_time:format=start_time", "-of", "json", path],
                         capture_output=True, text=True, check=True).stdout
    data = json.loads(out)
    origin = float(data.get("format", {}).get("start_time") or 0.0)
    return sorted(float(p["pts_time"]) - origin for p in data.get("packets", [])
                  if p.get("pts_time") not in (None, "N/A"))


def taken_span(path: str, start: float, frames: int, step: int) -> tuple[float, float, float]:
    """The source times of the first and last of `frames` frames taken one in `step` from
    `start` (the frames a source-time cut keeps), and where the last one's display ends: the
    next source frame's time (its own local spacing, not the average's)."""
    times = [t for t in video_times(path) if t >= start - 1e-6]
    index = (frames - 1) * step
    if len(times) <= index:
        raise IntegrityError(f"{path}: {len(times)} frames from {start} s, not {index + 1}")
    after = times[index + 1] if len(times) > index + 1 else \
        times[index] + (times[index] - times[index - 1] if index else 0.0)
    return times[0], times[index], after


def video_span(path: str) -> tuple[int, float]:
    """(video frames, their time span in s) from the video packets' own timestamps: a
    container duration can be the audio's, and a packet count includes none of it. The span of
    n frames is (last - first) * n / (n - 1)."""
    times = video_times(path)
    if len(times) < 2:
        return len(times), 0.0
    return len(times), (times[-1] - times[0]) * len(times) / (len(times) - 1)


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


def source_id(path: str) -> str:
    """The source file's identity for reuse: its resolved path, size and modification time."""
    resolved = Path(path).resolve()
    st = resolved.stat()
    return f"{resolved}:{st.st_size}:{int(st.st_mtime)}"


def encode(job: dict, out: Path, inventory: dict, data_root: Path,
           seconds: float | None = None) -> dict | None:
    """One clip: the source window [start, start + seconds) cut in SOURCE time, its frames taken
    one for one (every other one for a source above MAX_FPS) and retimed to a constant rate.
    Returns None for a deliberate exclusion (too short, a scene cut too early); raises
    IntegrityError for a clip the builder cannot vouch for."""
    try:
        source = probe(job["source"])
    except RateError as why:
        raise IntegrityError(str(why)) from why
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
    fps = native / 2 if halve else native
    start = float(job.get("start") or 0.0)
    seconds = seconds or job.get("seconds")
    keyint = round(fps)
    # trimmed on SOURCE time first (after the input seek, the source window starts at 0), so a
    # variable-rate window holds exactly the frames of [start, start + seconds); then every
    # other frame for a halved source; then retimed one for one on a fine timebase
    filters = ([f"trim=duration={seconds:.6f}"] if seconds else []) + \
        (["select=not(mod(n\\,2))"] if halve else []) + \
        ["settb=1/1000000", f"setpts=N/({fps:.6f}*TB)", f"scale={width}:{height}:flags=lanczos"]
    if job["form"] == "camera":
        cap = round(CAMERA_KBPS_720P * width * height / PIXELS_720P)
        rate = ["-crf", str(CAMERA_CRF), "-maxrate", f"{cap}k", "-bufsize", f"{cap}k"]
    else:
        rate = ["-crf", str(NEAR_LOSSLESS_CRF)]
    staged = out.with_name(out.name + ".part.mp4")
    cmd = ["ffmpeg", "-nostdin", "-v", "error", "-y",
           *(["-ss", f"{start:.6f}"] if start else []), "-i", job["source"],
           "-an", "-vf", ",".join(filters), "-fps_mode", "cfr", "-r", f"{fps:.6f}",
           "-c:v", "libx264", "-threads", str(ENCODE_THREADS), "-preset", "medium", *rate,
           "-g", str(keyint), "-keyint_min", str(keyint), "-sc_threshold", "0",
           "-pix_fmt", "yuv420p", "-movflags", "+faststart",
           "-progress", "pipe:1", "-nostats", str(staged)]
    progress = subprocess.run(cmd, check=True, capture_output=True, text=True).stdout
    try:
        # the build may not add or drop frames (coordinator, 2026-12-05): ffmpeg's final
        # progress record must report both counts, both zero (the halving's `select` is by
        # design and not counted there)
        counts = resampled(progress)
        if counts["dup_frames"] or counts["drop_frames"]:
            raise IntegrityError(f"the encode duplicated {counts['dup_frames']} and dropped "
                                 f"{counts['drop_frames']} frames")
        frames = count_frames(staged)
        if frames < MIN_SECONDS * fps:
            print(f"{job['name']}: only {frames} frames from {start}s, dropped", flush=True)
            return None
        cuts = scene_cuts(staged)
        if cuts:
            keep = cuts[0] - CUT_MARGIN_SECONDS
            if keep < MIN_SECONDS:
                print(f"{job['name']}: scene cut at {cuts[0]:.1f}s, dropped", flush=True)
                return None
            print(f"{job['name']}: scene cut at {cuts[0]:.1f}s, cut to {keep:.1f}s",
                  flush=True)
            # output time follows source time (a halved clip keeps every other frame at half
            # the rate), so the cut's time bounds the source window too
            return encode(job, out, inventory, data_root, keep)
        # repeats are recorded, not refused: the source's own (low-rate CCTV, held frames) are
        # content the rated sets hold too; measured over the same source frames
        built_share, _ = dupcheck.repeat_share(str(staged))
        source_share, _ = dupcheck.repeat_share(job["source"], start,
                                                frames * (2 if halve else 1))
    except BaseException:
        staged.unlink(missing_ok=True)
        raise
    staged.replace(out)
    stored_kbps = out.stat().st_size * 8 / (frames / fps) / 1000
    source_kbps = stored_kbps
    original = inventory.get(job["source"])
    if job["form"] == "camera" and original and original.get("source_kbps"):
        ratio = min(1.0, width * height * fps /
                    (original["width"] * original["height"] * original["fps"]))
        source_kbps = min(stored_kbps, original["source_kbps"] * ratio)
    first, last, after = taken_span(job["source"], start, frames, 2 if halve else 1)
    entry = {"name": job["name"], "yuv": str(out.relative_to(data_root)),
             "width": width, "height": height, "fps": round(fps, 3), "frames": frames,
             "source_kbps": round(source_kbps, 1), "stored_kbps": round(stored_kbps, 1),
             "content_class": job["content_class"], "split": "train",
             "family": job.get("family") or job["source"], "form": job["form"],
             "source": job["source"], "start": start,
             # the source times of the first and last frame taken; the seal reads the interval
             # up to where the last one's display ends (benchwindows.problems)
             "source_first": round(first, 6), "source_last": round(last, 6),
             "source_end": round(after, 6),
             "sha256": sha256(out), "cut_checked": True, "recipe": BUILD_RECIPE,
             "repeat_share": round(built_share, 3),
             "source_repeat_share": round(source_share, 3),
             **{k: job[k] for k in CARRIED_FIELDS if k in job}, "job": job}
    print(f"{job['name']}: {width}x{height} {frames} frames, {stored_kbps:.0f} kbps stored, "
          f"source {source_kbps:.0f} kbps", flush=True)
    return entry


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
    log = subprocess.run(["ffmpeg", "-hide_banner", "-nostdin", "-i", str(path), "-vf",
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

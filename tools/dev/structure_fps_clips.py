#!/usr/bin/env python3
"""Frame-rate clip sets for the learned structure choice (docs/handoff/structure-model.md,
"Frame rate"): active dev set (dev-A) clips decimated to half their rate, and native 50/60 fps
sources with
their half-rate twins, staged as raw I420 (zstd) with a clip-set JSON that
structure_arms.py / structure_twins.py read (`--clip-set`).

    python3 tools/dev/structure_fps_clips.py half --per-class videocall=5,static=5,... \\
        --out-dir DIR --json SET.json [--skip N]
    python3 tools/dev/structure_fps_clips.py native --sources SOURCES.json --out-dir DIR \\
        --json SET.json

- **half:** usable 30 fps dev-A clips with at least 300 source frames, class-stratified
  (every n-th by name). Each clip's first 300 frames (the pool's own decode,
  nceval.clipframes) with every 2nd kept: 150 frames at half the rate, coded at exactly half
  the 30 fps rung's rate (the same bits per picture), so the 50 % rule (checked at 30 fps)
  holds per picture. Same source family (fold) as its source.
- **native:** (dev-set sources only: structure_arms and structure_twins refuse any other
  clip, nceval.devclips.check_unsealed) each source (path, family, class, coded size, source kbps) decoded once to the
  coded size: frames 0..149 at the native rate (the benchmark ladder at that rate, rungs over
  half the source rate dropped) and every 2nd of frames 0..299 as its twin at half the rate,
  coded at half the native clip's rate per rung (the same bits per picture: the time gap
  alone differs).
- Entries carry `stage_path` (the staged clip) and `kbps` ({rung: kbps}); a rung missing
  from `kbps` is not coded. `source_kbps` is the full-rate source's, so the planner's own
  50 % check (at the entry's rate) never drops a rung the full-rate side codes.
"""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(REPO / "eval")]
from nceval import clipframes, devclips, rate_ladder  # noqa: E402

#: Source frames read: 150 at the full rate, 300 for the half-rate version.
WINDOW, SOURCE_FRAMES, STEP = 150, 300, 2


def ladder(width: int, height: int, fps: float, source_kbps: float) -> dict[str, int]:
    """{rung: kbps} of the benchmark ladder at the clip's own rate, the 50 % rule applied."""
    out = {}
    for rung in rate_ladder.LADDER_720P30_KBPS:
        kbps = rate_ladder.scaled_kbps(rung, width, height, fps)
        if rate_ladder.allowed(kbps, source_kbps):
            out[str(rung)] = kbps
    return out


def split_frames(command: list[str], frame_bytes: int, full: Path | None, half: Path) -> int:
    """Decode with `command`, writing the first WINDOW frames to `full` (when given) and every
    STEP-th to `half`; the number of source frames read."""
    writers = {}
    for path in [p for p in (full, half) if p]:
        path.parent.mkdir(parents=True, exist_ok=True)
        writers[path] = subprocess.Popen(["zstd", "-q", "-1", "-T2", "-f", "-o", str(path)],
                                         stdin=subprocess.PIPE)
    decode = subprocess.Popen(command, stdout=subprocess.PIPE,
                              env=clipframes.decoder_environment())
    read = 0
    while read < SOURCE_FRAMES:
        frame = decode.stdout.read(frame_bytes)
        if len(frame) < frame_bytes:
            break
        if full and read < WINDOW:
            writers[full].stdin.write(frame)
        if read % STEP == 0:
            writers[half].stdin.write(frame)
        read += 1
    decode.stdout.close()
    decode.wait()
    for writer in writers.values():
        writer.stdin.close()
        writer.wait()
    return read


def half_set(a) -> list[dict]:
    pool = [c for c in devclips.load_dev_set() if devclips.usable(c)
            and 29 < c.fps < 31 and c.frames >= SOURCE_FRAMES and not c.start_frame]
    if a.names:  # a chosen list (a batch of an earlier selection), staged as given
        by_name = {c.name: c for c in pool}
        return [half_entry(by_name[name], a.out_dir) for name in json.loads(a.names.read_text())]
    quotas = dict((k, int(v)) for k, v in (x.split("=") for x in a.per_class.split(",")))
    out = []
    for cls, quota in quotas.items():
        members = sorted((c for c in pool if c.content_class == cls), key=lambda c: c.name)
        seen, chosen = set(), []
        step = max(1, len(members) // max(1, quota + a.skip))
        for clip in members[a.offset::step] + members:  # one clip per family first
            if len(chosen) == quota:
                break
            if clip.family not in seen:
                seen.add(clip.family)
                chosen.append(clip)
        out += [half_entry(clip, a.out_dir) for clip in chosen]
    return out


def half_entry(clip, out_dir: Path) -> dict:
    """One pool clip's half-rate version, staged under `out_dir`."""
    stage = out_dir / f"{clip.name}-h15.yuv.zst"
    if not stage.exists():
        read = split_frames(clipframes.frames_command(clip, SOURCE_FRAMES),
                            clip.frame_bytes, None, stage)
        if read < SOURCE_FRAMES:
            raise SystemExit(f"{clip.name}: {read} frames decoded")
    rates = {r: round(k / 2) for r, k in
             ladder(clip.width, clip.height, clip.fps, clip.source_kbps).items()}
    print(f"{clip.name}: {clip.content_class}, family {clip.family}", flush=True)
    return {"name": f"{clip.name}-h15", "source": clip.name, "width": clip.width,
            "height": clip.height, "fps": clip.fps / STEP, "source_kbps": clip.source_kbps,
            "content_class": clip.content_class, "frames_available": WINDOW,
            "family": clip.family, "grade": clip.grade, "stage_path": str(stage),
            "kbps": rates}


def native_set(a) -> list[dict]:
    out = []
    for src in json.loads(a.sources.read_text()):
        w, h, fps = src["width"], src["height"], src["fps"]
        full = a.out_dir / f"{src['name']}.yuv.zst"
        twin = a.out_dir / f"{src['name']}-h{round(fps / STEP)}.yuv.zst"
        if not (full.exists() and twin.exists()):
            command = [str(clipframes.clip_decoder()), "-nostdin", "-v", "error", "-threads", "4",
                       "-i", src["path"], "-frames:v", str(SOURCE_FRAMES),
                       "-vf", f"scale={w}:{h}:flags=bicubic", "-f", "rawvideo",
                       "-pix_fmt", "yuv420p", "pipe:1"]
            read = split_frames(command, w * h * 3 // 2, full, twin)
        else:
            read = src.get("frames", SOURCE_FRAMES)
        rates = ladder(w, h, fps, src["source_kbps"])
        common = {"width": w, "height": h, "content_class": src["class"],
                  "family": src["family"], "grade": "A"}
        out.append({**common, "name": src["name"], "fps": fps,
                    "source_kbps": src["source_kbps"], "frames_available": min(WINDOW, read),
                    "stage_path": str(full), "kbps": rates, "pair": src["name"]})
        out.append({**common, "name": twin.name.removesuffix(".yuv.zst"), "fps": fps / STEP,
                    "source_kbps": src["source_kbps"],
                    "frames_available": min(WINDOW, (read + 1) // STEP),
                    "stage_path": str(twin), "kbps": {r: round(k / 2) for r, k in rates.items()},
                    "pair": src["name"]})
        print(f"{src['name']}: {read} source frames, rungs {sorted(rates, key=int)}", flush=True)
    return out


def main() -> None:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    sub = p.add_subparsers(dest="command", required=True)
    h = sub.add_parser("half")
    h.add_argument("--per-class", help="class=count,...")
    h.add_argument("--names", type=Path, help="a JSON list of dev-A clips instead")
    h.add_argument("--offset", type=int, default=0, help="first member taken in each class")
    h.add_argument("--skip", type=int, default=0, help="widen the stride (disjoint sets)")
    n = sub.add_parser("native")
    n.add_argument("--sources", type=Path, required=True)
    for s in (h, n):
        s.add_argument("--out-dir", type=Path, required=True)
        s.add_argument("--json", type=Path, required=True)
    a = p.parse_args()
    entries = half_set(a) if a.command == "half" else native_set(a)
    a.json.write_text(json.dumps(entries, indent=1) + "\n")
    print(f"{len(entries)} clips in {a.json}")


if __name__ == "__main__":
    main()

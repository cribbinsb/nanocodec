#!/usr/bin/env python3
"""Extract raw YUV test clips from source videos and write an nceval clip set.

Input: a selection JSON, e.g.

    {
      "name": "smoke",
      "clips": [
        {"name": "hospital_static",
         "source": "/mldata/tracking_original/meva/video/....mp4",
         "start": 30.0, "frames": 60,
         "width": 1280, "height": 720,
         "fps": 30,                      # optional: convert frame rate
         "content_class": "static", "split": "train"}
      ]
    }

Output (under $NC_DATA_ROOT/clips, default ~/nanocodec-data/clips):

    <set>/<clip>.yuv     raw 8-bit I420, scaled with lanczos
    <set>.json           the clip set file read by nceval (nceval/clips.py)

Source bitrate: taken from the inventory (eval/inventory). When a clip is
downscaled or its frame rate lowered, the source bitrate is scaled down
linearly by pixel rate. Linear is deliberately conservative: it makes the
"test at <= 50% of source bitrate" rule stricter, never looser.

Existing outputs whose SHA-256 matches the recorded value are not rebuilt.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import subprocess
import sys
from pathlib import Path

DEFAULT_DATA_ROOT = Path(os.environ.get("NC_DATA_ROOT", Path.home() / "nanocodec-data"))
DEFAULT_INVENTORY = DEFAULT_DATA_ROOT / "inventory" / "inventory.json"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("selection", type=Path, help="selection JSON")
    parser.add_argument("--data-root", type=Path, default=DEFAULT_DATA_ROOT)
    parser.add_argument("--inventory", type=Path, default=DEFAULT_INVENTORY)
    args = parser.parse_args()

    selection = json.loads(args.selection.read_text())
    inventory = {rec["path"]: rec for rec in json.loads(args.inventory.read_text())["clips"]}
    clips_root = args.data_root / "clips"
    out_dir = clips_root / selection["name"]
    out_dir.mkdir(parents=True, exist_ok=True)
    clipset_path = clips_root / f"{selection['name']}.json"
    previous = _previous_hashes(clipset_path)

    entries = []
    for spec in selection["clips"]:
        source = inventory.get(spec["source"])
        if source is None or source.get("error"):
            print(f"{spec['name']}: source not in inventory (or unreadable): {spec['source']}",
                  file=sys.stderr)
            return 1
        yuv = out_dir / f"{spec['name']}.yuv"
        recorded = previous.get(spec["name"])
        if recorded is None or recorded != _sha256_if_exists(yuv):
            _extract(spec, source, yuv)
        entries.append(_clip_entry(spec, source, yuv, clips_root.parent))
        print(f"{spec['name']}: {entries[-1]['frames']} frames, "
              f"source {entries[-1]['source_kbps']:.0f} kbps (at output size)")

    clipset_path.write_text(json.dumps({"name": selection["name"], "clips": entries}, indent=2))
    print(f"wrote {clipset_path}")
    return 0


def _extract(spec: dict, source: dict, yuv: Path) -> None:
    filters = [f"scale={spec['width']}:{spec['height']}:flags=lanczos"]
    if "fps" in spec:
        filters.insert(0, f"fps={spec['fps']}")
    cmd = ["ffmpeg", "-nostdin", "-v", "error", "-y",
           "-ss", str(spec.get("start", 0.0)), "-i", spec["source"],
           "-frames:v", str(spec["frames"]), "-vf", ",".join(filters),
           "-pix_fmt", "yuv420p", "-f", "rawvideo", str(yuv)]
    subprocess.run(cmd, check=True)
    frame_bytes = spec["width"] * spec["height"] * 3 // 2
    got = yuv.stat().st_size // frame_bytes
    if got != spec["frames"]:
        raise RuntimeError(f"{spec['name']}: extracted {got} frames, wanted {spec['frames']}")


def _clip_entry(spec: dict, source: dict, yuv: Path, data_root: Path) -> dict:
    fps = float(spec.get("fps", source["fps"]))
    pixel_rate_ratio = (spec["width"] * spec["height"] * fps) / (
        source["width"] * source["height"] * source["fps"])
    return {
        "name": spec["name"],
        "yuv": str(yuv.relative_to(data_root)),
        "width": spec["width"], "height": spec["height"], "fps": fps,
        "frames": spec["frames"],
        "source_kbps": round(source["source_kbps"] * min(1.0, pixel_rate_ratio), 1),
        "content_class": spec["content_class"], "split": spec["split"],
        "source": spec["source"], "start": spec.get("start", 0.0),
        "sha256": _sha256_if_exists(yuv),
    }


def _previous_hashes(clipset_path: Path) -> dict[str, str]:
    if not clipset_path.is_file():
        return {}
    return {c["name"]: c.get("sha256") for c in json.loads(clipset_path.read_text())["clips"]}


def _sha256_if_exists(path: Path) -> str | None:
    if not path.is_file():
        return None
    digest = hashlib.sha256()
    with path.open("rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


if __name__ == "__main__":
    sys.exit(main())

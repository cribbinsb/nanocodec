#!/usr/bin/env python3
"""The AOM-CTC part of the representative dev sets (nceval.devsets): CTC sequences the rated
AOM-CTC dataset does not use, converted exactly as the benchmark converts its own
(eval/clipset/aomctc_bp3.py `convert`: the first 130 frames, pinned ffmpeg, -pix_fmt yuv420p
-sws_dither none, the 10-bit rule min((x + 2) >> 2, 255)), split between dev-A and dev-B.

    python3 eval/clipset/aomctc_devrep.py SRC_DIR    # -> clips/aomctc_devrep_{a,b}{/,.json}

SRC_DIR is the fetched CTC tree (/mldata/nanocodec-datasets/dev-clips-20261205/aomctc: each
folder's .md5 was checked on download). Sources above MAX_HEIGHT lines are left out: the rated
datasets hold nothing larger than 1080p. The split keeps each CTC class in both sets (A1, A3,
A5, E): within a class the sequences alternate in SHA-256 order of their names.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import sys
from fractions import Fraction
from pathlib import Path

sys.path[:0] = [str(Path(__file__).resolve().parent), str(Path(__file__).resolve().parents[1])]
import aomctc_bp3  # noqa: E402
from nceval import benchwindows, sourcetime  # noqa: E402

DATA_ROOT = Path.home() / "nanocodec-data"
MAX_HEIGHT = 1080
#: The CTC folder of each class.
CLASSES = {"a1_4k_720p": "A1", "a3_720p": "A3", "a5_270p": "A5", "e_nonpristine": "E"}
SETS = ("aomctc_devrep_a", "aomctc_devrep_b")
#: How these clips are made: the benchmark's own CTC conversion, frame for frame.
RECIPE = "aomctc-bp3-convert"


def source_md5s(src: Path) -> dict[str, str]:
    """{file name: MD5} from the CTC folders' own .md5 lists (checked when fetched)."""
    out = {}
    for listing in src.rglob("*.md5"):
        for line in listing.read_text().splitlines():
            parts = line.split()
            if len(parts) == 2:
                out[Path(parts[1].lstrip("*")).name] = parts[0].lower()
    return out


def source_interval(s: Path) -> dict[str, float]:
    """The source interval of the first CLIP_FRAMES frames, by the one implementation of source
    time (nceval.sourcetime)."""
    times = sourcetime.frame_times(str(s))
    first, last, end = sourcetime.taken_interval(times, 0.0, aomctc_bp3.CLIP_FRAMES, 1)
    return {"source_first": round(first, 6), "source_last": round(last, 6),
            "source_end": round(end, 6)}


def usable(s: Path, md5s: dict[str, str]) -> bool:
    """Not a rated sequence (any variant: entry 34 permits unused sequences only) and not the
    same file as a rated clip."""
    if any(assets & benchwindows.rated_sequences()
           for assets, _ in benchwindows.identities({"source": str(s)})):
        print(f"left out (a rated sequence): {s.name}")
        return False
    if md5s.get(s.name) in benchwindows.sealed().hashes:
        print(f"left out (the same file as a rated clip): {s.name}")
        return False
    return True


def ctc_class(path: Path) -> str:
    return CLASSES[path.parent.name]


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__,
                                formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("src", type=Path)
    a = p.parse_args()
    sources = sorted(a.src.rglob("*.y4m"))
    md5s = source_md5s(a.src)
    # the split is made over every fetched sequence of at most MAX_HEIGHT lines (nothing rated is
    # larger) and the seal is applied after, so a newly sealed sequence never moves another one
    # between dev-A and dev-B
    by_class: dict[str, list[Path]] = {}
    for s in sources:
        header = aomctc_bp3.y4m_header(s)
        if header["height"] > MAX_HEIGHT and header["width"] > MAX_HEIGHT:
            print(f"left out (over {MAX_HEIGHT} lines): {s.name}")
            continue
        by_class.setdefault(ctc_class(s), []).append(s)
    split: dict[str, list[Path]] = {name: [] for name in SETS}
    for members in by_class.values():
        for i, s in enumerate(sorted(members, key=lambda x: hashlib.sha256(x.stem.encode())
                                     .hexdigest())):
            if usable(s, md5s):
                split[SETS[i % 2]].append(s)
    for name, members in split.items():
        out_dir = DATA_ROOT / "clips" / name
        out_dir.mkdir(parents=True, exist_ok=True)
        clips = []
        for s in members:
            h = aomctc_bp3.y4m_header(s)
            frame_bytes = h["width"] * h["height"] * 3 // 2
            out = out_dir / f"{s.stem}.yuv.zst"
            digest, _ = aomctc_bp3.convert(s, out, frame_bytes, keep=False)
            fps = float(Fraction(h["fps"]))
            clips.append({"name": f"ctcdev_{s.stem}", "yuv": str(out.relative_to(DATA_ROOT)),
                          "width": h["width"], "height": h["height"], "fps": round(fps, 3),
                          "frames": aomctc_bp3.CLIP_FRAMES,
                          "source_kbps": round(frame_bytes * 8 * fps / 1000, 1),
                          "content_class": f"ctc_{ctc_class(s)}", "stratum": ctc_class(s),
                          "source": str(s), "start": 0.0, "family": str(s), "grade": "A",
                          "bit_depth": h["bit_depth"], "decoded_sha256": digest,
                          "source_md5": md5s.get(s.name),
                          **source_interval(s),
                          "recipe": RECIPE, "job": {}})
            print(f"{name}: {s.name} -> {out.name}", flush=True)
        (DATA_ROOT / "clips" / f"{name}.json").write_text(json.dumps(
            {"name": name, "_comment": "AOM-CTC sequences the rated dataset does not use; "
             "eval/clipset/aomctc_devrep.py; internal only", "clips": clips}, indent=1) + "\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

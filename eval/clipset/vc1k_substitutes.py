#!/usr/bin/env python3
"""Substitutes for the VC-1K strata the dataset has run out of (nceval.devsets): VC-1K's dark and
low-light outdoor cells (and a few fast ones) were used up by the rated 100 and the old dev 30,
so each rated clip of an empty stratum gets the nearest unsealed vcd2 call (another video-call
collection) in the content space (tools/dev/content_space.py), alternately for dev-A and dev-B,
marked as a substitute with its stratum and why (coordinator, 2026-12-05).

    python3 eval/clipset/vc1k_substitutes.py OUT_DIR [--stats DIR]
    # -> OUT_DIR/vc1k_subst_{a,b}.json (build_pool.py selections) + inventory.json
"""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
from pathlib import Path

import numpy as np

REPO = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(REPO / "eval"), str(REPO / "tools" / "dev"), str(Path(__file__).parent)]
import select_vc1k  # noqa: E402
from nceval import benchwindows  # noqa: E402

STATS = Path("/mldata/nanocodec-datasets/content-stats-20261205")
RATED = REPO / "eval/clipset/vc1k_2026-11-18-bp4.manifest.json"
#: As select_vc1k.py: the measured frames from START_S, plus spare frames.
START_S, SECONDS = select_vc1k.START_S, 5.5


def probe(path: str) -> dict:
    """Size, frame rate and bit rate (the container's where the stream has none: Matroska)."""
    out = json.loads(subprocess.run(
        ["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries",
         "stream=width,height,r_frame_rate,bit_rate:format=bit_rate", "-of", "json", path],
        capture_output=True, text=True, check=True).stdout)
    st = out["streams"][0]
    num, den = (int(x) for x in st["r_frame_rate"].split("/"))
    rate = st.get("bit_rate") or out["format"]["bit_rate"]
    return {"width": st["width"], "height": st["height"], "fps": num / den,
            "source_kbps": round(int(rate) / 1000, 1)}


def empty_strata() -> set[str]:
    """VC-1K strata with no unused clip left (select_vc1k's own candidates and exclusions)."""
    files = [f.strip() for f in (select_vc1k.SOURCE_DIR / select_vc1k.EVEN_FPS_LIST)
             .read_text().splitlines() if f.strip()]
    used = select_vc1k.measurement_names()
    for name in ("vc1k_dev.json",):
        sel = json.loads((REPO / "eval/clipset" / name).read_text())
        used |= {c["name"] for c in sel["clips"]} | set(sel.get("excluded", {}))
    left: dict[str, int] = {}
    every: set[str] = set()
    for f in files:
        e = {"name": select_vc1k.clip_name(f), **select_vc1k.labels(f)}
        s = select_vc1k.stratum(e)
        every.add(s)
        if e["name"] not in used:
            left[s] = left.get(s, 0) + 1
    return {s for s in every if left.get(s, 0) == 0}


def main() -> int:
    import content_space
    p = argparse.ArgumentParser(description=__doc__,
                                formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("out", type=Path)
    p.add_argument("--stats", type=Path, default=STATS)
    a = p.parse_args()
    empty = empty_strata()
    rated = [c for c in json.loads(RATED.read_text())["clips"]
             if c["stratum"] in empty]
    clips = content_space.load(a.stats)
    pcs, _, _ = content_space.space(clips)
    lib = clips[(clips["set"] == "library") & clips["class"].str.startswith("vcd2")]
    candidates = [n for n in lib.index if not benchwindows.sealed_windows().get(
        lib.at[n, "source"])]
    taken: set[str] = set()
    picks: dict[str, list[dict]] = {"a": [], "b": []}
    for i, c in enumerate(sorted(rated, key=lambda c: c["name"])):
        free = [n for n in candidates if n not in taken]
        d = np.sqrt(((pcs.loc[free].values - pcs.loc[c["name"]].values) ** 2).sum(1))
        best = free[int(np.argmin(d))]
        taken.add(best)
        side = "ab"[i % 2]
        src = lib.at[best, "source"]
        picks[side].append({
            "name": f"vc1ksub_{Path(src).stem}", "source": src, "start": START_S,
            "seconds": SECONDS, "content_class": "videocall", "height": 720,
            "dataset": "vc1k", "stratum": c["stratum"], "substitute_for": c["name"],
            "why": f"VC-1K has no unused clip of stratum {c['stratum']}: the nearest unsealed "
                   f"vcd2 call in the content space (distance {float(d.min()):.2f})"})
    a.out.mkdir(parents=True, exist_ok=True)
    inventory = []
    for side, entries in picks.items():
        (a.out / f"vc1k_subst_{side}.json").write_text(json.dumps(
            {"name": f"vc1k_subst_{side}", "_comment": "vcd2 substitutes for empty VC-1K "
             "strata; eval/clipset/vc1k_substitutes.py; internal only", "empty_strata":
             sorted(empty), "clips": entries}, indent=1) + "\n")
        for e in entries:
            inventory.append({"path": e["source"], **probe(e["source"])})
        print(f"vc1k_subst_{side}: {len(entries)} substitutes")
    (a.out / "inventory.json").write_text(json.dumps({"clips": inventory}, indent=1) + "\n")
    print(f"empty strata: {sorted(empty)}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

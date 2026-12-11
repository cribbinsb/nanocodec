#!/usr/bin/env python3
"""The curve check's held-out VC-1K and AOM-CTC clips (owner, 2026-12-10: "your held out set is
wrong": the curve check drew only from "ours", one of the results page's three datasets). They
sit beside the 30 "ours" clips of eval/clipset/fast-subset.json, each dataset reported apart.

    python3 eval/clipset/heldout_select.py            # -> HELDOUT (prints the draw)
    python3 eval/clipset/heldout_select.py --check    # the file is what the rule draws now

Where they come from, and why that is not tuning on the test set: the rated sets' own clips, as
the "ours" leg's 30 are the rated "ours" set's own (sealed log 31). VC-1K's 100 and AOM-CTC's 34
are sealed whole by the window seal (nceval.benchwindows: RATED_VC1K and RATED_SEQUENCES), so no
dev tool may code, fit or select on them (devclips.check_unsealed, devsets.entries), and the dev
sets hold none of them (VC-1K dev clips were drawn from the recordings the measurement selection
does not hold; AOM-CTC dev clips from unused CTC sequences). The curve check only compares two
builds on them; nothing is fitted or chosen on its figures. Only clips no tuning set used are
taken (eval/clipset/tuned_on.json: VC-1K's 9 in-sample, AOM-CTC's 12 low-delay A3-A5), so the
AOM-CTC leg is A2 (1080p) only: every lower-resolution CTC class is in-sample.

The rule, fixed here (no result of any encoder enters it):
  - eligible: a rated clip, not in-sample, whose BP-4 run plans the whole CBR ladder (LADDER);
  - VC-1K (VC1K_COUNT): strata motion x lighting (the collection's labels; 12 cells), one clip
    per cell, the rest by largest remainder (curvecheck's `allocate`); LONG_VC1K of them a
    600-frame clip (the benchmark codes 4 of 100 long: one keeps its mid-sequence keys in view);
    within a cell, the clip that most evens device, environment and orientation so far, ties by
    SHA-256 of SEED + name;
  - AOM-CTC (CTC_COUNT): strata frame-rate band (25-30, 50-60) x TI tertile (P.910, measured on
    the raw clips: eval/clipset/history_features.json), allocated the same way; within a cell the
    clip that most evens bit depth (10-bit source) and orientation, ties by SHA-256.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import sys
from collections import Counter, defaultdict
from fractions import Fraction
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "tools" / "bench"))
CLIPSET = REPO / "eval" / "clipset"
BENCH = Path.home() / "nanocodec-data" / "bench"
HELDOUT = CLIPSET / "heldout-vc1k-ctc.json"
TUNED_ON = CLIPSET / "tuned_on.json"
FEATURES = CLIPSET / "history_features.json"
SEED = "curvecheck-heldout-2026-12-10"
VC1K_COUNT, LONG_VC1K, CTC_COUNT = 14, 1, 9
LADDER = (300, 500, 800, 1200)
LONG_FRAMES = 600
#: dataset -> (rated manifest, the BP-4 run of our families that codes it: its jobs plan the
#: points and their commands)
DATASETS = {"vc1k": ("vc1k_2026-11-18-bp4.manifest.json", "bp4-vc1k-ours-c8i"),
            "aomctc": ("aomctc_bp3.manifest.json", "bp4-aomctc-ours-c8i")}
VC1K_NAME = re.compile(r"vc1k_(?P<device>[a-z]+)_(?P<env>[a-z]+)_(?P<motion>[a-z]+)motion_"
                       r"(?P<light>[a-z]+)light_(?P<w>\d+)x(?P<h>\d+)_")
#: The family whose planned jobs stand for every family's (all plan the same clips and rungs).
PLAN_FAMILY = "nanocodec-h264@fast"


def seeded(name: str) -> str:
    return hashlib.sha256(f"{SEED}|{name}".encode()).hexdigest()


def allocate(sizes: dict[str, int], n: int) -> dict[str, int]:
    """One per stratum while n allows, the rest in proportion by largest remainder (the curve
    check's own rule, imported so the two never differ)."""
    import curvecheck
    return curvecheck.allocate(sizes, n)


def in_sample() -> set[str]:
    return {c["name"] for s in json.loads(TUNED_ON.read_text())["sets"].values()
            for c in s["clips"]}


def planned(run: str) -> dict[str, dict]:
    """{clip: one planned job} of the BP-4 run's clips whose whole LADDER is planned."""
    rungs: dict[str, set[int]] = defaultdict(set)
    first: dict[str, dict] = {}
    for job in json.loads((BENCH / run / "jobs.json").read_text()):
        if job["family"] == PLAN_FAMILY:
            rungs[job["input"]].add(job["rung"])
            first.setdefault(job["input"], job)
    return {c: first[c] for c, r in rungs.items() if r >= set(LADDER)}


def eligible(dataset: str) -> dict[str, dict]:
    manifest, run = DATASETS[dataset]
    rated = {c["name"] for c in json.loads((CLIPSET / manifest).read_text())["clips"]}
    jobs = planned(run)
    return {c: j for c, j in jobs.items() if c in rated and c not in in_sample()}


def balanced_pick(candidates: list[str], picked: list[str], traits) -> str:
    """The candidate whose traits are least represented among `picked`, ties by SHA-256."""
    counts = Counter(t for p in picked for t in traits(p))
    return min(candidates, key=lambda c: (sum(counts[t] for t in traits(c)), seeded(c)))


def stratified(cells: dict[str, str], n: int, traits, must: set[str] | None = None,
               must_count: int = 0) -> list[str]:
    """`n` clips over `cells` ({clip: cell}): `allocate`'s counts, within a cell
    `balanced_pick`; first `must_count` from `must` (each in its own cell's quota)."""
    by_cell: dict[str, list[str]] = defaultdict(list)
    for clip, cell in cells.items():
        by_cell[cell].append(clip)
    quota = allocate({c: len(v) for c, v in by_cell.items()}, n)
    picked: list[str] = []
    for _ in range(must_count):
        open_ = [c for c in sorted(must or ()) if c not in picked and quota[cells[c]] > 0]
        if not open_:
            break
        clip = balanced_pick(open_, picked, traits)
        picked.append(clip)
        quota[cells[clip]] -= 1
    for cell in sorted(quota):
        for _ in range(quota[cell]):
            left = [c for c in by_cell[cell] if c not in picked]
            picked.append(balanced_pick(left, picked, traits))
    return sorted(picked)


def vc1k_traits(name: str) -> list[str]:
    m = VC1K_NAME.match(name)
    return [m["device"], m["env"], "portrait" if int(m["h"]) > int(m["w"]) else "landscape"]


def draw_vc1k() -> list[dict]:
    jobs = eligible("vc1k")
    cells = {c: f"{VC1K_NAME.match(c)['motion']}/{VC1K_NAME.match(c)['light']}" for c in jobs}
    longs = {c for c, j in jobs.items() if j["frames"] >= LONG_FRAMES}
    names = stratified(cells, VC1K_COUNT, vc1k_traits, longs, LONG_VC1K)
    return [{"name": c, "class": cells[c], "width": jobs[c]["w"], "height": jobs[c]["h"],
             "fps": float(Fraction(jobs[c]["fps"])), "frames": jobs[c]["frames"]}
            for c in names]


def fps_band(job: dict) -> str:
    return "50-60" if float(Fraction(job["fps"])) > 40 else "25-30"


def draw_ctc() -> list[dict]:
    jobs = eligible("aomctc")
    ti = json.loads(FEATURES.read_text())["clips"]
    order = sorted(jobs, key=lambda c: (ti[c]["ti"], c))
    tertile = {c: ("low", "mid", "high")[3 * i // len(order)] for i, c in enumerate(order)}
    cells = {c: f"{jobs[c]['class']}/{fps_band(jobs[c])}/ti-{tertile[c]}" for c in jobs}

    def traits(c: str) -> list[str]:
        return ["10bit" if "10bit" in c else "8bit",
                "portrait" if jobs[c]["h"] > jobs[c]["w"] else "landscape"]
    names = stratified(cells, CTC_COUNT, traits)
    return [{"name": c, "class": cells[c], "width": jobs[c]["w"], "height": jobs[c]["h"],
             "fps": float(Fraction(jobs[c]["fps"])), "frames": jobs[c]["frames"]}
            for c in names]


def draw() -> dict:
    return {"_comment": "The curve check's held-out VC-1K and AOM-CTC clips, beside the 30 'ours' "
                        "clips of fast-subset.json (eval/clipset/heldout_select.py has the rule "
                        "and why this is not tuning on the test set). Compared only, never "
                        "fitted on; sealed whole by nceval.benchwindows.",
            "seed": SEED, "date": "2026-12-10",
            "datasets": {
                "vc1k": {"manifest": f"eval/clipset/{DATASETS['vc1k'][0]}",
                         "templates": DATASETS["vc1k"][1], "eligible": len(eligible("vc1k")),
                         "clips": draw_vc1k()},
                "aomctc": {"manifest": f"eval/clipset/{DATASETS['aomctc'][0]}",
                           "templates": DATASETS["aomctc"][1],
                           "eligible": len(eligible("aomctc")), "clips": draw_ctc()}}}


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__,
                                formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--check", action="store_true")
    a = p.parse_args()
    result = draw()
    text = json.dumps(result, indent=1) + "\n"
    if a.check:
        if HELDOUT.read_text() != text:
            print(f"{HELDOUT} is not what the rule draws now")
            return 1
        print("ok")
        return 0
    HELDOUT.write_text(text)
    for dataset, d in result["datasets"].items():
        print(f"{dataset}: {len(d['clips'])} of {d['eligible']} eligible")
        for c in d["clips"]:
            print(f"  {c['class']:22s} {c['width']}x{c['height']} {c['fps']:.2f} "
                  f"{c['frames']:4d}  {c['name']}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

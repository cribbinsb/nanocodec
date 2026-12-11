#!/usr/bin/env python3
"""The "ours" part of the representative dev sets (nceval.devsets): for each clip of the rated
"ours" set, a TWIN (a window of the same source file that no sealed window comes near) or, where
the source has no room, a SIMILAR clip (owner, 2026-12-05: "find different non-overlapping periods
in larger original clips, or similar clips instead"). Writes two build_pool.py selections,
devtwin_a and devtwin_b (disjoint windows), each with the provenance of every clip.

    python3 eval/clipset/twins_select.py OUT_DIR [--stats DIR]

Rules, fixed here:
  - a twin has the benchmark clip's window length, size and frame rate (build_pool.py camera
    form, as the benchmark's cut); it keeps nceval.benchwindows.PREFERRED_GAP_S from every
    sealed window where the source allows it, else GUARD_S; twin B keeps the same gap from twin A;
  - a twin starts no earlier than LEAD_IN of the source's length (and 1 s): the opening seconds
    of a video (a drone's take-off, a title) did not show what the benchmark window shows
    (2026-12-05: neda_manor's 1.0 s twin -2.9 % against +19 % at 22 s and +21 % benchmarked);
    starts are tried on a STEP grid, latest-first spread: the start farthest from every sealed
    window wins;
  - a benchmark clip with no twin takes a similar clip: an unsealed library file of the same
    dataset and category (Wikimedia folder, vcd2, epic_kitchens, UCF_Crimes, YouTube-UGC
    category), nearest in the content space (tools/dev/content_space.py, the measured
    statistics in --stats) to the benchmark clip, never one already chosen; its window starts at
    LEAD_IN of the file.
"""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from fractions import Fraction
from pathlib import Path

import numpy as np

REPO = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(REPO / "eval"), str(REPO / "tools" / "dev")]
from nceval import benchwindows, rate_ladder  # noqa: E402

STATS = Path("/mldata/nanocodec-datasets/content-stats-20261205")
LEAD_IN = 0.1
#: A short twin's frames: the benchmark's short window.
SHORT_FRAMES = 150
STEP = 0.5
#: Spare seconds after the window (build_pool.py's scene-cut margin), kept only where the guard
#: still holds.
SPARE = 0.5
#: What admission adds to a cut's end (nceval.benchwindows.problems): one frame (at 20 fps or
#: more) and the output-rate rounding slack; proposals keep the same margin.
CUT_SLACK = 0.05 + benchwindows.ROUNDING_S
SETS = ("devtwin_a", "devtwin_b")
KIND_TAG = {"twin": "t", "twin150": "s", "similar": "m"}


def duration(path: str) -> float:
    out = subprocess.run(["ffprobe", "-v", "error", "-show_entries", "format=duration", "-of",
                          "csv=p=0", path], capture_output=True, text=True).stdout.strip()
    return float(out or 0.0)


def clear(source: str, start: float, end: float, gap: float, taken: list[float],
          length: float) -> bool:
    """[start, end) keeps `gap` from every sealed window of `source` and every twin `taken`."""
    if benchwindows.conflicts(source, start, end, gap):
        return False
    return all(start >= t + length + gap or end + gap <= t for t in taken)


def twin_starts(source: str, dur: float, length: float) -> tuple[list[float], float]:
    """Up to two starts for twins of a `length`-second window, and the gap rule they meet."""
    first = max(1.0, LEAD_IN * dur)
    grid = np.arange(first, dur - length - SPARE + 1e-9, STEP)
    for gap in (benchwindows.PREFERRED_GAP_S, benchwindows.GUARD_S):
        taken: list[float] = []
        for _ in range(2):
            ok = [s for s in grid
                  if clear(source, s, s + length + SPARE + CUT_SLACK, gap, taken, length)]
            if not ok:
                break
            # the start farthest from every sealed window and earlier twin
            def room(s: float) -> float:
                g = benchwindows.gap(source, s, s + length)
                d = min([abs(s - t) for t in taken], default=1e9)
                return min(g if g is not None else 1e9, d)
            taken.append(float(max(ok, key=room)))
        if taken:
            return sorted(taken), gap
    return [], 0.0


def twin_starts_avoiding(source: str, dur: float, length: float, taken: list[float],
                         taken_length: float) -> tuple[list[float], float]:
    """Starts of `length`-second twins clear of the sealed windows and of the long twins
    `taken` (each `taken_length` long)."""
    first = max(1.0, LEAD_IN * dur)
    grid = np.arange(first, dur - length - SPARE + 1e-9, STEP)
    for gap in (benchwindows.PREFERRED_GAP_S, benchwindows.GUARD_S):
        out: list[float] = []
        for s in grid:
            end = s + length + SPARE + CUT_SLACK
            if benchwindows.conflicts(source, s, end, gap):
                continue
            if any(s < t + taken_length + gap and t < end + gap for t in taken):
                continue
            if any(s < t + length + gap and t < end + gap for t in out):
                continue
            out.append(float(s))
        if out:
            return out, gap
    return [], 0.0


def category(source: str) -> str:
    """A source's dataset and category: the Wikimedia folder, the UGC category, the dataset."""
    parts = Path(source).parts
    for folder in ("wikimedia_commons_videos", "wikimedia"):  # the collection, or fetched more
        if folder in parts:
            return "wm:" + parts[parts.index(folder) + 1]
    if "youtube_ugc" in parts:
        return "ugc:" + Path(source).name.split("_")[0]
    for name in ("vcd2", "epic_kitchens_100_slice", "UCF_Crimes"):
        if any(p.startswith(name) for p in parts):
            return name.split("_")[0]
    return "other"


def similar(bench: list[dict], stats: Path, used: set[str]) -> dict[str, list[str]]:
    """For each benchmark clip, its library candidates of the same category, nearest first."""
    import pandas as pd
    import content_space
    clips = content_space.load(stats)
    pcs, _, _ = content_space.space(clips)
    lib = clips[clips["set"] == "library"]
    out = {}
    for c in bench:
        cat = category(c["source"])
        # the same category first, then the same dataset (a category the sealed sets used up)
        dataset = cat.split(":")[0]
        same = [n for n in lib.index if category(lib.at[n, "source"]) == cat]
        wider = [n for n in lib.index if category(lib.at[n, "source"]).split(":")[0] == dataset
                 and n not in same]
        pool = [n for n in same + wider if lib.at[n, "source"] not in used]
        if c["name"] not in pcs.index or not pool:
            out[c["name"]] = pool
            continue
        d = np.sqrt(((pcs.loc[pool].values - pcs.loc[c["name"]].values) ** 2).sum(1))
        tier = np.array([0 if category(lib.at[n, "source"]) == cat else 1 for n in pool])
        out[c["name"]] = [pool[i] for i in np.lexsort((d, tier))]
        _ = pd  # pandas is content_space's dependency; imported here for its parquet engine
    return out


def whole_ladder(row: dict, c: dict) -> bool:
    """Every rung of the ladder within half the candidate's source rate, at the benchmark clip's
    size (2026-12-05: a 3 kbps still-image upload was picked and gave no point at all)."""
    w = round(row["width"] * c["height"] / row["height"] / 2) * 2
    return all(rate_ladder.allowed(rate_ladder.scaled_kbps(r, w, c["height"], c["fps"]),
                                   row.get("source_kbps") or 0.0)
               for r in rate_ladder.LADDER_720P30_KBPS)


def entry(c: dict, set_name: str, source: str, start: float, length: float, kind: str,
          gap: float, dur: float) -> dict:
    seconds = length + (SPARE if not benchwindows.conflicts(
        source, start, start + length + SPARE + CUT_SLACK, benchwindows.GUARD_S) else 0.0)
    return {"name": f"{set_name.split('_')[1][0]}{KIND_TAG[kind]}_{c['name']}", "source": source,
            "start": round(start, 2), "seconds": round(seconds, 3),
            "content_class": c["content_class"], "height": c["height"], "family": source,
            "twin_of": c["name"], "kind": kind, "gap_rule_s": gap, "source_seconds": round(dur, 1),
            "benchmark_window": [c["start"], round(c["start"] + length, 2)]}


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__,
                                formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("out", type=Path)
    p.add_argument("--stats", type=Path, default=STATS)
    a = p.parse_args()
    bench = benchwindows.rated_ours_windows()
    with ThreadPoolExecutor(8) as ex:
        durs = dict(zip((c["name"] for c in bench), ex.map(duration, (c["source"] for c in bench))))
    picks: dict[str, list[dict]] = {s: [] for s in SETS}
    need_similar: dict[str, int] = {}
    for c in bench:
        length = c["frames"] / float(Fraction(str(c["fps"])))
        starts, gap = twin_starts(c["source"], durs[c["name"]], length)
        kinds = ["twin"] * len(starts)
        lengths = [length] * len(starts)
        short = SHORT_FRAMES / float(Fraction(str(c["fps"])))
        if len(starts) < 2 and length > short:
            # a long clip's source with no room for a second long window: a 150-frame twin
            # (the key-every-150 view) before a similar clip
            more, more_gap = twin_starts_avoiding(c["source"], durs[c["name"]], short, starts,
                                                  length)
            starts += more[:2 - len(starts)]
            kinds += ["twin150"] * len(more)
            lengths += [short] * len(more)
            gap = gap or more_gap
        for s, start, kind, ln in zip(SETS, starts, kinds, lengths):
            picks[s].append(entry(c, s, c["source"], start, ln, kind, gap, durs[c["name"]]))
        if len(starts) < 2:
            need_similar[c["name"]] = 2 - len(starts)
    used = {c["source"] for c in bench}
    ranked = similar([c for c in bench if c["name"] in need_similar], a.stats, used)
    lib = json.loads((a.stats / "catalogue.json").read_text())
    by_name = {r["name"]: r for r in lib}
    for c in bench:
        if c["name"] not in need_similar:
            continue
        length = c["frames"] / float(Fraction(str(c["fps"])))
        have = sum(1 for s in SETS for e in picks[s] if e["twin_of"] == c["name"])
        targets = [s for s in SETS if not any(e["twin_of"] == c["name"] for e in picks[s])]
        for s in targets[:2 - have]:
            for cand in ranked.get(c["name"], []):
                row = by_name[cand]
                dur = row["frames"] / max(row["fps"], 1.0)
                if row["source"] in used or dur < length + 2.0 or not whole_ladder(row, c):
                    continue
                used.add(row["source"])
                start = max(1.0, LEAD_IN * dur) if dur - LEAD_IN * dur > length + SPARE else 1.0
                picks[s].append(entry(c, s, row["source"], start, length, "similar", 0.0, dur))
                break
    a.out.mkdir(parents=True, exist_ok=True)
    for s in SETS:
        missing = sorted({c["name"] for c in bench} - {e["twin_of"] for e in picks[s]})
        (a.out / f"{s}.json").write_text(json.dumps({
            "name": s, "_comment": "Twins (non-overlapping windows of the rated 'ours' clips' "
            "sources) and similar clips; eval/clipset/twins_select.py; internal only, never "
            "published", "missing": missing, "clips": picks[s]}, indent=1) + "\n")
        kinds = {k: sum(e["kind"] == k for e in picks[s]) for k in KIND_TAG}
        print(f"{s}: {len(picks[s])} clips {kinds}; no clip for {len(missing)}: {missing[:6]}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

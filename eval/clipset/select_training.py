#!/usr/bin/env python3
"""Draw more source families for the structure selector: first a sealed confirmation set, then
training clips (build_pool.py selections).

    python3 clipset/select_training.py OUT_DIR
    # -> OUT_DIR/structure_confirm.json, OUT_DIR/structure_train.json, OUT_DIR/draw.json (counts),
    #    OUT_DIR/inventory.json (build_pool.py --inventory)

Dev-A has 181 families, too few to learn the choice from (docs/handoff/structure-model.md "The
joint choice"); these were drawn to see whether more would help. They did not, so the shipped table is
fitted on dev-A alone, as the owner's rule asks (2026-12-10, `nceval.devsets.require_active`), and
these families only test it. The rules, fixed here so that nobody picks clips:

  - sources: the unused VC-1K recordings (select_vc1k.py's strata) and the library's sources
    (/mldata/nanocodec-datasets/content-stats-20261205) of the categories the benchmark's own clips
    come from, at sizes drawn from the benchmark's clips of that category, never upscaled;
  - a family any existing clip set holds, sealed or development, is out: by its file, its content
    and its recording (`recording`), so another cut of the same video or session is out too;
  - one clip per recording; the confirmation set is drawn first.
AOM-CTC has no unused sequence. What cannot be told from names: whether two VC-1K or vcd2 recordings
show the same person."""

from __future__ import annotations

import argparse
import collections
import hashlib
import json
import random
import re
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE.parent)]
import select_vc1k as vc1k  # noqa: E402
import twins_select as twins  # noqa: E402

from nceval import benchwindows, rate_ladder  # noqa: E402

SEED = "structure-training-2026-12-23"
CONFIRM, TRAIN = "structure_confirm", "structure_train"
#: Clips wanted per set: VC-1K and the benchmark's "ours" categories (its mix is 100 to 97).
WANTED = {CONFIRM: {"vc1k": 30, "ours": 30}, TRAIN: {"vc1k": 225, "ours": 225}}
#: The benchmark's "ours" clips per class; a class's sources are these categories.
CLASSES = {"videocall": (15, ("vcd2",)), "drone": (13, ("wm:aerial_drone",)),
           "bodycam": (15, ("epic", "ugc:Vlog")), "lowlight": (11, ("wm:night_lowlight",)),
           "texture": (15, ("wm:water", "wm:landscape_mountain", "wm:weather")),
           "static": (15, ("UCF", "wm:city_traffic")),
           "crowd": (12, ("wm:music_dance", "wm:festivals"))}
#: The unused drone, night, water and crowd sources run out: training fills their share from the
#: same collections' other camera categories (none drawn on a computer, sped up or microscopic).
WIDER = "wider"
WIDER_CATEGORIES = tuple(f"wm:{c}" for c in (
    "animals", "aviation_ships", "birds", "cooking_food", "crafts_machinery", "fire_industry",
    "insects_macro", "nature_wildlife", "people_talking", "sport", "trains", "underwater")) + tuple(
    f"ugc:{c}" for c in ("CoverSong", "HowTo", "Lecture", "LiveMusic", "MusicVideo", "NewsClip",
                         "Sports", "VerticalVideo"))
FRAMES = 150
SPARE_S = 0.7
MIN_RUNGS = 2
TITLE_WORDS = 4


def order(text: str) -> str:
    return hashlib.sha256(f"{SEED}:{text}".encode()).hexdigest()


def recording(path: str) -> str:
    """The recording a file is a cut of, from the collection's naming: a kitchen's cook, a CCTV
    video's number, an upload's id, a title's first words (parts of one event share them)."""
    stem = Path(path).stem.lower()
    category = twins.category(path)
    if category == "epic":
        return "epic:" + stem.split("_")[0]
    if category == "UCF":
        return "ucf:" + re.sub(r"_?x264.*$|[^a-z0-9]", "", stem)
    if category.startswith("ugc"):
        return "ugc:" + stem.split("_crf")[0].split("-")[-1]
    if category.startswith("wm"):
        return "wm:" + "-".join(re.findall(r"[a-z]{2,}", stem)[:TITLE_WORDS])
    return "file:" + stem


def taken() -> tuple[set[str], set[str], str]:
    """The files and recordings of every clip set there is, and all their text (VC-1K names)."""
    files, text = set(), []
    folders = (HERE, Path.home() / "nanocodec-data/clips")
    for path in sorted(p for d in folders for p in d.glob("*.json")):
        if path.stem in (CONFIRM, TRAIN):
            continue
        text.append(path.read_text().lower())
        for value in re.findall(r'"(/mldata/[^"]+)"', path.read_text()):
            files.add(value)
    return files, {recording(f) for f in files}, "\n".join(text)


def rungs(width: int, height: int, fps: float, source_kbps: float) -> int:
    """Ladder rungs within half the source's rate."""
    return sum(rate_ladder.allowed(rate_ladder.scaled_kbps(r, width, height, fps), source_kbps)
               for r in rate_ladder.LADDER_720P30_KBPS)


def library(why: collections.Counter, rates: dict[str, dict]) -> dict[str, list[dict]]:
    """Per class, the usable sources in draw order, one per recording; `rates` gets each one's
    size and rate (build_pool.py's inventory)."""
    files, recordings, _ = taken()
    rows = json.loads((twins.STATS / "catalogue.json").read_text())
    bench = benchwindows.rated_ours_windows()
    seen: set[str] = set()
    out: dict[str, list[dict]] = {name: [] for name in (*CLASSES, WIDER)}
    of = {category: name for name, (_, cats) in CLASSES.items() for category in cats}
    of |= {category: WIDER for category in WIDER_CATEGORIES}
    for row in sorted((r for r in rows if r["set"] == "library"), key=lambda r: order(r["source"])):
        source, category = row["source"], twins.category(row["source"])
        name = of.get(category)
        if name is None:
            continue
        key = recording(source)
        if source in files or key in recordings:
            why[f"{name}: recording in a clip set"] += 1
            continue
        if key in seen:
            why[f"{name}: another cut of a drawn recording"] += 1
            continue
        rng = random.Random(order("size" + source))
        sizes = [c["height"] for c in bench if twins.category(c["source"]) == category
                 or name == WIDER and category.split(":")[0] == twins.category(
                     c["source"]).split(":")[0]]
        fits = [h for h in sizes if h <= row["height"]]
        length = FRAMES / min(row["fps"], 30.0) + SPARE_S
        duration = row["frames"] / max(row["fps"], 1.0)
        if not fits or duration < length + 2.0 or not Path(source).is_file():
            why[f"{name}: too small, too short or missing"] += 1
            continue
        height = rng.choice(fits)
        width = round(row["width"] * height / row["height"] / 2) * 2
        if rungs(width, height, min(row["fps"], 30.0), row.get("source_kbps") or 0.0) < MIN_RUNGS:
            why[f"{name}: under {MIN_RUNGS} rates within half its source's"] += 1
            continue
        start = max(1.0, twins.LEAD_IN * duration)
        if benchwindows.conflicts(source, 0.0, duration):
            why[f"{name}: sealed content"] += 1
            continue
        seen.add(key)
        rates[source] = {k: row[k] for k in ("width", "height", "fps", "source_kbps")}
        out[name].append({"source": source, "start": round(min(start, duration - length), 2),
                          "seconds": round(length, 3), "content_class": name, "height": height,
                          "family": source, "recording": key, "category": category})
    return out


def phone(why: collections.Counter) -> list[dict]:
    """The unused VC-1K recordings, its strata in turn."""
    _, _, text = taken()
    strata: dict[str, list[dict]] = {}
    listed = (vc1k.SOURCE_DIR / vc1k.EVEN_FPS_LIST).read_text().split()
    for file in listed:
        name = vc1k.clip_name(file)
        if Path(file).stem.lower() in text:
            why["vc1k: in a clip set"] += 1
            continue
        entry = {"file": file, "name": name, **vc1k.labels(file)}
        strata.setdefault(vc1k.stratum(entry), []).append(entry)
    queues = [vc1k.interleaved(strata[s], SEED) for s in sorted(strata, key=order)]
    turns = [queue[i] for i in range(max(map(len, queues))) for queue in queues if i < len(queue)]
    return [{"source": str(vc1k.SOURCE_DIR / e["file"]), "start": vc1k.START_S,
             "content_class": vc1k.CONTENT_CLASS, "dataset": vc1k.DATASET,
             "stratum": vc1k.stratum(e), "family": str(vc1k.SOURCE_DIR / e["file"]),
             "recording": e["name"], "category": "vc1k"} for e in turns]


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("out", type=Path)
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    why: collections.Counter = collections.Counter()
    rates: dict[str, dict] = {}
    ours, calls = library(why, rates), phone(why)
    report: dict = {"seed": SEED, "available": {"vc1k": len(calls),
                    **{k: len(v) for k, v in ours.items()}}, "left out": dict(sorted(why.items()))}
    for name in (CONFIRM, TRAIN):
        clips, wanted = [], WANTED[name]
        while calls and sum(c["category"] == "vc1k" for c in clips) < wanted["vc1k"]:
            row = calls.pop(0)
            shown = vc1k.probe(Path(row["source"]).name)
            if rungs(shown["width"], shown["height"], min(shown["fps"], 30.0),
                     shown["source_kbps"]) < MIN_RUNGS or \
                    benchwindows.conflicts(row["source"], 0.0, 60.0):
                why["vc1k: too low a rate, or sealed"] += 1
                continue
            rates[row["source"]] = shown
            clips.append({**row, "height": shown["height"],
                          "seconds": round(FRAMES / shown["fps"] + SPARE_S, 3)})
        # each class toward its share of the benchmark, a class that runs out leaves its share
        have = collections.Counter()
        total = sum(share for share, _ in CLASSES.values())
        while sum(have.values()) < wanted["ours"]:
            open_ = [k for k in CLASSES if ours[k] and (
                name == CONFIRM or have[k] < round(wanted["ours"] * CLASSES[k][0] / total))]
            if not open_ and not ours[WIDER]:
                break
            pick = min(open_, key=lambda k: (have[k] / CLASSES[k][0], k)) if open_ else WIDER
            clips.append({**ours[pick].pop(0), "dataset": "ours"})
            have[pick] += 1
        for clip in clips:
            digest = hashlib.sha256(clip["source"].encode()).hexdigest()[:10]
            clip["name"] = f"{name.split('_')[1][0]}s_{clip['content_class']}_{digest}"
        report[name] = {"vc1k": sum(c["category"] == "vc1k" for c in clips), **have}
        (args.out / f"{name}.json").write_text(json.dumps(
            {"name": name, "_comment": "eval/clipset/select_training.py; internal only, never "
             "published", "seed": SEED, "clips": clips}, indent=1) + "\n")
        report[name]["sha256"] = hashlib.sha256(
            (args.out / f"{name}.json").read_bytes()).hexdigest()
    report["left out"] = dict(sorted(why.items()))
    (args.out / "inventory.json").write_text(json.dumps(
        {"clips": [{"path": path, **rate} for path, rate in sorted(rates.items())]}) + "\n")
    (args.out / "draw.json").write_text(json.dumps(report, indent=1) + "\n")
    print(json.dumps(report, indent=1))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

#!/usr/bin/env python3
"""The partition planner's ground truth: per square node of every planned inter superblock,
what the planner sees and what coding the node as a leaf and as a split actually costs
(docs/handoff/planner-fit.md "The planner's ground truth"). Evidence for re-fitting the planner
offline; it decides nothing.

    python3 tools/dev/planner_capture.py record --binary BIN --out DIR --codec av1 \\
        [--preset medium] [--rung 800] [--frames 30] [--period 4] [--clip-set JSON] \\
        [--clip-dir DIR] [--clips NAMES] [--workers N]
    python3 tools/dev/planner_capture.py fit DIR [DIR ...] [--seed S]

Each clip is coded once, the benchmark's CBR command at the rung's ladder rate and the preset's
own layers, with the label dump's plan table (`--label-plan-terms`) and one label tool whose
trials run the RD partition search over every depth and record their nodes
(`--label-tool-nodes`): each superblock is coded once more in a trial that is undone, every
node's leaf and quad split coded in full (static nodes' too), on one inter frame in `--period`
(`planner.rd_split_frame_period`). The written stream is the preset's own. Kept per clip
(`DIR/records/<clip>.npz`): the frame table's context, the plan table, the trial's nodes and
the kept coding's leaves; raw dumps are deleted.

`fit` recomputes the planner from its terms under a grid of its cost-model parameters and scores
each plan by the coded cost of its leaves against the oracle tree (`nceval.planner_fit`),
fitted on half the families and reported on the other half, per codec and preset.
"""

from __future__ import annotations

import argparse
import json
import shutil
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import numpy as np

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "eval"))
sys.path.insert(0, str(REPO / "tools" / "bench"))
sys.path.insert(0, str(REPO / "tools" / "dev"))
from nceval import fairness, rate_ladder, tempdirs  # noqa: E402
import fit_gate  # noqa: E402  (the pool, the clip copies)
from plan import KEY_INTERVAL  # noqa: E402

RECORDS = "records"
#: The label tool whose trials are the ground truth: the RD partition search on, over every
#: depth above and below the plan, square candidates only (the planner's square decision),
#: no gate or early stop, on one inter frame in `period`.
TRUTH_TOOL = ("truth:planner.rd_split=1,planner.rd_split_deeper=3,planner.rd_split_shallower=3,"
              "planner.rd_split_shapes=0,planner.rd_split_skip_exit=0,planner.rd_split_margin=0,"
              "planner.rd_split_context=0,planner.rd_split_frame_period={period}")
#: `node/trial` of the tool's nodes (its slot).
TRUTH_TRIAL = 1
FRAME = ("index", "key", "temporal_layer", "quantizer", "step", "lambda", "noise_sigma")
PLAN = ("frame", "x", "y", "log2", "flags", "area", "search_mv", "search", "zero", "lambda",
        "leaf_bits", "split_bits", "bias", "selector", "superblock_terms", "leaf_cost")
#: `abandoned`: the slots the trial's search gave up at its bound (the leaf's cost so far):
#: their cost is NaN and the bound a lower bound of it, so the leaf won there.
NODE = ("trial", "frame", "x", "y", "log2", "planned", "chosen", "abandoned", "cost",
        "distortion", "bits", "cand_work", "ns", "nonzero", "max_tx")
LEAF = ("frame", "x", "y", "log2", "mode", "skip")


def table(dump: Path, name: str, columns: tuple[str, ...]) -> dict[str, np.ndarray]:
    return {c: np.load(dump / name / f"{c}.npy") for c in columns}


def record_one(a, clip: dict, scratch: Path) -> str:
    """Code one clip with the dump; keep the compact record."""
    name = clip["name"]
    target = a.out / RECORDS / f"{name}.npz"
    if target.exists():
        return f"{name}: kept"
    work = scratch / name
    work.mkdir()
    yuv = work / "clip.yuv"
    frames = min(a.frames, clip.get("frames_available") or a.frames)
    w, h = clip["width"], clip["height"]
    fit_gate.write_frames(a.clip_dir / f"{name}.yuv.zst", yuv, w * h * 3 // 2 * frames)
    num, den = rate_ladder.frame_rate(clip["fps"])
    kbps = rate_ladder.scaled_kbps(a.rung, w, h, clip["fps"])
    argv = fairness.command(f"nanocodec-{a.codec}@{a.preset}", "cbr", {
        "BIN": str(a.binary.parent), "INPUT": str(yuv), "OUTPUT": str(work / "out.bin"),
        "W": w, "H": h, "FPS_NUM": num, "FPS_DEN": den, "N": frames, "KEYINT": KEY_INTERVAL,
        "KBPS": kbps, "CFG": ""})
    argv[0] = str(a.binary)
    dump = work / "dump"
    argv += ["--label-dump", str(dump), "--label-tables", "frame,node,leaf,plan",
             "--label-plan-terms", "--label-tool-nodes",
             "--label-tool", TRUTH_TOOL.format(period=a.period)]
    done = subprocess.run(argv, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
    if done.returncode != 0:
        shutil.rmtree(work)
        return f"{name}: FAILED: {done.stderr[-300:]}"
    node = table(dump, "node", NODE)
    truth = node["trial"] == TRUTH_TRIAL
    np.savez_compressed(
        target, clip=name, content_class=clip.get("content_class", ""),
        family=clip.get("family", name), width=w, height=h, frames=frames, kbps=kbps,
        codec=a.codec, preset=a.preset, rung=a.rung, period=a.period,
        **{f"frame_{k}": v for k, v in table(dump, "frame", FRAME).items()},
        **{f"plan_{k}": v for k, v in table(dump, "plan", PLAN).items()},
        **{f"node_{k}": v[truth] for k, v in node.items() if k != "trial"},
        **{f"leaf_{k}": v for k, v in table(dump, "leaf", LEAF).items()})
    shutil.rmtree(work)
    return f"{name}: {frames} frames, {int(truth.sum())} truth nodes"


def record(a) -> None:
    (a.out / RECORDS).mkdir(parents=True, exist_ok=True)
    clips = json.loads(a.clip_set.read_text())["clips"] if a.clip_set \
        else fit_gate.clip_entries(a.clips)
    if a.clips and a.clip_set:
        clips = [c for c in clips if c["name"] in a.clips]
    print(f"plan: {len(clips)} encodes, {a.workers} at once", flush=True)
    with tempdirs.temp_dir("planner-capture") as scratch:
        with ThreadPoolExecutor(a.workers) as pool:
            for line in pool.map(lambda c: record_one(a, c, Path(scratch)), clips):
                print(line, flush=True)


def fit(a) -> None:
    from nceval import devclips, planner_fit
    clips = []
    for directory in a.directories:
        for path in sorted((directory / RECORDS).glob("*.npz")):
            with np.load(path, allow_pickle=True) as z:
                clip = planner_fit.load(dict(z))
            # A clip whose truth trials met no planned superblock (all keys, too short).
            if clip.terms["log2"].size:
                clips.append(clip)
    print("\n".join(planner_fit.report(clips, a.seed or devclips.default_seed())), flush=True)


def main(argv: list[str] | None = None) -> None:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    sub = p.add_subparsers(dest="command", required=True)
    r = sub.add_parser("record", help="code the clips with the plan table and the truth trials")
    r.add_argument("--binary", type=lambda s: Path(s).expanduser().resolve(), required=True)
    r.add_argument("--codec", required=True)
    r.add_argument("--preset", default="medium")
    r.add_argument("--rung", type=int, default=800)
    r.add_argument("--frames", type=int, default=30)
    r.add_argument("--period", type=int, default=4,
                   help="the truth trials run on one inter frame in this many")
    r.add_argument("--clips", type=lambda s: s.split(","),
                   help="named clips, DIAGNOSTIC only (default: the whole graded dev pool)")
    r.add_argument("--clip-set", type=Path, help="the clips' entries as a JSON clip set")
    r.add_argument("--clip-dir", type=Path, default=fit_gate.DEV_CLIPS)
    r.add_argument("--workers", type=int, default=8)
    r.add_argument("--out", type=Path, required=True)
    f = sub.add_parser("fit", help="the planner's cost model against the captured truth")
    f.add_argument("directories", type=Path, nargs="+")
    f.add_argument("--seed", help="the FIT/CHECK split's seed (default: the day's)")
    a = p.parse_args(argv)
    {"record": record, "fit": fit}[a.command](a)


if __name__ == "__main__":
    main()

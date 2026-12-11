#!/usr/bin/env python3
"""The predictive analysis search against the hierarchical one, superblock by superblock, on
real encodes of the active dev set (dev-A) (the both-paths diagnostic, `analysis.search_compare`).

    python3 tools/dev/search_compare.py clips --out SET.json          # here: the pool's entries
    python3 tools/dev/search_compare.py run --binary BIN --clip-set SET.json --codec h264 \\
        --preset veryfast [--rung 800] [--frames 60] [--param name=value ...] --out DIR
    python3 tools/dev/search_compare.py report DIR [--half FIT|CHECK|all] [--seed S]

`run` (on the build box, from its clip store `~/nanocodec-data/work/pool-ab/clips-150`) codes
each clip once with the benchmark's CBR command at the rung's ladder rate, plus
`analysis.search_compare=1` and `--param` (`analysis.predict=1` codes the predictive search's
result: the closed loop, where its neighbours and last frame are its own), and keeps per
analysis superblock of every inter frame the dump's `sb/search_compare` row with the frame's
temporal layer and reference distance. The clip goes to the encoder through a FIFO (no YUV
file). Labels only: nothing here is quality evidence (real encodes judge: `pool_ab.py`).

`report` tabulates, per content class, reference distance and temporal layer: the share of
compared superblocks whose 64x64 vector is the same in both searches, better or equal in
SAD and in SAD + vector bits for the predictive one, the mean relative cost when worse, the
same per 16x16 block, the stage that decided, and positions per superblock (full-pel grid
positions and quarter-level positions) of each search. `--half` keeps one half of the pool's
clip families (`nceval.gate_forms.half_of`): thresholds are chosen on FIT and read on CHECK.
"""

from __future__ import annotations

import argparse
import json
import os
import shutil
import subprocess
import sys
from collections import defaultdict
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import numpy as np

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "eval"))
sys.path.insert(0, str(REPO / "tools" / "bench"))
sys.path.insert(0, str(REPO / "tools" / "dev"))
from nceval import fairness, gate_forms, rate_ladder, tempdirs  # noqa: E402
from plan import KEY_INTERVAL  # noqa: E402

#: The build box's clip store (pool_ab.BOX_STORE at the screens' window).
BOX_STORE = Path.home() / "nanocodec-data/work/pool-ab/clips-150"
#: Analysis superblock side, luma samples.
SB = 64
#: `sb/search_compare` columns (nc_encoder::labels::search_compare).
(STAGE, CODED, PX, PY, HX, HY, SAD64_P, SAD64_H, COST64_P, COST64_H, SAD16_P, SAD16_H,
 COST16_P, COST16_H, FULL_P, FULL_H, COARSE_P, COARSE_H, SAME16, PBETTER16, HBETTER16,
 AUDIT) = range(22)
STAGES = ("free", "descent", "walk", "widened")


def clips(a) -> None:
    import fit_gate
    entries = fit_gate.clip_entries(None)
    a.out.write_text(json.dumps({"clips": entries}, indent=1))
    print(f"{len(entries)} clips -> {a.out}")


def run_one(a, clip: dict, scratch: Path) -> str:
    name = clip["name"]
    target = a.out / f"{name}.npz"
    if target.exists():
        return f"{name}: kept"
    raw = BOX_STORE / f"{name}.yuv.zst"
    if not raw.exists():
        return f"{name}: no clip in the store"
    work = scratch / name
    work.mkdir()
    w, h = clip["width"], clip["height"]
    frames = min(a.frames, clip.get("frames_available") or a.frames)
    fifo = work / "clip.yuv"
    os.mkfifo(fifo)
    num, den = rate_ladder.frame_rate(clip["fps"])
    kbps = rate_ladder.scaled_kbps(a.rung, w, h, clip["fps"])
    argv = fairness.command(f"nanocodec-{a.codec}@{a.preset}", "cbr", {
        "BIN": str(a.binary.parent), "INPUT": str(fifo), "OUTPUT": str(work / "out.bin"),
        "W": w, "H": h, "FPS_NUM": num, "FPS_DEN": den, "N": frames, "KEYINT": KEY_INTERVAL,
        "KBPS": kbps, "CFG": ""})
    argv[0] = str(a.binary)
    dump = work / "dump"
    params = ["analysis.search_compare=1", *a.param]
    argv += [x for p in params for x in ("--param", p)]
    argv += ["--label-dump", str(dump), "--label-tables", "frame,sb"]
    size = w * h * 3 // 2 * frames
    feeder = subprocess.Popen(
        ["bash", "-c", f"zstd -dcq {raw} | head -c {size} > {fifo}"], stderr=subprocess.DEVNULL)
    done = subprocess.run(argv, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
    feeder.wait()
    if done.returncode != 0:
        shutil.rmtree(work)
        return f"{name}: FAILED: {done.stderr[-300:]}"
    load = lambda table, col: np.load(dump / table / f"{col}.npy")  # noqa: E731
    index = load("frame", "index")
    position = {int(f): i for i, f in enumerate(index)}
    sb_frame, x, y = load("sb", "frame"), load("sb", "x"), load("sb", "y")
    compare = load("sb", "search_compare")
    keep = (x % SB == 0) & (y % SB == 0) & (compare[:, STAGE] >= 0)
    at = np.array([position[int(f)] for f in sb_frame[keep]], dtype=np.int64)
    np.savez_compressed(
        target, clip=name, content_class=clip["content_class"], family=clip["family"],
        compare=compare[keep], layer=load("frame", "temporal_layer")[at],
        distance=load("frame", "reference_distance")[at], frame=sb_frame[keep])
    shutil.rmtree(work)
    return f"{name}: {int(keep.sum())} superblocks compared"


def run(a) -> None:
    a.out.mkdir(parents=True, exist_ok=True)
    entries = json.loads(a.clip_set.read_text())["clips"]
    if a.clips:
        entries = [c for c in entries if c["name"] in set(a.clips)]
    if a.half != "all":
        entries = [c for c in entries if gate_forms.half_of(c["family"], a.seed) == a.half]
    print(f"plan: {len(entries)} encodes of {a.frames} frames, {a.workers} at once", flush=True)
    with tempdirs.temp_dir("search-compare") as scratch:
        with ThreadPoolExecutor(a.workers) as pool:
            for line in pool.map(lambda c: run_one(a, c, Path(scratch)), entries):
                print(line, flush=True)


def summary(c: np.ndarray) -> dict:
    """The table's figures over compared superblocks `c`."""
    n = len(c)
    if n == 0:
        return {"n": 0}
    same = (c[:, PX] == c[:, HX]) & (c[:, PY] == c[:, HY])
    sad_ok = c[:, SAD64_P] <= c[:, SAD64_H]
    cost_ok = c[:, COST64_P] <= c[:, COST64_H]
    worse = ~cost_ok
    rel = (c[worse, COST64_P] - c[worse, COST64_H]) / np.maximum(c[worse, COST64_H], 1)
    blocks = c[:, SAME16:AUDIT].sum(axis=0)
    audited = c[:, AUDIT] >= 0
    cost16 = c[:, COST16_P].sum() / max(c[:, COST16_H].sum(), 1) - 1
    return {
        "n": n, "same": same.mean(), "sad_ok": sad_ok.mean(), "cost_ok": cost_ok.mean(),
        "worse_rel": float(rel.mean()) if rel.size else 0.0,
        "b16_same": blocks[0] / blocks.sum(), "b16_ok": (blocks[0] + blocks[1]) / blocks.sum(),
        "cost16": cost16,
        "full": (c[:, FULL_P].mean(), c[:, FULL_H].mean()),
        "coarse": (c[:, COARSE_P].mean(), c[:, COARSE_H].mean()),
        "stages": [float((c[:, STAGE] == s).mean()) for s in range(len(STAGES))],
        "audited": audited.mean(),
        "audit_won": float((c[audited, AUDIT] == 1).mean()) if audited.any() else 0.0,
    }


def line(label: str, s: dict) -> str:
    if s["n"] == 0:
        return f"| {label} | 0 |" + " |" * 10
    stages = " / ".join(f"{100 * v:.0f}" for v in s["stages"])
    return (f"| {label} | {s['n']} | {100 * s['same']:.1f} | {100 * s['sad_ok']:.1f} | "
            f"{100 * s['cost_ok']:.1f} | {100 * s['worse_rel']:+.1f} | "
            f"{100 * s['b16_ok']:.1f} | {100 * s['cost16']:+.2f} | "
            f"{s['full'][0]:.1f} / {s['full'][1]:.1f} | "
            f"{s['coarse'][0]:.0f} / {s['coarse'][1]:.0f} | {stages} | "
            f"{100 * s['audited']:.1f} / {100 * s['audit_won']:.1f} |")


def report(a) -> None:
    records = [dict(np.load(p)) for p in sorted(a.directory.glob("*.npz"))]
    if a.half != "all":
        records = [r for r in records
                   if gate_forms.half_of(str(r["family"]), a.seed) == a.half]
    print(f"{len(records)} clips ({a.half}, seed {a.seed}); superblocks on the hierarchical "
          "path, predictive vs hierarchical")
    print("| group | SBs | same 64x64 vector % | SAD same or better % | SAD+bits same or "
          "better % | mean excess when worse | 16x16 same or better (SAD+bits) % | 16x16 "
          "cost sum vs hier. | full-pel positions P / H | coarse positions P / H | stage "
          "free / descent / walk / widened % | audited / hierarchical won % |")
    print("|---|--:|--:|--:|--:|--:|--:|--:|--:|--:|---|---|")
    groups: dict[str, list[np.ndarray]] = defaultdict(list)
    for r in records:
        c = r["compare"]
        groups["all"].append(c)
        groups[f"class {r['content_class']}"].append(c)
        for d in np.unique(r["distance"]):
            groups[f"distance {int(d)}"].append(c[r["distance"] == d])
        for t in np.unique(r["layer"]):
            groups[f"layer T{int(t)}"].append(c[r["layer"] == t])
        for stage, label in enumerate(STAGES):
            groups[f"stage {label}"].append(c[c[:, STAGE] == stage])
    for label in sorted(groups, key=lambda g: (g != "all", g)):
        print(line(label, summary(np.concatenate(groups[label]))))
    if a.worst:
        rows = []
        for r in records:
            s = summary(r["compare"])
            if s["n"]:
                rows.append((s["cost16"], str(r["clip"]), s))
        print("\nclips by 16x16 cost sum vs hierarchical, worst first")
        for cost, name, s in sorted(rows, reverse=True)[:a.worst]:
            print(line(name, s))


def main() -> None:
    p = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    sub = p.add_subparsers(dest="command", required=True)
    c = sub.add_parser("clips")
    c.add_argument("--out", type=Path, required=True)
    r = sub.add_parser("run")
    r.add_argument("--binary", type=lambda s: Path(s).expanduser().resolve(), required=True)
    r.add_argument("--clip-set", type=Path, required=True)
    r.add_argument("--clips", type=lambda s: s.split(","))
    r.add_argument("--codec", default="h264")
    r.add_argument("--preset", default="veryfast")
    r.add_argument("--rung", type=int, default=800)
    r.add_argument("--frames", type=int, default=60)
    r.add_argument("--param", action="append", default=[])
    r.add_argument("--workers", type=int, default=16)
    r.add_argument("--half", default="all", choices=("all", "FIT", "CHECK"))
    r.add_argument("--seed", default="search-compare")
    r.add_argument("--out", type=Path, required=True)
    t = sub.add_parser("report")
    t.add_argument("directory", type=Path)
    t.add_argument("--half", default="all", choices=("all", "FIT", "CHECK"))
    t.add_argument("--seed", default="search-compare")
    t.add_argument("--worst", type=int, default=0)
    a = p.parse_args()
    {"clips": clips, "run": run, "report": report}[a.command](a)


if __name__ == "__main__":
    main()

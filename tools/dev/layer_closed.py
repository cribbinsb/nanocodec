#!/usr/bin/env python3
"""The learned layer decision in closed loop on the whole graded pool, held out by source
family (docs/handoff/layer-decision-model.md, "Closed loop").

    python3 tools/dev/layer_closed.py plan --name NAME --codec C --preset P --base BIN \\
        --fold-binary BIN0 ... --fold-binary BIN4 [--param a.b=v ...]
    python3 tools/dev/layer_closed.py run --name NAME [--expect-minutes 12]
    python3 tools/dev/layer_closed.py count --name NAME [--workers 8]
    python3 tools/dev/layer_closed.py judge --name NAME [--json OUT]

- **Arms:** A, main's rule (`--base`, the model off), against M, the model on
  (`layers.adaptive_model=1` and `--param`), every graded pool clip at the screens' 4 rungs
  under the benchmark's CBR conditions (pool_ab's jobs, run layout, box coder and GPU scorer).
- **Held out:** each clip's M encode uses the build whose network was trained without the
  clip's source-family fold (`eval/learned/layer_train.py --exclude-fold K`, the fold of
  `layer_fit.folds`), so no clip is judged by a network that saw its family.
- **count (this PC):** every encode again with `perf stat -e instructions:u` and the
  structure log (`layer_truth.code_one`, off the timing cores; the box cannot count); the
  streams are checked against the scored ones by SHA-256.
- **judge:** per clip dJ (pool_ab's BD-J of M against A), dCPU (the ladder's summed
  instructions), score = dJ + k dCPU (k the rung's front slope), its 95 % interval over the
  clips, per class; the layered share and the structure changes per 100 mini-GOPs of each arm.
"""

from __future__ import annotations

import argparse
import concurrent.futures as cf
import hashlib
import json
import math
import os
import shutil
import sys
from pathlib import Path

import numpy as np

#: The caller's library path: importing pool_ab's scorer modules puts the conda environment's
#: libraries first (for the GPU scorer), and the system perf then fails to load its own
#: (libexpat: "undefined symbol"); the counted encodes run with the caller's.
CALLER_LIBRARY_PATH = os.environ.get("LD_LIBRARY_PATH")

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "tools" / "dev"))
import layer_fit  # noqa: E402
import layer_truth  # noqa: E402
import pool_ab  # noqa: E402
from pool_ab import devscreen, fit_gate, localscreen  # noqa: E402

FRAMES = 150
FOLDS = 5
MODEL_ON = "layers.adaptive_model=1"
WINDOW = 4


def fold_of(family: str) -> int:
    """`layer_fit.folds`' fold of a source family."""
    return int(hashlib.md5(family.encode()).hexdigest(), 16) % FOLDS


def plan(a) -> None:
    run = pool_ab.ROOT / a.name
    if run.exists():
        raise SystemExit(f"{run} exists: pick a fresh name (pool_ab's reuse trap)")
    if len(a.fold_binary) != FOLDS:
        raise SystemExit(f"--fold-binary {FOLDS} times, fold 0 first")
    clips = pool_ab.pool_clips(FRAMES)
    (run / "stage" / "clips").mkdir(parents=True)
    (run / "series" / localscreen.SERIES).mkdir(parents=True)
    (run / "bin").mkdir()
    names = []
    for binary in [a.base, *a.fold_binary]:
        names.append(f"nanocodec-{devscreen.fleet.sha256(binary)[:12]}")
        if not (run / "bin" / names[-1]).exists():
            shutil.copy2(binary, run / "bin" / names[-1])
    family = {c["name"]: c["family"] for c in clips}
    jobs = []
    for job in devscreen.screen_jobs(a.codec, a.preset, [MODEL_ON, *a.param], [], clips):
        cand = job["family"].endswith(devscreen.CAND_SUFFIX)
        name = names[1 + fold_of(family[job["input"]])] if cand else names[0]
        binary = run / "bin" / name
        jobs.append({**job, "id": f"{a.name}/{job['id']}",
                     "argv": [f"{{BIN}}/{name}", *job["argv"][1:]],
                     "binary_source": str(binary),
                     "binary_sha256": devscreen.fleet.sha256(binary)})
    (run / "jobs.json").write_text(json.dumps(jobs, indent=0) + "\n")
    for clip in clips:
        n = f"{clip['name']}.yuv.zst"
        (run / "stage" / "clips" / n).symlink_to(fit_gate.DEV_CLIPS / n)
    (run / "clips.json").write_text(json.dumps(clips, indent=0) + "\n")
    (run / "arm.json").write_text(json.dumps({"codec": a.codec, "preset": a.preset,
                                              "params": [MODEL_ON, *a.param]}) + "\n")
    print(f"plan: {a.name}: {len(clips)} clips, {len(jobs)} encodes (box about "
          f"{pool_ab.box_minutes(a.preset, len(jobs)):.0f} min, GPU about "
          f"{len(jobs) * pool_ab.SCORE_S_PER_STREAM / 60:.0f} min)")


def run(a) -> None:
    run_dir = pool_ab.ROOT / a.name
    clips = json.loads((run_dir / "clips.json").read_text())
    pool_ab.encode_on_box(run_dir, clips, FRAMES, a.expect_minutes, "research")
    pool_ab.score(run_dir, "research")


def count(a) -> None:
    """Instructions and structure logs of every job, on this PC."""
    run_dir = pool_ab.ROOT / a.name
    jobs = json.loads((run_dir / "jobs.json").read_text())
    out = run_dir / "logs"
    out.mkdir(exist_ok=True)
    layer_truth.PERF = True
    if CALLER_LIBRARY_PATH is None:
        os.environ.pop("LD_LIBRARY_PATH", None)
    else:
        os.environ["LD_LIBRARY_PATH"] = CALLER_LIBRARY_PATH
    items = []
    for j in jobs:
        binary = f"taskset -c {layer_truth.LOCAL_CPUS} {run_dir / 'bin' / Path(j['argv'][0]).name}"
        items.append((binary, (layer_truth.safe(j["id"]), j["argv"][1:], j["input"])))
    print(f"count: {len(items)} encodes on this PC, {a.workers} at once", flush=True)
    failed = 0
    with cf.ThreadPoolExecutor(a.workers) as pool:
        lines = pool.map(lambda it: layer_truth.code_one(it[0], str(layer_truth.LOCAL_STORE),
                                                         out, it[1]), items)
        for i, line in enumerate(lines):
            failed += line.startswith("FAILED")
            if line.startswith("FAILED") or i % 200 == 0:
                print(f"{i}/{len(items)} {line[:160]}", flush=True)
    print(f"done, {failed} failed", flush=True)


def structure_figures(log: Path) -> tuple[float, float, int]:
    """Layered share of the mini-GOPs, structure changes and mini-GOPs of one encode."""
    import pandas as pd
    s = pd.read_csv(log, usecols=["frame", "pattern_layers"])
    starts = s[s.frame % WINDOW == 0].pattern_layers.values[1:]  # the key's mini-GOP aside
    layered = starts > 1
    return float(layered.mean()), int(np.sum(layered[1:] != layered[:-1])), len(starts)


def judge(a) -> None:
    run_dir = pool_ab.ROOT / a.name
    arm = json.loads((run_dir / "arm.json").read_text())
    k = layer_fit.front_k(arm["codec"], arm["preset"])
    quality = pool_ab.judge(run_dir, [], allow_partial=True)["clips"]
    jobs = json.loads((run_dir / "jobs.json").read_text())
    encodes = {r["id"]: r for r in localscreen.read_records(
        run_dir / "series" / localscreen.SERIES / "encodes.jsonl")}
    per = {}
    mismatched = 0
    for j in jobs:
        side = "M" if j["family"].endswith(devscreen.CAND_SUFFIX) else "A"
        name = layer_truth.safe(j["id"])
        done, perf = run_dir / "logs" / f"{name}.done", run_dir / "logs" / f"{name}.perf.csv"
        if not done.exists() or not perf.exists():
            continue
        if done.read_text().strip() != encodes.get(j["id"], {}).get("stream_sha256"):
            mismatched += 1
            continue
        rows = [x.split(",") for x in perf.read_text().splitlines() if "instructions" in x]
        c = per.setdefault(j["input"], {"class": j.get("class", ""), "A": [0.0, 0, 0, 0],
                                        "M": [0.0, 0, 0, 0]})
        share, changes, minigops = structure_figures(run_dir / "logs" / f"{name}.structure.csv")
        c[side][0] += float(rows[0][0])
        c[side][1] += changes
        c[side][2] += minigops
        c[side][3] += share * minigops
    clips = {}
    for clip, c in per.items():
        if clip not in quality or not c["A"][0] or not c["M"][0]:
            continue
        dcpu = 100 * (c["M"][0] / c["A"][0] - 1)
        dj = quality[clip]["dj_pct"]
        clips[clip] = {"class": c["class"], "dj": dj, "dcpu": dcpu, "score": dj + k * dcpu,
                       **{f"{s}_layered": c[s][3] / max(c[s][2], 1) for s in "AM"},
                       **{f"{s}_changes_per_100": 100 * c[s][1] / max(c[s][2], 1) for s in "AM"}}
    out = {"run": a.name, "codec": arm["codec"], "preset": arm["preset"], "k": k,
           "clips": len(clips), "stream_mismatches": mismatched,
           "pooled": summary(list(clips.values())), "classes": {}, "per_clip": clips}
    print(f"{arm['codec']} {arm['preset']}: M (model on, held out by family) against A, "
          f"{len(clips)} clips, k {k}; {mismatched} counted streams differ from the scored")
    print(f"{'':10} {'clips':>5} {'dJ':>7} {'dCPU':>7} {'score':>7} {'95% CI':>17} "
          f"{'lay A':>6} {'lay M':>6} {'chg A':>6} {'chg M':>6}")
    groups = {"all": list(clips.values())}
    for v in clips.values():
        groups.setdefault(v["class"], []).append(v)
    for name, rows in groups.items():
        s = summary(rows)
        out["classes"][name] = s
        print(f"{name:10} {s['clips']:5} {s['dj']:+7.2f} {s['dcpu']:+7.2f} {s['score']:+7.2f} "
              f"[{s['low']:+6.2f},{s['high']:+6.2f}] {s['A_layered']:6.2f} {s['M_layered']:6.2f} "
              f"{s['A_changes_per_100']:6.1f} {s['M_changes_per_100']:6.1f}")
    worst = sorted(clips, key=lambda c: -clips[c]["score"])[:6]
    print("worst: " + ", ".join(f"{c} {clips[c]['score']:+.1f}" for c in worst))
    if a.json:
        a.json.write_text(json.dumps(out, indent=1, default=float))


def summary(rows: list[dict]) -> dict:
    s = {"clips": len(rows)}
    for key in ("dj", "dcpu", "score", "A_layered", "M_layered", "A_changes_per_100",
                "M_changes_per_100"):
        s[key] = float(np.mean([r[key] for r in rows])) if rows else math.nan
    v = np.array([r["score"] for r in rows])
    half = 1.96 * v.std(ddof=1) / math.sqrt(len(v)) if len(v) > 1 else math.nan
    s["low"], s["high"] = s["score"] - half, s["score"] + half
    return s


def main() -> None:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    sub = p.add_subparsers(dest="command", required=True)
    pl = sub.add_parser("plan")
    pl.add_argument("--name", required=True)
    pl.add_argument("--codec", required=True)
    pl.add_argument("--preset", required=True)
    pl.add_argument("--base", type=Path, required=True)
    pl.add_argument("--fold-binary", type=Path, action="append", default=[])
    pl.add_argument("--param", action="append", default=[])
    r = sub.add_parser("run")
    r.add_argument("--name", required=True)
    r.add_argument("--expect-minutes", type=int, default=12)
    c = sub.add_parser("count")
    c.add_argument("--name", required=True)
    c.add_argument("--workers", type=int, default=8)
    j = sub.add_parser("judge")
    j.add_argument("--name", required=True)
    j.add_argument("--json", type=Path)
    a = p.parse_args()
    {"plan": plan, "run": run, "count": count, "judge": judge}[a.command](a)


if __name__ == "__main__":
    main()

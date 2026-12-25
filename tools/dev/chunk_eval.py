#!/usr/bin/env python3
"""One sampled evaluation of a whole chunk of changes against a base arm, over every codec, every
shipped rung, every rate of the ladder and every content class at once (owner, 2026-12-05: "test
big chunks and judge if overall better"; the axes are not independent, so the full grid is not
needed).

    python3 tools/dev/chunk_eval.py run --arm main --binary BIN
    python3 tools/dev/chunk_eval.py run --arm chunk1 --binary BIN \
        [--param [CODEC,CODEC:]name=value ...] [--cells fastest]
    python3 tools/dev/chunk_eval.py judge --base main --arm chunk1 [--cells fastest] [--json OUT]

- **The draw (fixed, `SEED`, recorded in ROOT/draw.json):** CLIPS clips of the active dev set (dev-A)
  (`fit_gate.clip_entries`), taken round robin over the content classes in the order of the
  SHA-256 of seed and name (nobody picks): classes balanced while each has clips left,
  not in proportion to their pool sizes (the owner's design: every class appears, balanced). Each clip is assigned
  CELLS_PER_CLIP (codec, rung) cells by a rotation over the shuffled list of every shipped rung
  of every codec (`eval/configs/front_k.json`), so each cell gets about the same number of clips
  and each clip sees several codecs. The same seed is used for every chunk, so arms of later
  chunks compare with earlier ones.
- **An arm** is one build and its parameters (a `CODECS:` prefix limits one to those codecs) over
  the draw's cells (`--cells fastest`: each codec's fastest rung only; `--cells hevc,vp9`: those codecs'). It is one run directory
  (ROOT/<arm>) in pool_ab's shape: the benchmark's CBR jobs on the full ladder at the screens'
  short window, coded on the build box (pool_ab.encode_on_box), scored on this PC's GPU
  (pool_ab.score, `--priority landing`). Arms are coded once and judged against any other arm.
- **CPU (instructions):** the first cell of every clip (COUNTED_CELL) is coded again on this PC's
  general cores under `perf stat -e instructions:u` (localscreen's fast loop, a separate run
  directory ROOT/<arm>-count); each count's stream must equal the box's (determinism, checked).
  A cell's dCPU is the log ratio of its ladder's instructions; uncounted cells take their
  (codec, rung) mean: the CPU change of a change is mostly per rung, its quality change per clip.
- **Judge:** per cell the screens' BD-J (devscreen.clip_quality, the benchmark's view rules) and
  dCPU, score = dJ + k·dCPU (k the rung's front slope). One overall mean with a 95 % interval by
  a clip bootstrap; marginals per codec, rung and class; outlier cells (|score| beyond
  OUTLIER_SD sd of all cells). Every planned cell without a figure is named (fail loud).
"""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import shutil
import subprocess
import sys
import threading
from pathlib import Path

import numpy as np

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "tools" / "dev"))
import pool_ab  # noqa: E402  (sets the eval and bench paths)
from pool_ab import devscreen, fit_gate, localscreen  # noqa: E402
import chunk_tail  # noqa: E402

ROOT = pool_ab.DATA / "scratch" / "chunk1" / "chunk-eval"
#: The counted clips' coded windows (`make_count_run`), shared by every arm.
COUNT_CLIPS = ROOT / "count-clips"
FRONT_K = REPO / "eval" / "configs" / "front_k.json"
SEED = "chunk-eval-2026-12-05"
CLIPS = 75
CELLS_PER_CLIP = 3
#: The cell of each clip whose encodes are also counted (`instructions`).
COUNTED_CELL = 0
#: PC CPUs for the counts (the general cores, away from the timing cores' L3).
COUNT_WORKERS = 12
OUTLIER_SD = 3.0
BOOTSTRAP = 4000
#: The rungs from fastest to slowest (a codec ships a contiguous run of them).
LADDER = ("ultrafast", "veryfast", "faster", "fast", "medium", "slow", "slower", "veryslow")
JUSTIFY = "chunk_eval.py: one sampled whole-chunk evaluation arm (all codecs, all rungs)"


def front_k() -> dict[str, dict[str, dict]]:
    return json.loads(FRONT_K.read_text())["rungs"]


def all_cells() -> list[tuple[str, str]]:
    """Every shipped (codec, rung), fastest first within a codec."""
    return [(codec, rung) for codec, rungs in sorted(front_k().items())
            for rung in LADDER if rung in rungs]


def fastest(cells: list[tuple[str, str]]) -> set[tuple[str, str]]:
    first: dict[str, str] = {}
    for codec, rung in cells:
        first.setdefault(codec, rung)
    return set(first.items())


def ranked(names: list[str]) -> list[str]:
    return sorted(names, key=lambda n: hashlib.sha256(f"{SEED}|{n}".encode()).hexdigest())


def make_draw() -> dict:
    """The fixed draw (module doc)."""
    pool = {c["name"]: c for c in fit_gate.clip_entries(None)}
    by_class: dict[str, list[str]] = {}
    for name in ranked(list(pool)):
        by_class.setdefault(pool[name]["content_class"] or "", []).append(name)
    clips: list[str] = []
    while len(clips) < min(CLIPS, len(pool)):
        for names in by_class.values():
            if names and len(clips) < CLIPS:
                clips.append(names.pop(0))
    cells = ranked([f"{c}@{r}" for c, r in all_cells()])
    assignment = {clip: [cells[(CELLS_PER_CLIP * i + j) % len(cells)]
                         for j in range(CELLS_PER_CLIP)] for i, clip in enumerate(clips)}
    return {"seed": SEED, "pool": len(pool), "cells": len(cells),
            "clips": {c: {"class": pool[c]["content_class"], "cells": assignment[c]}
                      for c in clips}}


def draw() -> dict:
    """The recorded draw; made once, then read, so every later arm codes the same cells."""
    path = ROOT / "draw.json"
    if not path.exists():
        ROOT.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(make_draw(), indent=1) + "\n")
    return json.loads(path.read_text())


def cell_clips(d: dict, only: str | None) -> dict[tuple[str, str], list[str]]:
    """{(codec, rung): its clips} of the draw: every cell, or `only` some, as "+"-joined parts:
    "fastest" (each codec's fastest rung), codecs ("h264,av1") and "random:N" (N clip cells of
    the other parts' complement, first by the SHA-256 of seed and name: the re-sample beside a
    re-run of the cells a fix changes)."""
    pairs = [(clip, tuple(cell.split("@"))) for clip, entry in d["clips"].items()
             for cell in entry["cells"]]
    if only:
        keep: set[tuple[str, str]] = set()
        sample = 0
        for part in only.split("+"):
            if part == "fastest":
                keep |= fastest(all_cells())
            elif part.startswith("random:"):
                sample = int(part.removeprefix("random:"))
            else:
                keep |= {(c, r) for c, r in all_cells() if c in part.split(",")}
        rest = {f"{clip}|{c}@{r}" for clip, (c, r) in pairs if (c, r) not in keep}
        drawn = set(ranked(sorted(rest))[:sample])
        pairs = [(clip, cell) for clip, cell in pairs
                 if cell in keep or f"{clip}|{cell[0]}@{cell[1]}" in drawn]
    out: dict[tuple[str, str], list[str]] = {}
    for clip, cell in pairs:
        out.setdefault(cell, []).append(clip)
    return out


def params_for(codec: str, rung: str, specs: list[str]) -> list[str]:
    """The `--param` values that apply to `codec` at `rung` (`CELLS:name=value` limits one to
    CELLS, a comma list of codecs and codec@rung cells)."""
    out = []
    for spec in specs:
        cells, sep, value = spec.rpartition(":")
        if not sep or {codec, f"{codec}@{rung}"} & set(cells.split(",")):
            out.append(value)
    return out


def make_arm(name: str, binary: Path, specs: list[str], only: str | None) -> Path:
    """The arm's run directory: the base-family jobs of every cell (devscreen.screen_jobs), its
    build inside the run, its clips linked."""
    run = ROOT / name
    sha = devscreen.fleet.sha256(binary)
    if (run / "jobs.json").exists():
        made = json.loads((run / "arm.json").read_text())
        asked = {"binary_sha256": sha, "params": specs, "cells": only or "all"}
        if any(made.get(key) != value for key, value in asked.items()):
            raise SystemExit(f"arm {name} exists with {made}, not {asked}: name a new arm")
        return run
    d = draw()
    pool = {c["name"]: c for c in pool_ab.pool_clips(devscreen.SHORT)}
    used = sorted({c for clips in cell_clips(d, only).values() for c in clips})
    missing = [pool[c] for c in used
               if not (fit_gate.DEV_CLIPS / f"{c}.yuv.zst").exists()]
    if missing:
        devscreen.make_clips(missing)
    (run / "stage" / "clips").mkdir(parents=True)
    (run / "series" / localscreen.SERIES).mkdir(parents=True)
    (run / "bin").mkdir()
    built = run / "bin" / f"nanocodec-{sha[:12]}"
    shutil.copy2(binary, built)
    jobs = []
    for (codec, rung), clips in sorted(cell_clips(d, only).items()):
        entries = [pool[c] for c in clips]
        for job in devscreen.screen_jobs(codec, rung, [], params_for(codec, rung, specs), entries):
            if job["family"].endswith(devscreen.CAND_SUFFIX):
                continue
            job = pool_ab.window(job, pool[job["input"]]["frames_available"])
            jobs.append({**job, "id": f"{name}/{job['id']}",
                         "argv": [f"{{BIN}}/{built.name}", *job["argv"][1:]],
                         "binary_source": str(built), "binary_sha256": sha,
                         "cell": f"{codec}@{rung}"})
    (run / "jobs.json").write_text(json.dumps(jobs, indent=0) + "\n")
    for clip in used:
        (run / "stage" / "clips" / f"{clip}.yuv.zst").symlink_to(
            fit_gate.DEV_CLIPS / f"{clip}.yuv.zst")
    (run / "arm.json").write_text(json.dumps({
        "arm": name, "binary": str(binary), "binary_sha256": sha, "params": specs,
        "cells": only or "all", "encodes": len(jobs), "clips": len(used)}, indent=1) + "\n")
    return run


def make_count_run(run: Path) -> Path:
    """The counted subset (COUNTED_CELL of every clip) as its own run for the PC's fast loop."""
    count = run.parent / f"{run.name}-count"
    if (count / "jobs.json").exists():
        return count
    d = draw()
    counted = {(c, e["cells"][COUNTED_CELL]) for c, e in d["clips"].items()}
    jobs = [j for j in localscreen.jobs_of(run) if (j["input"], j["cell"]) in counted]
    (count / "stage" / "clips").mkdir(parents=True)
    (count / "series" / localscreen.SERIES).mkdir(parents=True)
    # the fast loop codes a clip file whole (box.encode_job's V9: exactly the job's frames),
    # so the counted clips are their coded window's first frames, made once for every arm
    pool = {c["name"]: c for c in pool_ab.pool_clips(devscreen.SHORT)}
    for clip in sorted({j["input"] for j in jobs}):
        entry = pool[clip]
        window = COUNT_CLIPS / f"{clip}.yuv.zst"
        COUNT_CLIPS.mkdir(parents=True, exist_ok=True)
        pool_ab.copy_frames(fit_gate.DEV_CLIPS / f"{clip}.yuv.zst", window,
                            entry["width"] * entry["height"] * 3 // 2 * entry["frames_available"])
        (count / "stage" / "clips" / f"{clip}.yuv.zst").symlink_to(window)
    (count / "jobs.json").write_text(json.dumps(jobs, indent=0) + "\n")
    return count


def count_instructions(run: Path) -> None:
    """The counted subset coded on this PC under perf (localscreen's fast loop, capped scope)."""
    if not localscreen.jobs_of(run):
        return
    done = subprocess.run(localscreen.fastloop_command(run, COUNT_WORKERS), cwd=REPO)
    if done.returncode:
        raise SystemExit(f"{run.name}: the instruction fast loop failed (exit {done.returncode})")
    shutil.rmtree(localscreen.series_dir(run) / "streams", ignore_errors=True)


def run(a) -> None:
    run_dir = make_arm(a.arm, a.binary, a.param, a.cells)
    count_dir = make_count_run(run_dir)
    jobs = localscreen.jobs_of(run_dir)
    clips = [c for c in pool_ab.pool_clips(devscreen.SHORT)
             if c["name"] in {j["input"] for j in jobs}]
    print(f"plan: arm {a.arm}: {len(jobs)} encodes over {len(clips)} clips on the build box, "
          f"{len(localscreen.jobs_of(count_dir))} counted on this PC; scored here "
          f"(about {len(jobs) * pool_ab.SCORE_S_PER_STREAM / 60:.0f} min when free)", flush=True)
    print_box_disk()
    failures: list[BaseException] = []

    def counts() -> None:
        try:
            count_instructions(count_dir)
        except BaseException as why:  # noqa: BLE001 (reported below)
            failures.append(why)
    counter = threading.Thread(target=counts)
    counter.start()
    pool_ab.encode_on_box(run_dir, clips, devscreen.SHORT, a.expect_minutes, "landing",
                          justify=JUSTIFY)
    pool_ab.score(run_dir, "landing", root=ROOT)
    counter.join()
    if failures:
        raise SystemExit(f"{a.arm}: counting failed: {failures[0]}")
    check_arm(run_dir, count_dir)
    print(f"arm {a.arm}: coded, scored and counted", flush=True)


def print_box_disk() -> None:
    """The build boxes' free disk, before the arm's job: the box job refuses to code under
    pool_ab.BOX_MIN_FREE_GIB free (2026-12-05: two arms died on it at 40 GiB)."""
    status = subprocess.run([str(pool_ab.REMOTE), "status"], capture_output=True, text=True)
    for line in status.stdout.splitlines():
        if "disk free" in line or "overflow box" in line:
            print(f"box {line.strip()} (the job needs {pool_ab.BOX_MIN_FREE_GIB} GiB free)",
                  flush=True)


def check_arm(run: Path, count: Path) -> None:
    """Every planned encode has a stream and a score; every counted one a count whose stream is
    the box's (fail loud); encodes whose encoder warned of rate control are announced."""
    pool_ab.rate_warning_banner(run)
    coded = {r["id"]: r for r in localscreen.read_records(
        localscreen.series_dir(run) / "encodes.jsonl") if "stream_sha256" in r}
    scored = pool_ab.scored_ids(run)
    planned = [j["id"] for j in localscreen.jobs_of(run)]
    lacking = [i for i in planned if i not in coded or i not in scored]
    counted = {r["id"]: r for r in localscreen.read_records(
        localscreen.series_dir(count) / "encodes.jsonl") if "instructions" in r}
    uncounted = [j["id"] for j in localscreen.jobs_of(count) if j["id"] not in counted]
    differ = [i for i, r in counted.items()
              if i in coded and r["stream_sha256"] != coded[i]["stream_sha256"]]
    if lacking or uncounted or differ:
        raise SystemExit(f"{run.name}: {len(lacking)} encodes without stream or score "
                         f"({lacking[:5]}), {len(uncounted)} without a count ({uncounted[:5]}), "
                         f"{len(differ)} counts whose stream differs from the box's "
                         f"({differ[:5]})")


def arm_points(name: str) -> dict[str, dict]:
    """{(cell, job id without the arm): point} of an arm."""
    run = ROOT / name
    points = devscreen.load_points(run)
    if not points:
        raise SystemExit(f"{name}: no points (refused by the report's checks)")
    cells = {j["id"]: j["cell"] for j in localscreen.jobs_of(run)}
    return {i.split("/", 1)[1]: {**p, "cell": cells[i]} for i, p in points.items()}


def arm_counts(name: str) -> dict[str, int]:
    """{job id without the arm: instructions}."""
    path = localscreen.series_dir(ROOT / f"{name}-count") / "encodes.jsonl"
    return {r["id"].split("/", 1)[1]: r["instructions"]
            for r in localscreen.read_records(path) if "instructions" in r}


def cell_table(base: str, arm: str, only: str | None) -> tuple[list[dict], dict]:
    """Per (clip, cell): dJ (%), dCPU (%, counted or the rung's mean) and the score."""
    d = draw()
    b, c = arm_points(base), arm_points(arm)
    bc, cc = arm_counts(base), arm_counts(arm)
    ks = front_k()
    rows, missing = [], {}
    for (codec, rung), clips in sorted(cell_clips(d, only).items()):
        family = f"nanocodec-{codec}@{rung}"
        cand = family + devscreen.CAND_SUFFIX
        points = {f"b|{i}": p for i, p in b.items() if p["family"] == family}
        points.update({f"c|{i}": {**p, "family": cand} for i, p in c.items()
                       if p["family"] == family})
        quality, _ = devscreen.clip_quality(points, family, cand)
        worst = worst_points(points, family, cand)
        for clip in clips:
            ids = [i for i, p in c.items() if p["family"] == family and p["input"] == clip]
            row = {"clip": clip, "class": d["clips"][clip]["class"] or "", "codec": codec,
                   "rung": rung, "k": ks[codec][rung]["k"]}
            if ids and all(i in bc and i in cc for i in ids):
                row["dcpu_pct"] = devscreen.pct(math.log(sum(cc[i] for i in ids)
                                                         / sum(bc[i] for i in ids)))
            if isinstance(quality.get(clip), float):
                row["dj_pct"] = devscreen.pct(quality[clip])
                row["worst_point_pct"] = worst.get(clip, math.nan)
                rows.append(row)
            else:
                missing[f"{clip} {codec}@{rung}"] = quality.get(clip, "no points")
    by_rung: dict[tuple[str, str], list[float]] = {}
    for r in rows:
        if "dcpu_pct" in r:
            by_rung.setdefault((r["codec"], r["rung"]), []).append(r["dcpu_pct"])
    for r in rows:
        if "dcpu_pct" not in r:
            counted = by_rung.get((r["codec"], r["rung"]))
            if not counted:
                missing[f"{r['clip']} {r['codec']}@{r['rung']}"] = "no count on its rung"
                continue
            r["dcpu_pct"], r["dcpu_from"] = float(np.mean(counted)), "rung mean"
        r["score"] = r["dj_pct"] + r["k"] * r["dcpu_pct"]
    return [r for r in rows if "score" in r], missing


def worst_points(points: dict, base: str, cand: str) -> dict[str, float]:
    """{clip: its worst single rate point (chunk_tail.point_deltas), over its windows}."""
    report = devscreen.report
    test, _ = report.curves(report.with_windows(points))
    out: dict[str, float] = {}
    for window, curve in test.get(cand, {}).items():
        deltas = chunk_tail.point_deltas(report.bdj_curve(test.get(base, {}).get(window, [])),
                                         report.bdj_curve(curve))
        if deltas:
            clip = report.base_clip(window)
            out[clip] = max(out.get(clip, -math.inf), max(deltas))
    return out


def bootstrap(rows: list[dict]) -> tuple[float, float, float]:
    """Mean score over the rows and its 95 % interval, resampling clips (a clip's cells move
    together). An uncounted cell's dCPU is its rung's mean over the counted cells, and each
    draw re-estimates that mean from the counted cells it drew (a rung with none drawn keeps
    the whole sample's), so the interval carries the imputation's uncertainty too."""
    clips = sorted({r["clip"] for r in rows})
    mean = float(np.mean([r["score"] for r in rows]))
    if len(clips) < 2:
        return mean, math.nan, math.nan
    index = {c: i for i, c in enumerate(clips)}
    rungs = sorted({(r["codec"], r["rung"]) for r in rows})
    rung_of = np.array([rungs.index((r["codec"], r["rung"])) for r in rows])
    clip_of = np.array([index[r["clip"]] for r in rows])
    dj = np.array([r["dj_pct"] for r in rows])
    k = np.array([r["k"] for r in rows])
    counted = np.array(["dcpu_from" not in r for r in rows])
    cpu = np.array([r["dcpu_pct"] for r in rows])
    rng = np.random.default_rng(int(hashlib.sha256(SEED.encode()).hexdigest()[:8], 16))
    means = np.empty(BOOTSTRAP)
    for b in range(BOOTSTRAP):
        weight = np.bincount(rng.integers(0, len(clips), len(clips)), minlength=len(clips))
        w = weight[clip_of].astype(float)
        drawn = w * counted
        sums = np.bincount(rung_of, weights=drawn * cpu, minlength=len(rungs))
        totals = np.bincount(rung_of, weights=drawn, minlength=len(rungs))
        rung_mean = np.where(totals > 0, sums / np.maximum(totals, 1e-12), np.nan)
        filled = np.where(counted, cpu, rung_mean[rung_of])
        filled = np.where(np.isnan(filled), cpu, filled)
        means[b] = np.sum(w * (dj + k * filled)) / np.sum(w)
    return mean, float(np.percentile(means, 2.5)), float(np.percentile(means, 97.5))


def line(label: str, rows: list[dict]) -> dict:
    score, low, high = bootstrap(rows)
    better = sum(r["score"] < 0 for r in rows)
    counted = sum("dcpu_from" not in r for r in rows)
    out = {"label": label, "cells": len(rows), "dj_pct": float(np.mean([r["dj_pct"] for r in rows])),
           "dcpu_pct": float(np.mean([r["dcpu_pct"] for r in rows])), "score": score,
           "low": low, "high": high, "better": better, "worse": len(rows) - better,
           "cpu_counted": counted}
    print(f"{label:24} {out['cells']:4} {counted:4} {out['dj_pct']:+7.2f} "
          f"{out['dcpu_pct']:+7.2f} {score:+7.2f} [{low:+6.2f}, {high:+6.2f}] "
          f"{better:4}/{out['worse']:<4}")
    return out


def tail_first(rows: list[dict], base: str, arm: str) -> dict:
    """The headline (chunk_tail): coverage, the tail per arm and codec, the verdict, the worst."""
    d = draw()
    classes: dict[str, int] = {}
    for clip in {r["clip"] for r in rows}:
        name = d["clips"][clip]["class"] or "-"
        classes[name] = classes.get(name, 0) + 1
    print(f"=== {arm} against {base}: TAIL FIRST (score = dJ + k·dCPU, %, per clip and rung) ===")
    print("coverage (clips per class in this table): " + ", ".join(
        f"{name} {n}" + ("" if flag == "ok" else " UNDER-COVERED")
        for (name, n), flag in zip(sorted(classes.items()),
                                   chunk_tail.coverage(classes).values())))
    for name, flag in chunk_tail.coverage(classes).items():
        if flag != "ok":
            print(f"  {name}: {flag}")
    print(chunk_tail.format_tail("ALL cells", [r["score"] for r in rows]))
    print(chunk_tail.format_tail("ALL worst rate points",
                                 [r["worst_point_pct"] for r in rows
                                  if math.isfinite(r.get("worst_point_pct", math.nan))]))
    for codec in sorted({r["codec"] for r in rows}):
        print(chunk_tail.format_tail(f"codec {codec}",
                                     [r["score"] for r in rows if r["codec"] == codec]))
    cells = [{**r, "cell": f"{r['codec']}@{r['rung']}"} for r in rows]
    v = chunk_tail.verdict(cells)
    rule = chunk_tail.TAIL
    print(f"TAIL VERDICT: {v['verdict']} (FAIL: a cell > +{rule.catastrophic_pct:g}, or two cells "
          f"of one clip or class > +{rule.severe_pct:g}; WARN: > +{rule.warn_pct:g})")
    for c in v["catastrophic"]:
        print(f"  CATASTROPHIC {c['clip']} {c['cell']} ({c['class']}): score {c['score']:+.2f} "
              f"dJ {c['dj_pct']:+.2f} dCPU {c['dcpu_pct']:+.2f}")
    for group, members in v["clustered"].items():
        print(f"  CLUSTER {group}: " + ", ".join(f"{c['clip']} {c['cell']} {c['score']:+.2f}"
                                                 for c in members))
    for c in v["warn"]:
        print(f"  warn {c['clip']} {c['cell']} ({c['class']}): score {c['score']:+.2f}")
    print("worst 10 cells (clip, class, codec@rung, dJ, dCPU, score, worst rate point):")
    for r in sorted(cells, key=lambda r: -r["score"])[:10]:
        print(f"  {r['clip']} ({r['class']}) {r['cell']}: dJ {r['dj_pct']:+.2f} dCPU "
              f"{r['dcpu_pct']:+.2f} score {r['score']:+.2f} point {r['worst_point_pct']:+.2f}")
    return v


def tail_first_quiet(rows: list[dict]) -> dict:
    """The tail verdict for the JSON (printed by `tail_first`)."""
    v = chunk_tail.verdict([{**r, "cell": f"{r['codec']}@{r['rung']}"} for r in rows])
    return {"verdict": v["verdict"], "catastrophic": v["catastrophic"],
            "clustered": v["clustered"], "warn": v["warn"],
            "scores": chunk_tail.tail_lines([r["score"] for r in rows])}


def judge(a) -> dict:
    rows, missing = cell_table(a.base, a.arm, a.cells)
    if missing:
        print(f"INCOMPLETE: {len(missing)} cells without a figure:")
        for cell, why in sorted(missing.items()):
            print(f"  {cell}: {str(why)[:160]}")
    tail_first(rows, a.base, a.arm)
    print(f"MEAN TABLE: {a.arm} against {a.base}: score = dJ + k·dCPU (%), 95 % interval by clip "
          "bootstrap")
    print(f"{'':24} {'cells':>4} {'cpu#':>4} {'dJ':>7} {'dCPU':>7} {'score':>7} "
          f"{'interval':>16} better/worse  (cpu#: cells with counted CPU; the rest at their "
          "rung's mean)")
    out = {"base": a.base, "arm": a.arm, "missing": missing, "complete": not missing,
           "rows": rows,
           "tail": tail_first_quiet(rows), "overall": line("OVERALL", rows), "codecs": [],
           "rungs": [], "classes": [],
           "codec_rungs": []}
    for codec in sorted({r["codec"] for r in rows}):
        out["codecs"].append(line(f"codec {codec}", [r for r in rows if r["codec"] == codec]))
    for rung in LADDER:
        if any(r["rung"] == rung for r in rows):
            out["rungs"].append(line(f"rung {rung}", [r for r in rows if r["rung"] == rung]))
    for name in sorted({r["class"] for r in rows}):
        out["classes"].append(line(f"class {name or '-'}", [r for r in rows if r["class"] == name]))
    for codec, rung in all_cells():
        cell = [r for r in rows if r["codec"] == codec and r["rung"] == rung]
        if cell:
            out["codec_rungs"].append(line(f"{codec}@{rung}", cell))
    sd = float(np.std([r["score"] for r in rows], ddof=1)) if len(rows) > 1 else math.nan
    mean = out["overall"]["score"]
    out["outliers"] = [r for r in rows if abs(r["score"] - mean) > OUTLIER_SD * sd]
    print(f"outlier cells (|score - mean| > {OUTLIER_SD} sd = {OUTLIER_SD * sd:.2f}):")
    for r in out["outliers"]:
        print(f"  {r['clip']} {r['codec']}@{r['rung']} ({r['class']}): dJ {r['dj_pct']:+.2f} "
              f"dCPU {r['dcpu_pct']:+.2f} score {r['score']:+.2f}")
    print("worst 10 cells:")
    for r in sorted(rows, key=lambda r: -r["score"])[:10]:
        print(f"  {r['clip']} {r['codec']}@{r['rung']} ({r['class']}): dJ {r['dj_pct']:+.2f} "
              f"dCPU {r['dcpu_pct']:+.2f} score {r['score']:+.2f}")
    if a.json:
        a.json.write_text(json.dumps(out, indent=1, default=float) + "\n")
    if missing:
        raise SystemExit(f"INCOMPLETE: {len(missing)} cells without a figure (listed above)")
    return out


def curvetail(results: list[Path]) -> dict:
    """The tail block and verdict over curve-check results (per clip and family; quality only,
    no CPU). Fails closed: an unresolved observation is named and the verdict is INCOMPLETE
    unless a FAIL is established; FAIL and INCOMPLETE both exit non-zero."""
    cells, missing, floors, declared = [], {}, [], 0
    for spec in results:
        codec, _, path = str(spec).partition("=")
        result = json.loads(Path(path).read_text())
        run = Path(result.get("run", ""))
        jobs = json.loads((run / "jobs.json").read_text()) if (run / "jobs.json").exists() else []
        identical = chunk_tail.identical_pairs(result, jobs, localscreen.read_records(
            run / "series" / localscreen.SERIES / "encodes.jsonl"))
        got, lacking, floor = chunk_tail.curvecheck_cells(result, codec, identical)
        cells += got
        floors += floor
        missing.update({f"{codec} {k}": why for k, why in lacking.items()})
        rows = sum(len(d.get("clips") or {}) for d in result.get("families", {}).values())
        declared += result["expected_clips"] if isinstance(result.get("expected_clips"), int) \
            else rows
    v = chunk_tail.complete_verdict(cells, missing, declared=declared, floors=floors)
    measures: dict[str, int] = {}
    for c in cells:
        measures[c.get("measure", "?")] = measures.get(c.get("measure", "?"), 0) + 1
    print("=== CURVE CHECK (history clips): TAIL FIRST (J % against main, per clip: the worst "
          f"rung's direct pair, or the legacy paired mean): {v['resolved']} of {declared} "
          f"declared observations resolved; {len(missing)} unresolved entries ===")
    print("  measures: " + ", ".join(f"{k} {n}" for k, n in sorted(measures.items())))
    print(chunk_tail.format_tail("ALL", [c["score"] for c in cells]))
    for codec in sorted({c["codec"] for c in cells}):
        print(chunk_tail.format_tail(f"codec {codec}",
                                     [c["score"] for c in cells if c["codec"] == codec]))
    print(f"TAIL VERDICT: {v['verdict']}")
    for c in v["catastrophic"]:
        print(f"  CATASTROPHIC {c['clip']} {c['cell']}: {c['score']:+.2f} ({c.get('measure')})")
    for group, members in v["clustered"].items():
        print(f"  CLUSTER {group}: " + ", ".join(f"{c['cell']} {c['score']:+.2f}"
                                                 for c in members))
    for c in v["warn"]:
        print(f"  warn {c['clip']} {c['cell']}: {c['score']:+.2f} ({c.get('measure')})")
    for name, why in sorted(missing.items()):
        print(f"  UNRESOLVED {name}: {why}")
    print("worst 10:")
    for c in sorted(cells, key=lambda c: -c["score"])[:10]:
        print(f"  {c['clip']} {c['cell']}: {c['score']:+.2f} ({c.get('measure')})")
    if v["verdict"] in ("INCOMPLETE", "FAIL"):
        raise SystemExit(f"{v['verdict']}: {len(v['catastrophic'])} catastrophic cells, "
                         f"{len(v['clustered'])} clusters, {len(missing)} unresolved entries")
    return v


def main(argv: list[str] | None = None) -> None:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    sub = p.add_subparsers(dest="command", required=True)
    r = sub.add_parser("run", help="code, score and count one arm")
    r.add_argument("--arm", required=True)
    r.add_argument("--binary", type=pool_ab.binary_arg, required=True)
    r.add_argument("--param", action="append", default=[],
                   help="[CELLS:]name=value on every cell, or on CELLS (codecs and codec@rung cells)")
    r.add_argument("--expect-minutes", type=int, default=12)
    j = sub.add_parser("judge", help="one arm against another")
    j.add_argument("--base", required=True)
    j.add_argument("--arm", required=True)
    j.add_argument("--json", type=Path)
    for q in (r, j):
        q.add_argument("--cells", help="'+'-joined: 'fastest', CODEC,CODEC, 'random:N' (cell_clips)")
    c = sub.add_parser("curvetail", help="the tail verdict of curve-check results")
    c.add_argument("results", nargs="+", type=Path, help="CODEC=nceval.curvecheck JSON")
    a = p.parse_args(argv)
    if a.command == "run":
        run(a)
    elif a.command == "curvetail":
        curvetail(a.results)
    else:
        judge(a)


if __name__ == "__main__":
    main()

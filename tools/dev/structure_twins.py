#!/usr/bin/env python3
"""Twin switch pairs for a learned structure choice (docs/handoff/structure-model.md, step B):
from the encoder's own running state, one option forced over a span of four-picture sections
starting at a decision boundary t, then the same continuation policy to the clip's end; the
label is the twin's single-point J and instruction change against its anchor (the same policy
with nothing forced), so carry-over is included.

    python3 tools/dev/structure_twins.py switch --binary BIN [--half 0] [--name NAME]
    python3 tools/dev/structure_twins.py labels --binary BIN --option NAME=params ... \\
        [--starts 8,24,44,64,84,104] [--span 16] [--rungs 300,1200] [--name NAME]
    python3 tools/dev/structure_twins.py judge RUN [--out LABELS.csv]
    python3 tools/dev/structure_twins.py features RUN --binary BIN --out FEATURES.csv

- **Families:** anchors (coded at every rung of the screens' ladder: the curve a twin's point
  is priced against) and twins (at `--rungs` only), each the base parameters plus its own,
  coded by one build in one run directory (structure_arms.py's layout: the instruction fast
  loop on this PC, pool_ab's GPU scorer).
- **Twins share their anchor's prefix:** the socket forces nothing before `t`
  (`rate.structure_force_from`), so a twin's stream equals its anchor's up to the boundary and
  the decision-time features are read from the anchor's rate log, re-logged cheaply whenever an
  input is added (labels need not be regenerated).
- **switch:** the switch-cost check. Anchors AAA (pattern A from frame 4, flat unless
  `--patterns` says) and BBB (L1T2); twins A->B->A and B->A->B over one section (4 frames) and
  four (16) at t = 64 and 68 (both 8-cycle phases), and the null: the anchor's exact encoder arguments (a true no-op twin, so its
  stream is the anchor's and its delta is the pipeline's own noise; its boundary and span live
  in its name only). Toggle cost per
  pair = J(ABA) - J(AAA) + J(BAB) - J(BBB): the patterns' own effects cancel to first order.
- **labels:** anchor `cont` (the continuation policy throughout: the encoder's own, or with
  `--policy-param` the learned choice's, round 2) and per option, boundary and
  span a twin; the null twin (a true no-op: the anchor's exact encoder arguments, its
  boundary and span in its name only) at every state gives the pipeline's noise floor. It was
  an absolute depth of 1.02 x the configured one until the stack-v3 review (finding 3): an
  explicit depth turns the inherited depth off and replaces a learned option's depth, share
  and leaf, so that null changed the action it was meant to hold. It then marked its span
  (`rate.structure_force_from` / `_frames`, nothing forced) until the round-2 review (finding
  1): with a `--policy-param` that already forces a depth or pattern, the span moves where that
  force applies (forced depth 0.25: anchor 30,939 bytes, null 31,031). A same-action
  perturbation needs a depth step relative to the admitted allocation, which the encoder does
  not offer; until it does the null measures no perturbation.
- **features:** every anchor job of RUN coded again by BIN (the learned choice logs its inputs) and
  `--rate-log`, its stream checked identical to the anchor's (the inputs change no stream), and
  the controller's `sf_*` inputs read at each twin start t (the vector its `plan_structure`
  read at t; a start that was not a decision boundary is marked `boundary=0`). Input is piped
  from the dev store, nothing but the log is written, and that is deleted once read.
- **judge:** per twin point: q = nceval.bdj.point_quality against the anchor's curve (%
  more rate for the same quality, the mean over PSNR-YUV, VMAF v1, MS-SSIM), dcpu = the
  instruction change at that rung (%), score = q + k dcpu (k the rung's front slope).
"""

from __future__ import annotations

import argparse
import csv
import re
import json
import math
import os
import shutil
import sys
import time
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(REPO / "tools" / "dev"), str(REPO / "tools" / "bench"), str(REPO / "eval")]
import devscreen  # noqa: E402
import pool_ab  # noqa: E402
import report  # noqa: E402
import structure_arms  # noqa: E402
from nceval import bdj, devsets  # noqa: E402

FLAT, TWO = 1, 2
SCORING_HOLD = structure_arms.SCORING_HOLD


def span_params(force: int | None, t: int, frames: int, depth: float | None = None,
                rest: int | None = None) -> list[str]:
    params = [f"rate.structure_force_from={t}", f"rate.structure_force_frames={frames}"]
    if force:
        params.append(f"rate.structure_force={force}")
    if depth:
        params.append(f"rate.structure_force_depth={depth}")
    if rest:
        params.append(f"rate.structure_force_rest={rest}")
    return params


def switch_plan(first: int, second: int) -> dict:
    """Twins between patterns `first` (A) and `second` (B), `rate.structure_force` codes."""
    anchors = {"AAA": [f"rate.structure_force_rest={first}"],
               "BBB": [f"rate.structure_force_rest={second}"]}
    twins = {}
    for t in (64, 68):
        for frames in (4, 16):
            twins[f"ABA@{t}+{frames}"] = ("AAA", span_params(second, t, frames, rest=first))
            twins[f"BAB@{t}+{frames}"] = ("BBB", span_params(first, t, frames, rest=second))
            twins[f"AnA@{t}+{frames}"] = ("AAA", list(anchors["AAA"]))
            twins[f"BnB@{t}+{frames}"] = ("BBB", list(anchors["BBB"]))
    return {"anchors": anchors, "twins": twins}


def labels_plan(options: dict[str, list[str]], starts: list[int], span: int,
                null: bool = True) -> dict:
    """`null`: a no-op twin per state (the anchor's exact encoder arguments, so its stream
    is the anchor's whatever the policy forces; the state is in its name only); False: none
    (options added to states a run already labelled with one)."""
    twins = {}
    for t in starts:
        if null:
            twins[f"null@{t}+{span}"] = ("cont", [])
        for name, params in options.items():
            twins[f"{name}@{t}+{span}"] = ("cont", [*span_params(None, t, span), *params])
    return {"anchors": {"cont": []}, "twins": twins}


def make_run(a, clips: list[dict], plan: dict) -> Path:
    run = pool_ab.ROOT / a.name
    (run / "stage" / "clips").mkdir(parents=True)
    (run / "series" / structure_arms.localscreen.SERIES).mkdir(parents=True)
    (run / "bin").mkdir()
    sha = devscreen.fleet.sha256(a.binary)
    name = f"nanocodec-{sha[:12]}"
    shutil.copy2(a.binary, run / "bin" / name)
    coded = {c["name"]: c["frames_available"] for c in clips}
    base_family = f"nanocodec-{a.codec}@{a.preset}"
    base_params = list(a.policy_param)
    base_jobs = [j for j in devscreen.screen_jobs(a.codec, a.preset, [], base_params, clips)
                 if j["family"] == base_family]
    # `{FOLD}` in the policy's parameters: the tree set fitted without the clip's source-family
    # fold, so round-2 twins start from the states the held-out policy itself visits.
    folds = structure_arms.fold_map(a.fold_map)
    clip_family = {c["name"]: c.get("family") or c["name"] for c in clips}
    families = {n: (None, p) for n, p in plan["anchors"].items()}
    families.update({n: (anchor, p) for n, (anchor, p) in plan["twins"].items()})
    by_name = {c["name"]: c for c in clips}
    jobs = []
    for job in base_jobs:
        job = structure_arms.clip_rates(pool_ab.window(job, coded[job["input"]]),
                                        by_name[job["input"]])
        if job is None:
            continue
        clip_set = structure_arms.fold_set(folds, clip_family[job["input"]])
        job = {**job, "argv": [arg.replace("{FOLD}", clip_set) for arg in job["argv"]],
               **({"structure_set": clip_set} if folds is not None else {})}
        for fam_name, (anchor, params) in families.items():
            if anchor is not None and job["rung"] not in a.rungs:
                continue
            fam = structure_arms.family(a.codec, a.preset, fam_name)
            jobs.append({**job, "family": fam,
                         "id": f"{a.name}/" + job["id"].replace(base_family, fam, 1),
                         "argv": [f"{{BIN}}/{name}",
                                  *devscreen.with_params(job["argv"][1:], params)],
                         "binary_source": str(run / "bin" / name), "binary_sha256": sha})
    (run / "jobs.json").write_text(json.dumps(jobs, indent=0) + "\n")
    for clip in clips:
        structure_arms.stage_clip(clip, run / "stage" / "clips", a.frames)
    (run / "twins.json").write_text(json.dumps({
        "codec": a.codec, "preset": a.preset, "base_params": base_params, "plan": plan,
        "rungs": a.rungs, "binary": str(a.binary), "binary_sha256": sha,
        "clips": len(clips), "half": a.half,
        "families": {c["name"]: c.get("family", "") for c in clips}}, indent=1) + "\n")
    return run


def curve_points(curve: list[dict]) -> list[dict]:
    """A report curve as nceval.bdj.point_quality's points: coded rate and the pooled headline metrics."""
    return [{"kbps": rate, **metrics} for rate, metrics in report.bdj_curve(curve)]


def judge(run: Path, out: Path | None = None) -> list[dict]:
    meta = json.loads((run / "twins.json").read_text())
    codec, preset = meta["codec"], meta["preset"]
    k = structure_arms.front_k(codec, preset)
    jobs = json.loads((run / "jobs.json").read_text())
    structure_arms.check_fold_sets(jobs)
    clip_meta = {c["name"]: c for c in pool_ab.pool_clips(devscreen.SHORT)}
    # A run's own families (a clip set's derived clips belong to their source's family).
    for name, fam in meta.get("families", {}).items():
        clip_meta.setdefault(name, {"family": fam})
    points = devscreen.load_points(run)
    test, _ = report.curves(report.with_windows(points))
    counts = structure_arms.instructions(run)
    rows = []
    for twin, (anchor, _) in meta["plan"]["twins"].items():
        tfam = structure_arms.family(codec, preset, twin)
        afam = structure_arms.family(codec, preset, anchor)
        option, _, rest = twin.partition("@")
        t, _, span = rest.partition("+")
        for window, curve in test.get(tfam, {}).items():
            clip = report.base_clip(window)
            anchor_curve = curve_points(test.get(afam, {}).get(window, []))
            for point, raw in zip(curve_points(curve), curve):
                q = bdj.point_quality(anchor_curve, point)
                rung = raw["rung"]
                ti = counts.get((tfam, clip), {}).get(rung)
                ai = counts.get((afam, clip), {}).get(rung)
                if q is None or (counts and not (ti and ai)):
                    continue
                # A run without counts (`switch --no-count`) has no score, never a CPU of 0.
                dcpu = devscreen.pct(math.log(ti / ai)) if counts else None
                rows.append({"clip": clip, "class": raw.get("class", ""),
                             "source_family": clip_meta.get(
                                 re.sub(r"-dup\d+(n[0-9p]+)?$", "", clip), {}).get("family", ""),
                             "rung": rung, "t": int(t), "span": int(span), "option": option,
                             "anchor": anchor, "q": q, "dcpu": dcpu, "score": None if dcpu is None else q + k * dcpu,
                             "same_stream": raw["stream_sha256"] == next(
                                 (p["stream_sha256"] for p in test[afam][window]
                                  if p["rung"] == rung), None)})
    if out:
        with open(out, "w", newline="") as f:
            writer = csv.DictWriter(f, fieldnames=list(rows[0]) if rows else ["clip"])
            writer.writeheader()
            writer.writerows(rows)
    print(f"{run.name}: {len(rows)} twin points ({len(jobs)} jobs)")
    return rows


def decision_rows(records, starts: list[int], every: bool = False) -> dict[int, dict]:
    """The input vectors a rate log carries, by decision picture: those at `starts`, or with
    `every` each decision logged. The vector read at the decision point of picture t (the
    socket's index) is taken from whichever log row first carries it. The logged decision
    picture is the authority: a coded repeat moves the encoder's boundaries off the
    four-picture grid (review 2026-12-09), so nothing filters on a fixed grid."""
    rows = {}
    for rec in records:
        state = dict(kv.split("=", 1) for kv in rec["controller_state"].split(";") if kv)
        picture = int(float(state.get("sf_picture", "-1").replace("inf", "-1")))
        wanted = picture in starts or (every and 0 < picture < 2 ** 32)
        if wanted and picture not in rows:
            rows[picture] = {"t": picture, "boundary": 1,
                             **{k: float(v) for k, v in state.items() if k.startswith("sf_")}}
    return rows


def code_features(job: dict, binary: Path, clip: Path, size: int, starts: list[int],
                  scratch: Path, every: bool = False) -> list[dict]:
    """One anchor job coded with the inputs logged: its rows at the twin starts."""
    import hashlib
    import subprocess
    stream, log = scratch / f"{os.getpid()}-{job['rung']}-{job['input']}", None
    log = stream.with_suffix(".csv")
    argv = [str(binary) if a.startswith("{BIN}") else
            "-" if a == "{INPUT}" else str(stream) if a == "{OUTPUT}" else a
            for a in job["argv"]]
    argv += ["--rate-log", str(log)]
    with open(clip, "rb") as given:
        source = subprocess.Popen(["zstd", "-q", "-dc"], stdin=given, stdout=subprocess.PIPE)
        head = subprocess.Popen(["head", "-c", str(size)], stdin=source.stdout,
                                stdout=subprocess.PIPE)
        subprocess.run(argv, stdin=head.stdout, check=True, capture_output=True)
        head.wait()
        source.wait()
    sha = hashlib.sha256(stream.read_bytes()).hexdigest()
    stream.unlink()
    with open(log, newline="") as f:
        rows = decision_rows(csv.DictReader(f), starts, every)
    for t in starts:
        rows.setdefault(t, {"t": t, "boundary": 0})
    log.unlink()
    return [{"clip": job["input"], "rung": job["rung"], "stream_sha256": sha, **r}
            for r in rows.values()]


def features(run: Path, binary: Path, out: Path, workers: int,
             starts: list[int] | None = None, every: bool = False) -> None:
    from concurrent.futures import ThreadPoolExecutor
    meta = json.loads((run / "twins.json").read_text())
    # The anchor is the same encode in every label run of one build: any run's anchors
    # give the inputs at every start (`--starts`).
    starts = starts or sorted({int(n.partition("@")[2].partition("+")[0])
                               for n in meta["plan"]["twins"]})
    jobs = [j for j in json.loads((run / "jobs.json").read_text())
            if j["family"].endswith("~cont")]
    coded = {}
    path = run / "series" / structure_arms.localscreen.SERIES / "encodes.jsonl"
    for rec in structure_arms.localscreen.read_records(path):
        coded[rec.get("id")] = rec.get("stream_sha256")
    scratch = Path(os.environ.get("TMPDIR", "/tmp")) / f"nanocodec-{os.environ.get('USER', 'nc')}" \
        / "structure-features"
    scratch.mkdir(parents=True, exist_ok=True)

    def one(job: dict) -> list[dict]:
        clip = run / "stage" / "clips" / f"{job['input']}.yuv.zst"
        size = job["w"] * job["h"] * 3 // 2 * job["frames"]
        rows = code_features(job, binary, clip, size, starts, scratch, every)
        for row in rows:
            row["identical"] = int(row.pop("stream_sha256") == coded.get(job["id"]))
        return rows

    with ThreadPoolExecutor(workers) as pool:
        rows = [r for rs in pool.map(one, jobs) for r in rs]
    with open(out, "w", newline="") as f:
        names = sorted({k for r in rows for k in r}, key=lambda k: (k.startswith("sf_"), k))
        writer = csv.DictWriter(f, fieldnames=names)
        writer.writeheader()
        writer.writerows(rows)
    same = sum(r["identical"] for r in rows)
    print(f"{run.name}: {len(rows)} decision rows from {len(jobs)} anchor encodes; "
          f"{same} with the anchor's stream; {sum(r['boundary'] for r in rows)} at a boundary")


def summarise_switch(rows: list[dict]) -> None:
    """The toggle cost per pair and the null's spread: scores, or J alone without counts."""
    import numpy as np
    measure = "score" if all(r["score"] is not None for r in rows) else "q"
    print("score (J and instructions)" if measure == "score" else "J only: no instruction counts")
    by = {}
    for r in rows:
        by.setdefault((r["clip"], r["rung"], r["t"], r["span"]), {})[r["option"]] = r[measure]
    for span in sorted({r["span"] for r in rows}):
        cost, null = [], []
        for (clip, rung, t, s), opts in by.items():
            if s != span:
                continue
            if "ABA" in opts and "BAB" in opts:
                cost.append(opts["ABA"] + opts["BAB"])
            null += [opts[o] for o in ("AnA", "BnB") if o in opts]
        for label, values in (("toggle pair ABA+BAB", cost), ("null (each)", null)):
            v = np.array(values)
            if v.size > 1:
                print(f"span {span:2}: {label:20} mean {v.mean():+.2f} [+-{1.96 * v.std(ddof=1) / math.sqrt(v.size):.2f}] "
                      f"median {np.median(v):+.2f} sd {v.std(ddof=1):.2f} n {v.size}")


def run(a, plan: dict) -> None:
    started = time.monotonic()
    clips = structure_arms.load_clips(a)
    if a.half is not None:
        clips = structure_arms.half_pool(clips, a.half, a.parts)
    if a.limit:
        clips = structure_arms.half_pool(clips, 0)[:a.limit]
    if a.clips:  # coverage of a state the pool rarely holds (e.g. held-frame streams)
        clips = [c for c in clips if c["name"] in a.clips.split(",")]
    if a.dup:
        clips = structure_arms.duplicated_clips(clips, a.dup, a.dup_classes.split(","),
                                                a.dup_per_class, a.dup_noise)
    devsets.require_active([c["name"] for c in clips], "structure_twins")  # labels: dev-A only
    run_dir = pool_ab.ROOT / a.name
    if not (run_dir / "jobs.json").exists():
        pool_ab.check_cap(pool_ab.ROOT.parent)
        make_run(a, clips, plan)
    (run_dir / pool_ab.OWNER).write_text(f"{os.getpid()}\n")
    encodes = len(json.loads((run_dir / "jobs.json").read_text()))
    print(f"plan: {a.name}: {len(clips)} clips, {len(plan['twins'])} twins, {encodes} encodes "
          f"on this PC ({a.workers} workers), then the GPU scorer", flush=True)
    structure_arms.encode(run_dir, a.workers, count=not a.no_count)
    print(f"encoded in {(time.monotonic() - started) / 60:.1f} min", flush=True)
    while a.score_after and structure_arms.localscreen.pid_alive(a.score_after):
        time.sleep(10)  # one scoring pass on the GPU at a time
    while SCORING_HOLD.exists():  # the GPU is lent to another agent's pass
        time.sleep(10)
    pool_ab.score(run_dir)
    rows = judge(run_dir, a.out)
    if a.command == "switch":
        summarise_switch(rows)
    print(f"done in {(time.monotonic() - started) / 60:.1f} min", flush=True)
    shutil.rmtree(run_dir / "series" / structure_arms.localscreen.SERIES / "streams",
                  ignore_errors=True)
    shutil.rmtree(run_dir / "bin", ignore_errors=True)
    (run_dir / pool_ab.OWNER).unlink(missing_ok=True)


def main() -> None:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    sub = p.add_subparsers(dest="command", required=True)
    for name in ("switch", "labels"):
        r = sub.add_parser(name)
        r.add_argument("--codec", default="h264")
        r.add_argument("--preset", default="veryfast")
        r.add_argument("--binary", type=Path, required=True)
        r.add_argument("--half", type=int, help="the stratified part to code (with --parts)")
        r.add_argument("--parts", type=int, default=2, help="--half 0 --parts 7: a seventh")
        r.add_argument("--limit", type=int)
        r.add_argument("--clips", help="only these pool clips (comma-separated)")
        r.add_argument("--dup", type=lambda v: [int(x) for x in v.split(",")],
                       help="held-stream versions: every n-th input a repeat (e.g. 2,4)")
        r.add_argument("--dup-classes", default="static,lowlight,crowd,pan,videocall")
        r.add_argument("--dup-per-class", type=int, default=6)
        r.add_argument("--dup-noise", type=float, default=0.0,
                       help="sensor-noise sigma on each copy (near-repeats), luma levels")
        r.add_argument("--rungs", type=lambda s: [int(x) for x in s.split(",")],
                       default=[300, 1200])
        r.add_argument("--frames", type=int, default=devscreen.SHORT)
        r.add_argument("--workers", type=int, default=8)
        r.add_argument("--name")
        r.add_argument("--out", type=Path)
        r.add_argument("--score-after", type=int, help="score only once this PID has exited")
        r.add_argument("--policy-param", action="append", default=[],
                       help="the continuation policy's parameters (e.g. the learned choice's)")
        r.add_argument("--fold-map", type=Path, help="{source family: tree set} for {FOLD}")
        r.add_argument("--clip-set", type=Path,
                       help="a clip set's entries instead of the pool (structure_fps_clips.py)")
        r.set_defaults(no_count=False)
        if name == "switch":
            r.add_argument("--no-count", action="store_true",
                           help="J only, where perf cannot count instructions")
            r.add_argument("--patterns", type=lambda s: [int(x) for x in s.split(",")],
                           default=[FLAT, TWO],
                           help="the two patterns, rate.structure_force codes (4 pairs and 5 layered "
                                "pairs need --policy-param structure.delay_frames=1)")
        if name == "labels":
            r.add_argument("--option", action="append", required=True, help="NAME=a.b=v,c.d=w")
            r.add_argument("--starts", type=lambda s: [int(x) for x in s.split(",")],
                           default=[8, 24, 44, 64, 84, 104])
            r.add_argument("--span", type=int, default=16)
            r.add_argument("--no-null", action="store_true",
                           help="no null twin: options added to states labelled before")
    f = sub.add_parser("features")
    f.add_argument("run_dir", type=Path)
    f.add_argument("--binary", type=Path, required=True)
    f.add_argument("--out", type=Path, required=True)
    f.add_argument("--workers", type=int, default=8)
    f.add_argument("--starts", type=lambda v: [int(x) for x in v.split(",")])
    f.add_argument("--every", action="store_true",
                   help="every decision point's inputs, not only the starts' (stream means)")
    j = sub.add_parser("judge")
    j.add_argument("run_dir", type=Path)
    j.add_argument("--out", type=Path)
    j.add_argument("--switch", action="store_true")
    a = p.parse_args()
    if a.command == "features":
        features(a.run_dir, a.binary, a.out, a.workers, a.starts, a.every)
        return
    if a.command == "judge":
        rows = judge(a.run_dir, a.out)
        if a.switch:
            summarise_switch(rows)
        return
    a.name = a.name or time.strftime(f"structure-{a.command}-%Y%m%d-%H%M%S-{a.codec}-{a.preset}")
    if a.command == "switch":
        plan = switch_plan(*a.patterns)
    else:
        options = {}
        for spec in a.option:
            name, _, params = spec.partition("=")
            options[name] = [x for x in params.split(",") if x]
        plan = labels_plan(options, a.starts, a.span, not a.no_null)
    run(a, plan)


if __name__ == "__main__":
    main()

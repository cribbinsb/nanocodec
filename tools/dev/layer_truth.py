#!/usr/bin/env python3
"""The true value of the temporal-layer decision, by forced arms over the whole graded pool,
and the dataset a learned decision is fitted on (docs/handoff/layer-decision-model.md).

    python3 tools/dev/layer_truth.py logs RUN --arm NAME [--param a.b=v ...] --out DIR
    python3 tools/dev/layer_truth.py collect --out DIR RUN:ARM:SIDE ... [--logs DIR]

- **Arms (pool_ab runs, `tools/dev/pool_ab.py run ... --keep-streams`):** F (forced flat:
  `layers.adaptive_min_quantizer=1`, `layers.adaptive_min_still=1`, so no mini-GOP passes the
  rule; byte-identical to the adaptive stream wherever that stays flat), L (forced L1T3: every
  gate off, the pattern the rule picks when it layers) and A (the adaptive rule as shipped).
  pool_ab codes them on the build box under the benchmark's CBR conditions on the screens'
  ladder and scores them on this PC's GPU with the standard scorer; its score records carry
  every frame's bytes, PSNR-Y/U/V, VMAF v1 and MS-SSIM.
- **logs (build box):** the same jobs (a pool_ab run's base side, its argv with the arm's
  params on top) coded again with the capture build (`--structure-log`, `--rate-log`): the
  structure rule's running averages and the frame's raw signal per frame, rate control's state
  (QP, buffer fullness, noise sigma, spatial/temporal hints). Streams are discarded; the build
  codes byte-identical streams to the scored ones (checked by the stream SHA-256 against the
  pool_ab encode record).
- **collect:** one parquet per arm: per job and frame the scored metrics and bytes, plus the
  logs where present.
"""

from __future__ import annotations

import argparse
import concurrent.futures as cf
import hashlib
import json
import os
import subprocess
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "tools" / "dev"))
sys.path.insert(0, str(REPO / "tools" / "bench"))

#: The box's store of the pool's raw clips (pool_ab.BOX_STORE at 150 frames).
BOX_STORE = "nanocodec-data/work/pool-ab/clips-150"
#: The arms' parameters.
ARMS = {
    "F": ["layers.adaptive_min_quantizer=1", "layers.adaptive_min_still=1"],
    "L": ["layers.adaptive_max_camera_motion=64", "layers.adaptive_max_compensable=1",
          "layers.adaptive_min_still=0", "layers.adaptive_max_repeat_share=1",
          "layers.adaptive_max_static=1", "layers.adaptive_max_camera_jitter=64",
          "layers.adaptive_max_inheritance_loss=4", "layers.adaptive_noise_max_motion=0",
          "layers.adaptive_min_quantizer=0", "layers.adaptive_deep_max_camera_motion=64"],
    "A": [],
}
#: Option arms of the multi-option study (docs/handoff/layer-decision-model.md, "Options"):
#: joint designs of reference structure and QP hierarchy from existing parameters, each on
#: top of F or L. Every arm states its cadence scale, so a pool_ab candidate coded on top of
#: another arm's base parameters (the last `--param` wins) is exactly this arm.
OPTIONS = {
    "F0": ("F", ["rate.cadence_scale=0"]),
    "F10": ("F", ["rate.cadence_scale=1.0"]),
    "F20": ("F", ["rate.cadence_scale=2.0"]),
    "Fns": ("F", ["rate.cadence_scale=1.4", "rate.cadence_startup_period=0"]),
    "T2": ("L", ["rate.cadence_scale=1.4", "layers.debug_force_layers=2",
                 "layers.debug_force_from=4"]),
    "T2s": ("L", ["rate.cadence_scale=1.4", "layers.debug_force_layers=2",
                  "layers.debug_force_from=4", "layers.cbr_base_step_ratio_two=0.35"]),
    "L3w": ("L", ["rate.cadence_scale=1.4", "layers.debug_force_layers=0",
                  "layers.cbr_base_step_ratio=0.5"]),
    "L3s": ("L", ["rate.cadence_scale=1.4", "layers.debug_force_layers=0",
                  "layers.cbr_base_step_ratio=0.25"]),
}
ARMS.update({name: ARMS[base] + extra for name, (base, extra) in OPTIONS.items()})
LOG_KINDS = ("structure", "rate")
#: Each logged encode's user-space instructions (perf), for the label's CPU term, where the
#: box allows counting (kernel.perf_event_paranoid at most 2).
PERF = subprocess.run(["bash", "-c", "perf stat -x, -e instructions:u -- true"],
                      capture_output=True).returncode == 0 if os.path.exists("/usr/bin/perf") \
    else False


def safe(job_id: str) -> str:
    return job_id.split("/", 1)[-1].replace("|", "__").replace("@", "_").replace("~", "_")


def base_argv(job: dict) -> list[str]:
    """The job's benchmark command less every `--param` the pool_ab side put on it."""
    argv, out, skip = job["argv"][1:], [], False
    for i, arg in enumerate(argv):
        if skip:
            skip = False
            continue
        if arg == "--param" and argv[i + 1].startswith(("layers.", "rate.cadence_")):
            skip = True
            continue
        out.append(arg)
    return out


def code_one(binary: str, store: str, out: Path, item: tuple[str, list[str], str]) -> str:
    """One job coded with the logs on; its stream's SHA-256 is recorded, the stream deleted."""
    name, argv, clip = item
    if (out / f"{name}.done").exists():
        return name
    stream = out / f"{name}.stream"
    paths = {"{INPUT}": "/dev/stdin", "{OUTPUT}": str(stream)}
    args = [paths.get(a, a) for a in argv]
    args += ["--structure-log", str(out / f"{name}.structure.csv"),
             "--rate-log", str(out / f"{name}.rate.csv")]
    perf = (f"perf stat -x, -e instructions:u -o {out / (name + '.perf.csv')} -- "
            if PERF else "")
    cmd = f"zstd -qdc {store}/{clip}.yuv.zst | nice -n 19 {perf}{binary} " + " ".join(
        f"'{a}'" for a in args)
    done = subprocess.run(["bash", "-c", cmd], capture_output=True, text=True)
    if done.returncode:
        return f"FAILED {name}: {done.stderr[-300:]}"
    digest = hashlib.sha256(stream.read_bytes()).hexdigest()
    stream.unlink()
    (out / f"{name}.done").write_text(digest + "\n")
    return name


def box_logs(a) -> None:
    """On the build box: every job of `a.jobs` with the logs."""
    items = json.loads(Path(a.jobs).read_text())
    out = Path(a.out)
    out.mkdir(parents=True, exist_ok=True)
    store = str(Path.home() / BOX_STORE)
    failed = 0
    with cf.ThreadPoolExecutor(a.workers) as pool:
        for i, line in enumerate(pool.map(lambda it: code_one(a.binary, store, out, it), items)):
            if line.startswith("FAILED"):
                failed += 1
                print(line, flush=True)
            if i % 100 == 0:
                print(f"{i}/{len(items)}", flush=True)
    print(f"done, {failed} failed", flush=True)


def logs(a) -> None:
    """The arm's logs for every base job of a pool_ab run, coded on the build box."""
    jobs = json.loads((a.run / "jobs.json").read_text())
    base = [j for j in jobs if not j["family"].endswith("~cand")]
    params = ARMS[a.arm] + a.param
    items = [(f"{a.arm}__{safe(j['id'])}",
              [*base_argv(j), *(x for p in params for x in ("--param", p))], j["input"])
             for j in base]
    rel = f"remote-out/layer-truth/{a.arm}"
    plan = REPO / "remote-out" / f"layer-truth-{a.arm}.json"
    plan.parent.mkdir(exist_ok=True)
    plan.write_text(json.dumps(items))
    print(f"plan: {len(items)} encodes of arm {a.arm} on the build box (about 2 min), logs only",
          flush=True)
    command = [str(Path.home() / "nanocodec-data/bin/nc-remote"), "run", "--expect-minutes",
               str(a.expect_minutes), "--data", str(plan), "--fetch", rel, "--",
               # the box keeps its fetched directory between jobs: an earlier arm's logs
               # would come back with this one's
               f"rm -rf -- {rel} && cargo build --profile gate -p nanocodec-cli -q && "
               f"python3 tools/dev/layer_truth.py box-logs --jobs {plan.relative_to(REPO)} "
               f"--out {rel} --binary $PWD/target/gate/nanocodec --workers {a.workers}"]
    if subprocess.run(command, cwd=REPO).returncode:
        raise SystemExit("the box job failed")
    a.out.mkdir(parents=True, exist_ok=True)
    subprocess.run(["rsync", "-a", f"{REPO / rel}/", f"{a.out}/"], check=True)


#: CPUs a local count may use: the CCD away from the timing cores (14, 15, 30, 31).
LOCAL_CPUS = "0,2-7,16,18-23"
#: The dev screen's raw clips on this PC (fit_gate.DEV_CLIPS).
LOCAL_STORE = Path.home() / "nanocodec-data/bench/devscreen/clips"


def count(a) -> None:
    """The arm's logs and each encode's instructions (perf, user space) for every base job of
    a pool_ab run, coded on this PC (`a.workers` at once, niced, off the timing CCD): the
    label's CPU term (the build box cannot count)."""
    global PERF
    PERF = True
    jobs = json.loads((a.run / "jobs.json").read_text())
    base = [j for j in jobs if not j["family"].endswith("~cand")]
    params = ARMS[a.arm] + a.param
    items = [(f"{a.arm}__{safe(j['id'])}",
              [*base_argv(j), *(x for p in params for x in ("--param", p))], j["input"])
             for j in base]
    out = a.out / a.arm
    out.mkdir(parents=True, exist_ok=True)
    binary = f"taskset -c {LOCAL_CPUS} {a.binary}"
    print(f"plan: {len(items)} encodes of arm {a.arm} on this PC, {a.workers} at once", flush=True)
    failed = 0
    with cf.ThreadPoolExecutor(a.workers) as pool:
        for i, line in enumerate(pool.map(
                lambda it: code_one(binary, str(LOCAL_STORE), out, it), items)):
            failed += line.startswith("FAILED")
            if line.startswith("FAILED") or i % 100 == 0:
                print(f"{i}/{len(items)} {line[:200]}", flush=True)
    print(f"done, {failed} failed", flush=True)


def read_csv(path: Path):
    import pandas as pd
    return pd.read_csv(path) if path.exists() else None


def collect(a) -> None:
    """Per arm a parquet of every frame's scores and bytes (and logs, where coded)."""
    import pandas as pd
    a.out.mkdir(parents=True, exist_ok=True)
    for spec in a.runs:
        run_dir, arm, side = spec.split(":")
        run_dir = Path(run_dir)
        series = run_dir / "series" / "pc"
        jobs = {j["id"]: j for j in json.loads((run_dir / "jobs.json").read_text())}
        encodes = {}
        with open(series / "encodes.jsonl") as f:
            for line in f:
                r = json.loads(line)
                encodes[r["id"]] = r
        frames = []
        with open(series / "scores.jsonl") as f:
            for line in f:
                r = json.loads(line)
                if "refused" in r or "per_frame" not in r:
                    continue
                job = jobs.get(r["id"])
                if job is None or job["family"].endswith("~cand") != (side == "cand"):
                    continue
                pf = r["per_frame"]
                n = len(pf["psnr_y"])
                d = {"clip": [job["input"]] * n, "rung": [job["rung"]] * n,
                     "class": [job.get("class", "")] * n, "frame": list(range(n)),
                     "w": [job["w"]] * n, "h": [job["h"]] * n}
                for k in ("psnr_y", "psnr_u", "psnr_v", "vmaf_v1", "ms_ssim"):
                    d[k] = pf[k]
                fb = r.get("frame_bytes", [])
                d["bytes"] = fb + [0] * (n - len(fb)) if len(fb) <= n else fb[:n]
                df = pd.DataFrame(d)
                base_id = r["id"].replace("~cand", "")
                name = f"{arm}__{safe(base_id)}"
                if a.logs:
                    done = a.logs / arm / f"{name}.done"
                    sha = encodes.get(r["id"], {}).get("stream_sha256")
                    if done.exists() and done.read_text().strip() != sha:
                        df["log_mismatch"] = True
                    perf = a.logs / arm / f"{name}.perf.csv"
                    if perf.exists():
                        rows = [line.split(",") for line in perf.read_text().splitlines()
                                if "instructions" in line]
                        df["instructions"] = float(rows[0][0]) if rows else float("nan")
                    for kind in LOG_KINDS:
                        log = read_csv(a.logs / arm / f"{name}.{kind}.csv")
                        if log is not None:
                            log = log.add_prefix(f"{kind[0]}_").rename(
                                columns={f"{kind[0]}_frame": "frame"})
                            df = df.merge(log, on="frame", how="left")
                frames.append(df)
        table = pd.concat(frames, ignore_index=True)
        table.to_parquet(a.out / f"frames-{arm}.parquet")
        print(f"{arm}: {table["clip"].nunique()} clips, {len(table)} frames -> "
              f"{a.out / f'frames-{arm}.parquet'}")


def main() -> None:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    sub = p.add_subparsers(dest="command", required=True)
    lg = sub.add_parser("logs")
    lg.add_argument("run", type=Path)
    lg.add_argument("--arm", required=True, choices=sorted(ARMS))
    lg.add_argument("--param", action="append", default=[])
    lg.add_argument("--out", type=Path, required=True)
    lg.add_argument("--workers", type=int, default=44)
    lg.add_argument("--expect-minutes", type=int, default=8)
    bl = sub.add_parser("box-logs")
    bl.add_argument("--jobs", required=True)
    bl.add_argument("--out", required=True)
    bl.add_argument("--binary", required=True)
    bl.add_argument("--workers", type=int, default=44)
    ct = sub.add_parser("count")
    ct.add_argument("run", type=Path)
    ct.add_argument("--arm", required=True, choices=sorted(ARMS))
    ct.add_argument("--param", action="append", default=[])
    ct.add_argument("--out", type=Path, required=True)
    ct.add_argument("--binary", required=True)
    ct.add_argument("--workers", type=int, default=8)
    co = sub.add_parser("collect")
    co.add_argument("runs", nargs="+", help="RUN:ARM:base|cand")
    co.add_argument("--out", type=Path, required=True)
    co.add_argument("--logs", type=Path)
    a = p.parse_args()
    {"logs": logs, "box-logs": box_logs, "count": count, "collect": collect}[a.command](a)


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
"""Fit an early exit offline: record each decision's features and full-RD outcome from the
encoder's own label dump, then weigh candidate gate forms by the J they lose against the trials
they save.

    python3 tools/dev/fit_gate.py record --decision intra --binary BIN --codec h264 \\
        --preset veryfast,medium --layers forced,shipped --rung 300,800 \\
        [--clips NAME,...] [--frames 150] [--sample 0.1] [--workers 8] --out DIR
    python3 tools/dev/fit_gate.py fit --decision intra DIR [--trial-cpu-pct P] [--k K] \\
        [--by size|qp|layer|preset|layers] [--select preset=veryfast ...] [--json OUT]

Why (owner, 2026-12-02): a gate is right when it skips a trial only where the trial would not
have paid. That is measurable per block: with the trial priced everywhere, the J a decision
loses when a gate skips it is `J(without the trial) - J(full decision)`, 0 where the trial
would not have won. The fit minimises the summed loss plus the trials' CPU priced at the rung's
front slope k, so a gate is compared with the others on the inclusion gate's own terms.

`record` runs the benchmark's CBR command (nceval.fairness, the rung's ladder rate from
nceval.rate_ladder) on the dev screen's raw clips (tools/bench/devscreen.py DEV_CLIPS; default
the fixed 12-clip fast-loop set), with `--label-dump --label-tables frame,leaf` and the
decision's flag (`--label-intra-trials`), at each preset, layer mode (`forced`: two fixed layers,
`layers.count=2 layers.adaptive=0`; `shipped`: the preset's own) and rung. Of each dump it keeps
one compact `.npz` (every row whose trial would have won, and a `--sample` share of the rest,
weighted back), then deletes the dump: raw dumps are never kept.

`fit` reports, per candidate form and parameter, the share of trials run and the J lost as a
share of the trialled leaves' J (the full decision's cost summed over every leaf that reached
the decision), the miss rate (share of the trial's wins skipped) and the score
`J lost % + k * trial CPU % * share run`, with the gate the encode actually ran beside them.
The CPU the full set of trials costs (`--trial-cpu-pct`, % of the encode's instructions) is a
measured input: take it from `tools/dev/frame_cost.py` (gate fully open against shut).

The `static` decision (the shared static test) is not a trial gate: its records are replayed
as a hierarchy of bounds by tools/dev/fit_gate_static.py (accepts, false accepts and their J as
a share of the whole frames', false rejects, the share each level settles), with a kept summary
as its regression record:

    python3 tools/dev/fit_gate.py record --decision static --binary BIN --codec av1 \
        --preset veryfast --rung 300,800 --param decision.static_skip=0 \
        --param analysis.recon_reference=1 --sample 0.2 --out DIR
    python3 tools/dev/fit_gate.py fit --decision static DIR [--offer all] [--by layer] \
        [--level-ir GATE,TEST,FULL] [--summary OUT | --check KEPT]

The `scene` decision (the static rule on the half level, analysis on the reconstruction) is
a classifier fit, not a trial gate: `record` codes each condition twice, with source analysis
(whose static flag is the label) and against the reconstruction, both with
`--label-scene-cells`, and keeps their blocks joined; tools/dev/fit_gate_scene.py weighs the
candidate rules by false and missed static area per clip class, and fits the rate hint's
scale:

    python3 tools/dev/fit_gate.py record --decision scene --binary BIN --codec hevc \
        --preset medium --layers shipped --rung 800 --param layers.count=3 \
        --param layers.adaptive=0 --clips NAME,... --sample 0.25 --out DIR
    python3 tools/dev/fit_gate.py fit --decision scene DIR [--false-weight 4] [--json OUT]

Decisions are entries of DECISIONS: a label-dump table, the column saying a row holds the
decision, its outcome column (the loss) and the full decision's cost column, its features, and
its candidate forms. A new early exit adds its label-dump fields and one entry here.
"""

from __future__ import annotations

import argparse
import json
import shutil
import subprocess
import sys
import zlib
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from pathlib import Path
from typing import Callable

import numpy as np

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "eval"))
sys.path.insert(0, str(REPO / "tools" / "bench"))
from nceval import fairness, rate_ladder, tempdirs  # noqa: E402
import fit_gate_scene  # noqa: E402
import fit_gate_static  # noqa: E402
from plan import KEY_INTERVAL  # noqa: E402  (the benchmark's: one key in 150 frames)

DEV_CLIPS = Path.home() / "nanocodec-data" / "bench" / "devscreen" / "clips"
CLIPSET_DIR = REPO / "eval" / "clipset"
FAST_LOOP_SET = CLIPSET_DIR / "dev-screen.json"
FRONT_K = REPO / "eval" / "configs" / "front_k.json"
#: The layer modes `record` codes: their extra parameters.
LAYER_MODES = {"forced": ["layers.count=2", "layers.adaptive=0"], "shipped": []}
#: Samples per 16x16 block: TMN's bias is per macroblock, scaled here by block area.
MB_SAMPLES = 256


@dataclass(frozen=True)
class Form:
    """A candidate gate: `tries(rows, parameter)` says where the trial runs (a parameter is
    a number, or a tuple for a form with several)."""
    name: str
    parameters: tuple
    tries: Callable[[dict, object], np.ndarray]
    note: str


def _area(rows: dict) -> np.ndarray:
    return np.exp2(2 * rows["log2"].astype(np.float64))


#: The intra trial's candidate gates (`decision/intra_choice.rs`), each swept over its one
#: parameter. `absolute` is the encoder's fixed gate, `lambda` its λ form; `relative` compares
#: the residual with DC intra's own distortion; `tmn` is H.263 TMN's mode test (intra where
#: A < SAD - bias, bias per 16x16, here scaled by block area); `tmn_ratio` the same with the
#: SAD scaled instead (A < alpha * SAD - 500 per 16x16); `sad_relative` is `relative` with the
#: residual read from a SAD.
INTRA_FORMS = (
    Form("absolute", (0, 4, 16, 64, 256, 1024),
         lambda r, t: r["residual"] > t * _area(r), "residual/sample > t"),
    Form("lambda", (0.03, 0.1, 0.3, 1, 3),
         lambda r, m: r["residual"] > m * r["lambda"] * _area(r), "residual/sample > m*lambda"),
    Form("relative", (0.25, 0.5, 0.75, 1, 1.5, 2),
         lambda r, a: r["residual"] > a * r["source_energy"], "residual > a*source energy"),
    Form("sad_relative", (0.125, 0.25, 0.5, 0.75, 1, 1.5),
         lambda r, a: r["inter_sad"].astype(np.float64) ** 2 / _area(r) > a * r["source_energy"],
         "SAD^2/area > a*source energy"),
    Form("tmn", (-500, -250, 0, 250, 500, 1000),
         lambda r, b: r["source_mae"] < r["inter_sad"] - b * _area(r) / MB_SAMPLES,
         "A < SAD - b*area/256"),
    Form("tmn_ratio", (0.5, 0.75, 1, 1.25, 1.5),
         lambda r, a: r["source_mae"] < a * r["inter_sad"] - 500 * _area(r) / MB_SAMPLES,
         "A < a*SAD - 500*area/256"),
)


@dataclass(frozen=True)
class Decision:
    """An early exit's label-dump fields and its candidate forms."""
    flag: str
    table: str
    present: str
    columns: dict[str, str]
    loss: str
    full_cost: Callable[[dict], np.ndarray]
    recorded_gate: str
    forms: tuple[Form, ...]
    #: Turns the loaded columns into the decision's rows (default: as loaded).
    derive: Callable[[dict], dict] | None = None


DECISIONS = {
    "intra": Decision(
        flag="--label-intra-trials", table="leaf", present="has_intra_trial",
        columns={"log2": "log2", "source_energy": "trial_source_energy",
                 "source_mae": "trial_source_mae", "inter_sad": "trial_inter_sad",
                 "residual": "trial_residual", "lambda": "trial_lambda",
                 "dc_cost": "trial_dc_cost", "directional_cost": "trial_directional_cost",
                 "inter_cost": "trial_inter_cost", "gate_open": "trial_gate_open",
                 "loss": "trial_loss", "frame": "frame", "qp_offset": "qp_offset"},
        loss="loss",
        full_cost=lambda r: r["inter_cost"] - r["loss"],
        recorded_gate="gate_open",
        forms=INTRA_FORMS),
    # The shared static test: replayed by tools/dev/fit_gate_static.py, not as a trial gate.
    "static": Decision(
        flag="--label-static-trials", table="leaf", present="has_static_trial",
        columns=fit_gate_static.COLUMNS, loss="loss",
        full_cost=lambda r: r["coded_j"], recorded_gate="", forms=(),
        derive=fit_gate_static.derive),
    # The static rule on the half level: two dumps joined per block by
    # tools/dev/fit_gate_scene.py, not a trial gate.
    "scene": Decision(
        flag="--label-scene-cells", table="cell", present="", columns={}, loss="",
        full_cost=lambda r: r["weight"], recorded_gate="", forms=()),
}
#: The analysis path of each of the scene decision's two dumps.
SCENE_PATHS = {"source": "analysis.recon_reference=0", "recon": "analysis.recon_reference=1"}


# --- record ---------------------------------------------------------------------------------

def clip_entries(names: list[str] | None) -> list[dict]:
    """The DEV set's entries (default) or the named clips, from the dev clip sets."""
    if not names:
        return json.loads(FAST_LOOP_SET.read_text())["clips"]
    known: dict[str, dict] = {}
    for path in sorted(CLIPSET_DIR.glob("dev-*.json")):
        for entry in json.loads(path.read_text())["clips"]:
            known.setdefault(entry["name"], entry)
    missing = [n for n in names if n not in known]
    if missing:
        raise SystemExit(f"no dev clip-set entry for {', '.join(missing)}")
    return [known[n] for n in names]


def load_rows(dump: Path, decision: Decision) -> dict[str, np.ndarray]:
    """The decision's rows of one dump, with each row's frame layer and quantizer."""
    table = dump / decision.table
    present = np.load(table / f"{decision.present}.npy").astype(bool)
    rows = {name: np.load(table / f"{col}.npy")[present] for name, col in
            decision.columns.items()}
    frames, offsets = rows["frame"], rows["qp_offset"]
    if decision.derive:
        rows = decision.derive(rows)
    if rows["log2"].ndim == 2:
        rows["log2"] = rows["log2"][:, 0]
    index = np.load(dump / "frame" / "index.npy")
    position = {int(f): i for i, f in enumerate(index)}
    at = np.array([position[int(f)] for f in frames], dtype=np.int64)
    rows["layer"] = np.load(dump / "frame" / "temporal_layer.npy")[at]
    rows["qp"] = np.load(dump / "frame" / "quantizer.npy")[at].astype(np.int32) \
        + offsets.astype(np.int32)
    return rows


def sampled(rows: dict, decision: Decision, share: float, seed: int) -> dict:
    """Every row whose trial pays, and `share` of the rest weighted 1/share."""
    wins = rows[decision.loss] > 0
    keep = wins | (np.random.default_rng(seed).random(wins.size) < share)
    out = {k: v[keep] for k, v in rows.items()}
    out["weight"] = np.where(wins[keep], 1.0, 1.0 / share)
    return out


def write_frames(raw: Path, yuv: Path, size: int) -> None:
    """The first `size` bytes of compressed raw clip `raw` (its coded frames) into `yuv`."""
    with subprocess.Popen(["zstd", "-dcq", str(raw)], stdout=subprocess.PIPE) as decode, \
            open(yuv, "wb") as out:
        left = size
        while left:
            chunk = decode.stdout.read(min(left, 1 << 22))
            if not chunk:
                raise SystemExit(f"{raw}: fewer than {size} bytes")
            out.write(chunk)
            left -= len(chunk)
        decode.kill()


def record_one(a, decision: Decision, clip: dict, preset: str, layers: str, rung: int,
               scratch: Path) -> str:
    """Code one condition with the dump, keep its compact rows, delete the dump."""
    name = f"{a.codec}-{clip['name']}-{preset}-{layers}-{rung}"
    target = a.out / f"{name}.npz"
    if target.exists():
        return f"{name}: kept"
    raw = DEV_CLIPS / f"{clip['name']}.yuv.zst"
    frames = min(a.frames, clip.get("frames_available") or a.frames)
    kbps = rate_ladder.scaled_kbps(rung, clip["width"], clip["height"], clip["fps"])
    num, den = rate_ladder.frame_rate(clip["fps"])
    work = scratch / name
    work.mkdir()
    yuv = work / "clip.yuv"
    write_frames(raw, yuv, clip["width"] * clip["height"] * 3 // 2 * frames)

    def dumped(dump: Path, extra: list[str]) -> Path:
        """Code the condition with `extra` parameters and the decision's dump into `dump`."""
        argv = fairness.command(f"nanocodec-{a.codec}@{preset}", "cbr", {
            "BIN": str(a.binary.parent), "INPUT": str(yuv), "OUTPUT": str(work / "out.bin"),
            "W": clip["width"], "H": clip["height"], "FPS_NUM": num, "FPS_DEN": den,
            "N": frames, "KEYINT": KEY_INTERVAL, "KBPS": kbps, "CFG": ""})
        argv[0] = str(a.binary)
        for p in [*LAYER_MODES[layers], *a.param, *extra]:
            argv += ["--param", p]
        argv += ["--label-dump", str(dump), "--label-tables", f"frame,{decision.table}",
                 decision.flag]
        done = subprocess.run(argv, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE,
                              text=True)
        if done.returncode != 0:
            shutil.rmtree(work)
            raise SystemExit(f"{name}: encode failed: {done.stderr[-400:]}")
        return dump

    seed = zlib.crc32(name.encode())
    if a.decision == "scene":
        dumps = {path: dumped(work / path, [param]) for path, param in SCENE_PATHS.items()}
        rows = fit_gate_scene.joined(dumps["source"], dumps["recon"], a.sample, seed)
        said = f"{rows['weight'].sum():.0f} blocks, {rows['label'].mean():.3f} static"
    else:
        rows = sampled(load_rows(dumped(work / "dump", []), decision), decision, a.sample,
                       seed)
        said = f"{rows['weight'].sum():.0f} trials, {int((rows['loss'] > 0).sum())} wins"
    np.savez_compressed(target, **rows, clip=clip["name"], preset=preset, layers=layers,
                        rung=rung, kbps=kbps, codec=a.codec)
    shutil.rmtree(work)
    return f"{name}: {said}"


def record(a) -> None:
    decision = DECISIONS[a.decision]
    a.out.mkdir(parents=True, exist_ok=True)
    jobs = [(clip, preset, layers, rung) for clip in clip_entries(a.clips)
            for preset in a.preset for layers in a.layers for rung in a.rung]
    missing = sorted({c["name"] for c, *_ in jobs
                      if not (DEV_CLIPS / f"{c['name']}.yuv.zst").exists()})
    if missing:
        raise SystemExit(f"no raw clip in {DEV_CLIPS} for {', '.join(missing)}")
    print(f"plan: {len(jobs)} encodes with the {a.decision} trials priced, {a.workers} at once")
    with tempdirs.temp_dir("fit-gate") as scratch:
        with ThreadPoolExecutor(a.workers) as pool:
            for line in pool.map(lambda j: record_one(a, decision, *j, Path(scratch)), jobs):
                print(line, flush=True)


# --- fit ------------------------------------------------------------------------------------

#: A record's conditions, one value per file.
CONDITIONS = ("clip", "preset", "layers", "codec", "rung")


def load_records(directory: Path, select: dict[str, str] | None = None) -> dict[str, np.ndarray]:
    """Every record of `directory`, concatenated, with its condition per row; `select`
    ({condition: value}) leaves out the files of other conditions before their rows are read.

    A condition column holds one shared string per file (an object array: 8 bytes a row). As
    fixed-width strings the five columns took about 1 kB a row, 7 GB for one codec pair's
    records (2026-12-03: six such fits at once filled this PC's memory)."""
    parts = []
    for path in sorted(directory.glob("*.npz")):
        with np.load(path) as z:
            conditions = {key: str(z[key]) for key in CONDITIONS if key in z.files}
            if any(conditions.get(key, value) != value for key, value in (select or {}).items()):
                continue
            rows = {k: z[k] for k in z.files if z[k].ndim == 1}
            n = rows["weight"].size
            for key, value in conditions.items():
                rows[key] = np.full(n, value, dtype=object)
            parts.append(rows)
    if not parts:
        raise SystemExit(f"no records in {directory}" + (f" with {select}" if select else ""))
    return {k: np.concatenate([p[k] for p in parts]) for k in parts[0]}


def evaluate(rows: dict, tries: np.ndarray, decision: Decision, trial_cpu_pct: float,
             k: float) -> dict:
    """One gate's trade-off on `rows`: trials run, J lost, misses and score."""
    w = rows["weight"]
    loss = rows[decision.loss]
    total_j = float((w * decision.full_cost(rows)).sum())
    wins = loss > 0
    run = float((w * tries).sum() / w.sum())
    lost = float((w * loss * ~tries).sum() / total_j * 100)
    return {"run_pct": run * 100, "j_lost_pct": lost,
            "miss_pct": float((w * (wins & ~tries)).sum() / max((w * wins).sum(), 1) * 100),
            "score": lost + k * trial_cpu_pct * run}


def groups(rows: dict, by: str | None) -> dict[str, np.ndarray]:
    """Row masks of each group of `by` (all rows in one group without it)."""
    if by is None:
        return {"all": np.ones(rows["weight"].size, dtype=bool)}
    key = {"size": rows["log2"], "layer": rows["layer"],
           "qp": (rows["qp"] // 6) * 6, "preset": rows["preset"],
           "layers": rows["layers"]}[by]
    return {f"{by} {v}": key == v for v in np.unique(key)}


def fit(a) -> dict:
    decision = DECISIONS[a.decision]
    selected = dict(item.split("=", 1) for item in a.select)
    rows = load_records(a.directory, {k: v for k, v in selected.items() if k in CONDITIONS})
    for key, value in selected.items():
        if key not in CONDITIONS:
            keep = rows[key].astype(str) == value
            rows = {k: v[keep] for k, v in rows.items()}
    if a.decision in ("static", "scene"):
        module = fit_gate_static if a.decision == "static" else fit_gate_scene
        report = module.fit(rows, a)
        if a.json:
            a.json.write_text(json.dumps(report, indent=1))
        return report
    if a.trial_cpu_pct is None:
        raise SystemExit("--trial-cpu-pct is required for a trial gate")
    report = {"decision": a.decision, "k": a.k, "trial_cpu_pct": a.trial_cpu_pct, "groups": {}}
    for group, mask in groups(rows, a.by).items():
        sub = {key: v[mask] for key, v in rows.items()}
        lines = [{"form": "recorded gate", "parameter": None,
                  **evaluate(sub, sub[decision.recorded_gate].astype(bool), decision,
                             a.trial_cpu_pct, a.k)}]
        for form in decision.forms:
            for p in form.parameters:
                lines.append({"form": form.name, "parameter": p, "rule": form.note,
                              **evaluate(sub, form.tries(sub, p), decision,
                                         a.trial_cpu_pct, a.k)})
        best = min(lines, key=lambda line: line["score"])
        report["groups"][group] = {"trials": float(sub["weight"].sum()), "lines": lines,
                                   "best": best}
        print(f"\n{a.decision} gate, {group}: {sub['weight'].sum():.0f} trials "
              f"(score = J lost % + k {a.k} x trial CPU {a.trial_cpu_pct} % x share run)")
        print(f"  {'form':<14}{'param':>10}{'run %':>9}{'J lost %':>10}{'miss %':>9}"
              f"{'score':>9}")
        shown = [lines[0]] + [line for form in decision.forms for line in
                              sorted((l for l in lines[1:] if l["form"] == form.name),
                                     key=lambda l: l["score"])[:a.show]]
        for line in shown:
            mark = "  <- best" if line is best else ""
            param = ("" if line["parameter"] is None else
                     "/".join(f"{v:g}" for v in np.atleast_1d(line["parameter"])))
            print(f"  {line['form']:<14}{param:>10}{line['run_pct']:>9.2f}"
                  f"{line['j_lost_pct']:>10.3f}{line['miss_pct']:>9.1f}{line['score']:>9.3f}{mark}")
    if a.json:
        a.json.write_text(json.dumps(report, indent=1))
    return report


def front_k(codec: str, preset: str) -> float:
    """The rung's front slope k (eval/configs/front_k.json)."""
    entry = json.loads(FRONT_K.read_text())["rungs"].get(codec, {}).get(preset)
    if entry is None:
        raise SystemExit(f"no front slope for {codec}@{preset} in {FRONT_K}; give --k")
    return float(entry["k"])


def main(argv: list[str] | None = None) -> None:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    sub = p.add_subparsers(dest="command", required=True)
    r = sub.add_parser("record", help="code the conditions with the decision priced")
    r.add_argument("--decision", choices=DECISIONS, required=True)
    r.add_argument("--binary", type=lambda s: Path(s).expanduser().resolve(), required=True)
    r.add_argument("--codec", required=True)
    r.add_argument("--preset", type=lambda s: s.split(","), required=True)
    r.add_argument("--layers", type=lambda s: s.split(","), default=["forced", "shipped"])
    r.add_argument("--rung", type=lambda s: [int(v) for v in s.split(",")], required=True)
    r.add_argument("--clips", type=lambda s: s.split(","), help="default: the fast-loop set")
    r.add_argument("--param", action="append", default=[], help="name=value, every encode")
    r.add_argument("--frames", type=int, default=KEY_INTERVAL)
    r.add_argument("--sample", type=float, default=0.1,
                   help="share of the rows whose trial does not pay that are kept")
    r.add_argument("--workers", type=int, default=8)
    r.add_argument("--out", type=Path, required=True)
    f = sub.add_parser("fit", help="weigh the candidate forms on the records")
    f.add_argument("directory", type=Path)
    f.add_argument("--decision", choices=DECISIONS, required=True)
    f.add_argument("--trial-cpu-pct", type=float,
                   help="CPU %% of the encode all the trials cost (measured)")
    f.add_argument("--k", type=float, help="front slope (default: --codec/--preset's)")
    f.add_argument("--codec")
    f.add_argument("--preset")
    f.add_argument("--by", help="size, qp, layer, preset or layers; static: comma-separated "
                   "columns (clip, layer, layers, rung) beside codec and preset")
    f.add_argument("--unit", choices=fit_gate_static.UNITS, default="leaf",
                   help="static: the block the test decides (superblock: the early test; "
                        "records made with --sample 1)")
    f.add_argument("--band", help="static: HI,T,low|ac: also accept within HI bounds where the "
                                  "low frequencies are within T dead zones")
    f.add_argument("--offer", choices=fit_gate_static.OFFERS, default="static",
                   help="static: the leaves offered the test (pre-analysis static, default) "
                   "or every covered leaf (the test before the motion search)")
    f.add_argument("--max-loss-pct", type=float, default=0.05,
                   help="static: the fitted bound loses at most this share of the frames' J "
                   "in every clip and layer")
    f.add_argument("--gate", type=float, default=1.0,
                   help="static: the accept gate, in 4x4 bounds per 8x8 cell (1: exact)")
    f.add_argument("--level-ir", help="static: GATE,TEST,FULL instructions per 16x16 unit")
    f.add_argument("--coded-as", action="store_true",
                   help="static: what the full path coded in the accepted area")
    f.add_argument("--frames", action="store_true",
                   help="static: also each frame's quantizer, error, bits and skip share")
    f.add_argument("--all-lines", action="store_true", help="static: every chroma scale")
    f.add_argument("--summary", type=Path, help="static: write the fitted bounds' record")
    f.add_argument("--check", type=Path, help="static: fail unless the replay reproduces it")
    f.add_argument("--select", action="append", default=[],
                   help="KEY=VALUE: only these rows (preset, layers, clip, layer)")
    f.add_argument("--false-weight", type=float, default=4.0,
                   help="scene: a false static block's weight against a missed one")
    f.add_argument("--show", type=int, default=3, help="lines shown per form, best first")
    f.add_argument("--json", type=Path)
    a = p.parse_args(argv)
    if a.command == "record":
        bad = [m for m in a.layers if m not in LAYER_MODES]
        if bad:
            raise SystemExit(f"--layers: no mode {', '.join(bad)} (of {', '.join(LAYER_MODES)})")
        record(a)
    else:
        if a.k is None and a.decision not in ("static", "scene"):
            if not (a.codec and a.preset):
                raise SystemExit("give --k, or --codec and --preset for the rung's front slope")
            a.k = front_k(a.codec, a.preset)
        fit(a)


if __name__ == "__main__":
    main()

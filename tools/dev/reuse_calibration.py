#!/usr/bin/env python3
"""The temporal models' fixed target: what later frames actually did with each 8x8 cell,
beside what the encoder's reuse term and layer propagation knew of it, over the whole graded
dev pool. The tool records it and calibrates any forecast against it.

    python3 tools/dev/reuse_calibration.py record --binary BIN --codec av1 --preset slower \\
        --out DIR [--clip-set FILE] [--clip-dir DIR] [--rung 800] [--frames 150] [--workers N]
    python3 tools/dev/reuse_calibration.py calibrate DIR [--forecast today] [--target h4] [--json OUT]
    python3 tools/dev/reuse_calibration.py fit DIR [--target h4] [--json OUT]
    python3 tools/dev/reuse_calibration.py pack DIR --out DATASET_PART
    python3 tools/dev/reuse_calibration.py forecast DIR [DIR ...] [--clip-set FILE] [--json OUT]

Why (owner, 2026-12-03: "is this something that can be tuned with a large database of
captured statistics offline cheaply rather than our constant random variations?"). The
reuse forecast is otherwise judged only through screens that move with every analysis
change. Realised reuse is measured from the coded stream's own decisions, so it gives the
forecast a target that stays put.

`record` codes each clip once (the benchmark's CBR command at the rung's ladder rate, the
preset's layers) with the label dump's leaf and cell tables (`--label-cells`,
`--label-static-trials`). From that it keeps, per clip:
- `cell_*` on every base (layer 0) frame, the forecast's inputs and the reuse term's state:
  - `cell_propagation[3]`: forecast reuse, the previous base frame's measured reuse, intra
    cost;
  - `cell_reuse[8]`: `ReuseTerm::cell_state`;
  - `cell_still[2]`: still run, zero-vector SAD.
- The ground truth of each of those cells:
  - `realised_period`: how many later cells of the same layer period (until the next base
    frame) carried this cell. A cell carries its reference cell when its block was coded
    inter and survived: a skip, the static skip, or a residual of at most SMALL_BITS bits
    (`static_coded_bits`). The carry is chained through frames, each cell following its
    block's vector (rounded to the cell grid) into its reference.
  - `realised_end`: the same to the end of the record.
  - Both are divided by the number of frames counted, so 1 is a cell every later frame
    copies.
  - `realised_h2/h4/h8/h16`: the same over a fixed number of later frames (a flat stream's
    period is its QP cadence's cycle, which the dump does not name).
  - `refresh`: frames until the co-located cell is next coded with a residual or intra (to
    the record's end if never).
Raw dumps are deleted.

`calibrate` judges a forecast of realised reuse from the inputs. `today` is the encoder's own
forecast (`cell_propagation[0]`); others are named in FORECASTS. It reports a reliability
curve (realised mean per forecast decile), the mean absolute error and the correlation,
pooled, by content class and by reference distance.

`forecast` fits layer propagation's forecast (since 2026-12-03 the moving average of the
carried share the encoder measured over each period, `cell_propagation[1]`, mapped by one line)
on the FIT half of the clip families and reports it on the CHECK half, against the next
period's measured share and the recorded realised reuse. That target is the same carried share,
so a history of it correlates with it partly by construction: the whole-pool A/B decides.
"""

from __future__ import annotations

import argparse
import json
import shutil
import subprocess
import sys
from concurrent.futures import ProcessPoolExecutor, as_completed
from pathlib import Path

import numpy as np

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "eval"))
sys.path.insert(0, str(REPO / "tools" / "bench"))
sys.path.insert(0, str(REPO / "tools" / "dev"))
from nceval import fairness, rate_ladder, tempdirs  # noqa: E402
import fit_gate  # noqa: E402  (write_frames, clip_entries, DEV_CLIPS)
from plan import KEY_INTERVAL  # noqa: E402

#: The cell grid's side (the pre-analysis grid), luma samples.
CELL = 8
#: Vector units per luma sample in the leaf table (quarter samples).
QUARTER = 4
#: A residual this small (bits) still lets the block carry its reference.
SMALL_BITS = 8.0
#: Fixed horizons (frames after the base frame) realised reuse is also counted over: a flat
#: stream's period is its QP cadence's cycle, which the dump does not name.
HORIZONS = (2, 4, 8, 16)
#: `leaf/mode`: intra; inter from the primary reference; the static skip.
MODE_INTRA, MODE_INTER, MODE_STATIC = 0, 1, 4


def table(dump: Path, name: str) -> dict[str, np.ndarray]:
    return {p.stem: np.load(p) for p in (dump / name).glob("*.npy")}


def cell_maps(leaf: dict, frames: np.ndarray, cols: int, rows: int):
    """Per frame and cell: whether its block carried its reference (`survived`), whether it
    was coded with a residual or intra (`coded`), its vector in cells (rounded), and whether it
    predicted from its primary reference at all, residual or not (`used`)."""
    n = frames.size
    survived = np.zeros((n, rows, cols), bool)
    coded = np.ones((n, rows, cols), bool)
    shift = np.zeros((n, rows, cols, 2), np.int16)
    used = np.zeros((n, rows, cols), bool)
    position = {int(f): i for i, f in enumerate(frames)}
    bits = leaf.get("static_coded_bits")
    has_trial = leaf.get("has_static_trial")
    for k in range(leaf["frame"].size):
        i = position.get(int(leaf["frame"][k]))
        if i is None:
            continue
        x0, y0 = int(leaf["x"][k]) // CELL, int(leaf["y"][k]) // CELL
        w = max(1, (1 << int(leaf["log2"][k][0])) // CELL)
        h = max(1, (1 << int(leaf["log2"][k][1])) // CELL)
        mode = int(leaf["mode"][k])
        small = bits is not None and has_trial is not None and bool(has_trial[k]) \
            and np.isfinite(bits[k]) and bits[k] <= SMALL_BITS
        carried = mode != MODE_INTRA and (bool(leaf["skip"][k]) or mode == MODE_STATIC or small)
        sy, sx = slice(y0, min(rows, y0 + h)), slice(x0, min(cols, x0 + w))
        survived[i, sy, sx] = carried
        used[i, sy, sx] = mode in (MODE_INTER, MODE_STATIC)
        coded[i, sy, sx] = not carried
        mv = leaf["mv"][k].astype(np.float64) / (QUARTER * CELL)
        shift[i, sy, sx] = np.rint(mv).astype(np.int16)
    return survived, coded, shift, used


def realised(frame: dict, survived, coded, shift) -> dict[str, np.ndarray]:
    """Per base frame and cell: realised reuse within its period and to the record's end
    (cells carrying it, per frame counted), and frames until its next refresh."""
    n, rows, cols = survived.shape
    layer, key = frame["temporal_layer"], frame["key"].astype(bool)
    distance = frame["reference_distance"].astype(np.int64)
    base = [i for i in range(n) if layer[i] == 0]
    ys, xs = np.mgrid[0:rows, 0:cols]
    out = {"base": [], "period": [], "end": [], "refresh": [],
           **{f"h{h}": [] for h in HORIZONS}}
    for b in base:
        origin = {b: (ys * cols + xs).astype(np.int64)}
        period_count = np.zeros(rows * cols)
        end_count = np.zeros(rows * cols)
        horizon_count = {h: np.zeros(rows * cols) for h in HORIZONS}
        next_base = next((i for i in base if i > b), n)
        for f in range(b + 1, n):
            reference = f - int(distance[f])
            if key[f] or reference not in origin:
                origin[f] = np.full((rows, cols), -1, np.int64)
                continue
            ty = np.clip(ys + shift[f, :, :, 1], 0, rows - 1)
            tx = np.clip(xs + shift[f, :, :, 0], 0, cols - 1)
            carried = np.where(survived[f], origin[reference][ty, tx], -1)
            origin[f] = carried
            hits = np.bincount(carried[carried >= 0], minlength=rows * cols)
            end_count += hits
            if f < next_base:
                period_count += hits
            for h in HORIZONS:
                if f - b <= h:
                    horizon_count[h] += hits
        in_period = max(1, next_base - b - 1)
        to_end = max(1, n - b - 1)
        later = coded[b + 1:].reshape(-1, rows * cols)
        first = (np.where(later.any(axis=0), later.argmax(axis=0) + 1, n - b) if later.size
                 else np.zeros(rows * cols, np.int64))
        out["base"].append(b)
        out["period"].append((period_count / in_period).astype(np.float16))
        out["end"].append((end_count / to_end).astype(np.float16))
        out["refresh"].append(first.astype(np.int16))
        for h in HORIZONS:
            out[f"h{h}"].append((horizon_count[h] / max(1, min(h, n - b - 1))).astype(np.float16))
    return {k: np.asarray(v) for k, v in out.items()}


def record_one(a, clip: dict, scratch: Path) -> str:
    name = clip["name"]
    target = a.out / f"{name}.npz"
    if target.exists():
        return f"{name}: kept"
    work = scratch / name
    work.mkdir()
    frames = min(a.frames, clip.get("frames_available") or a.frames)
    w, h = clip["width"], clip["height"]
    yuv = work / "clip.yuv"
    try:
        fit_gate.write_frames(a.clip_dir / f"{name}.yuv.zst", yuv, w * h * 3 // 2 * frames)
        num, den = rate_ladder.frame_rate(clip["fps"])
        argv = fairness.command(f"nanocodec-{a.codec}@{a.preset}", "cbr", {
            "BIN": str(a.binary.parent), "INPUT": str(yuv), "OUTPUT": str(work / "out.bin"),
            "W": w, "H": h, "FPS_NUM": num, "FPS_DEN": den, "N": frames,
            "KEYINT": KEY_INTERVAL,
            "KBPS": rate_ladder.scaled_kbps(a.rung, w, h, clip["fps"]), "CFG": ""})
        argv[0] = str(a.binary)
        for p in a.param:
            argv += ["--param", p]
        dump = work / "dump"
        argv += ["--label-dump", str(dump), "--label-tables", "frame,leaf,cell",
                 "--label-cells", "--label-static-trials"]
        done = subprocess.run(argv, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
        if done.returncode:
            return f"{name}: FAILED: {done.stderr[-300:]}"
        frame, leaf, cell = table(dump, "frame"), table(dump, "leaf"), table(dump, "cell")
        cols, rows = -(-w // CELL), -(-h // CELL)
        order = np.argsort(frame["index"])
        frame = {k: v[order] for k, v in frame.items()}
        survived, coded, shift, used = cell_maps(leaf, frame["index"], cols, rows)
        truth = realised(frame, survived, coded, shift)
        # The same chained count with every primary-reference inter block carrying (what
        # later frames predicted from, residual or not).
        use = realised(frame, used, coded, shift)
        keep = np.isin(cell["frame"], frame["index"][truth["base"]])
        np.savez_compressed(
            target, clip=name, content_class=clip.get("content_class", ""), width=w, height=h,
            codec=a.codec, preset=a.preset, rung=a.rung, params=" ".join(a.param),
            **{f"frame_{k}": v for k, v in frame.items()},
            cell_frame=cell["frame"][keep], cell_x=cell["x"][keep], cell_y=cell["y"][keep],
            cell_reuse=cell["reuse"][keep].astype(np.float16),
            cell_propagation=cell["propagation"][keep].astype(np.float16),
            cell_still=cell["still"][keep].astype(np.float16),
            base_frames=frame["index"][truth["base"]], realised_period=truth["period"],
            realised_end=truth["end"], refresh=truth["refresh"],
            **{f"realised_h{h}": truth[f"h{h}"] for h in HORIZONS},
            **{f"realised_use_h{h}": use[f"h{h}"] for h in HORIZONS})
        return f"{name}: {len(truth['base'])} base frames"
    finally:
        shutil.rmtree(work, ignore_errors=True)


def record_named(a, clip: dict, scratch: Path) -> str:
    return record_one(a, clip, scratch)


def record(a) -> None:
    a.out.mkdir(parents=True, exist_ok=True)
    clips = json.loads(a.clip_set.read_text())["clips"] if a.clip_set \
        else fit_gate.clip_entries(None)
    print(f"plan: {len(clips)} encodes, {a.workers} at once", flush=True)
    with tempdirs.temp_dir("reuse-calibration") as scratch:
        with ProcessPoolExecutor(a.workers) as pool:
            for future in as_completed([pool.submit(record_named, a, c, Path(scratch))
                                        for c in clips]):
                print(future.result(), flush=True)


# --- calibrate ------------------------------------------------------------------------------

#: Forecasts of realised reuse from the recorded inputs: name -> f(record, base index).
FORECASTS = {
    "today": lambda rec, i: base_cells(rec, i, "cell_propagation")[:, 0],
}


def base_cells(rec: dict, i: int, key: str) -> np.ndarray:
    """`key` of the cells of base frame `i` (row order of the cell grid)."""
    at = rec["cell_frame"] == rec["base_frames"][i]
    return rec[key][at].astype(np.float32)


def new_forecast(rec: dict, i: int) -> bool:
    """Whether base frame `i` computed a forecast of its own (on a flat stream the label
    repeats the last base frame's forecast on the frames between)."""
    now = base_cells(rec, i, "cell_propagation")[:, 0]
    if not np.isfinite(now).any():
        return False
    if i == 0:
        return True
    before = base_cells(rec, i - 1, "cell_propagation")[:, 0]
    return before.shape != now.shape or not np.array_equal(before, now, equal_nan=True)


def calibrate(a) -> dict:
    forecast = FORECASTS[a.forecast]
    pairs = {"pooled": ([], [])}
    for path in sorted(a.directory.glob("*.npz")):
        rec = dict(np.load(path, allow_pickle=True))
        distance = dict(zip(rec["frame_index"].tolist(), rec["frame_reference_distance"].tolist()))
        for i in range(len(rec["base_frames"])):
            if not new_forecast(rec, i):
                continue
            guess = forecast(rec, i)
            truth = rec[f"realised_{a.target}"][i].astype(np.float32)
            if guess.size != truth.size:
                continue
            ok = np.isfinite(guess)
            for group in ("pooled", f"class {rec['content_class']}",
                          f"distance {distance.get(int(rec['base_frames'][i]), 0)}"):
                pairs.setdefault(group, ([], []))
                pairs[group][0].append(guess[ok])
                pairs[group][1].append(truth[ok])
    out = {}
    for group, (guesses, truths) in sorted(pairs.items()):
        if not guesses:
            continue
        g, t = np.concatenate(guesses), np.concatenate(truths)
        if g.size < 10:
            continue
        edges = np.unique(np.quantile(g, np.linspace(0, 1, 11)))
        index = np.clip(np.searchsorted(edges, g, side="right") - 1, 0, max(len(edges) - 2, 0))
        curve = [(float(g[index == b].mean()), float(t[index == b].mean()), int((index == b).sum()))
                 for b in range(max(len(edges) - 1, 1)) if (index == b).any()]
        line = {"cells": int(g.size), "mae": float(np.abs(g - t).mean()),
                "bias": float((g - t).mean()),
                "r": float(np.corrcoef(g, t)[0, 1]) if g.std() > 0 and t.std() > 0 else float("nan"),
                "reliability": curve}
        out[group] = line
        print(f"{group:24} {line['cells']:9} cells  MAE {line['mae']:.3f}  bias {line['bias']:+.3f}"
              f"  r {line['r']:+.2f}  curve " + " ".join(f"{p:.2f}->{q:.2f}" for p, q, _ in curve))
    if a.json:
        a.json.write_text(json.dumps(out, indent=1))
    return out


#: `fit`'s cells sampled per base frame, and the sample's seed.
FIT_CELLS = 1500
FIT_SEED = 20261203
#: `fit`'s features of a base frame's cells (from the recorded inputs).
FEATURES = ("forecast", "measured", "log intra", "still run", "zero SAD per intra",
            "reuse error", "reuse flags known", "reuse refined")


def features(rec: dict, i: int) -> np.ndarray:
    """[cells, FEATURES] of base frame `i`."""
    prop = base_cells(rec, i, "cell_propagation")
    reuse = base_cells(rec, i, "cell_reuse")
    still = base_cells(rec, i, "cell_still")
    intra = np.maximum(np.nan_to_num(prop[:, 2], nan=1.0), 1.0)
    flags = np.nan_to_num(reuse[:, 6]).astype(np.int64)
    error = np.nan_to_num(reuse[:, 0], nan=0.0, posinf=0.0)
    columns = [np.nan_to_num(prop[:, 0]), np.nan_to_num(prop[:, 1]), np.log1p(intra),
               np.minimum(np.nan_to_num(still[:, 0]), 64) / 64,
               np.minimum(np.nan_to_num(still[:, 1]) / intra, 4.0),
               np.log1p(np.minimum(error, 1e4)), (flags & 1) > 0, (flags & 4) > 0]
    return np.stack([np.asarray(c, np.float64) for c in columns], axis=1)


def fit(a) -> dict:
    """The best simple (linear) forecast of realised reuse from the recorded inputs, fitted
    on half the clips and judged on the other half against today's forecast."""
    halves = {0: ([], [], []), 1: ([], [], [])}
    rng = np.random.default_rng(FIT_SEED)
    for n, path in enumerate(sorted(a.directory.glob("*.npz"))):
        rec = dict(np.load(path, allow_pickle=True))
        for i in range(len(rec["base_frames"])):
            if not new_forecast(rec, i):
                continue
            x = features(rec, i)
            y = rec[f"realised_{a.target}"][i].astype(np.float64)
            if x.shape[0] != y.size:
                continue
            # A seeded sample of each frame's cells: the pool's 49 M cells at once took over
            # 8 GB; FIT_CELLS a frame keeps every clip and frame in the fit.
            pick = rng.choice(y.size, min(FIT_CELLS, y.size), replace=False)
            x, y = x[pick], y[pick]
            halves[n % 2][0].append(x)
            halves[n % 2][1].append(y)
            halves[n % 2][2].append(x[:, 0])
    if not halves[0][0] or not halves[1][0]:
        raise SystemExit("no base frame with a forecast in these records")
    train_x, train_y = np.concatenate(halves[0][0]), np.concatenate(halves[0][1])
    test_x, test_y = np.concatenate(halves[1][0]), np.concatenate(halves[1][1])
    design = lambda x: np.column_stack([np.ones(len(x)), x])
    coef, *_ = np.linalg.lstsq(design(train_x), train_y, rcond=None)
    fitted = np.clip(design(test_x) @ coef, 0, None)
    today = test_x[:, 0]
    judge = lambda g: {"mae": float(np.abs(g - test_y).mean()),
                       "r": float(np.corrcoef(g, test_y)[0, 1])}
    out = {"target": a.target, "train_cells": int(train_y.size), "test_cells": int(test_y.size),
           "today": judge(today), "fitted": judge(fitted),
           "coefficients": dict(zip(("bias", *FEATURES), map(float, coef)))}
    print(f"held-out half ({out['test_cells']} cells), target realised {a.target}: today r "
          f"{out['today']['r']:+.2f} MAE {out['today']['mae']:.3f}; fitted r "
          f"{out['fitted']['r']:+.2f} MAE {out['fitted']['mae']:.3f}")
    print("  " + ", ".join(f"{k} {v:+.3f}" for k, v in out["coefficients"].items()))
    if a.json:
        a.json.write_text(json.dumps(out, indent=1))
    return out


# --- forecast: the encoder's measured carried share -----------------------------------------

#: Moving-average weights of the measured history tried (`layers.propagation_memory`).
MEMORIES = (0.0, 0.25, 0.5, 0.75)
#: Targets the forecast is reported against: `next` is the encoder's own measure of the base
#: frame's period (its measured share at the next base frame); `hN` the recorded realised reuse.
FORECAST_TARGETS = ("next", "h2", "h4", "h8", "use_h4", "use_h8")
#: Content classes also reported apart (the moving ones, where the carry definition matters).
FORECAST_CLASSES = ("drone", "crowd", "pan")
#: The split's seed (`nceval.refit.half_of`).
SPLIT_SEED = "prop-forecast-2026-12-03"


def history_pairs(rec: dict, memory: float, target: str):
    """(history, truth) per cell of each base frame that has both: history the moving average
    of the encoder's measured shares (`cell_propagation[1]`) up to that base frame, restarted
    at a key; truth `target` for that base frame's period."""
    bases = rec["base_frames"].astype(np.int64)
    keys = set(rec["frame_index"][rec["frame_key"].astype(bool)].tolist())
    history = None
    for i, b in enumerate(bases):
        before = int(bases[i - 1]) if i else -1
        if any(before < k <= b for k in keys) or i == 0:
            history = None
        # A share above 1 (several later cells carry one base cell) counts as fully carried,
        # as the encoder clamps it (`layer_propagation.rs` `measure`).
        measured = np.minimum(base_cells(rec, i, "cell_propagation")[:, 1], 1.0)
        if not np.isfinite(measured).all():
            history = None
            continue
        history = measured if history is None or history.shape != measured.shape \
            else memory * history + (1 - memory) * measured
        if target == "next":
            if i + 1 >= len(bases) or any(b < k <= bases[i + 1] for k in keys):
                continue
            truth = np.minimum(base_cells(rec, i + 1, "cell_propagation")[:, 1], 1.0)
        else:
            truth = rec[f"realised_{target}"][i].astype(np.float32)
        if truth.shape == history.shape and np.isfinite(truth).all():
            yield history.copy(), truth


def forecast(a) -> dict:
    """Fit the forecast's line (`layer_propagation.rs` FORECAST_INTERCEPT, FORECAST_SLOPE) and
    the history's memory on the FIT half of the clip families (every set given, pooled) against
    `next`, and report it on the CHECK half per set and target."""
    sys.path.insert(0, str(REPO / "eval"))
    from nceval.refit import FIT, half_of  # noqa: E402
    families = {c["name"]: c.get("family", c["name"]) for c in fit_gate.clip_entries(None)}
    if a.clip_set:
        families.update({c["name"]: c["family"] for c in json.loads(a.clip_set.read_text())["clips"]})
    records = {d: [dict(np.load(p, allow_pickle=True)) for p in sorted(d.glob("*.npz"))]
               for d in a.directories}
    halves = lambda rec: half_of(families.get(str(rec["clip"]), str(rec["clip"])), SPLIT_SEED)
    best = None
    for memory in MEMORIES:
        xs, ys = [], []
        for recs in records.values():
            for rec in recs:
                if halves(rec) == FIT:
                    for x, y in history_pairs(rec, memory, "next"):
                        xs.append(x); ys.append(y)
        x, y = np.concatenate(xs), np.concatenate(ys)
        slope, intercept = np.polyfit(x, y, 1)
        mae = float(np.abs(np.clip(intercept + slope * x, 0, 1) - y).mean())
        print(f"FIT memory {memory:.2f}: {x.size} cells, line {intercept:+.3f} + {slope:.3f} x, "
              f"MAE {mae:.3f}, r {np.corrcoef(x, y)[0, 1]:+.3f}")
        if best is None or mae < best["mae"]:
            best = {"memory": memory, "intercept": float(intercept), "slope": float(slope),
                    "mae": mae}
    out = {"fit": best, "check": {}}
    print(f"chosen: memory {best['memory']}, forecast = {best['intercept']:+.4f} + "
          f"{best['slope']:.4f} x history")
    for directory, recs in records.items():
        for group in ("all", *FORECAST_CLASSES):
            for target in FORECAST_TARGETS:
                xs, ys = [], []
                for rec in recs:
                    if target != "next" and f"realised_{target}" not in rec:
                        continue
                    if group != "all" and str(rec["content_class"]) != group:
                        continue
                    if halves(rec) != FIT:
                        for x, y in history_pairs(rec, best["memory"], target):
                            xs.append(x); ys.append(np.minimum(y, 1.0))
                if not xs:
                    continue
                x, y = np.concatenate(xs), np.concatenate(ys)
                g = np.clip(best["intercept"] + best["slope"] * x, 0, 1)
                line = {"cells": int(x.size), "r": float(np.corrcoef(g, y)[0, 1]),
                        "mae": float(np.abs(g - y).mean()), "bias": float((g - y).mean()),
                        "unreused": float((1 - g).mean())}
                out["check"][f"{directory.name} {group} {target}"] = line
                print(f"CHECK {directory.name:16} {group:6} {target:6} {line['cells']:9} cells  "
                      f"r {line['r']:+.3f}  MAE {line['mae']:.3f}  bias {line['bias']:+.3f}  "
                      f"mean 1-f {line['unreused']:.3f}")
    if a.json:
        a.json.write_text(json.dumps(out, indent=1))
    return out


#: `pack`: a set without a forecast keeps every Nth base frame's cells.
PACK_STEP = 4


def pack(a) -> None:
    """The long-term dataset's form of `record`'s files: only the base frames whose forecast
    is new (a set without one: every PACK_STEP-th), at the same types, zstd-free npz
    compression (`savez_compressed`); the recorded files are then removed by the caller."""
    a.out.mkdir(parents=True, exist_ok=True)
    for path in sorted(a.directory.glob("*.npz")):
        rec = dict(np.load(path, allow_pickle=True))
        bases = range(len(rec["base_frames"]))
        forecast = [i for i in bases if new_forecast(rec, i)]
        keep = forecast or [i for i in bases if i % PACK_STEP == 0]
        frames = rec["base_frames"][keep]
        cells = np.isin(rec["cell_frame"], frames)
        out = {k: v for k, v in rec.items()
               if not k.startswith(("cell_", "realised_", "refresh", "base_frames"))}
        out.update({k: v[cells] for k, v in rec.items() if k.startswith("cell_")})
        out.update({k: v[keep] for k, v in rec.items()
                    if k.startswith(("realised_", "refresh"))})
        out["base_frames"] = frames
        np.savez_compressed(a.out / path.name, **out)
    print(f"{a.out}: {sum(p.stat().st_size for p in a.out.glob('*.npz')) / 1e9:.2f} GB")


def main(argv: list[str] | None = None) -> None:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    sub = p.add_subparsers(dest="command", required=True)
    r = sub.add_parser("record", help="code the clips with the cell table; keep base frames")
    r.add_argument("--binary", type=lambda s: Path(s).expanduser().resolve(), required=True)
    r.add_argument("--codec", required=True)
    r.add_argument("--preset", required=True)
    r.add_argument("--clip-set", type=Path, help="the clips' entries (the build box has no pool)")
    r.add_argument("--clip-dir", type=Path, default=fit_gate.DEV_CLIPS)
    r.add_argument("--param", action="append", default=[], help="name=value, every encode")
    r.add_argument("--rung", type=int, default=800)
    r.add_argument("--frames", type=int, default=150)
    r.add_argument("--workers", type=int, default=8)
    r.add_argument("--out", type=Path, required=True)
    c = sub.add_parser("calibrate", help="judge a forecast against realised reuse")
    c.add_argument("directory", type=Path)
    c.add_argument("--forecast", choices=sorted(FORECASTS), default="today")
    c.add_argument("--target", default="period",
                   help="the realised reuse judged against: period, end, h2, h4, h8 or h16")
    c.add_argument("--json", type=Path)
    f = sub.add_parser("fit", help="the best linear forecast, fitted on half the clips")
    f.add_argument("directory", type=Path)
    f.add_argument("--target", default="h4")
    f.add_argument("--json", type=Path)
    k = sub.add_parser("pack", help="the dataset's form: new-forecast base frames only")
    k.add_argument("directory", type=Path)
    k.add_argument("--out", type=Path, required=True)
    o = sub.add_parser("forecast", help="fit and check the measured-share forecast")
    o.add_argument("directories", type=Path, nargs="+")
    o.add_argument("--clip-set", type=Path, help="clip entries with their families")
    o.add_argument("--json", type=Path)
    a = p.parse_args(argv)
    {"record": record, "calibrate": calibrate, "fit": fit, "pack": pack,
     "forecast": forecast}[a.command](a)


if __name__ == "__main__":
    main()

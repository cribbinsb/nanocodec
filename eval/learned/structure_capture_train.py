"""Train the learned structure choice (structure_model.rs, structure_model_weights.rs) on the
structure-and-size capture's scored cells, judge it held out, and write its Rust table.

    ~/nanocodec-data/venv-layer-study/bin/python eval/learned/structure_capture_train.py \
        CAPTURE_DIR --out structure_model_weights.rs [--report REPORT.json]

Data (/mldata/nanocodec-datasets/structure-size-capture-20261210, README there): per cell (a source
at one codec and preset, parts A and D) the shipped policy coded at two rungs (the anchor curve), F
(flat at the engine's own depth) and two options sampled from the preset's menu at one of them, each
forced from the first section after the key to the end of the window. An option's label is its
single-point quality against the anchor curve (nceval.bdj.point_quality: % more rate at equal
quality) and its user-instruction change against the anchor at that rung, both minus F's: a
within-cell contrast, so what a cell's content costs every option alike cancels. Null twins (F again
at 1.04x the rate) measure one cell's noise and are not labels.

The four requirements (structure-model review, 2026-12-10):
  1. Option meaning is fixed at labelling and exported unchanged: OPTION_SPECS are the forced
     parameters the capture coded (capture.py MENU), and the table's OPTIONS are written from them.
  2. Within-state contrasts only: each option's trees regress its delta against F on the cells that
     labelled it (the options were drawn at random per cell, so a cell's missing option is missing at
     random given its preset's menu); F's trees are zero. The judge chooses over the full deployed
     menu the preset offers (no option is masked for being unlabelled): where the chosen option was
     not labelled in that cell its value is unknown and is reported as such, never skipped.
  3. Every codec x preset is validated on the source-held-out folds (`validate_strata`); one they
     cannot validate offers the encoder's own flat choice only (`FLAT_ONLY` in the table).
     Before export the fitted table must reproduce its own labels (`reproduce_check`): per stratum
     (static share, codec, dataset kind), the option it picks most must not be one whose mean label
     is worse than F by more than REPRODUCE_TOLERANCE there.
  4. Repeat and held inputs come from natural sources (UCF surveillance, the old pool's long static
     campaigns, calls), no synthetic held set. Cells whose anchor had held-repeat inputs
     (sf_repeat_share > 0) are marked `recode_after_repeat_rule`: a repeat-rule change in progress
     will need them labelled again.

Each decision point of a cell's anchor is a training row carrying the cell's labels, weighted so
every source weighs the same (its cells share 1, a cell's decisions share its part). Folds are whole
source groups, the size model's own (size_model/folds.py).
"""

from __future__ import annotations

import argparse
import csv
import gzip
import json
import math
import sys
from collections import defaultdict
from pathlib import Path

import numpy as np
import pandas as pd
import xgboost as xgb

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE.parent), str(HERE / "size_model"), str(HERE)]
from folds import FOLDS, fold_of  # noqa: E402
from nceval import bdj  # noqa: E402
from nceval.metrics import weighted_yuv  # noqa: E402
from structure_table import option_score, read_table  # noqa: E402
from structure_train import OPTION_SPECS, rust_table  # noqa: E402

NAMES_SOURCE = HERE.parents[1] / "crates/nc-encoder/src/rate_control/default_controller/structure_features.rs"
FRONT_K = HERE.parent / "configs/front_k.json"
#: The deployed menu, in the shipped table's order.
OPTIONS = ["F", "Fd2", "L3", "L3b", "T2", "T2b"]
FLAT_OPTIONS = ["F", "Fd2"]
DEFAULT_K = 0.3486
#: Time change per instruction change of an option against F, per codec, on the benchmark chip (the
#: timing calibration of 2026-12-10: 323 cells, 553 option-vs-F pairs, interleaved repeats; dT = 0.92
#: dI overall [0.91, 0.93], R^2 0.98; ~/nanocodec-data/work/time-vs-instructions-20261210.md). The
#: cost term is k x this x the instruction change. Exported with the table
#: (structure_model_weights.rs TIME_PER_INSTRUCTION, in the `sf_codec_*` order), so it updates
#: without a refit, as k does.
TIME_PER_INSTRUCTION = {"h264": 0.96, "hevc": 0.91, "av1": 0.89, "vp9": 0.90, "av2": 0.90, "vvc": 0.94}
TIME_PER_INSTRUCTION_ANY_CODEC = 0.92
#: The table's codec order: structure_features::NAMES's `sf_codec_*` inputs (`rate.preset_codec`).
CODEC_ORDER = ("h264", "hevc", "av1", "vp9", "av2", "vvc")
#: A label beyond this (%) says only "much worse" or "much better" (structure_train.LABEL_CLIP).
LABEL_CLIP = 15.0
#: A single-point label further than this from F (%) is an anchor-curve failure, not a label.
LABEL_SANE = 100.0
#: Requirement 3: worst mean label (vs F, %) of a stratum's most-picked option, on the score it
#: minimises (quality + k x instructions).
REPRODUCE_TOLERANCE = 1.0
LAYERED = {"L3", "L3b", "T2", "T2b"}
#: A codec x preset whose held-out picks rest on fewer labelled cells than this cannot be validated
#: on the folds (owner order 2026-12-10, "fix the slow end": the history point lost on the strata
#: the table chose on without labels).
STRATUM_MIN_CELLS = 40
#: Codec x preset strata the folds could not validate (`validate_strata`): they offer the encoder's
#: own flat choice only, in the judge and in the exported table (`FLAT_ONLY`). A data-coverage
#: statement, not a per-preset tuning: a stratum leaves it when its labels exist and validate.
FLAT_ONLY: set[str] = set()
#: The conservative margin (coordinator, 2026-12-10: per-source wins and losses the fit did not
#: separate cost the history point whole rungs): a non-F option is chosen only where its predicted
#: score beats F by more than MARGIN_Z x the spread (sd) of its held-out residuals (label minus
#: prediction, on the source-held-out folds) for the codec: one rule for every stratum, the
#: per-option x codec margins exported (`MARGIN`). MARGIN_Z was set on the 2026-12-10 partial
#: capture's trade (`choose_margin` prints it for MARGIN_GRID): Z 0.25 kept 95 % of the held-out
#: gain (-0.54 of -0.57) and halved the picks worse than F by 5 (4.3 % to 2.1 %); on the full
#: capture it keeps 89 % (-0.51 of -0.57) and halves them again (3.7 % to 1.7 %).
MARGIN_GRID = (0.0, 0.25, 0.5, 0.75, 1.0, 1.5)
MARGIN_Z = 0.25
MARGIN = np.zeros((len(OPTIONS), len(CODEC_ORDER)))
#: A worse-than-F realised pick beyond these (score points) counts as a losing cell in the trade report.
LOSS_LINES = (5.0, 10.0)
PARAMS = {"max_depth": 3, "eta": 0.08, "subsample": 0.8, "colsample_bytree": 0.8, "min_child_weight": 20,
          "lambda": 1.0, "objective": "reg:pseudohubererror", "huber_slope": 5.0, "base_score": 0.0,
          "seed": 1, "verbosity": 0, "nthread": 4}
TREES = 120


def front_k() -> dict:
    rungs = json.loads(FRONT_K.read_text())["rungs"]
    return {(c, p): v["k"] for c, ps in rungs.items() for p, v in ps.items() if "k" in v}


def decisions(log: Path, names: list[str]) -> np.ndarray:
    """The decision-time inputs of every decision point of an anchor's rate log (rows whose
    `sf_choice` names a choice), consecutive duplicates once."""
    rows = []
    with gzip.open(log, "rt") as f:
        for r in csv.DictReader(f):
            s = dict(kv.split("=", 1) for kv in r["controller_state"].split(";") if "=" in kv)
            if float(s.get("sf_choice", "-1")) < 0:
                continue
            x = [float(s.get(n, "nan")) for n in names]
            if not rows or x != rows[-1]:
                rows.append(x)
    return np.array(rows, dtype=np.float32).reshape(-1, len(names))


def cells(capture: Path, layers: dict) -> tuple[list[dict], list[float]]:
    """Every scored cell's labels (options minus F) and the null twins' deltas."""
    data = json.loads((capture / "jobs.json").read_text())
    sources = data["sources"]
    last = {}
    for line in open(capture / "scores.jsonl"):
        r = json.loads(line)
        last[r["id"]] = r
    by_cell = defaultdict(list)
    for r in last.values():
        p = r["pooled"]
        by_cell[(r["source"], r["codec"], r["preset"])].append(
            {"id": r["id"], "kbps": r["kbps"], "psnr_yuv": weighted_yuv(p["psnr_y"], p["psnr_u"], p["psnr_v"]),
             "vmaf_v1": p["vmaf_v1"], "ms_ssim": p["ms_ssim"], "option": r["option"], "rung": r["rung"],
             "instr": r["instructions"], "null": r["id"].endswith("n"),
             # part T2 was coded on the build box, whose VM has no instruction counter: its cost is
             # the encoder's user time there (capture.py box_encode.py), already a time change
             "unit": "time" if r.get("machine") == "box" else "instructions"})
    out, nulls = [], []
    for (src, codec, preset), pts in by_cell.items():
        anchor = [p for p in pts if p["option"] == "shipped"]
        opts = {p["option"]: p for p in pts if p["option"] != "shipped" and not p["null"]}
        if len(anchor) < 2 or "F" not in opts:
            continue
        same = [a for a in anchor if a["rung"] == opts["F"]["rung"]]
        if not same:
            continue
        q = {o: bdj.point_quality(anchor, p) for o, p in opts.items()}
        c = {o: 100.0 * (p["instr"] / same[0]["instr"] - 1.0) for o, p in opts.items()}
        if q["F"] is None or abs(q["F"]) > LABEL_SANE:
            continue
        dq = {o: q[o] - q["F"] for o in opts if q[o] is not None and abs(q[o] - q["F"]) < LABEL_SANE}
        for p in pts:
            if p["null"]:
                qn = bdj.point_quality(anchor, p)
                if qn is not None and abs(qn - q["F"]) < LABEL_SANE:
                    nulls.append(qn - q["F"])
        s = sources[src]
        out.append({"source": src, "codec": codec, "preset": preset, "rung": opts["F"]["rung"],
                    "group": s["group"], "set": s["set"], "kind": s["kind"],
                    "layered": layers[f"{codec}@{preset}"] > 1, "pixels": s["w"] * s["h"],
                    "unit": "time" if any(p["unit"] == "time" for p in pts) else "instructions",
                    "dq": dq, "dc": {o: c[o] - c["F"] for o in dq},
                    # absolute labels (against the anchor), for the model-form study's `abs` form
                    "qa": {o: q[o] for o in dq}, "ca": {o: c[o] for o in dq},
                    "log": capture / "logs" / f"{src}__{codec}__{preset}__shipped__r{opts['F']['rung']}.csv.gz"})
    return out, nulls


def rows(cs: list[dict], names: list[str], k_of: dict) -> pd.DataFrame:
    """One row per decision point per cell, with the cell's labels and weight."""
    per_source = defaultdict(int)
    for c in cs:
        per_source[c["source"]] += 1
    frames = []
    for i, c in enumerate(cs):
        x = decisions(c["log"], names)
        if not len(x):
            continue
        f = pd.DataFrame(x, columns=names)
        f["cell"], f["fold"] = i, fold_of(c["group"])
        f["weight"] = 1.0 / per_source[c["source"]] / len(x)
        f["k"] = k_of.get((c["codec"], c["preset"]), DEFAULT_K)
        # the cost term in time: an instruction change times the codec's time per instruction, a
        # time-costed cell's change as it is
        f["t"] = 1.0 if c["unit"] == "time" else TIME_PER_INSTRUCTION.get(c["codec"], TIME_PER_INSTRUCTION_ANY_CODEC)
        for o in OPTIONS:
            f[f"q:{o}"] = np.clip(c["dq"].get(o, np.nan), -LABEL_CLIP, LABEL_CLIP)
            f[f"c:{o}"] = c["dc"].get(o, np.nan)
            # the score the policy minimises: quality + k x instructions (the rung's front slope)
            f[f"s:{o}"] = f[f"q:{o}"] + f["k"] * f["t"] * f[f"c:{o}"]
        frames.append(f)
        repeat, static = f["sf_repeat_share"].to_numpy(), f["sf_static_share"].to_numpy()
        c["repeat"] = bool(np.any(repeat[~np.isnan(repeat)] > 0))
        c["static"] = float(np.median(static[~np.isnan(static)])) if (~np.isnan(static)).any() else float("nan")
    return pd.concat(frames, ignore_index=True)


def fit(x: np.ndarray, y: np.ndarray, w: np.ndarray) -> xgb.Booster:
    return xgb.train(PARAMS, xgb.DMatrix(x, label=y, weight=w, missing=np.nan), TREES)


def fit_options(d: pd.DataFrame, names: list[str], train: np.ndarray) -> dict:
    """Per non-F option its quality and instruction trees on the training cells that labelled it."""
    models = {}
    x = d[names].to_numpy(np.float32)
    for o in OPTIONS[1:]:
        m = train & d[f"q:{o}"].notna().to_numpy()
        for part in ("q", "c"):
            models[(o, part)] = fit(x[m], d[f"{part}:{o}"].to_numpy()[m], d["weight"].to_numpy()[m])
    return models


class Bag:
    """The exported table: the held-out folds' models averaged (each tree's leaves times 1 / folds),
    so the table is fitted exactly as the folds the judge measured were, and a state's choice does
    not rest on one fit's noise (2026-12-10: a single fit on every cell leaned to Fd2 on the very
    static stratum where every held-out fold did not)."""

    def __init__(self, boosters: list[xgb.Booster]):
        self.boosters = boosters

    def predict(self, matrix: xgb.DMatrix) -> np.ndarray:
        return np.mean([b.predict(matrix) for b in self.boosters], axis=0)

    def get_dump(self, dump_format: str = "json") -> list[str]:
        def scale(node: dict) -> dict:
            if "leaf" in node:
                return {**node, "leaf": node["leaf"] / len(self.boosters)}
            return {**node, "children": [scale(c) for c in node["children"]]}
        return [json.dumps(scale(json.loads(t))) for b in self.boosters for t in b.get_dump(dump_format=dump_format)]


def predict(models: dict, d: pd.DataFrame, names: list[str]) -> np.ndarray:
    """Predicted score (q + k c, lower is better) of every option at every row; F is 0."""
    m = xgb.DMatrix(d[names].to_numpy(np.float32), missing=np.nan)
    out = np.zeros((len(d), len(OPTIONS)))
    for j, o in enumerate(OPTIONS[1:], start=1):
        out[:, j] = (models[(o, "q")].predict(m)
                     + (d["k"] * d["t"]).to_numpy() * models[(o, "c")].predict(m))
    return out


def offered(d: pd.DataFrame, cs: list[dict]) -> np.ndarray:
    """Which options each row's preset offers (a flat-only stream: F and Fd2)."""
    layered = np.array([cs[i]["layered"] for i in d["cell"]])
    mask = np.ones((len(d), len(OPTIONS)), bool)
    mask[~layered, 2:] = False
    flat_only = np.array([f"{cs[i]['codec']}@{cs[i]['preset']}" in FLAT_ONLY for i in d["cell"]])
    mask[flat_only, 1:] = False
    return mask


def judge(d: pd.DataFrame, cs: list[dict], pred: np.ndarray, label: str) -> dict:
    """The policy over the full deployed menu: per row the least predicted score among the options
    the preset offers; its realised label where the cell labelled that option, else unknown."""
    mask = offered(d, cs)
    choice = np.where(mask, pred, np.inf).argmin(axis=1)
    labels = d[[f"s:{o}" for o in OPTIONS]].to_numpy().copy()
    labels[:, 0] = 0.0
    quality = d[[f"q:{o}" for o in OPTIONS]].to_numpy().copy()
    quality[:, 0] = 0.0
    real = labels[np.arange(len(d)), choice]
    real_q = quality[np.arange(len(d)), choice]
    known = ~np.isnan(real)
    w = d["weight"].to_numpy()
    out = {"label": label,
           "chosen_share": {o: float(w[choice == j].sum() / w.sum()) for j, o in enumerate(OPTIONS)},
           "known_share": float(w[known].sum() / w.sum()),
           "policy_vs_F_known": float(np.average(real[known], weights=w[known])) if known.any() else None,
           "policy_quality_vs_F_known": float(np.average(real_q[known], weights=w[known])) if known.any() else None}
    # per option: mean label where labelled vs mean prediction there (calibration, held out)
    out["calibration"] = {o: {"label": float(np.nanmean(labels[:, j])), "pred": float(np.mean(pred[~np.isnan(labels[:, j]), j]))}
                          for j, o in enumerate(OPTIONS) if j and (~np.isnan(labels[:, j])).any()}
    print(f"{label}: chosen " + " ".join(f"{o} {v:.2f}" for o, v in out["chosen_share"].items())
          + f"; known {out['known_share']:.2f}; realised score vs F on known {out['policy_vs_F_known']:+.2f}"
          f" (quality {out['policy_quality_vs_F_known']:+.2f})")
    return out


def strata(d: pd.DataFrame, cs: list[dict]) -> dict[str, np.ndarray]:
    static = np.array([cs[i]["static"] for i in d["cell"]])
    kind = np.array([cs[i]["kind"] if cs[i]["set"] != "dev-A" else f"dev-A/{cs[i]['kind']}" for i in d["cell"]])
    codec = np.array([cs[i]["codec"] for i in d["cell"]])
    preset = np.array([f"{cs[i]['codec']}@{cs[i]['preset']}" for i in d["cell"]])
    out = {}
    for lo, hi in ((-1, 0.3), (0.3, 0.6), (0.6, 0.9), (0.9, 1.01)):
        out[f"static {lo:g}..{hi:g}"] = (static > lo) & (static <= hi)
    for c in np.unique(codec):
        out[f"codec {c}"] = codec == c
    for p in np.unique(preset):
        out[f"preset {p}"] = preset == p
    for k in np.unique(kind):
        out[f"kind {k}"] = kind == k
    return out


def reproduce_check(d: pd.DataFrame, cs: list[dict], pred: np.ndarray, noise: float) -> list[str]:
    """Requirement 3: per stratum (static share, codec, codec x preset, dataset kind), what the
    table's own picks realise against F on the labels, where the pick was labelled in its cell:
    quality (equal-quality bitrate, %), the cost term (k x instruction change; k and the change
    shown) and their sum, plus the share of decisions on a non-F option and the most-picked one.
    The sum, the front score the policy minimises, decides: a stratum fails where its picks realise
    worse than F by more than REPRODUCE_TOLERANCE plus two standard errors of a cell's label noise
    (`noise`, the null twins' sd, over the stratum's cells: a one-cell stratum is not refused on one
    label's noise). (Judged on the picks, not on every cell that
    labelled the most-picked option: a policy that picks T2 only where T2 pays must not fail for the
    cells where it rightly did not; 2026-12-10, the first form of this check refused exactly that.)
    Returns the failures (empty: passed)."""
    mask = offered(d, cs)
    choice = np.where(mask, pred, np.inf).argmin(axis=1)
    w = d["weight"].to_numpy()
    rows = np.arange(len(d))
    lab = {part: d[[f"{part}:{o}" for o in OPTIONS]].to_numpy().copy() for part in ("q", "c", "s")}
    for part in lab:
        lab[part][:, 0] = 0.0
    picked = {part: lab[part][rows, choice] for part in lab}
    known = ~np.isnan(picked["s"])
    fails = []
    print(f"\nreproduce-own-labels check (the picks' realised labels vs F; sum tolerance {REPRODUCE_TOLERANCE}, "
          "every stratum judged, its cell count shown):")
    print(f"  {'stratum':34s} {'cells':>5s} {'non-F':>5s} {'top':>4s} {'known':>5s} {'quality':>8s} {'k':>6s} "
          f"{'instr%':>7s} {'k*t*instr':>8s} {'sum':>7s}")
    groups = strata(d, cs)
    for name, m in groups.items():
        n_cells = len(np.unique(d["cell"].to_numpy()[m]))
        if not m.any():
            continue
        shares = {o: w[m & (choice == j)].sum() / w[m].sum() for j, o in enumerate(OPTIONS)}
        top = max((o for o in OPTIONS if o != "F"), key=shares.get)
        ok = m & known
        avg = lambda v: float(np.average(v[ok], weights=w[ok])) if ok.any() else float("nan")  # noqa: E731
        q, c, total = avg(picked["q"]), avg(picked["c"]), avg(picked["s"])
        k = avg(d["k"].to_numpy())
        verdict = "FAIL" if total > REPRODUCE_TOLERANCE + 2.0 * noise / math.sqrt(max(n_cells, 1)) else "ok"
        print(f"  {name[:34]:34s} {n_cells:5d} {1 - shares['F']:5.2f} {top:>4s} {w[ok].sum() / w[m].sum():5.2f} "
              f"{q:+8.2f} {k:6.3f} {c:+7.1f} {total - q:+8.2f} {total:+7.2f} {verdict}")
        if verdict == "FAIL":
            fails.append(f"{name}: picks realise quality {q:+.2f}, k {k:.3f} x t x instr "
                         f"{c:+.1f} % = {total - q:+.2f}, "
                         f"sum {total:+.2f}")
    print(f"  {len(groups)} strata judged")
    return fails


def residual_spread(d: pd.DataFrame, cs: list[dict], held: np.ndarray) -> np.ndarray:
    """Per option x codec, the weighted sd of the held-out residuals (label minus prediction)."""
    w = d["weight"].to_numpy()
    codec = np.array([cs[i]["codec"] for i in d["cell"]])
    out = np.zeros((len(OPTIONS), len(CODEC_ORDER)))
    for j, o in enumerate(OPTIONS[1:], 1):
        r = d[f"s:{o}"].to_numpy() - held[:, j]
        for ci, c in enumerate(CODEC_ORDER):
            m = (codec == c) & ~np.isnan(r)
            if m.sum() > 1:
                mu = np.average(r[m], weights=w[m])
                out[j, ci] = math.sqrt(np.average((r[m] - mu) ** 2, weights=w[m]))
    return out


def margins_of(d: pd.DataFrame, cs: list[dict], spread: np.ndarray, z: float) -> np.ndarray:
    """Each row's margin per option: z x its codec's residual spread (F: 0)."""
    ci = np.array([CODEC_ORDER.index(cs[i]["codec"]) for i in d["cell"]])
    return z * spread[:, ci].T


def realised(d: pd.DataFrame, cs: list[dict], pred: np.ndarray) -> tuple[np.ndarray, np.ndarray]:
    """Each row's pick (least score among the offered options) and its realised score vs F."""
    choice = np.where(offered(d, cs), pred, np.inf).argmin(axis=1)
    s = d[[f"s:{o}" for o in OPTIONS]].to_numpy().copy()
    s[:, 0] = 0.0
    return choice, s[np.arange(len(d)), choice]


def trade(d: pd.DataFrame, cs: list[dict], pred: np.ndarray, m: np.ndarray | None = None) -> dict:
    """Held-out policy value (mean realised score vs F on known picks) and the weight shares of
    picks worse than F by more than each LOSS_LINES value."""
    choice, real = realised(d, cs, pred)
    w = d["weight"].to_numpy()
    m = np.ones(len(d), bool) if m is None else m
    known = m & ~np.isnan(real)
    if not known.any():
        return {"mean": float("nan"), "non_F": 0.0, **{f">{x:g}": 0.0 for x in LOSS_LINES}}
    out = {"mean": float(np.average(real[known], weights=w[known])),
           "non_F": float(w[m & (choice != 0)].sum() / w[m].sum())}
    for x in LOSS_LINES:
        out[f">{x:g}"] = float(w[known & (real > x)].sum() / w[known].sum())
    return out


def choose_margin(d: pd.DataFrame, cs: list[dict], held: np.ndarray, spread: np.ndarray) -> float:
    """MARGIN_Z, with the trade it buys printed for every grid Z (held-out mean value vs the share
    of losing picks)."""
    rows_ = {z: trade(d, cs, held + margins_of(d, cs, spread, z)) for z in MARGIN_GRID}
    print("\nconservative margin (held out): Z  mean vs F  non-F share  picks worse than +5 / +10")
    for z, t in rows_.items():
        print(f"  {z:4.2f}  {t['mean']:+6.2f}  {t['non_F']:5.2f}  {t['>5']:5.3f} {t['>10']:5.3f}")
    best = min(t["mean"] for t in rows_.values())
    print(f"  Z {MARGIN_Z} keeps {rows_[MARGIN_Z]['mean'] / best:.0%} of the best mean gain {best:+.2f}")
    return MARGIN_Z


def loss_report(d: pd.DataFrame, cs: list[dict], pred: np.ndarray, label: str) -> None:
    """Where the policy's losing picks are, in the fast-end layered strata (H.264 / AV1 veryfast,
    faster): by dataset kind and by picture size, held out."""
    preset = np.array([f"{cs[i]['codec']}@{cs[i]['preset']}" for i in d["cell"]])
    kind = np.array([cs[i]["kind"] for i in d["cell"]])
    px = np.array([cs[i].get("pixels", 0) for i in d["cell"]])
    size = np.where(px >= 0.9 * 1920 * 1080, "1080p+", np.where(px >= 0.9 * 1280 * 720, "720p", "<720p"))
    print(f"\nlosing picks, {label}: stratum  group  cells  mean  non-F  >+5  >+10")
    for st in ("h264@veryfast", "h264@faster", "av1@veryfast", "av1@faster"):
        base = preset == st
        groups = [("all", base)] + [(f"size {v}", base & (size == v)) for v in np.unique(size[base])] + \
            [(f"kind {v}", base & (kind == v)) for v in np.unique(kind[base])]
        for name, m in groups:
            if not m.any():
                continue
            t = trade(d, cs, pred, m)
            n = len(np.unique(d["cell"].to_numpy()[m]))
            print(f"  {st:14s} {name[:28]:28s} {n:4d} {t['mean']:+6.2f} {t['non_F']:5.2f} {t['>5']:5.3f} {t['>10']:5.3f}")


def validate_strata(d: pd.DataFrame, cs: list[dict], held: np.ndarray) -> set[str]:
    """The codec x preset strata the source-held-out folds cannot validate: fewer than
    STRATUM_MIN_CELLS labelled cells, fewer than half the held-out picks labelled in their cell, or
    held-out picks that realise no gain against F (score sum >= 0). Judged on the folds only (never
    on the benchmark's clips)."""
    choice = np.where(offered(d, cs), held, np.inf).argmin(axis=1)
    w, rows_ = d["weight"].to_numpy(), np.arange(len(d))
    s = d[[f"s:{o}" for o in OPTIONS]].to_numpy().copy()
    s[:, 0] = 0.0
    picked = s[rows_, choice]
    known = ~np.isnan(picked)
    preset = np.array([f"{cs[i]['codec']}@{cs[i]['preset']}" for i in d["cell"]])
    out = set()
    print(f"\nstrata validation (held out; flat only where cells < {STRATUM_MIN_CELLS}, known < 0.5 or sum >= 0):")
    for codec, ladder in LADDER.items():
        for p in ladder:
            m = preset == f"{codec}@{p}"
            cells_m = np.unique(d["cell"].to_numpy()[m])
            n = len(cells_m)
            timed = sum(cs[i]["unit"] == "time" for i in cells_m)
            ok = m & known
            share = float(w[ok].sum() / w[m].sum()) if m.any() else 0.0
            total = float(np.average(picked[ok], weights=w[ok])) if ok.any() else float("nan")
            non_f = float(w[m & (choice != 0)].sum() / w[m].sum()) if m.any() else 0.0
            flat = n < STRATUM_MIN_CELLS or share < 0.5 or not total < 0.0
            if flat:
                out.add(f"{codec}@{p}")
            print(f"  {codec:5s} {p:9s} cells {n:4d} (time-costed {timed:3d}) non-F {non_f:4.2f} known {share:4.2f} "
                  f"picks vs F {total:+6.2f} {'FLAT ONLY' if flat else 'choice'}")
    return out


LADDER = {"h264": ["veryfast", "faster", "fast", "medium", "slow", "slower"],
          "hevc": ["faster", "fast", "medium", "slow", "slower", "veryslow"],
          "vvc": ["faster", "fast", "medium", "slow", "slower", "veryslow"],
          "av1": ["veryfast", "faster", "fast", "medium", "slow", "slower"],
          "vp9": ["veryfast", "faster", "fast", "medium", "slow", "slower"],
          "av2": ["faster", "fast", "medium", "slow", "slower"]}


def ladder_table(d: pd.DataFrame, cs: list[dict], pred: np.ndarray) -> list[dict]:
    """The owner's expectation, reported (not forced): per codec x preset along the speed ladder,
    the preset's k, whether its menu offers layers, the held-out policy's share of decisions on a
    layered option, and the layered picks' mean quality, k x instructions and sum against F (on the
    picks whose cell labelled that option). A drop in the layered share towards the fast end is
    flagged with what explains it: no layers on the menu, the labels (layered options' mean score
    against F there), or k."""
    mask = offered(d, cs)
    choice = np.where(mask, pred, np.inf).argmin(axis=1)
    w = d["weight"].to_numpy()
    preset = np.array([f"{cs[i]['codec']}@{cs[i]['preset']}" for i in d["cell"]])
    k_of, out = front_k(), []
    print("\nlayered share along the ladder (held out): codec preset k menu cells share | layered picks vs F: "
          "quality, k*instr, sum | all labelled layered options vs F: mean sum")
    for codec, ladder in LADDER.items():
        prev = None
        for p in ladder:
            m = preset == f"{codec}@{p}"
            if not m.any():
                continue
            layered_pick = m & np.isin(choice, [OPTIONS.index(o) for o in LAYERED])
            share = float(w[layered_pick].sum() / w[m].sum())
            menu = bool(mask[m][0, 2:].any())
            qs, cs_, ss = [], [], []
            for j, o in enumerate(OPTIONS):
                if o in LAYERED:
                    sel = layered_pick & (choice == j) & ~np.isnan(d[f"q:{o}"].to_numpy())
                    qs += list(d[f"q:{o}"].to_numpy()[sel])
                    cs_ += list((d["k"] * d["t"] * d[f"c:{o}"]).to_numpy()[sel])
                    ss += list(d[f"s:{o}"].to_numpy()[sel])
            labelled = [v for o in LAYERED for v in d[f"s:{o}"].to_numpy()[m] if not np.isnan(v)]
            row = {"codec": codec, "preset": p, "k": k_of.get((codec, p), DEFAULT_K), "menu_layers": menu,
                   "cells": int(len(np.unique(d["cell"].to_numpy()[m]))), "layered_share": share,
                   "pick_quality": float(np.mean(qs)) if qs else None, "pick_cost": float(np.mean(cs_)) if cs_ else None,
                   "pick_sum": float(np.mean(ss)) if ss else None,
                   "layered_label_sum": float(np.mean(labelled)) if labelled else None}
            note = ""
            if prev is not None and share > prev["layered_share"] + 0.02:
                why = ("menu: no layers at the faster rung" if not prev["menu_layers"]
                       else "labels: layered options score worse vs F at the faster rung"
                       if (prev["layered_label_sum"] or 0) > (row["layered_label_sum"] or 0) else "k")
                note = f"NOT MONOTONE vs {prev['preset']} ({why})"
            row["note"] = note
            f = lambda v: "     -" if v is None else f"{v:+6.2f}"  # noqa: E731
            print(f"  {codec:5s} {p:9s} k {row['k']:.3f} {'layers' if menu else 'flat  '} {row['cells']:4d} "
                  f"{share:5.2f} | {f(row['pick_quality'])} {f(row['pick_cost'])} {f(row['pick_sum'])} | "
                  f"{f(row['layered_label_sum'])} {note}")
            out.append(row)
            prev = row
    return out


RUNGS = ("veryfast", "faster", "fast", "medium", "slow", "slower", "veryslow")


def flat_only_rs() -> str:
    pairs = sorted((CODEC_ORDER.index(c), RUNGS.index(p)) for c, p in (s.split("@") for s in FLAT_ONLY))
    return ", ".join(f"({c}, {r})" for c, r in pairs)


def shipped_scores(d: pd.DataFrame, cs: list[dict], names: list[str]) -> np.ndarray:
    """The shipped table's scores at each row, as structure_model.rs computes them: quality + k x
    the codec's time per instruction x cost (its trees read by structure_table.read_table; its
    margins and flat-only list, if any, are not applied)."""
    trees = read_table(NAMES_SOURCE.parent / "structure_model_weights.rs")[:len(OPTIONS)]
    X = d[names].to_numpy(np.float64)
    weight = d["k"].to_numpy() * np.array(
        [TIME_PER_INSTRUCTION.get(cs[i]["codec"], TIME_PER_INSTRUCTION_ANY_CODEC) for i in d["cell"]])
    out = np.zeros((len(d), len(OPTIONS)))
    for i, x in enumerate(X):
        for j, option in enumerate(trees):
            out[i, j] = option_score(option, x, weight[i])
    return out


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("capture", type=Path)
    ap.add_argument("--out", type=Path, required=True)
    ap.add_argument("--report", type=Path)
    ap.add_argument("--single", action="store_true",
                    help="export one fit on every cell instead of the folds' average (a fifth of the table)")
    ap.add_argument("--min-child", type=float, help="xgboost min_child_weight (default PARAMS')")
    ap.add_argument("--layers", type=Path, default=Path.home() / "nanocodec-data/scratch/size-model-refit/layers_offered.json")
    a = ap.parse_args()
    if a.min_child is not None:
        PARAMS["min_child_weight"] = a.min_child
    names = __import__("re").findall(r'"(sf_[a-z0-9_]+)"', NAMES_SOURCE.read_text())
    cs, nulls = cells(a.capture, json.loads(a.layers.read_text()))
    d = rows(cs, names, front_k())
    print(f"{len(cs)} cells, {len({c['source'] for c in cs})} sources, {len(d)} decision rows; "
          f"null twins n={len(nulls)} sd {np.std(nulls):.2f}; cells to re-code after the repeat rule: "
          f"{sum(c.get('repeat', False) for c in cs)}")
    fold = d["fold"].to_numpy()
    held = np.zeros((len(d), len(OPTIONS)))
    fold_models = []
    for k in range(FOLDS):
        models = fit_options(d, names, fold != k)
        held[fold == k] = predict(models, d[fold == k], names)
        fold_models.append(models)
    report = {"held_out_unmasked": judge(d, cs, held, "refit, held out, every stratum choosing")}
    loss_report(d, cs, held, "no margin")
    spread = residual_spread(d, cs, held)
    z = choose_margin(d, cs, held, spread)
    MARGIN[:] = z * spread
    report["margin_z"], report["margin"] = z, MARGIN.round(3).tolist()
    held = held + margins_of(d, cs, spread, z)
    loss_report(d, cs, held, f"margin Z {z}")
    FLAT_ONLY.update(validate_strata(d, cs, held))
    report["flat_only"] = sorted(FLAT_ONLY)
    report |= {"held_out": judge(d, cs, held, "refit, held out"),
              "shipped": judge(d, cs, shipped_scores(d, cs, names), "shipped table"),
              "always_F": judge(d, cs, np.where(np.arange(len(OPTIONS)) == 0, -1.0, 0.0) * np.ones((len(d), 1)), "always F")}
    fails = reproduce_check(d, cs, held, float(np.std(nulls)))
    report["ladder"] = ladder_table(d, cs, held)
    if a.single:
        # one fit on every cell (the table one fold's size), judged by the same check below
        final = {key: Bag([m]) for key, m in fit_options(d, names, np.ones(len(d), bool)).items()}
    else:
        final = {key: Bag([m[key] for m in fold_models]) for key in fold_models[0]}
    fails_in = reproduce_check(d, cs, predict(final, d, names) + margins_of(d, cs, spread, z), float(np.std(nulls)))
    report["reproduce_fail_held_out"], report["reproduce_fail_final"] = fails, fails_in
    report["recode_after_repeat_rule"] = sorted({f"{c['source']}|{c['codec']}|{c['preset']}" for c in cs if c.get("repeat")})
    if a.report:
        a.report.write_text(json.dumps(report, indent=1) + "\n")
    if fails_in:
        raise SystemExit(f"refused: the fitted table does not reproduce its own labels: {fails_in}")
    zero = Bag([xgb.train({**PARAMS, "eta": 0.0}, xgb.DMatrix(np.zeros((2, len(names)), np.float32), label=[0, 0]), 1)])
    final[("F", "q")], final[("F", "c")] = zero, zero
    table = rust_table([final], OPTIONS, names, OPTION_SPECS)
    table += ("\n/// Time change per instruction change of an option against F on the benchmark chip, per codec in\n"
              "/// the `sf_codec_*` inputs' order (the cost term is k x this x the instruction trees' change;\n"
              "/// `structure_capture_train.py`), and the all-codec figure for a stream that names none.\n"
              f"pub(super) const TIME_PER_INSTRUCTION: [f32; {len(CODEC_ORDER)}] = "
              f"[{', '.join(str(TIME_PER_INSTRUCTION[c]) for c in CODEC_ORDER)}];\n"
              f"pub(super) const TIME_PER_INSTRUCTION_ANY_CODEC: f32 = {TIME_PER_INSTRUCTION_ANY_CODEC};\n"
              "\n/// Codec (the `sf_codec_*` order) x rung (`rate.preset_speed`) strata the labels could not\n"
              "/// validate on source-held-out folds: there the encoder's own flat choice only, unless\n"
              "/// `rate.structure_model_options` says otherwise (a data-coverage statement: a stratum\n"
              "/// leaves the list when its labels exist; `structure_capture_train.py validate_strata`).\n"
              f"pub(super) const FLAT_ONLY: &[(u8, u8)] = &[{flat_only_rs()}];\n"
              "\n/// Per option x codec (the `sf_codec_*` order), the score margin a non-F option must beat F by\n"
              f"/// (Z {report['margin_z']} x the sd of its source-held-out residuals; `choose_margin`).\n"
              f"pub(super) const MARGIN: [[f32; {len(CODEC_ORDER)}]; {len(OPTIONS)}] = [\n"
              + "".join("    [" + ", ".join(f"{v:.3f}" for v in row) + "],\n" for row in MARGIN) + "];\n")
    a.out.write_text(table)
    print("wrote", a.out)


if __name__ == "__main__":
    main()

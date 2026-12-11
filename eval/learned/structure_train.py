"""Train the learned structure choice (crates/nc-encoder/src/rate_control/default_controller/
structure_model.rs, docs/handoff/structure-model.md) and write its Rust table.

    python eval/learned/structure_train.py --labels L1.csv L2.csv ... --features F.csv \
        --out structure_model_weights.rs [--folds 5] [--trees 120] [--depth 3]

Run with ~/nanocodec-data/venv-layer-study/bin/python (xgboost, pandas).

- **Data:** `tools/dev/structure_twins.py`, on dev-A clips only (a label set holding any other
  clip is refused, nceval.devsets.require_active; owner, 2026-12-10): per state (clip, rung, decision picture t) each
  option's label, the score (dJ + k dCPU, %, lower is better) of forcing it for the span from
  t and then the encoder's policy to the clip's end against the encoder's policy throughout;
  and the decision-time inputs the controller read at t (`sf_*`, logged from the anchor
  encode; only states at a decision boundary whose re-logged stream equals the anchor's).
- **Model:** per option, a gradient-boosted regression of its label on the inputs (xgboost,
  missing inputs routed by the trees' learnt default); the encoder picks the option with the
  least predicted score. The simplest model that can win first (the 12-05 plan).
- **Held out by source family:** families are split into `--folds` folds; each fold's
  predictions come from the trees fitted without it, and the table exports one fitted set per
  fold beside the one on everything, so the encoder's held-out judge (`rate.structure_model_fold`)
  codes each clip with trees that never saw its family.
- **Offline report (held out):** the policy's realised label mean against every fixed option,
  the encoder's own policy (0) and the per-state oracle; the null twin's spread and the
  selection optimism of picking the least of the options on noise alone.
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path

import numpy as np
import pandas as pd
import xgboost as xgb

from tree_export import rust_nodes

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from nceval import devsets  # noqa: E402

FOLD_SEED = 20261208
NAMES_SOURCE = (Path(__file__).resolve().parents[2] / "crates" / "nc-encoder" / "src" / "rate_control"
                / "default_controller" / "structure_features.rs")
LABEL_CLIP = 15.0
#: `--fill-missing`: inputs a log lacks read as missing (a table to build the binary that
#: re-logs them; never one judged).
FILL_MISSING = False



def names_block(text: str) -> list[str]:
    """structure_features::NAMES, in order (the file holds other `sf_*` names too)."""
    block = text[text.index("pub(super) const NAMES"):]
    return re.findall(r'"(sf_[a-z0-9_]+)"', block[:block.index("];")])

def load(labels: list[Path], features: Path) -> tuple[pd.DataFrame, list[str], list[str]]:
    # "null" is an option name (the same-action twin), not a missing value.
    lab = pd.concat([pd.read_csv(p, keep_default_na=False, na_values=[""]) for p in labels],
                    ignore_index=True)
    feats = pd.read_csv(features)
    feats = feats[(feats["boundary"] == 1) & (feats["identical"] == 1)]
    # The encoder's input order (structure_features::NAMES): a logged input it no longer
    # reads is left out, one it reads but the log lacks is an error.
    inputs = names_block(NAMES_SOURCE.read_text())
    index = ["clip", "class", "source_family", "rung", "t"]
    # Per option its score at the labels' k and its two parts, each clipped: single-point
    # labels extrapolate the anchor's curve and can blow up (vc1k darklight: Fd2 +766), and a
    # label beyond the clip says only "much worse" or "much better".
    parts = [lab.pivot_table(index=index, columns="option", values=column)
             .clip(-LABEL_CLIP, LABEL_CLIP).add_prefix(prefix)
             for column, prefix in (("score", ""), ("q", "q:"), ("dcpu", "c:"))]
    wide = pd.concat(parts, axis=1).reset_index()
    options = [o for o in sorted(lab["option"].unique()) if o != "null"]
    missing = [name for name in inputs if name not in feats]
    if missing and not FILL_MISSING:
        raise SystemExit(f"{features}: no {', '.join(missing)} (re-log, or --fill-missing)")
    for name in missing:  # a bootstrap table only: the inputs are re-logged before a fit
        feats[name] = np.nan
    data = wide.merge(feats[["clip", "rung", "t", *inputs]], on=["clip", "rung", "t"])
    # A state keeps the options its preset offers (a flat-only preset labels F and Fd2 only).
    return data.dropna(subset=options, how="all"), inputs, options


def folds_of(data: pd.DataFrame, folds: int) -> np.ndarray:
    families = sorted(data["source_family"].fillna(data["clip"]).unique())
    order = np.random.default_rng(FOLD_SEED).permutation(len(families))
    fold = {families[i]: rank % folds for rank, i in enumerate(order)}
    return data["source_family"].fillna(data["clip"]).map(fold).to_numpy()


def fit(x: np.ndarray, y: np.ndarray, a, weight: np.ndarray | None = None) -> xgb.Booster:
    params = {"max_depth": a.depth, "eta": a.eta, "subsample": 0.8, "colsample_bytree": 0.8,
              "min_child_weight": a.min_child, "lambda": 1.0, "objective": "reg:pseudohubererror",
              "huber_slope": a.huber, "base_score": 0.0, "seed": 1, "verbosity": 0, "nthread": 4}
    return xgb.train(params, xgb.DMatrix(x, label=y, weight=weight, missing=np.nan), a.trees)


def predict(models: dict, option: str, x: np.ndarray, k) -> np.ndarray:
    """The option's predicted score at front slope `k`: quality + k x instructions."""
    matrix = xgb.DMatrix(x, missing=np.nan)
    return models[(option, "q")].predict(matrix) + k * models[(option, "c")].predict(matrix)


def report(data: pd.DataFrame, options: list[str], predicted: np.ndarray, label: str) -> dict:
    scores = data[options].to_numpy()
    # Only the options a state's preset offers (labelled) can be chosen there.
    predicted = np.where(np.isnan(scores), np.inf, predicted)
    scores_min = np.nanmin(scores, axis=1)
    chosen = predicted.argmin(axis=1)
    realised = scores[np.arange(len(scores)), chosen]
    out = {"policy": float(realised.mean()), "encoder": 0.0,
           "oracle": float(scores_min.mean()),
           "fixed": {o: float(data[o].mean()) for o in options},
           "chosen_share": {o: float((chosen == i).mean()) for i, o in enumerate(options)}}
    if "null" in data:
        null = data["null"].dropna().to_numpy()
        rng = np.random.default_rng(1)
        draws = rng.choice(null, size=(len(scores), len(options)))
        out["null_sd"] = float(null.std())
        out["selection_optimism"] = float(draws.min(axis=1).mean())
    by_class = {}
    for cls, idx in data.groupby("class").indices.items():
        by_class[cls] = {"policy": float(realised[idx].mean()),
                         "oracle": float(scores_min[idx].mean()), "n": int(len(idx))}
    out["classes"] = by_class
    if "set" in data:
        out["sets"] = {str(name): float(realised[idx].mean())
                       for name, idx in data.groupby("set").indices.items()}
    print(f"{label}: policy {out['policy']:+.2f}  oracle {out['oracle']:+.2f}  "
          + "  ".join(f"{o} {v:+.2f}" for o, v in out["fixed"].items())
          + "  chosen " + " ".join(f"{o} {v:.2f}" for o, v in out["chosen_share"].items()))
    return out


def rust_table(sets: list[dict[str, xgb.Booster]], options: list[str], inputs: list[str],
               option_specs: dict[str, dict]) -> str:
    lines = ["//! Generated by `eval/learned/structure_train.py`: the learned structure choice's",
             "//! trees (`structure_model.rs`), set 0 fitted on every labelled state, in the",
             "//! inputs order of `structure_features::NAMES`. A measurement table",
             "//! (`--with-folds`) adds sets 1.. each without one source-family fold",
             "//! (`rate.structure_model_fold`); the shipped one holds set 0 only. Do not edit.", "",
             "use super::structure_model::{ModelOption, Node, OptionTrees};",
             "use crate::rate_control::api::TemporalPattern;", "",
             "/// Inputs the trees read (`structure_features::INPUTS`).",
             f"pub(super) const INPUTS: usize = {len(inputs)};", "",
             "/// The options, in the trees' order.",
             f"pub(super) const OPTIONS: [ModelOption; {len(options)}] = ["]
    for o in options:
        spec = option_specs[o]
        pattern = f"Some(TemporalPattern::{spec['pattern']})" if spec["pattern"] else "None"
        lines.append(f"    ModelOption {{ pattern: {pattern}, "
                     f"depth: {spec['depth']:.2f}, base_cadence: {spec['base_cadence']:.2f}, "
                     f"leaf_penalty: {spec['leaf']:.2f} }},")
    lines.append("];")
    lines.append("")
    lines.append("/// Per set, per option, its quality and instruction trees.")
    lines.append("#[rustfmt::skip]")
    lines.append(f"pub(super) const SETS: [[OptionTrees; {len(options)}]; {len(sets)}] = [")
    for models in sets:
        lines.append("    [")
        for o in options:
            lines.append("        OptionTrees(")
            for part in ("q", "c"):
                dumps = (models[(o, part)].get_dump(dump_format="json")
                         if (o, part) in models else [])
                lines.append("            &[")
                for dump in dumps:
                    lines.append(f"                &[{rust_nodes(json.loads(dump))}],")
                lines.append("            ],")
            lines.append("        ),")
        lines.append("    ],")
    lines.append("];")
    return "\n".join(lines) + "\n"


#: Each option's pattern and allocation (absolute values, so labels do not depend on the
#: configured defaults; leaf -1: the configured leaf penalty). The flat options differ by
#: cadence depth and leaf penalty, the layered ones keep the base-layer cadence share 1.
OPTION_SPECS = {
    "F": {"pattern": "Flat", "depth": -1.0, "base_cadence": 0.0, "leaf": -1.0},
    "Fd2": {"pattern": "Flat", "depth": 2.0, "base_cadence": 0.0, "leaf": -1.0},
    "T2": {"pattern": "TwoLayer", "depth": -1.0, "base_cadence": 0.0, "leaf": -1.0},
    "T2b": {"pattern": "TwoLayer", "depth": -1.0, "base_cadence": 1.0, "leaf": -1.0},
    "L3": {"pattern": "ThreeLayer", "depth": -1.0, "base_cadence": 0.0, "leaf": -1.0},
    "L3b": {"pattern": "ThreeLayer", "depth": -1.0, "base_cadence": 1.0, "leaf": -1.0},
    # 2026-12-09 option set: flat at absolute (depth, leaf penalty), layered at base-layer
    # share 1 with the default leaf (2.0, the uniform leaf sweep's best).
    # F10l20, T2s1 and L3s1 export the depth 1.0 and leaf 2.0 they were labelled at (review
    # of stack v3, finding 4): exported as -1 (the configured ones) they would name another
    # action, since the default leaf is now 2.8 and the inherited depth can exceed 1. Fresh
    # labels are needed before any of them takes the engine's own cadence.
    "F10l20": {"pattern": "Flat", "depth": 1.0, "base_cadence": 0.0, "leaf": 2.0},
    "F15l20": {"pattern": "Flat", "depth": 1.5, "base_cadence": 0.0, "leaf": 2.0},
    "F10l40": {"pattern": "Flat", "depth": 1.0, "base_cadence": 0.0, "leaf": 4.0},
    "F20l20": {"pattern": "Flat", "depth": 2.0, "base_cadence": 0.0, "leaf": 2.0},
    "F10l10": {"pattern": "Flat", "depth": 1.0, "base_cadence": 0.0, "leaf": 1.0},
    "F10l60": {"pattern": "Flat", "depth": 1.0, "base_cadence": 0.0, "leaf": 6.0},
    "F15l40": {"pattern": "Flat", "depth": 1.5, "base_cadence": 0.0, "leaf": 4.0},
    "T2s1": {"pattern": "TwoLayer", "depth": 1.0, "base_cadence": 1.0, "leaf": 2.0},
    "L3s1": {"pattern": "ThreeLayer", "depth": 1.0, "base_cadence": 1.0, "leaf": 2.0},
}


def main() -> None:
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--labels", type=Path, nargs="+")
    p.add_argument("--features", type=Path)
    p.add_argument("--data", action="append", default=[],
                   help="LABELS.csv[,LABELS.csv]=FEATURES.csv[@K[@W]]: a round's labels, its inputs, its rung's "
                        "k and its weight in the fit")
    p.add_argument("--out", type=Path)
    p.add_argument("--json", type=Path)
    p.add_argument("--fold-map", type=Path,
                   help="write {source family: tree set} (set k+1 left fold k out) as JSON")
    p.add_argument("--folds", type=int, default=5)
    p.add_argument("--trees", type=int, default=120)
    p.add_argument("--depth", type=int, default=3)
    p.add_argument("--eta", type=float, default=0.08)
    p.add_argument("--min-child", type=float, default=20)
    p.add_argument("--huber", type=float, default=5.0)
    p.add_argument("--drop", nargs="*", default=[], help="inputs left out (with/without)")
    p.add_argument("--k", type=float, default=0.3486,
                   help="front slope the offline report combines the parts with (the labels' rung)")
    p.add_argument("--with-folds", action="store_true",
                   help="also write the fold sets (a measurement build for the held-out judge)")
    p.add_argument("--fill-missing", action="store_true",
                   help="inputs a log lacks as missing: only to build the binary that re-logs them")
    a = p.parse_args()
    global FILL_MISSING
    FILL_MISSING = a.fill_missing
    sets = [(a.labels, a.features)] if a.labels else []
    slopes = [a.k] if a.labels else []
    weights = [1.0] if a.labels else []
    for spec in a.data:  # one round's labels with the inputs logged from its own anchors
        labels, _, rest = spec.partition("=")
        features, _, tail = rest.partition("@")
        slope, _, weight = tail.partition("@")
        sets.append(([Path(p) for p in labels.split(",")], Path(features)))
        slopes.append(float(slope) if slope else a.k)
        weights.append(float(weight) if weight else 1.0)
    loaded = [load(labels, features) for labels, features in sets]
    # Trained on the active dev set only (owner, 2026-12-10; nceval.devsets)
    devsets.require_active({c for frame, _, _ in loaded for c in frame["clip"]},
                           "structure_train labels")
    for (frame, _, _), slope, weight in zip(loaded, slopes, weights):
        frame["k"] = slope  # the rung's front slope the policy combines its forecasts with
        # A set's weight in the fit (a synthetic set stands for fewer real states than it has).
        frame["weight"] = weight
    for index, (frame, _, _) in enumerate(loaded):
        frame["set"] = index
    inputs = loaded[0][1]
    options = sorted({o for _, _, opts in loaded for o in opts})
    data = pd.concat([d for d, _, _ in loaded], ignore_index=True)
    for o in options:  # an option no set labels is absent from its states
        for column in (o, f"q:{o}", f"c:{o}"):
            if column not in data:
                data[column] = np.nan
    used = [c for c in inputs if c not in {f"sf_{d}" for d in a.drop}]
    x = data[inputs].to_numpy(dtype=np.float32)
    # A dropped input is presented as missing, so the table keeps the encoder's input order.
    for name in a.drop:
        x[:, inputs.index(f"sf_{name}")] = np.nan
    folds = folds_of(data, a.folds)
    if a.fold_map:
        family = data["source_family"].fillna(data["clip"])
        a.fold_map.write_text(json.dumps(
            {f: int(k) + 1 for f, k in sorted(set(zip(family, folds)))}, indent=0))
    print(f"{len(data)} states, {data['clip'].nunique()} clips, {len(used)} inputs, "
          f"options {options}")
    # Quality and instructions are fitted apart and combined at decision time with the running
    # rung's front slope k (`rate.compute_weight`): one table for rungs of different k.
    held = np.zeros((len(data), len(options)))
    sets = [{}]
    for k in range(a.folds):
        train, test = folds != k, folds == k
        models = {}
        for i, o in enumerate(options):
            labelled = train & data[o].notna().to_numpy()
            for part in ("q", "c"):
                models[(o, part)] = fit(x[labelled], data[f"{part}:{o}"].to_numpy()[labelled], a,
                                        data["weight"].to_numpy()[labelled])
            held[test, i] = predict(models, o, x[test], data["k"].to_numpy()[test])
        sets.append(models)
    # No "encoder's choice" option: under rate control the model makes every decision (the
    # encoder's rule runs only without rate control). Labels stay relative to the labels'
    # continuation, so the policy takes the option predicted best.
    result = {"held_out": report(data, options, held, "held out")}
    for o in options:
        labelled = data[o].notna().to_numpy()
        for part in ("q", "c"):
            sets[0][(o, part)] = fit(x[labelled], data[f"{part}:{o}"].to_numpy()[labelled], a,
                                     data["weight"].to_numpy()[labelled])
    insample = np.column_stack([predict(sets[0], o, x, data["k"].to_numpy()) for o in options])
    result["in_sample"] = report(data, options, insample, "in sample")
    if a.json:
        a.json.write_text(json.dumps(result, indent=1))
    if a.out:
        # The fold sets are measurement-only (the held-out judge): a shipped table holds set 0.
        a.out.write_text(rust_table(sets if a.with_folds else sets[:1], options, inputs,
                                    OPTION_SPECS))


if __name__ == "__main__":
    main()

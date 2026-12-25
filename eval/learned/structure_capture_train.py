"""Train the learned structure choice (structure_model.rs, structure_model_weights.rs) on the
structure-and-size capture's scored arms, and judge tables held out, by the policy each table's
binary runs.

    ~/nanocodec-data/venv-layer-study/bin/python eval/learned/structure_capture_train.py \
        CAPTURE_DIR [--out structure_model_weights.rs] [--report REPORT.json] [--all-decisions]

Data (/mldata/nanocodec-datasets/structure-size-capture-20261210, README there): per cell (a source
at one codec and preset) the shipped policy at two rungs (the anchor curve), and F and other options
of the preset's menu forced from the first admitted boundary at or after picture 4 to the window's
end, at one or both anchor rungs (part E adds the other rung and rates x0.96 / x1.04).

Labels (Astra review 2026-12-11; each finding's number in brackets):
  - An arm is (source, codec, preset, option, rung, rate factor, null twin), read from its record id;
    one record per arm. An option is compared with F at its EXACT rung and rate (a "setting"), and its
    inputs come from the anchor's log at that rung [1]. Rate-perturbed settings (x0.96 / x1.04) have
    no anchor log at their rate: they are left out and counted. Null twins (F at 1.04x) are a
    rate-perturbation control, reported apart [8].
  - Quality: single-point quality against the anchor curve (nceval.bdj.point_quality, % rate at
    equal quality), option minus F: percentage points against the anchor, not a direct option/F
    rate ratio. Cost: 100 x (I_option / I_F - 1), normalised to F as the time calibration was [7].
    Part T2's cost is user time on the build box: converted to instruction-equivalent by dividing by
    the codec's time per instruction, so every cost label is in one unit and the time factor is
    applied once, when scoring [7].
  - A label measures a sustained choice from the first decision at or after picture 4, so it is
    paired with that initial decision only (the logged decision picture's first row) [5, 6];
    `--all-decisions` pairs it with every later decision of the anchor, as before, for comparison.
  - Folds: every record is resolved to its underlying asset (the root source file, augmented
    variants to their base, canonical name) and assets sharing a catalogue group are one unit; a
    unit is in one fold (asserted) and weighs 1 [2]. Held-out results are reported for new
    families and for new windows of fitted families apart.
  - Evaluation uses raw (unclipped) labels; only fitting clips them. Besides all labelled picks it
    reports the matched set: settings whose full offered menu was labelled, where every policy's
    pick is known [8].
Judging: each table by its own policy (structure_table.read_policy: its time per instruction, its
margins and flat-only list only if it carries them), in binary32 as Rust computes [3, 4]; a fresh
fit is exported fold by fold as a table and judged the same way.
"""

from __future__ import annotations

import argparse
import json
import re
import subprocess
import sys
from pathlib import Path

import numpy as np
import pandas as pd
import xgboost as xgb

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE.parent), str(HERE / "size_model"), str(HERE)]
from folds import FOLDS  # noqa: E402
from structure_labels import (CAPTURE_COMMIT, FORCED_FROM, OPTIONS, TIME_PER_INSTRUCTION,  # noqa: E402
                              TIME_PER_INSTRUCTION_ANY_CODEC, export_evidence, rows, settings, slopes_at)
from structure_table import CODEC_ORDER, Policy, read_policy  # noqa: E402
from structure_train import OPTION_SPECS, rust_table  # noqa: E402

ROOT = HERE.parents[1]
NAMES_SOURCE = ROOT / "crates/nc-encoder/src/rate_control/default_controller/structure_features.rs"
WEIGHTS = NAMES_SOURCE.parent / "structure_model_weights.rs"
FRONT_K = HERE.parent / "configs/front_k.json"
LAYERED = {"L3", "L3b", "T2", "T2b"}
#: A label beyond this (%) says only "much worse" or "much better": fitting targets only.
LABEL_CLIP = 15.0
#: Parts whose cells de20933e6's table was fitted on (the others are new to it).
OLD_TABLE_PARTS = {"A", "D", "E"}
OLD_TABLE_COMMIT = "de20933e6"
LANDED_REFIT_COMMIT = "e28412c52"
PARAMS = {"max_depth": 3, "eta": 0.08, "subsample": 0.8, "colsample_bytree": 0.8, "min_child_weight": 20,
          "lambda": 1.0, "objective": "reg:pseudohubererror", "huber_slope": 5.0, "base_score": 0.0,
          "seed": 1, "verbosity": 0, "nthread": 4}
TREES = 120
LADDER = {"h264": ["veryfast", "faster", "fast", "medium", "slow"],
          "hevc": ["faster", "fast", "medium", "slow", "slower", "veryslow"],
          "vvc": ["faster", "fast", "medium", "slow", "slower", "veryslow"],
          "av1": ["ultrafast", "veryfast", "faster", "fast", "medium", "slow", "slower", "veryslow"],
          "vp9": ["veryfast", "faster", "fast", "medium", "slow", "slower"],
          "av2": ["veryfast", "faster", "fast", "medium", "slow", "slower", "veryslow"]}



def names_block(text: str) -> list[str]:
    """structure_features::NAMES, in order (the file holds other `sf_*` names too)."""
    block = text[text.index("pub(super) const NAMES"):]
    return re.findall(r'"(sf_[a-z0-9_]+)"', block[:block.index("];")])

def front_k() -> dict:
    rungs = json.loads(FRONT_K.read_text())["rungs"]
    return {(c, p): v["k"] for c, ps in rungs.items() for p, v in ps.items() if "k" in v}


# ---- fitting -----------------------------------------------------------------------------------

def fit(x: np.ndarray, y: np.ndarray, w: np.ndarray) -> xgb.Booster:
    return xgb.train(PARAMS, xgb.DMatrix(x, label=y, weight=w, missing=np.nan), TREES)


def fit_options(d: pd.DataFrame, names: list[str], train: np.ndarray) -> dict:
    """Per non-F option its quality and cost trees on the training rows that labelled it; quality
    targets clipped to LABEL_CLIP."""
    models = {}
    x = d[names].to_numpy(np.float32)
    w = d["weight"].to_numpy()
    for o in OPTIONS[1:]:
        m = train & d[f"q:{o}"].notna().to_numpy()
        models[(o, "q")] = fit(x[m], np.clip(d[f"q:{o}"].to_numpy()[m], -LABEL_CLIP, LABEL_CLIP), w[m])
        models[(o, "c")] = fit(x[m], d[f"c:{o}"].to_numpy()[m], w[m])
    return models


class Bag:
    """Boosters averaged (each tree's leaves times 1 / boosters): the exported table."""

    def __init__(self, boosters: list[xgb.Booster]):
        self.boosters = boosters

    def get_dump(self, dump_format: str = "json") -> list[str]:
        def scale(node: dict) -> dict:
            if "leaf" in node:
                return {**node, "leaf": node["leaf"] / len(self.boosters)}
            return {**node, "children": [scale(c) for c in node["children"]]}
        return [json.dumps(scale(json.loads(t))) for b in self.boosters for t in b.get_dump(dump_format=dump_format)]


def table_text(models: dict, names: list[str]) -> str:
    """The Rust table of one model set (F's trees zero), with its time per instruction: the
    encoder's own selection (no margins, no flat-only list)."""
    zero = Bag([xgb.train({**PARAMS, "eta": 0.0}, xgb.DMatrix(np.zeros((2, len(names)), np.float32), label=[0, 0]), 1)])
    models = {**{k: v if isinstance(v, Bag) else Bag([v]) for k, v in models.items()}, ("F", "q"): zero, ("F", "c"): zero}
    return (rust_table([models], OPTIONS, names, OPTION_SPECS)
            + "\n/// Time change per instruction change of an option against F on the benchmark chip, per codec in\n"
              "/// the `sf_codec_*` inputs' order (the cost term is k x this x the instruction trees' change;\n"
              "/// `structure_capture_train.py`), and the all-codec figure for a stream that names none.\n"
              f"pub(super) const TIME_PER_INSTRUCTION: [f32; {len(CODEC_ORDER)}] = "
              f"[{', '.join(str(TIME_PER_INSTRUCTION[c]) for c in CODEC_ORDER)}];\n"
              f"pub(super) const TIME_PER_INSTRUCTION_ANY_CODEC: f32 = {TIME_PER_INSTRUCTION_ANY_CODEC};\n")


# ---- judging -----------------------------------------------------------------------------------

def picks(policy: Policy, d: pd.DataFrame, names: list[str]) -> np.ndarray:
    """Each row's pick by a candidate `policy`, in binary32 as its binary computes it: from the
    boundary's offer, with the policy's own rules, at the comparison slope (the objective's `k`)."""
    menu = d[[f"m:{o}" for o in OPTIONS]].to_numpy(bool)
    return policy.choose(d[names].to_numpy(np.float32), d["k"].to_numpy(), menu, d["rung_index"].to_numpy())


def replay(policy: Policy, d: pd.DataFrame, names: list[str]) -> np.ndarray:
    """Each row's pick by the generating `policy` itself: its latched admission at its decision's
    slope (`a:` columns, `k_decision`)."""
    admitted = d[[f"a:{o}" for o in OPTIONS]].to_numpy(bool)
    return policy.choose(d[names].to_numpy(np.float32), d["k_decision"].to_numpy(), admitted, d["rung_index"].to_numpy(),
                         allowed=(1 << len(OPTIONS)) - 1)


def realised(d: pd.DataFrame, choice: np.ndarray) -> np.ndarray:
    """Each row's raw label (score vs F, %) of its pick; NaN where the setting did not label it or
    the policy made no learned choice (-1: the encoder's own, not a labelled option)."""
    s = d[[f"s:{o}" for o in OPTIONS]].to_numpy()
    value = s[np.arange(len(d)), np.maximum(choice, 0)]
    return np.where(choice >= 0, value, np.nan)


def matched(d: pd.DataFrame) -> np.ndarray:
    """Rows whose whole offered menu was labelled: every policy's pick is known there."""
    menu = d[[f"m:{o}" for o in OPTIONS]].to_numpy(bool)
    known = d[[f"s:{o}" for o in OPTIONS]].notna().to_numpy()
    return (known | ~menu).all(axis=1)


#: Family (fold unit) bootstrap resamples for the intervals, and their seed.
BOOTSTRAP = 1000
BOOTSTRAP_SEED = 1


def summary(d: pd.DataFrame, value: np.ndarray, m: np.ndarray) -> dict:
    """Weighted mean realised score over the known rows of `m`, its 95 % interval by resampling
    whole fold units (families), the known share and the settings."""
    w = d["weight"].to_numpy()
    ok = m & ~np.isnan(value)
    out = {"mean": float("nan"), "lo": float("nan"), "hi": float("nan"),
           "known": float(w[ok].sum() / w[m].sum()) if m.any() else 0.0,
           "settings": int(len(np.unique(d["cell"].to_numpy()[m]))),
           "units": int(d["unit"][ok].nunique())}
    if not ok.any():
        return out
    per_unit = pd.DataFrame({"unit": d["unit"][ok], "wv": w[ok] * value[ok], "w": w[ok]}).groupby("unit").sum()
    wv, ws = per_unit["wv"].to_numpy(), per_unit["w"].to_numpy()
    draws = np.random.default_rng(BOOTSTRAP_SEED).integers(0, len(ws), (BOOTSTRAP, len(ws)))
    means = wv[draws].sum(axis=1) / ws[draws].sum(axis=1)
    out.update(mean=float(wv.sum() / ws.sum()), lo=float(np.percentile(means, 2.5)), hi=float(np.percentile(means, 97.5)))
    return out


def committed_policy(commit: str, name: str) -> Policy:
    """The table a commit shipped, with the policy its binary ran."""
    text = subprocess.run(["git", "-C", str(ROOT), "show", f"{commit}:{WEIGHTS.relative_to(ROOT)}"],
                          capture_output=True, text=True, check=True).stdout
    return read_policy(text, name)


def compare(d: pd.DataFrame, cs: list[dict], choices: dict[str, np.ndarray]) -> dict:
    """Per codec x preset and over all, each policy's realised score vs F on every known pick and on
    the matched set, for all held-out rows, and for the rows new to the old table split into new
    families (a unit with no cell the old table was fitted on) and new windows of fitted families."""
    preset = np.array([f"{cs[i]['codec']}@{cs[i]['preset']}" for i in d["cell"]])
    part = np.array([cs[i]["part"] for i in d["cell"]])
    seen_units = {c["unit"] for c in cs if c["part"] in OLD_TABLE_PARTS}
    new_unit = np.array([cs[i]["unit"] not in seen_units for i in d["cell"]])
    new_to_old = ~np.isin(part, list(OLD_TABLE_PARTS))
    full = matched(d)
    subsets = {"all rows": np.ones(len(d), bool), "new to the old table, new family": new_to_old & new_unit,
               "new to the old table, new window": new_to_old & ~new_unit}
    values = {name: realised(d, c) for name, c in choices.items()}
    out = {}
    strata = ["all"] + [f"{c}@{p}" for c, ps in LADDER.items() for p in ps]
    print(f"\n{'stratum':16s} {'subset':38s} {'n':>5s} " + " ".join(f"{n:>18s}" for n in choices)
          + "   (realised score vs F: all known picks | matched set [95 % by family])")
    for st in strata:
        base = np.ones(len(d), bool) if st == "all" else preset == st
        for sub, m in subsets.items():
            m = base & m
            if not m.any():
                continue
            row = {name: {"known": summary(d, v, m), "matched": summary(d, v, m & full)} for name, v in values.items()}
            out[f"{st} | {sub}"] = row
            cells = len(np.unique(d["cell"].to_numpy()[m]))
            print(f"{st:16s} {sub:38s} {cells:5d} " + " ".join(
                f"{r['known']['mean']:+6.2f}|{r['matched']['mean']:+6.2f}"
                f"[{r['matched']['lo']:+.2f},{r['matched']['hi']:+.2f}]" for r in row.values()))
    return out


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("capture", type=Path)
    ap.add_argument("--out", type=Path, help="write the table fitted on every row (the folds' average): a validated "
                    "candidate only where the held-out fit's family-held-out matched evidence is finite and its 95 %% "
                    "upper bound is below always-F, else refused")
    ap.add_argument("--exploratory", action="store_true",
                    help="with --out: write the table whatever the evidence, marked exploratory (never a candidate)")
    ap.add_argument("--report", type=Path)
    ap.add_argument("--all-decisions", action="store_true",
                    help="pair each label with every decision from the forced start, not the initial one")
    ap.add_argument("--layers", type=Path, default=Path.home() / "nanocodec-data/scratch/size-model-refit/layers_offered.json")
    a = ap.parse_args()
    names = names_block(NAMES_SOURCE.read_text())
    cs, info = settings(a.capture, json.loads(a.layers.read_text()))
    d, used = rows(cs, names, front_k(), a.all_decisions, slopes_at(CAPTURE_COMMIT, ROOT))
    if a.out and a.all_decisions:
        raise SystemExit("--out fits on the initial decisions only (the labels' own intervention)")
    units = pd.Series([cs[i]["unit"] for i in d["cell"]])
    assets = pd.DataFrame({"asset": [cs[i]["asset"] for i in d["cell"]], "fold": d["fold"]})
    split = assets.groupby("asset")["fold"].nunique()
    assert (split == 1).all(), f"assets in two folds: {list(split[split > 1].index)[:10]}"
    nulls = np.array(info["nulls"])
    print(f"{len(cs)} settings, {units.nunique()} fold units, {assets['asset'].nunique()} assets; "
          f"{used['rows']} rows of {used['decisions_after_forced_start']} decisions from picture {FORCED_FROM} "
          f"({used['rows'] / max(used['decisions_after_forced_start'], 1):.0%}); left out: {info['left_out']}, {used}; "
          f"rate-perturbation control (null twins, F at 1.04x): sd {nulls.std():.2f}")
    # the generating policy (the capture build's table) replayed on its own decisions: the inputs
    # are logged to three decimals there, so agreement is a check of the reading, not exact
    generated = replay(committed_policy(CAPTURE_COMMIT, "capture"), d, names)
    print(f"capture build's policy replayed at its latched admission and slope: {np.mean(generated == d['winner']):.1%} "
          f"of {len(d)} initial decisions agree with the logged winner")
    fold = d["fold"].to_numpy()
    held = np.zeros(len(d), int)
    fold_models = []
    for k in range(FOLDS):
        models = fit_options(d, names, fold != k)
        fold_models.append(models)
        policy = read_policy(table_text(models, names), f"fold {k}")
        held[fold == k] = picks(policy, d[fold == k], names)
    choices = {"always F": np.zeros(len(d), int),
               f"old {OLD_TABLE_COMMIT}": picks(committed_policy(OLD_TABLE_COMMIT, "old"), d, names),
               f"refit {LANDED_REFIT_COMMIT}": picks(committed_policy(LANDED_REFIT_COMMIT, "refit"), d, names),
               "fresh (held out)": held}
    for name, choice in choices.items():
        none = float(d["weight"][choice < 0].sum() / d["weight"].sum())
        if none:
            print(f"{name}: no learned choice (the encoder's own, unlabelled) on {none:.1%} of the weight")
    report = {"left_out": info["left_out"], "rows": used, "compare": compare(d, cs, choices)}
    print(f"\n(old {OLD_TABLE_COMMIT} was fitted on parts {sorted(OLD_TABLE_PARTS)}; refit {LANDED_REFIT_COMMIT} on "
          "every part, so it is in sample everywhere; the fresh fit is held out by fold unit)")
    if a.report:
        a.report.write_text(json.dumps(report, indent=1) + "\n")
    if a.out:
        evidence, validated = export_evidence(report["compare"])
        print(f"\nfamily-held-out matched evidence, new families: {evidence['mean']:+.2f} "
              f"[{evidence['lo']:+.2f}, {evidence['hi']:+.2f}] over {evidence['units']} units: "
              f"{'a validated candidate' if validated else 'NOT validated'}")
        if not validated and not a.exploratory:
            raise SystemExit("refused: no finite family-held-out evidence that the fit beats always-F "
                             "(--exploratory writes it marked as such)")
        final = {key: Bag([m[key] for m in fold_models]) for key in fold_models[0]}
        text = table_text(final, names)
        if a.exploratory or not validated:
            text = ("//! EXPLORATORY (structure_capture_train.py --exploratory, or no family-held-out evidence "
                    "that it beats always-F): never a candidate.\n" + text)
        a.out.write_text(text)
        print("wrote", a.out)


if __name__ == "__main__":
    main()

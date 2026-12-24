"""Fits and exports the structure choice of streams with a frame of delay
(`structure_model_delay_weights.rs`, docs/handoff/structure-model.md "The joint choice"): one table
for every codec and speed that compares every pattern such a stream can code, flat, layered and the
two B patterns, with pairs.

    python3 eval/learned/structure_joint.py LABELS.json --out .../structure_model_delay_weights.rs

Per option, trees tell what it costs over the next window from the pattern in force, which is one of
their inputs (`sf_previous_option`): every label was coded from the pattern in force, so what the
change itself costs is in it. The encoder takes the least.

LABELS.json is the capture's rows (`{"names": [...], "rows": [...]}`): per stream state the inputs in
`structure_features::NAMES` order; per option the quality change against pairs coded from the same
state over the window (% of rate, lower is better, `null` where the preset does not offer it) and the
instruction change (%); the option the stream rested in, its clip, source family and dataset. Only
dev-A clips are taken (`nceval.devsets`). The held-out judgement is made on the same `fit_table` (its
folds never split a family); this script writes the table fitted on every row.
"""

from __future__ import annotations

import argparse
import collections
import json
import sys
from dataclasses import dataclass
from pathlib import Path

import numpy as np
import xgboost as xgb

sys.path[:0] = [str(Path(__file__).resolve().parent), str(Path(__file__).resolve().parents[1])]
from nceval import devsets  # noqa: E402
from structure_table import read_table, sum_trees  # noqa: E402
from tree_export import rust_f32, rust_nodes  # noqa: E402

#: The options in the encoder's index order (`structure_model.rs` `all_options`).
OPTIONS = ("F", "Fd2", "L3", "L3b", "T2", "T2b", "P", "LP")
#: The option every score is against: it has no trees, its score is 0.
REFERENCE = OPTIONS.index("P")
#: Inputs the fit leaves out. A stream may run for hours, so a choice reads recent content alone:
#: - the place in the stream: pictures since and to a key, the place in the cadence cycle, how long the
#:   pattern has been in force, and what reads the noise estimate, which shrinks with every picture
#:   until one can measure it (nc-analysis `noise.rs` `update`);
#: - what a pattern stops measuring, which then grows old without limit: errors at distances 2 and 4,
#:   their ages, and the cadence's inheritance loss;
#: - the pattern in force without its allocation (`IN_FORCE` holds both), and absolute bits, which only
#:   name the clip and rate.
#: Held out they add nothing: -0.67 % a decision without the first two groups, -0.70 with them, the
#: difference +0.03 +-0.05 (dev-A, 2026-12-23).
UNUSED = ("sf_since_key", "sf_to_key", "sf_cycle_phase", "sf_held", "sf_switch_rate",
          "sf_err_noise", "sf_noise_step", "sf_w_err_noise",
          "sf_err_d2", "sf_err_d4", "sf_zero_d2", "sf_zero_d4", "sf_growth_d2", "sf_growth_d4",
          "sf_w_err_d2", "sf_w_err_d4", "sf_w_zero_d2", "sf_w_zero_d4", "sf_inheritance_loss",
          "sf_option_run", "sf_current", "sf_pattern", "sf_key_loan", "sf_budget_bits",
          "sf_excess_bits", "sf_debit_bits")
#: The option in force, by index. Labels force theirs past the encoder's model, which then logs none:
#: it is read from the pattern the stream rested in.
IN_FORCE = "sf_previous_option"
#: Each option's pattern (`TemporalPattern::code`): a label at a stream's first decision starts from
#: pairs, whatever it rests in later.
PATTERN = {"F": 1, "Fd2": 1, "L3": 3, "L3b": 3, "T2": 2, "T2b": 2, "P": 4, "LP": 5}
#: Shallow trees, few and slow: about a thousand states with a noise of several per cent each.
QUALITY = {"max_depth": 3, "eta": 0.05, "subsample": 0.7, "colsample_bytree": 0.5,
           "min_child_weight": 12, "lambda": 5.0}
QUALITY_TREES = 150
#: Instructions depend on the codec and the rung alone here, one value each.
COST = {"max_depth": 3, "eta": 0.5, "min_child_weight": 0, "lambda": 0.0}
COST_TREES = 12
#: An option with fewer labelled rows is not fitted: it is never chosen.
FEWEST_ROWS = 60
#: The score of an option without trees (%), past any fitted one.
NEVER = 1000.0
#: The benchmark's clips per dataset: what a dataset's rows weigh together.
MIX = {"ours": 97, "vc1k": 100, "aomctc": 34}
FOLDS = 5


def fit(x: np.ndarray, y: np.ndarray, weight: np.ndarray, params: dict, trees: int,
        seed: int = 1) -> xgb.Booster:
    params = {**params, "objective": "reg:squarederror", "base_score": 0.0, "seed": seed,
              "nthread": 1, "verbosity": 0}
    return xgb.train(params, xgb.DMatrix(x, label=y, weight=weight, missing=np.nan), trees)


def masked(x: np.ndarray, names: list[str], used: set[str]) -> np.ndarray:
    """`x` with every input outside `used` missing, so a table keeps the encoder's input order."""
    out = x.astype(np.float32)
    out[:, [i for i, name in enumerate(names) if name not in used]] = np.nan
    return out


def cost_inputs(names: list[str]) -> set[str]:
    return {n for n in names if n.startswith("sf_codec_") or n == "sf_speed"}


def fit_table(x: np.ndarray, quality: np.ndarray, cost: np.ndarray, weight: np.ndarray,
              names: list[str], used: set[str], seed: int = 1) -> list[tuple | None]:
    """Per option its quality and cost models (`None`: too few labels); the reference has none."""
    table: list[tuple | None] = []
    for o in range(len(OPTIONS)):
        rows = np.isfinite(quality[:, o])
        if o == REFERENCE or rows.sum() < FEWEST_ROWS:
            table.append(None)
            continue
        table.append((fit(masked(x[rows], names, used), quality[rows, o], weight[rows], QUALITY,
                          QUALITY_TREES, seed),
                      fit(masked(x[rows], names, cost_inputs(names)), cost[rows, o], weight[rows],
                          COST, COST_TREES, seed)))
    return table


def predict(table: list[tuple | None], x: np.ndarray, k: np.ndarray) -> np.ndarray:
    """Every option's score (quality + k x instructions), rows x options."""
    out = np.full((len(x), len(OPTIONS)), NEVER)
    out[:, REFERENCE] = 0.0
    matrix = xgb.DMatrix(x.astype(np.float32), missing=np.nan)
    for o, models in enumerate(table):
        if models:
            out[:, o] = models[0].predict(matrix) + k * models[1].predict(matrix)
    return out


@dataclass
class Rows:
    """The labels as arrays, one row per state."""

    names: list[str]
    x: np.ndarray
    quality: np.ndarray  # rows x options
    cost: np.ndarray
    k: np.ndarray
    rest: np.ndarray  # the option in force
    family: np.ndarray
    dataset: np.ndarray

    @staticmethod
    def read(data: dict) -> Rows:
        # A label without block motion was taken before the scene had any, just after a cut: the
        # encoder decides nothing there, so it is no example of a decision.
        motion = data["names"].index("sf_block_motion")
        rows = [r for r in data["rows"] if r["x"][motion] is not None]
        column = lambda key: np.array([r[key] for r in rows], float)  # noqa: E731
        text = lambda key: np.array([r[key] for r in rows])  # noqa: E731
        names, x = data["names"], column("x")
        pattern = x[:, names.index("sf_pattern")]
        rest = np.array([OPTIONS.index(r["rest"] if PATTERN[r["rest"]] == p else "P")
                         for r, p in zip(rows, pattern)])
        x[:, names.index(IN_FORCE)] = rest
        return Rows(names, x, column("quality"), column("cost"), column("k"), rest, text("family"),
                    text("dataset"))

    def weights(self, on: np.ndarray) -> np.ndarray:
        """Every family of a dataset weighs alike, the datasets as in the benchmark; mean 1."""
        count = collections.Counter(self.family[on])
        families = collections.Counter(d for _, d in set(zip(self.family[on], self.dataset[on])))
        w = np.array([MIX[d] / families[d] / count[f] if used else 0.0
                      for f, d, used in zip(self.family, self.dataset, on)])
        return w / w[on].mean()


def family_mean(values: np.ndarray, rows: Rows, on: np.ndarray) -> tuple[float, float]:
    """The mean over the benchmark's mix of families, and its standard error."""
    names = sorted(set(rows.family[on]))
    each = np.array([values[on & (rows.family == f)].mean() for f in names])
    of = {f: d for f, d in zip(rows.family[on], rows.dataset[on])}
    size = collections.Counter(of[f] for f in names)
    w = np.array([MIX[of[f]] / size[of[f]] for f in names])
    w /= w.sum()
    mean = float(w @ each)
    return mean, float(np.sqrt((w**2 @ (each - mean) ** 2) * len(names) / max(1, len(names) - 1)))


def table_of(rows: Rows, on: np.ndarray, seed: int = 1) -> list[tuple | None]:
    """The table fitted on the rows `on`."""
    return fit_table(rows.x[on], rows.quality[on], rows.cost[on], rows.weights(on)[on], rows.names,
                     set(rows.names) - set(UNUSED), seed)


def scores(table: list[tuple | None], rows: Rows, on: np.ndarray) -> np.ndarray:
    """As the encoder scores the options of the rows `on` (`structure_model.rs`)."""
    out = predict(table, rows.x[on], rows.k[on])
    out[~np.isfinite(rows.quality[on])] = np.inf
    return out


def folds(rows: Rows, seed: int, count: int = FOLDS) -> np.ndarray:
    """Each row's fold; a family is in one."""
    names = sorted(set(rows.family))
    order = np.random.default_rng(seed).permutation(len(names))
    at = {names[f]: i % count for i, f in enumerate(order)}
    return np.array([at[f] for f in rows.family])


def always_known(rows: Rows) -> list[int]:
    """The inputs in use that no label lacks: without one of them the encoder decides nothing. The
    option in force is the decision's own, never missing."""
    known = np.isfinite(rows.x).all(0)
    return [i for i, name in enumerate(rows.names)
            if known[i] and name != IN_FORCE and name not in UNUSED]


def rust_table(table: list[tuple | None], inputs: int, known: list[int]) -> str:
    lines = ["//! Generated by `eval/learned/structure_joint.py`: the structure choice's trees for a",
             "//! stream with a frame of delay (`structure_model.rs`), in the inputs order of",
             "//! `structure_features::NAMES`: every option's cost against pairs, which have none.",
             "//! Do not edit.", "",
             "use super::structure_model::{ALL_OPTIONS, Node, OptionTrees};", "",
             "/// Inputs the trees may read (`structure_features::INPUTS`).",
             f"pub(super) const INPUTS: usize = {inputs};", "",
             "/// Inputs every label had.", "#[rustfmt::skip]",
             f"pub(super) const ALWAYS_KNOWN: [u8; {len(known)}] = {known};", "",
             "/// Per option, in index order, its quality and instruction trees.",
             "#[rustfmt::skip]",
             "pub(super) const SETS: [[OptionTrees; ALL_OPTIONS]; 1] = [", "    ["]
    for o, models in enumerate(table):
        lines.append("        OptionTrees(")
        parts = [m.get_dump(dump_format="json") for m in models] if models else [[], []]
        if not models and o != REFERENCE:
            parts[0] = [json.dumps({"leaf": NEVER})]
        for dumps in parts:
            lines.append("            &[")
            lines += [f"                &[{rust_nodes(json.loads(d))}]," for d in dumps]
            lines.append("            ],")
        lines.append("        ),")
    return "\n".join([*lines, "    ],", "];"]) + "\n"


def rust_check(text: str, rows: Rows, rank: tuple[float, ...] = (0.25, 0.75)) -> str:
    """The encoder's test of the table `text`: the inputs' names, and labels with every input the
    trees read, with the scores the table's own reader gives them in binary32 (a second reading of the
    exported numbers, not the fit's)."""
    options = read_table(text)
    whole = np.flatnonzero(np.isfinite(rows.x[:, [i for i, n in enumerate(rows.names)
                                                  if n not in UNUSED]]).all(1))
    picked = whole[[int(r * (len(whole) - 1)) for r in rank]]
    names = "\n".join(f'    "{n}",' for n in rows.names)
    cases = []
    for i in picked:
        x, k = rows.x[i : i + 1].astype(np.float32), np.float32(rows.k[i])
        bits = [int((sum_trees(q, x) + k * sum_trees(c, x)).astype(np.float32).view(np.uint32)[0])
                for q, c in options]
        values = ", ".join("f32::NAN" if np.isnan(v) else rust_f32(v) for v in x[0])
        cases.append(f"    ([{values}], {rust_f32(k)}, [{', '.join(hex(b) for b in bits)}]),")
    return text + f"""
/// The inputs' names the table was fitted with, in its order.
#[cfg(test)]
pub(super) const NAMES: [&str; INPUTS] = [
{names}
];

/// Labels' inputs, a front slope and the bits of every option's score there, by
/// the trainer's reader (`eval/learned/structure_table.py`).
#[cfg(test)]
#[rustfmt::skip]
pub(super) const CHECKS: [([f32; INPUTS], f32, [u32; ALL_OPTIONS]); {len(cases)}] = [
{chr(10).join(cases)}
];
"""


def main() -> None:
    p = argparse.ArgumentParser(description=__doc__,
                                formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("labels", type=Path)
    p.add_argument("--out", type=Path, required=True)
    a = p.parse_args()
    data = json.loads(a.labels.read_text())
    devsets.require_active([r["clip"] for r in data["rows"]], "the structure choice's labels")
    rows = Rows.read(data)
    table = table_of(rows, np.ones(len(rows.x), bool))
    a.out.write_text(rust_check(rust_table(table, len(rows.names), always_known(rows)), rows))
    print(f"{len(rows.x)} rows of {len(set(rows.family))} families, "
          f"{sum(1 for m in table if m)} options fitted, {a.out}")


if __name__ == "__main__":
    main()

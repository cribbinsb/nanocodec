"""Train the learned temporal-layer decision (crates/nc-encoder/src/layer_model.rs) and write
its Rust table (docs/handoff/layer-decision-model.md).

    python3 eval/learned/layer_train.py OUT DATASET:CODEC:PRESET [DATASET:CODEC:PRESET ...]
        [--folds] [--seed 1]

Where it fits: `tools/dev/layer_truth.py` and `layer_features.py` make, per codec and preset,
the forced-arm labels (`labels-L-vs-F.parquet`) and the adaptive arm's decision-time inputs
(`features-A.parquet`); `tools/dev/layer_fit.py` compares models on them. This script fits the
one exported form, the integer network of the project's small-model pattern (as the stop
network, `stop_train.py`, `intnet.py`): INPUTS as bytes (each input mapped linearly from its
1st..99th percentile on the training rows to 0..127), 32 -> 8 clipped `ReLU` layers and one
linear output, trained in float and then quantisation-aware, run in the encoder by the nc-dsp
`nn_dense_*` kernels.

- **Target:** the cost of layering a block of BLOCK mini-GOPs against flat, c = -g + k cpu
  (`layer_fit.py` module doc), clipped to +-TARGET_CLIP; the encoder layers where the output is
  below minus the hysteresis margin and returns to flat above plus it (`layer_fit.TOGGLE_COST`,
  the switch experiments' cost of a change).
- **Inputs (INPUTS, in this order in the encoder):** the structure rule's running averages and
  the last frame's signal, the search's still evidence averaged over its last four readings,
  averages of both from the key to the decision, and the stream's bits per pixel, picture size
  and frame rate. No rate-control state (QP, buffer, key distance): those predict where an
  open-loop label's bits fall, not what layering does.
- **--folds:** also report the held-out result (5 folds by source family) of the quantised
  network against the adaptive rule's decisions.
"""

import argparse
import json
import os
import sys
from pathlib import Path

import numpy as np
import pandas as pd
import torch

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE.parents[1] / "tools" / "dev")]
import intnet  # noqa: E402
import layer_fit  # noqa: E402
import stop_train  # noqa: E402  (QuantNet, the table writer)

BLOCK = 4
TARGET_CLIP = 20.0
INPUTS = ["t_camera", "t_compensable", "t_still", "t_repeat", "t_static", "t_still_motion",
          "t_jitter", "camera", "compensable", "still", "static", "still_motion",
          "ev_moving_avg", "ev_support_avg", "ev_competitive_avg", "ev_isolated_avg",
          "ev_sad_gain_avg", "cum_t_static", "cum_t_compensable", "cum_t_still", "cum_t_camera",
          "cum_ev_moving_avg", "cum_ev_support_avg", "cum_ev_competitive_avg",
          "cum_ev_isolated_avg", "cum_ev_sad_gain_avg", "bpp", "log_pixels", "fps"]
#: An input not measured yet (no evidence reading, no noisy-still average) reads this before
#: scaling: below every measured value, so its byte is 0.
MISSING = -1.0
EPOCHS, QAT_EPOCHS = 30, 4
RATE, QAT_RATE = 3e-3, 3e-4
BATCH = 256
WEIGHT_DECAY = 1e-3
RUST_FILE = "layer_model_weights.rs"


def load(spec: str, features: list[str], block: int) -> pd.DataFrame:
    """One dataset's blocks of `block` mini-GOPs: labels, the inputs of each of the arms'
    logs in `features` (A: main's rule; M: the model on, its own inputs: the labels are open
    loop, the same for every arm's rows), the arm's decision, the source family."""
    path, codec, preset = spec.split(":")
    k = layer_fit.front_k(codec, preset)
    w = layer_fit.blocks(pd.read_parquet(Path(path) / "labels-L-vs-F.parquet"), block)
    w["c"] = -w.g + k * w.cpu  # the codec's own k, whatever the labels were written with
    parts = []
    for arm in features:
        f = pd.read_parquet(Path(path) / f"features-{arm}.parquet")
        parts.append(w.merge(f, on=["clip", "rung", "window"]).assign(arm=arm))
    w = pd.concat(parts).sort_values(["arm", "clip", "rung", "window"])
    return w.assign(codec=codec, preset=preset, k=k).reset_index(drop=True)


def scaling(x: np.ndarray) -> tuple[np.ndarray, np.ndarray]:
    """Per input the value that maps to 0 and the bytes per unit (1st..99th percentile)."""
    lo, hi = np.percentile(x, 1, axis=0), np.percentile(x, 99, axis=0)
    lo = np.maximum(lo, 0.0)  # MISSING stays at byte 0
    span = np.where(hi > lo, hi - lo, 1.0)
    return lo.astype(np.float32), (intnet.ACTIVATION_MAX / span).astype(np.float32)


def to_bytes(x: np.ndarray, lo: np.ndarray, per_unit: np.ndarray) -> np.ndarray:
    """As the encoder does it, in f32: round((v - lo) * per_unit), clamped to 0..=127."""
    v = (x.astype(np.float32) - lo) * per_unit
    return np.clip(np.floor(v + np.float32(0.5)), 0, intnet.ACTIVATION_MAX).astype(np.uint8)


def fit(x_bytes: np.ndarray, y: np.ndarray, seed: int) -> "stop_train.QuantNet":
    torch.manual_seed(seed)
    x = torch.tensor(x_bytes, dtype=torch.float32)
    model = stop_train.QuantNet((x.shape[1], *stop_train.HIDDEN, 1), x.mean(0), x.std(0))
    yt = torch.tensor(np.clip(y, -TARGET_CLIP, TARGET_CLIP), dtype=torch.float32)
    for epochs, rate, quantised in ((EPOCHS, RATE, False), (QAT_EPOCHS, QAT_RATE, True)):
        optimiser = torch.optim.AdamW(model.parameters(), lr=rate, weight_decay=WEIGHT_DECAY)
        for _ in range(epochs):
            order = torch.randperm(len(x))
            for start in range(0, len(x), BATCH):
                rows = order[start:start + BATCH]
                loss = ((model(x[rows], quantised)[:, 0] - yt[rows]) ** 2).mean()
                optimiser.zero_grad()
                loss.backward()
                optimiser.step()
                model.clamp_to_integer_range()
    return model


def predict(net: intnet.IntNet, x_bytes: np.ndarray) -> np.ndarray:
    return intnet.forward(net, x_bytes) / net.output_unit


def report(w: pd.DataFrame, pred: np.ndarray) -> dict:
    """Per dataset: realised estimates (layer_fit.policy_cost) of the network with hysteresis
    and of the adaptive rule, and their paired difference."""
    out = {}
    for (codec, preset), d in w[w.arm == "A"].groupby(["codec", "preset"]):
        p = pred[d.index]
        d = d.reset_index(drop=True)
        k = float(d.k.iloc[0])
        net = layer_fit.hysteresis(p, d, layer_fit.TOGGLE_COST)
        _, real = layer_fit.policy_cost(d, net, k)
        _, real_a = layer_fit.policy_cost(d, d.layered_now.values.astype(float), k)
        diff = (real - real_a).values
        lo, hi = layer_fit.bootstrap(diff)
        cls = d.groupby("clip").cls.first()
        out[f"{codec} {preset}"] = {
            "clips": int(real.size), "network": float(real.mean()), "adaptive": float(real_a.mean()),
            "difference": float(diff.mean()), "ci": [lo, hi], "layered": float(net.mean()),
            "per_class": (real - real_a).groupby(cls).mean().round(3).to_dict()}
    return out


def main() -> None:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    p.add_argument("out", type=Path)
    p.add_argument("datasets", nargs="+")
    p.add_argument("--seed", type=int, default=1)
    p.add_argument("--folds", action="store_true")
    p.add_argument("--features", default="A", help="the arms whose inputs are stacked (A,M)")
    p.add_argument("--block", type=int, default=BLOCK, help="mini-GOPs per labelled decision")
    p.add_argument("--exclude-fold", type=int,
                   help="train without this source-family fold (0-4): a measurement build "
                        "that codes only that fold's clips, for a held-out closed loop")
    p.add_argument("--data-name", default=Path.cwd().name,
                   help="the datasets' collection, for the table's record (default: this directory)")
    a = p.parse_args()
    a.out.mkdir(parents=True, exist_ok=True)
    w = pd.concat([load(s, a.features.split(","), a.block) for s in a.datasets],
                  ignore_index=True)
    if a.exclude_fold is not None:
        w = w[layer_fit.folds(w) != a.exclude_fold].reset_index(drop=True)
    x = w[INPUTS].astype(float).fillna(MISSING).values
    y = w.c.values
    # Paths by their last two parts only: the table records what was fitted, not where.
    argv = [str(Path(*Path(x).parts[-2:])) if os.sep in x else x for x in sys.argv[1:]]
    record = {"argv": ["eval/learned/layer_train.py", *argv], "seed": a.seed,
              "torch": torch.__version__, "datasets": a.datasets, "data_name": a.data_name, "blocks": len(w),
              "clips": int(w["clip"].nunique()),
              "excluded_fold": a.exclude_fold, "features": a.features, "block": a.block}
    if a.folds:
        fold = layer_fit.folds(w)
        pred = np.zeros(len(w))
        for k in range(5):
            tr = fold != k
            lo, per_unit = scaling(x[tr])
            net = fit(to_bytes(x[tr], lo, per_unit), y[tr], a.seed).to_intnet()
            pred[~tr] = predict(net, to_bytes(x[~tr], lo, per_unit))
        record["held_out"] = report(w, pred)
        print(json.dumps(record["held_out"], indent=1))
    lo, per_unit = scaling(x)
    x_bytes = to_bytes(x, lo, per_unit)
    net = fit(x_bytes, y, a.seed).to_intnet()
    intnet.save(os.path.join(a.out, "layer_net.npz"), net)
    rng = np.random.default_rng(a.seed)
    vectors = np.concatenate([np.zeros((1, len(INPUTS)), np.uint8),
                              np.full((1, len(INPUTS)), intnet.ACTIVATION_MAX, np.uint8),
                              x_bytes[np.sort(rng.choice(len(x_bytes), 6, replace=False))]])
    outputs = intnet.forward(net, vectors)
    doc = rust_doc(net, record)
    source = stop_train.rust_source(net, doc, vectors, outputs)
    source = source.replace("pub(super) const OUTPUT_ONE",
                            scaling_table(lo, per_unit) + "pub(super) const OUTPUT_ONE", 1)
    (a.out / RUST_FILE).write_text(source)
    (a.out / "layer_training.json").write_text(json.dumps(record, indent=1, default=float))


def scaling_table(lo: np.ndarray, per_unit: np.ndarray) -> str:
    def row(values):
        return ", ".join(np.format_float_positional(np.float32(v), unique=True, trim="0")
                         for v in values)
    # The shortest literal of each f32 scaling; the generated literals are not read by hand.
    allow = "#[allow(clippy::unreadable_literal)]\n"
    return (f"#[rustfmt::skip]\n{allow}pub(super) const INPUT_ZERO: [f32; INPUT_COUNT] = [{row(lo)}];\n"
            f"#[rustfmt::skip]\n{allow}pub(super) const INPUT_PER_UNIT: [f32; INPUT_COUNT] = "
            f"[{row(per_unit)}];\n")


def rust_doc(net: intnet.IntNet, record: dict) -> list[str]:
    lines = [
        "Weights of the learned temporal-layer decision (GENERATED by",
        "`eval/learned/layer_train.py`: do not edit; regenerate).",
        "",
        *stop_train.wrap(
            f"Network {' -> '.join(map(str, net.sizes))}, clipped `ReLU` in 0..=127, int8 "
            "weights, run by the nc-dsp network kernels; inputs in the order of "
            "`layer_model.rs` `LayerModel::inputs`, each byte `round((v - INPUT_ZERO) * INPUT_PER_UNIT)` "
            "clamped to 0..=127. `OUTPUT_ONE` output units are 1.0 of the predicted cost (%, "
            "the inclusion gate's units) of layering a block of 4 mini-GOPs against flat.", ""),
        "",
        *stop_train.wrap(f"- Run: `{' '.join(record['argv'])}`, seed {record['seed']}, torch "
                         f"{record['torch']}; {record['blocks']} blocks of {record['clips']} "
                         f"graded pool clips (dataset `{record['data_name']}`: forced-arm "
                         "labels, `tools/dev/layer_truth.py`).", ""),
    ]
    if record.get("excluded_fold") is not None:
        lines += stop_train.wrap(f"- MEASUREMENT BUILD: trained without source-family fold "
                                 f"{record['excluded_fold']} (codes only that fold's clips in a "
                                 "held-out closed loop); never shipped.", "")
    for name, h in record.get("held_out", {}).items():
        lines += stop_train.wrap(
            f"- Held out by source family, {name}: realised estimate {h['network']:+.2f} against "
            f"the adaptive rule's {h['adaptive']:+.2f} (difference {h['difference']:+.2f}, 95 % "
            f"[{h['ci'][0]:+.2f}, {h['ci'][1]:+.2f}]).", "")
    return [*lines, *stop_train.bounds_lines(net)]


if __name__ == "__main__":
    main()

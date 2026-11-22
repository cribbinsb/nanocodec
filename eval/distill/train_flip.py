"""The distilled partition guide: a tiny integer network that tells a fast rung where to
change its plan's leaf / split choice to the one the slowest rung's search would code,
without a trial (docs/analysis/distill-fast-2026-11-22.md section 2).

    systemd-run --user --scope -p MemoryMax=8G nice -n 10 \\
        python3 -m distill.train_flip --version v0 --codec av1 --rungs medium,fast,faster \\
        --seed nn-fast-1 --out ~/nanocodec-data/work/nn-fast/models/flip-av1.json

Data: the nn dataset's ungated search twins of the fast rungs (nceval.nndata, the only
reader; `planner.rd_split=1` with the gates off, so every planned node also coded its
alternative). One row per node the planner weighed both ways (`has_inputs`), on inter
frames: its eleven planner inputs (`trial_inputs.rs`, the exact bytes the encoder computes)
and the coded J of the planned choice and of the other one (leaf against quad split). The
flip's value is the J it saves, per sample in units of the frame's lambda.

The network is the nc-dsp `nn` kernels' arithmetic exactly (branch nn-kernel): inputs
0..127 padded to 32, int8 weights, int32 bias, `clamp(sum >> SHIFT, 0, 127)`, then a
linear int32 output. It is trained quantisation-aware (rounded weights and floored
activations in the forward pass, straight-through gradients) as a gain-weighted
classifier: flip or keep, each node weighted by the J at stake. The rung's price is the
output threshold, chosen on the training side; the held-out side (whole source groups,
nceval.nndata.split_of) reports:

- the share of the oracle's flip gain kept (sum of the J saved by the flips it makes,
  losses included, over the J the right flips would save), and the flip rate;
- the same for the rule baseline (flip where the planner's margin is under a threshold);
- per content class, the share kept and the worst class.

The record (`--out`) holds the integer weights, the threshold, the dataset version and
manifest hash, the seed, this script's path and git commit, and every number above.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path

import numpy as np

#: The loader lives on branch nn-labels until it lands; its eval/ tree is imported.
DEFAULT_NNDATA_TREE = Path.home() / "nanocodec-data/worktrees/nn-labels/eval"
INPUTS = 11
#: nc-dsp nn: a dense layer's input count is a multiple of this.
INPUT_ALIGN = 32
HIDDEN = (32, 8)
#: Weight scale (int8 = round(64 w)) and the matching activation shift (>> 6).
WEIGHT_SCALE = 64.0
SHIFT = 6
ACT_MAX = 127.0
SLOT_LEAF, SLOT_SPLIT = 0, 1
EPOCHS = 30
BATCH = 4096
LEARNING_RATE = 3e-3


@dataclass
class Rows:
    x: np.ndarray        # (N, 11) uint8 planner inputs
    gain: np.ndarray     # (N,) J the flip saves, per sample over lambda (negative: loses)
    margin: np.ndarray   # (N,) the planner's margin
    clip: np.ndarray     # (N,) clip name
    cls: np.ndarray      # (N,) content class
    rung: np.ndarray     # (N,) preset


def load_rows(shards, codec: str, rungs: set[str]) -> Rows:
    parts = []
    for shard in shards:
        job = shard.meta["job"]
        if job["codec"] != codec or job["preset"] not in rungs:
            continue
        if "planner.rd_split=1" not in " ".join(job.get("params", [])):
            continue  # only the search twins code both choices
        frame, node = shard["frame"], shard["node"]
        lam = dict(zip(frame["index"].tolist(), frame["lambda"].tolist()))
        key = dict(zip(frame["index"].tolist(), frame["key"].tolist()))
        planned = node["planned"].astype(int)
        cost = node["cost"]
        use = (node["has_inputs"] == 1) & np.isin(planned, (SLOT_LEAF, SLOT_SPLIT))
        use &= np.array([not key[f] for f in node["frame"].tolist()], bool)
        idx = np.nonzero(use)[0]
        here = cost[idx, planned[idx]]
        other = cost[idx, 1 - planned[idx]]
        ok = np.isfinite(here) & np.isfinite(other)
        idx, here, other = idx[ok], here[ok], other[ok]
        area = (1 << (2 * node["log2"][idx].astype(np.int64))).astype(np.float64)
        lam_row = np.array([lam[f] for f in node["frame"][idx].tolist()])
        meta = job["clip_meta"]
        n = len(idx)
        parts.append(Rows(node["inputs"][idx].astype(np.uint8),
                          (here - other) / (area * np.maximum(lam_row, 1e-9)),
                          node["plan_margin"][idx].astype(np.float64),
                          np.full(n, meta["name"]), np.full(n, meta.get("content_class", "?")),
                          np.full(n, job["preset"])))
    if not parts:
        raise SystemExit(f"no {codec} search-twin nodes for rungs {sorted(rungs)}")
    return Rows(*(np.concatenate([getattr(p, f) for p in parts])
                  for f in Rows.__dataclass_fields__))


def subset(rows: Rows, mask: np.ndarray) -> Rows:
    return Rows(*(getattr(rows, f)[mask] for f in Rows.__dataclass_fields__))


def kept_share(gain: np.ndarray, flip: np.ndarray) -> float:
    """The J the flips save (losses included) over what the right flips would save."""
    best = gain[gain > 0].sum()
    return float(gain[flip].sum() / best) if best > 0 else float("nan")


# --- the network --------------------------------------------------------------------

def build(torch):
    nn = torch.nn

    class Quantised(nn.Module):
        """The nc-dsp nn arithmetic with straight-through rounding."""

        def __init__(self):
            super().__init__()
            sizes = (INPUTS, *HIDDEN, 1)
            self.layers = nn.ModuleList(nn.Linear(a, b) for a, b in zip(sizes, sizes[1:]))

        @staticmethod
        def ste(x, q):
            return x + (q - x).detach()

        def forward(self, x):
            for i, layer in enumerate(self.layers):
                w = self.ste(layer.weight, torch.clamp(torch.round(layer.weight * WEIGHT_SCALE),
                                                       -128, 127) / WEIGHT_SCALE)
                b = self.ste(layer.bias, torch.round(layer.bias * WEIGHT_SCALE) / WEIGHT_SCALE)
                x = x @ w.t() + b
                if i + 1 < len(self.layers):
                    x = self.ste(x, torch.floor(x)).clamp(0.0, ACT_MAX)
            return x.squeeze(-1)

        def integer(self) -> list[dict]:
            out = []
            for layer in self.layers:
                w = torch.clamp(torch.round(layer.weight * WEIGHT_SCALE), -128, 127)
                b = torch.round(layer.bias * WEIGHT_SCALE)
                out.append({"weights": w.int().tolist(), "bias": b.int().tolist()})
            return out

    return Quantised


def integer_forward(layers: list[dict], x: np.ndarray) -> np.ndarray:
    """What the encoder computes: int8 weights, int32 sums, `clamp(s >> 6, 0, 127)`."""
    a = x.astype(np.int64)
    for i, layer in enumerate(layers):
        s = a @ np.array(layer["weights"], np.int64).T + np.array(layer["bias"], np.int64)
        a = np.clip(s >> SHIFT, 0, int(ACT_MAX)) if i + 1 < len(layers) else s
    return a[:, 0]


def train(train_rows: Rows, seed: int, device: str):
    import torch
    torch.manual_seed(seed)
    model = build(torch)().to(device)
    x = torch.tensor(train_rows.x, dtype=torch.float32, device=device)
    target = torch.tensor(train_rows.gain > 0, dtype=torch.float32, device=device)
    weight = torch.tensor(np.abs(train_rows.gain), dtype=torch.float32, device=device)
    weight = weight / weight.mean()
    opt = torch.optim.Adam(model.parameters(), lr=LEARNING_RATE)
    generator = torch.Generator(device="cpu").manual_seed(seed)
    for _ in range(EPOCHS):
        order = torch.randperm(len(x), generator=generator).to(device)
        for start in range(0, len(x), BATCH):
            batch = order[start:start + BATCH]
            # Output in sixty-fourths: the logit is the integer output over the scale.
            logit = model(x[batch]) / WEIGHT_SCALE
            loss = (torch.nn.functional.binary_cross_entropy_with_logits(
                logit, target[batch], reduction="none") * weight[batch]).mean()
            opt.zero_grad()
            loss.backward()
            opt.step()
    return model.integer()


def best_threshold(scores: np.ndarray, gain: np.ndarray) -> float:
    """The price: the output threshold that keeps the most of the training gain."""
    candidates = np.unique(np.quantile(scores, np.linspace(0.5, 1.0, 201)))
    kept = [kept_share(gain, scores > t) for t in candidates]
    return float(candidates[int(np.nanargmax(kept))])


def report(rows: Rows, flip: np.ndarray) -> dict:
    classes = {}
    for c in sorted(set(rows.cls.tolist())):
        m = rows.cls == c
        classes[c] = round(kept_share(rows.gain[m], flip[m]), 4)
    by_rung = {r: round(kept_share(rows.gain[rows.rung == r], flip[rows.rung == r]), 4)
               for r in sorted(set(rows.rung.tolist()))}
    worst = min(classes.items(), key=lambda kv: kv[1]) if classes else None
    return {"kept": round(kept_share(rows.gain, flip), 4), "flip_rate": round(float(flip.mean()), 4),
            "right_flip_rate": round(float((rows.gain > 0).mean()), 4), "nodes": len(rows.gain),
            "clips": len(set(rows.clip.tolist())), "by_rung": by_rung, "by_class": classes,
            "worst_class": worst}


def git_commit() -> str:
    done = subprocess.run(["git", "-C", str(Path(__file__).parent), "rev-parse", "HEAD"],
                          capture_output=True, text=True)
    return done.stdout.strip()


def main() -> None:
    p = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    p.add_argument("--version", required=True, help="nn dataset version (or a run directory)")
    p.add_argument("--codec", required=True)
    p.add_argument("--rungs", default="medium,fast,faster")
    p.add_argument("--seed", default="nn-fast-1")
    p.add_argument("--out", required=True, type=Path)
    p.add_argument("--nndata-tree", type=Path, default=DEFAULT_NNDATA_TREE)
    p.add_argument("--no-check", action="store_true", help="skip the manifest check")
    p.add_argument("--device", default="cuda")
    args = p.parse_args()
    sys.path.insert(0, str(args.nndata_tree))
    from nceval import nndata  # noqa: E402 (the loader's tree, above)

    path = Path(args.version)
    if path.is_dir():
        shards = [nndata.load(d) for d in sorted(path.iterdir()) if (d / "meta.json").is_file()]
        manifest = None
    else:
        shards = nndata.load_version(args.version, check=not args.no_check)
        mf = nndata.ROOT / args.version / "manifest.json"
        manifest = hashlib.sha256(mf.read_bytes()).hexdigest() if mf.is_file() else None
    rows = load_rows(shards, args.codec, set(args.rungs.split(",")))
    sides = nndata.split_of(shards, seed=args.seed)
    held = np.array([sides.get(c) == nndata.HELD_OUT for c in rows.clip.tolist()])
    fit, test = subset(rows, ~held), subset(rows, held)
    seed = int(hashlib.sha256(args.seed.encode()).hexdigest()[:8], 16)
    layers = train(fit, seed, args.device)
    fit_scores = integer_forward(layers, fit.x)
    threshold = best_threshold(fit_scores, fit.gain)
    margins = np.unique(np.quantile(fit.margin, np.linspace(0, 1, 101)))
    rule = float(margins[int(np.nanargmax([kept_share(fit.gain, fit.margin < m) for m in margins]))])
    result = {
        "script": "eval/distill/train_flip.py", "commit": git_commit(), "seed": args.seed,
        "dataset": {"version": args.version, "manifest_sha256": manifest,
                    "shards": len(shards)},
        "codec": args.codec, "rungs": args.rungs.split(","),
        "network": {"inputs": INPUTS, "input_align": INPUT_ALIGN, "hidden": HIDDEN,
                    "shift": SHIFT, "layers": layers, "threshold": threshold,
                    "macs": INPUT_ALIGN * HIDDEN[0] + INPUT_ALIGN * HIDDEN[1] + INPUT_ALIGN},
        "fit": report(fit, fit_scores > threshold),
        "heldout": report(test, integer_forward(layers, test.x) > threshold),
        "rule": {"margin_below": rule, "fit": report(fit, fit.margin < rule),
                 "heldout": report(test, test.margin < rule)},
    }
    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text(json.dumps(result, indent=1))
    h, r = result["heldout"], result["rule"]["heldout"]
    print(f"{args.codec} {args.rungs}: held-out {h['nodes']} nodes / {h['clips']} clips; "
          f"network keeps {h['kept']:.1%} at flip rate {h['flip_rate']:.1%} (right flips "
          f"{h['right_flip_rate']:.1%}); margin rule keeps {r['kept']:.1%}; by rung "
          f"{h['by_rung']}; worst class {h['worst_class']}")


if __name__ == "__main__":
    main()

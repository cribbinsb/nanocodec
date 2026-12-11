"""The learned size model's specification: its inputs, its two networks, its online correction and
the Rust export (crates/nc-encoder/src/rate_control/size_model/: learned.rs, stage2.rs, weights.rs,
key_weights.rs, train_range.rs).

Moved here unchanged in substance from the throwaway scripts that made the shipped weights
(/mldata/nanocodec-datasets/rc-size-model-20261208/scripts/export.py, export7.py, ablate.py;
~/nanocodec-data/scratch/default-switch-audit/refit/refit_real.py; and
/mldata/nanocodec-datasets/rc-size-model-coverage-20261208/scripts/keyexport_mlp.py), so a refit is
reproducible from the repository. One change of derivation: `not_referenced` reads the row's own
`nref` column where the table has it (a capture whose structure the encoder chose per section), and
the old rule (an L1T3 stream's top layer) where it does not.

  - Inter model: ln(first-coding bits / luma pixel) at a candidate step. Stage 1 (MLP16 on
    S1_NAMES), plus a per-slot EMA of its log error (EMA_WEIGHT, a slot's first observation at full
    weight) = F; stage 2 (MLP8 on S2_NAMES: the previous coded pictures) corrects F by g.
  - Key model: MLP8 on KEY_NAMES -> ln bits per pixel of a key picture's first coding.
"""

from __future__ import annotations

import numpy as np
import pandas as pd
from sklearn.neural_network import MLPRegressor

CODECS = ["h264", "hevc", "av1", "vp9", "vvc", "av2"]
#: Per-sample zero-motion SAD bin edges of the histogram (the rate log's `zero_sad_bins`).
EDGES = np.array([0.5, 1, 2, 4, 8, 16, 32])
#: below_step_j: share of cells under step / 2^j.
ZS_SHIFTS = [2, 3, 4, 5, 6]
#: SAD log offset (per-sample levels).
OFFSET = 0.05
NAMES = (["ln_step", "ln_mc_sad", "ln_zero_sad", "ln_source_change", "ln_intra_var",
          "low_motion", "camera_motion", "compensable", "ln_ref_step_ratio",
          "layer0", "layer1", "layer2", "base_role", "not_referenced"]
         + [f"codec_{c}" for c in CODECS] + [f"hist{i}" for i in range(8)]
         + [f"below_step_{j}" for j in ZS_SHIFTS])
#: Stage 1 drops the motion shares (export7).
DROPPED = {"low_motion", "camera_motion", "compensable"}
COLS = [i for i, n in enumerate(NAMES) if n not in DROPPED]
S1_NAMES = [NAMES[i] for i in COLS] + ["ln_pixels"]
S2_NAMES = ["prev_moved_vs_F", "prev_r", "last_r", "any_moved_vs_F", "prev_skip", "d_below4",
            "d_ln_mc_sad", "d_ln_zero_sad", "d_ln_source_change", "has_prev", "inter_index",
            "ln_pixels"]
KEY_NAMES = ["ln_step", "ln_cell_sd", "ln_pixels"] + [f"codec_{c}" for c in CODECS]
EMA_WEIGHT = 0.2
#: Moves a previous picture's ln bpp to this picture's step (stage 2).
PREV_SLOPE = 1.7
#: Stage 2's inter index is capped here.
MAX_INTER_INDEX = 8


def below(hist: np.ndarray, x: np.ndarray) -> np.ndarray:
    """Share of cells whose per-sample zero-motion SAD is below x: the cumulative histogram,
    linear in log2(x) between the points (0.125, 0), (EDGES[k], sum h0..hk), clamped at the ends."""
    cum = np.concatenate([np.zeros((len(hist), 1)), np.cumsum(hist, axis=1)[:, :7]], axis=1)
    edges = np.concatenate([[-3.0], np.log2(EDGES)])
    lx = np.clip(np.log2(np.maximum(x, 1e-9)), edges[0], edges[-1])
    j = np.clip(np.searchsorted(edges, lx, side="right") - 1, 0, len(edges) - 2)
    f = (lx - edges[j]) / (edges[j + 1] - edges[j])
    r = np.arange(len(hist))
    return cum[r, j] * (1 - f) + cum[r, j + 1] * f


def features(d: pd.DataFrame, step: np.ndarray) -> np.ndarray:
    """Every input of NAMES from the table's rate-log columns at candidate `step`."""
    out = np.zeros((len(d), len(NAMES)))
    out[:, 0] = np.log(step)
    zms = d.zms.fillna(0).clip(lower=0).to_numpy()
    out[:, 1] = np.log(d.mcs.fillna(d.zms).fillna(0).clip(lower=0).to_numpy() + OFFSET)
    out[:, 2] = np.log(zms + OFFSET)
    out[:, 3] = np.log(d.scs.fillna(0).clip(lower=0).to_numpy() + OFFSET)
    out[:, 4] = np.log(d["var"].fillna(0).clip(lower=0).to_numpy() + 1)
    out[:, 5] = d.lms.fillna(0).to_numpy()
    out[:, 6] = d.cam.fillna(0).to_numpy()
    out[:, 7] = d.comp.fillna(0).to_numpy()
    ref = d.ref_step.to_numpy(float)
    out[:, 8] = np.where(np.isnan(ref), 0.0, np.log(np.where(np.isnan(ref), 1, ref) / step))
    t = d.t.to_numpy()
    out[:, 9], out[:, 10], out[:, 11] = (t == 0), (t == 1), (t >= 2)
    out[:, 12] = d.cadence.fillna("").str.startswith("b").to_numpy()
    old_rule = ((d["T"] == 3) & (d.t == 2)).to_numpy()
    out[:, 13] = d["nref"].fillna(pd.Series(old_rule, index=d.index)).to_numpy(float) \
        if "nref" in d else old_rule
    for i, c in enumerate(CODECS):
        out[:, 14 + i] = (d.codec == c).to_numpy()
    hist = d[[f"zh{i}" for i in range(8)]].fillna(0).to_numpy(float)
    total = hist.sum(1, keepdims=True)
    total[total == 0] = 1
    hist = hist / total
    out[:, 20:28] = hist
    for k, j in enumerate(ZS_SHIFTS):
        out[:, 28 + k] = below(hist, step / 2 ** j)
    return out


def stage1_inputs(d: pd.DataFrame) -> np.ndarray:
    return np.hstack([features(d, d.first_step.to_numpy())[:, COLS],
                      np.log(d.px.to_numpy(float))[:, None]])


def _ema_kernel(sid, slot, y, pred, w, n_slots):
    out = pred.copy()
    current = np.zeros(n_slots)
    seen = np.zeros(n_slots, np.bool_)
    last, prev_sid = 0.0, -1
    for i in range(len(sid)):
        if sid[i] != prev_sid:  # a new stream: no history
            seen[:] = False
            last, prev_sid = 0.0, sid[i]
        k = slot[i]
        cur = current[k] if seen[k] else last
        out[i] = pred[i] + cur
        r = y[i] - pred[i]
        cur = cur + w * (r - cur) if seen[k] else r
        current[k], seen[k], last = cur, True, cur
    return out


try:
    import numba
    _ema_kernel = numba.njit(cache=True)(_ema_kernel)
except ImportError:  # the plain-Python loop: the same arithmetic, slower
    pass


def ema_full(d: pd.DataFrame, pred: np.ndarray, w: float = EMA_WEIGHT) -> np.ndarray:
    """Stage 1 plus the online correction: per (stream, slot) an EMA of the log error, a slot's first
    observation taking the stream's last correction (d sorted by stream then frame)."""
    codes, _ = pd.factorize(d.slot)
    return _ema_kernel(d.sid.to_numpy(np.int64), codes.astype(np.int64), d.y.to_numpy(np.float64),
                       np.asarray(pred, np.float64), float(w), int(codes.max()) + 1 if len(codes) else 1)


def ema_full_reference(d: pd.DataFrame, pred: np.ndarray, w: float = EMA_WEIGHT) -> np.ndarray:
    """The original loop (kept as the kernel's reference in its check)."""
    out = pred.copy()
    current, last = {}, {}
    for i, (sid, slot, y) in enumerate(zip(d.sid.to_numpy(), d.slot.to_numpy(), d.y.to_numpy())):
        key = (sid, slot)
        cur = current.get(key, last.get(sid, 0.0))
        out[i] = pred[i] + cur
        r = y - pred[i]
        cur = r if key not in current else cur + w * (r - cur)
        current[key] = cur
        last[sid] = cur
    return out


def stage2_inputs(d: pd.DataFrame, F: np.ndarray, r: np.ndarray) -> np.ndarray:
    """Previous same-stream facts (d sorted by stream then frame); F the stage-1 forecast with the
    EMA, r = y - F of each picture (known once it is coded); ln pixels last."""
    d = d.assign(F=F, r=r, ls=np.log(d.first_step))
    x0 = features(d, d.first_step.to_numpy())
    d["lmcs"], d["lzms"], d["lscs"], d["b4"] = x0[:, 1], x0[:, 2], x0[:, 3], x0[:, 30]
    by_slot, by_stream = d.groupby(["sid", "slot"], sort=False), d.groupby("sid", sort=False)
    for c in ("y", "ls", "skip", "lmcs", "lzms", "lscs", "b4", "r"):
        d["p_" + c] = by_slot[c].shift(1)
    for c in ("r", "y", "ls"):
        d["q_" + c] = by_stream[c].shift(1)
    out = pd.DataFrame({
        "prev_moved_vs_F": d.p_y + PREV_SLOPE * (d.p_ls - d.ls) - d.F, "prev_r": d.p_r,
        "last_r": d.q_r, "any_moved_vs_F": d.q_y + PREV_SLOPE * (d.q_ls - d.ls) - d.F,
        "prev_skip": d.p_skip, "d_below4": d.b4 - d.p_b4, "d_ln_mc_sad": d.lmcs - d.p_lmcs,
        "d_ln_zero_sad": d.lzms - d.p_lzms, "d_ln_source_change": d.lscs - d.p_lscs,
        "has_prev": d.p_y.notna().astype(float),
        "inter_index": np.minimum(d.inter_idx, MAX_INTER_INDEX)})
    return np.hstack([out.fillna(0).to_numpy(), np.log(d.px.to_numpy(float))[:, None]])


def key_inputs(k: pd.DataFrame) -> np.ndarray:
    return np.column_stack([np.log(k["first_step"]), np.log1p(k["cell_sd"]), np.log(k["w"] * k["h"])]
                           + [(k["codec"] == c).to_numpy(float) for c in CODECS])


class Net:
    """Clamp to the 0.1-99.9 percentiles (KEY: `clip_pct`), standardise, one ReLU hidden layer,
    linear output: the form learned.rs and network.rs evaluate."""

    def __init__(self, hidden: int, alpha: float = 1e-3, max_iter: int = 80, batch_size="auto",
                 clip_pct: float = 0.1):
        self.hidden, self.alpha, self.max_iter = hidden, alpha, max_iter
        self.batch_size, self.clip_pct = batch_size, clip_pct

    def fit(self, X: np.ndarray, y: np.ndarray) -> "Net":
        self.lo = np.percentile(X, self.clip_pct, 0)
        self.hi = np.percentile(X, 100 - self.clip_pct, 0)
        Xc = np.clip(X, self.lo, self.hi)
        self.mean, self.scale = Xc.mean(0), Xc.std(0)
        self.scale[self.scale < 1e-6] = 1
        self.net = MLPRegressor((self.hidden,), alpha=self.alpha, max_iter=self.max_iter,
                                early_stopping=True, random_state=0, batch_size=self.batch_size,
                                learning_rate_init=3e-3)
        self.net.fit((Xc - self.mean) / self.scale, y)
        return self

    def predict(self, X: np.ndarray) -> np.ndarray:
        Z = (np.clip(X, self.lo, self.hi) - self.mean) / self.scale
        W1, W2 = self.net.coefs_
        b1, b2 = self.net.intercepts_
        return (np.maximum(Z @ W1 + b1, 0) @ W2 + b2).ravel()


class DeepNet:
    """The same form as `Net` (clamp to the 0.1-99.9 percentiles, standardise, ReLU hidden layers,
    linear output) with any number of hidden layers, fitted with Adam and weight decay in torch
    (the PC's GPU where free, else the CPU), early-stopped on a seeded 10 % of the training rows.
    `hidden` is a tuple of layer widths: (16,) is the shipped stage 1's form."""

    def __init__(self, hidden: tuple[int, ...], weight_decay: float = 1e-4, epochs: int = 40,
                 batch: int = 4096, lr: float = 3e-3, patience: int = 4, clip_pct: float = 0.1, seed: int = 0,
                 monotone=None, monotone_weight: float = 30.0, signs=None, min_slope: float = 0.0):
        self.hidden, self.weight_decay, self.epochs = tuple(hidden), weight_decay, epochs
        self.batch, self.lr, self.patience, self.clip_pct, self.seed = batch, lr, patience, clip_pct, seed
        # monotone(X_raw_tensor, delta) -> the same rows at a step exp(delta) coarser: the forecast
        # must not rise with the step (more bits at a coarser step is wrong, and the controller's
        # level solve and key retries invert the forecast in the step)
        self.monotone, self.monotone_weight = monotone, monotone_weight
        # signs (one per input: -1 / +1 the input's weights are kept <= 0 / >= 0, 0 free) with every
        # later layer's weights >= 0: the output is monotone in the signed inputs BY CONSTRUCTION
        # (each first-layer unit monotone, ReLU monotone, non-negative combinations after it)
        self.signs = None if signs is None else np.asarray(signs, np.float32)
        # min_slope > 0: a linear term in ln step (input 0) added to the output, its slope at most
        # -min_slope ln per ln step BY CONSTRUCTION, so the forecast keeps falling over the whole
        # fitted range (the ReLU part alone can go flat at coarse steps once its units shut off,
        # and the level solve then finds no coarser step that costs less: 2026-12-10)
        self.min_slope = min_slope

    def fit(self, X: np.ndarray, y: np.ndarray) -> "DeepNet":
        import torch
        self.lo = np.percentile(X, self.clip_pct, 0)
        self.hi = np.percentile(X, 100 - self.clip_pct, 0)
        Xc = np.clip(X, self.lo, self.hi)
        self.mean, self.scale = Xc.mean(0), Xc.std(0)
        self.scale[self.scale < 1e-6] = 1
        Z = ((Xc - self.mean) / self.scale).astype(np.float32)
        dev = "cuda" if torch.cuda.is_available() else "cpu"
        g = torch.Generator().manual_seed(self.seed)
        torch.manual_seed(self.seed)
        sizes = [Z.shape[1], *self.hidden, 1]
        layers = []
        for i in range(len(sizes) - 1):
            layers.append(torch.nn.Linear(sizes[i], sizes[i + 1]))
            if i < len(sizes) - 2:
                layers.append(torch.nn.ReLU())
        net = torch.nn.Sequential(*layers).to(dev)
        if self.signs is not None:
            from torch.nn.utils import parametrize
            sign = torch.tensor(self.signs, device=dev)

            class FirstLayer(torch.nn.Module):
                def forward(self, w):
                    return torch.where(sign == 0, w, sign * torch.nn.functional.softplus(w))

            class NonNegative(torch.nn.Module):
                def forward(self, w):
                    return torch.nn.functional.softplus(w)
            linear = [m for m in net if isinstance(m, torch.nn.Linear)]
            parametrize.register_parametrization(linear[0], "weight", FirstLayer())
            for m in linear[1:]:
                parametrize.register_parametrization(m, "weight", NonNegative())
            # start each constrained weight at the default initialisation's magnitude (softplus of a
            # raw 0 is 0.69 for every weight: the net started far off and early-stopped there)
            with torch.no_grad():
                for i, m in enumerate(linear):
                    raw = m.parametrizations.weight.original
                    target = raw.abs().clamp(min=1e-3)
                    inverse = torch.log(torch.expm1(target))
                    raw.copy_(torch.where(sign == 0, raw, inverse) if i == 0 else inverse)
        skip_raw = torch.zeros(1, device=dev, requires_grad=True)
        hi_step = float(self.hi[0])
        z_step_hi = (hi_step - float(self.mean[0])) / float(self.scale[0])

        def skip(z):  # -(min_slope + softplus) x (ln step - hi), in standardised units
            slope = self.min_slope + torch.nn.functional.softplus(skip_raw) if self.min_slope > 0 else 0.0
            return slope * float(self.scale[0]) * (z_step_hi - z[:, 0]) if self.min_slope > 0 else 0.0

        def forward(z):
            return net(z).squeeze(1) + skip(z)
        params = list(net.parameters()) + ([skip_raw] if self.min_slope > 0 else [])
        opt = torch.optim.AdamW(params, lr=self.lr, weight_decay=self.weight_decay)
        perm = torch.randperm(len(Z), generator=g)
        n_val = max(1, len(Z) // 10)
        val, tr = perm[:n_val], perm[n_val:]
        Zt, yt = torch.tensor(Z, device=dev), torch.tensor(y.astype(np.float32), device=dev)
        Xr = torch.tensor(X.astype(np.float32), device=dev) if self.monotone else None
        lo, hi = (torch.tensor(v.astype(np.float32), device=dev) for v in (self.lo, self.hi))
        mean, scale = (torch.tensor(v.astype(np.float32), device=dev) for v in (self.mean, self.scale))

        def standardised(raw):
            return (torch.minimum(torch.maximum(raw, lo), hi) - mean) / scale
        best, best_state, bad = float("inf"), None, 0
        for _ in range(self.epochs):
            order = tr[torch.randperm(len(tr), generator=g)].to(dev)
            net.train()
            for s0 in range(0, len(order), self.batch):
                b = order[s0:s0 + self.batch]
                out = forward(Zt[b])
                loss = torch.nn.functional.mse_loss(out, yt[b])
                if self.monotone:
                    # pairs over the WHOLE fitted step range, not only near the coded step: the
                    # encoder's solve sweeps the range, so a rise far from the data still matters
                    i_step = 0
                    lo_s, hi_s = float(self.lo[i_step]), float(self.hi[i_step])
                    target = lo_s + (hi_s - lo_s) * torch.rand(len(b), 1, device=dev)
                    delta = target - Xr[b][:, i_step:i_step + 1]
                    moved = forward(standardised(self.monotone(Xr[b], delta)))
                    direction = torch.sign(delta.squeeze(1))
                    loss = loss + self.monotone_weight * torch.relu(direction * (moved - out)).pow(2).mean()
                opt.zero_grad(); loss.backward(); opt.step()
            net.eval()
            with torch.no_grad():
                v = torch.nn.functional.mse_loss(forward(Zt[val.to(dev)]), yt[val.to(dev)]).item()
            if v < best - 1e-5:
                best, bad = v, 0
                best_state = [(m.weight.detach().cpu().clone(), m.bias.detach().cpu().clone())
                              for m in net if isinstance(m, torch.nn.Linear)]
                best_slope = (self.min_slope + torch.nn.functional.softplus(skip_raw)).item() if self.min_slope > 0 else 0.0
            else:
                bad += 1
                if bad >= self.patience:
                    break
        # the effective weights (after any sign parametrisation): what the export writes
        self.weights = [w.numpy() for w, _ in best_state]
        self.biases = [b.numpy() for _, b in best_state]
        self.slope = best_slope
        if best_slope > 0:
            self._fold_skip(best_slope, z_step_hi)
        return self

    def _fold_skip(self, slope: float, z_step_hi: float) -> None:
        """The linear ln-step term written as one more ReLU unit carried through every layer: a
        first-layer unit (z_step_hi - z_step) >= 0 over the clamped range, passed on unchanged by
        an identity unit in each later hidden layer, weighted slope x scale at the output; the same
        function, in the form network.rs evaluates."""
        n_in = self.weights[0].shape[1]
        W, b = self.weights[0], self.biases[0]
        row = np.zeros((1, n_in), np.float32)
        row[0, 0] = -1.0
        self.weights[0] = np.vstack([W, row])
        self.biases[0] = np.append(b, np.float32(z_step_hi))
        for i in range(1, len(self.weights)):
            W, b = self.weights[i], self.biases[i]
            W = np.hstack([W, np.zeros((W.shape[0], 1), np.float32)])
            last = i == len(self.weights) - 1
            new_row = np.zeros((1, W.shape[1]), np.float32)
            new_row[0, -1] = slope * float(self.scale[0]) if last else 1.0
            if last:
                W[0, -1] = new_row[0, -1]
                self.weights[i], self.biases[i] = W, b
            else:
                self.weights[i] = np.vstack([W, new_row])
                self.biases[i] = np.append(b, np.float32(0.0))

    def predict(self, X: np.ndarray) -> np.ndarray:
        h = (np.clip(X, self.lo, self.hi) - self.mean) / self.scale
        for i, (W, b) in enumerate(zip(self.weights, self.biases)):
            h = h @ W.T + b
            if i < len(self.weights) - 1:
                h = np.maximum(h, 0)
        return h.ravel()

    def multiply_adds(self) -> int:
        return int(sum(W.size for W in self.weights))


def torch_below(hist, x):
    """`below` in torch: share of cells under per-sample SAD x (hist: rows x 8, normalised)."""
    import torch
    cum = torch.cat([torch.zeros_like(hist[:, :1]), torch.cumsum(hist, 1)[:, :7]], 1)
    edges = torch.tensor(np.concatenate([[-3.0], np.log2(EDGES)]), dtype=hist.dtype, device=hist.device)
    lx = torch.clamp(torch.log2(torch.clamp(x, min=1e-9)), float(edges[0]), float(edges[-1]))
    j = torch.clamp(torch.searchsorted(edges, lx.contiguous(), right=True) - 1, 0, len(edges) - 2)
    f = (lx - edges[j]) / (edges[j + 1] - edges[j])
    return cum.gather(1, j) * (1 - f) + cum.gather(1, j + 1) * f


def stage1_coarser(X, delta):
    """Stage-1 inputs (S1_NAMES order) at a step exp(delta) coarser: ln step up, the reference
    ratio down, the zero-motion shares below the step's fractions recomputed from the histogram."""
    import torch
    i_step, i_ratio = S1_NAMES.index("ln_step"), S1_NAMES.index("ln_ref_step_ratio")
    i_hist, i_below = S1_NAMES.index("hist0"), S1_NAMES.index(f"below_step_{ZS_SHIFTS[0]}")
    out = X.clone()
    step = X[:, i_step:i_step + 1] + delta
    out[:, i_step:i_step + 1] = step
    has_ref = (X[:, i_ratio:i_ratio + 1] != 0).to(X.dtype)
    out[:, i_ratio:i_ratio + 1] = X[:, i_ratio:i_ratio + 1] - delta * has_ref
    hist = X[:, i_hist:i_hist + 8]
    for k, j in enumerate(ZS_SHIFTS):
        out[:, i_below + k:i_below + k + 1] = torch_below(hist, torch.exp(step) / 2 ** j)
    return out


def stage1_signs() -> list[int]:
    """Per stage-1 input, the sign its weights must keep for a forecast non-increasing in the step:
    ln step -1; the reference ratio ln(reference / step) falls as the step rises: +1; each share of
    cells below a fraction of the step rises with the step: -1; every content input free (0)."""
    signs = [0] * len(S1_NAMES)
    signs[S1_NAMES.index("ln_step")] = -1
    signs[S1_NAMES.index("ln_ref_step_ratio")] = 1
    for j in ZS_SHIFTS:
        signs[S1_NAMES.index(f"below_step_{j}")] = -1
    return signs


def key_signs() -> list[int]:
    signs = [0] * len(KEY_NAMES)
    signs[KEY_NAMES.index("ln_step")] = -1
    return signs


def key_coarser(X, delta):
    out = X.clone()
    out[:, 0:1] = X[:, 0:1] + delta
    return out


#: The shipped forms of the three networks (stage 1, stage 2, key).
def stage1_net() -> Net:
    return Net(16, batch_size=2048)


def stage2_net() -> Net:
    return Net(8, batch_size=2048)


def key_net() -> Net:
    return Net(8, max_iter=400)


def layers_of(net) -> list[tuple[np.ndarray, np.ndarray]]:
    """A fitted network's dense layers as (weights rows x cols, bias), first to output."""
    if isinstance(net, DeepNet):
        return [(np.asarray(W), np.asarray(b)) for W, b in zip(net.weights, net.biases)]
    return [(W.T, b) for W, b in zip(net.net.coefs_, net.net.intercepts_)]


def rs_block(prefix: str, net, names: list[str]) -> list[str]:
    """One network as the Rust constants the size model reads (network.rs): the input range and
    standardisation, the first layer (W1 rows of the inputs, B1) and the tail of further layers
    (TAIL: ReLU hidden layers, then the linear output), each a `Layer` of its own shape."""
    f = lambda a: ", ".join(f"{v:.7e}" for v in np.ravel(a))  # noqa: E731
    layers = layers_of(net)
    (W1, b1), tail = layers[0], layers[1:]
    n, h = len(names), W1.shape[0]
    out = [f"pub const {prefix}INPUTS: [&str; {n}] = [{', '.join(chr(34) + x + chr(34) for x in names)}];",
           f"pub const {prefix}LO: [f32; {n}] = [{f(net.lo)}];",
           f"pub const {prefix}HI: [f32; {n}] = [{f(net.hi)}];",
           f"pub const {prefix}MEAN: [f32; {n}] = [{f(net.mean)}];",
           f"pub const {prefix}SCALE: [f32; {n}] = [{f(net.scale)}];",
           f"pub const {prefix}W1: [[f32; {n}]; {h}] = [{', '.join('[' + f(W1[k]) + ']' for k in range(h))}];",
           f"pub const {prefix}B1: [f32; {h}] = [{f(b1)}];",
           f"/// The layers after the first ({' x '.join(str(W.shape[0]) for W, _ in layers)} units, the last the output).",
           f"pub const {prefix}TAIL: &[Layer] = &["]
    for W, b in tail:
        out.append(f"    Layer {{ rows: {W.shape[0]}, cols: {W.shape[1]}, w: &[{f(W)}], b: &[{f(b)}] }},")
    out += ["];", ""]
    return out


def tail_eval(net, h: np.ndarray) -> np.ndarray:
    """The tail's output for first-layer activations h (rows x width): as network.rs computes it."""
    layers = layers_of(net)[1:]
    for i, (W, b) in enumerate(layers):
        h = h @ W.T + b
        if i < len(layers) - 1:
            h = np.maximum(h, 0)
    return h.ravel()


def load_rs(path, prefix: str):
    """A network from an exported Rust file (prefix S1_, S2_ or KEY_) as a predict function: the
    tail form (W1, B1, TAIL) and the older one-hidden-layer form (W1, B1, W2, B2) alike."""
    import re
    src = open(path).read()

    def arr(body):
        return np.array([float(x) for x in re.findall(r"[-+0-9.eE]+(?=\s*[,\]])", body)])

    def const(name):
        return arr(re.search(r"pub const " + prefix + name + r": [^=]*= (.*?);\n", src, re.S).group(1))
    W = {k: const(k) for k in ("LO", "HI", "MEAN", "SCALE", "B1")}
    W1 = const("W1").reshape(len(W["B1"]), -1)
    # rustfmt may spread a layer over many lines: match its fields across any whitespace
    m = re.search(r"pub const " + prefix + r"TAIL: &\[Layer\] = &\[(.*?)\];\n", src, re.S)
    if m:
        tail = []
        for rows, cols, w, b in re.findall(r"Layer\s*\{\s*rows:\s*(\d+),\s*cols:\s*(\d+),\s*w:\s*&\[(.*?)\],"
                                           r"\s*b:\s*&\[(.*?)\],?\s*\}", m.group(1), re.S):
            tail.append((arr(w + ",").reshape(int(rows), int(cols)), arr(b + ",")))
    else:
        b2 = float(re.search(r"pub const " + prefix + r"B2: f32 = (.*?);", src, re.S).group(1))
        tail = [(const("W2").reshape(1, -1), np.array([b2]))]

    def predict(X):
        h = np.maximum(((np.clip(X, W["LO"], W["HI"]) - W["MEAN"]) / W["SCALE"]) @ W1.T + W["B1"], 0)
        for i, (Wt, bt) in enumerate(tail):
            h = h @ Wt.T + bt
            if i < len(tail) - 1:
                h = np.maximum(h, 0)
        return h.ravel()
    return predict

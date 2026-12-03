"""Which blocks would the full path itself code as a static copy? A predicate computable before
the motion search from what the encoder already holds, fitted for ~99 % precision against what
the shipped encode actually coded (`tools/dev/mv_range.py copy`; docs/handoff/planner-fit.md).

Owner (2026-12-03): "I don't understand why the static fast path needs to impact quality
materially? To do so implies we are picking static in material number of cases it would not
have otherwise been picked. What are those cases?" A fast path that takes only blocks the full
path would have coded as a zero-vector copy with no residual changes no decision, so it costs
no quality by construction; its false positives are the cases the owner asks for.

Truth, per 16x16 block of an inter frame: `mb_coded_copy` of the record (every leaf over it a
zero-vector copy of the primary reference with no residual, or the engine's static skip).

Evidence per block, all known before the block's search:

- `z_step`: zero SAD against the reference's reconstruction per sample, over the step;
- `beyond_ref`: that SAD per sample less the reference's own coded error (mean absolute
  estimated as sqrt(2/pi) x its RMS), over the step;
- `refined`: the reference's coded MSE within step^2/12 (the owner's "fully refined");
- `persist`: how many frames in a row the block was coded as a copy just before this one;
- `rise`: this frame's zero SAD over the previous frame's at the block (its own history);
- `neighbours`: the left and top blocks of this frame coded as copies (coded before it in a
  per-block test);
- `border`: the same, but the blocks just outside the block's 64x64 superblock in its row and
  column (known to a test that runs per superblock before its plan, as the shipped one does);
- `camera_zero`: the analysis' camera model vector at the superblock is zero;
- `prev_zero_mv`: the previous frame's vector at the block is zero.

The rule family is a conjunction of thresholds on these (one value per term, uniform across
codecs and rates), searched on a grid on the FIT half of the families for the most recall at
the precision floor, and reported on the CHECK half.
"""

from __future__ import annotations

import itertools
from dataclasses import dataclass

import numpy as np

from .gate_forms import BLOCK_SAMPLES, MEAN_ABS_PER_RMS, UNIFORM_ERROR, half_of

#: Analysis search columns: camera model vector x, y at the superblock centre.
CAMERA_X, CAMERA_Y = 6, 7
#: Rule grid.
Z_STEP = (0.02, 0.05, 0.1, 0.15, 0.25, np.inf)
BEYOND = (-np.inf, 0.0, 0.05, 0.1, np.inf)
PERSIST = (0, 1, 2, 4)
RISE = (1.0, 1.25, 1.5, 2.0, np.inf)
NEIGHBOURS = (0, 1, 2)
FLAGS = (False, True)
#: Blocks the grid search is scored on (a seeded sample of the FIT half: the grid has ~14k rules).
FIT_SAMPLE = 2_000_000
#: Precision floor of the fit.
PRECISION = 0.99
#: Vector magnitude bins of the false positives (whole samples, the larger component).
MV_BINS = (0, 0.25, 0.5, 1, 2, 4, np.inf)
#: Quarter samples per luma sample of the records' vectors.
QUARTER = 4


@dataclass
class Blocks:
    clip: str
    content: str
    family: str
    codec: str
    rung: int
    layer: np.ndarray
    truth: np.ndarray
    features: dict[str, np.ndarray]
    coded_mv: np.ndarray        # [n, 2] whole samples
    coded_residual: np.ndarray
    coded_bits: np.ndarray


def sb_per_mb(record: dict, frame: int, rows: int, cols: int) -> np.ndarray:
    """`sb_analysis_search` of `frame` for each 16x16 block (its 64x64 superblock's)."""
    out = np.full((rows, cols, 8), -1, np.int64)
    at = record["sb_frame"] == frame
    for x, y, search in zip(record["sb_x"][at], record["sb_y"][at],
                            record["sb_analysis_search"][at]):
        r, c = int(y) // 16, int(x) // 16
        out[r:r + 4, c:c + 4] = search
    return out


def clip_blocks(record: dict, family: str) -> Blocks:
    """Every block of every inter frame after the first of one record, with its evidence."""
    copy = record["mb_coded_copy"].astype(bool)
    frames, rows, cols = copy.shape
    index = record["frame_index"].astype(int)
    key = np.zeros(frames, bool)
    key[index] = record["frame_key"].astype(bool)
    layer = np.zeros(frames, int)
    layer[index] = record["frame_temporal_layer"]
    distance = np.zeros(frames, int)
    distance[index] = record["frame_reference_distance"]
    step = np.full(frames, np.nan)
    step[index] = record["frame_step"]
    z = record["mb_zero_sad"] / BLOCK_SAMPLES
    persist = np.zeros_like(copy, dtype=np.int64)
    for f in range(1, frames):
        persist[f] = np.where(copy[f - 1], persist[f - 1] + 1, 0)
    out: dict[str, list] = {k: [] for k in ("z_step", "beyond_ref", "refined", "persist", "rise",
                                            "neighbours", "border", "camera_zero",
                                            "prev_zero_mv")}
    truth, layers, mvs, residual, bits = [], [], [], [], []
    for f in range(2, frames):
        if key[f] or distance[f] <= 0 or not np.isfinite(step[f]):
            continue
        ref = f - distance[f]
        ref_mse = record["mb_coded_sse"][ref] / BLOCK_SAMPLES
        s = step[f]
        left = np.zeros_like(copy[f], dtype=np.int64)
        left[:, 1:] = copy[f][:, :-1]
        top = np.zeros_like(copy[f], dtype=np.int64)
        top[1:, :] = copy[f][:-1, :]
        camera = sb_per_mb(record, f, rows, cols)
        out["z_step"].append(z[f] / s)
        out["beyond_ref"].append((z[f] - MEAN_ABS_PER_RMS * np.sqrt(ref_mse)) / s)
        out["refined"].append(ref_mse <= UNIFORM_ERROR * s * s)
        out["persist"].append(persist[f])
        out["rise"].append(z[f] / np.maximum(z[f - 1], 1.0 / BLOCK_SAMPLES))
        out["neighbours"].append(left + top)
        out["border"].append(border_copies(copy[f]))
        out["camera_zero"].append((camera[..., CAMERA_X] == 0) & (camera[..., CAMERA_Y] == 0))
        out["prev_zero_mv"].append(~record["mb_coded_mv"][f - 1].any(axis=-1))
        truth.append(copy[f])
        layers.append(np.full(copy[f].shape, layer[f]))
        mvs.append(record["mb_coded_mv"][f] / QUARTER)
        residual.append(record["mb_coded_residual"][f])
        bits.append(record["mb_coded_bits"][f])
    flat = lambda xs: np.concatenate([x.reshape(-1) for x in xs]) if xs else np.zeros(0)
    return Blocks(str(record["clip"]), str(record["content_class"]) or "(none)", family,
                  str(record["codec"]), int(record["rung"]), flat(layers),
                  flat(truth).astype(bool), {k: flat(v) for k, v in out.items()},
                  np.concatenate([m.reshape(-1, 2) for m in mvs]) if mvs else np.zeros((0, 2)),
                  flat(residual).astype(bool), flat(bits))


#: 16x16 blocks per 64x64 superblock side.
MB_PER_SB_SIDE = 4


def border_copies(copy: np.ndarray) -> np.ndarray:
    """Per 16x16 block, how many of the blocks just left of its superblock (its row) and just
    above it (its column) were coded as copies (0-2)."""
    rows, cols = copy.shape
    r = np.arange(rows)[:, None] // MB_PER_SB_SIDE * MB_PER_SB_SIDE - 1
    c = np.arange(cols)[None, :] // MB_PER_SB_SIDE * MB_PER_SB_SIDE - 1
    rr, cc = np.broadcast_to(np.arange(rows)[:, None], (rows, cols)), \
        np.broadcast_to(np.arange(cols)[None, :], (rows, cols))
    left = np.where(c >= 0, copy[rr, np.maximum(c, 0)], False)
    top = np.where(r >= 0, copy[np.maximum(r, 0), cc], False)
    return left.astype(np.int64) + top.astype(np.int64)


@dataclass(frozen=True)
class Rule:
    z_step: float
    beyond: float
    persist: int
    rise: float
    neighbours: int
    refined: bool
    camera_zero: bool
    prev_zero_mv: bool
    #: `neighbours` (this frame's left/top) or `border` (outside the superblock).
    neighbour_feature: str = "neighbours"

    def select(self, f: dict[str, np.ndarray]) -> np.ndarray:
        s = (f["z_step"] < self.z_step) & (f["beyond_ref"] < self.beyond) \
            & (f["persist"] >= self.persist) & (f["rise"] <= self.rise) \
            & (f[self.neighbour_feature] >= self.neighbours)
        if self.refined:
            s &= f["refined"]
        if self.camera_zero:
            s &= f["camera_zero"]
        if self.prev_zero_mv:
            s &= f["prev_zero_mv"]
        return s

    def __str__(self) -> str:
        parts = [f"z/step < {self.z_step:g}"] if np.isfinite(self.z_step) else []
        if np.isfinite(self.beyond):
            parts.append(f"(z - ref err)/step < {self.beyond:g}")
        if self.persist:
            parts.append(f"copy for >= {self.persist} frames")
        if np.isfinite(self.rise):
            parts.append(f"z rise <= x{self.rise:g}")
        if self.neighbours:
            where = "left/top" if self.neighbour_feature == "neighbours" else \
                "left/top outside the superblock"
            parts.append(f">= {self.neighbours} of {where} copies")
        parts += [name for name, on in (("refined", self.refined),
                                        ("camera zero", self.camera_zero),
                                        ("previous vector zero", self.prev_zero_mv)) if on]
        return " AND ".join(parts) or "everything"


def pooled(blocks: list[Blocks]) -> tuple[dict[str, np.ndarray], np.ndarray]:
    feats = {k: np.concatenate([b.features[k] for b in blocks]) for k in blocks[0].features}
    return feats, np.concatenate([b.truth for b in blocks])


def score(rule: Rule, feats: dict, truth: np.ndarray) -> tuple[float, float, float]:
    """(precision, recall, share selected)."""
    sel = rule.select(feats)
    n = sel.sum()
    return (float((sel & truth).sum() / n) if n else float("nan"),
            float((sel & truth).sum() / max(truth.sum(), 1)), float(n / max(sel.size, 1)))


def fit(blocks: list[Blocks], precision: float = PRECISION,
        neighbour_feature: str = "neighbours") -> Rule:
    """The grid rule with the most recall at `precision` or better on `blocks`."""
    feats, truth = pooled(blocks)
    if truth.size > FIT_SAMPLE:
        pick = np.random.default_rng(0).choice(truth.size, FIT_SAMPLE, replace=False)
        feats, truth = {k: v[pick] for k, v in feats.items()}, truth[pick]
    best, best_recall = None, -1.0
    for values in itertools.product(Z_STEP, BEYOND, PERSIST, RISE, NEIGHBOURS, FLAGS, FLAGS,
                                    FLAGS):
        rule = Rule(*values, neighbour_feature=neighbour_feature)
        p, r, _ = score(rule, feats, truth)
        if np.isfinite(p) and p >= precision and r > best_recall:
            best, best_recall = rule, r
    return best or Rule(0.0, -np.inf, 0, 0.0, 0, False, False, False)


def false_positive_lines(blocks: list[Blocks], rule: Rule) -> list[str]:
    """What the shipped encode coded at the blocks the rule takes that were not copies."""
    sel = [rule.select(b.features) & ~b.truth for b in blocks]
    n = sum(int(s.sum()) for s in sel)
    if not n:
        return ["  false positives: none"]
    mv = np.concatenate([np.abs(b.coded_mv[s]).max(axis=1) for b, s in zip(blocks, sel)])
    residual = np.concatenate([b.coded_residual[s] for b, s in zip(blocks, sel)])
    bits = np.concatenate([b.coded_bits[s] for b, s in zip(blocks, sel)])
    lines = [f"  false positives: {n} blocks; coded with a residual {100 * residual.mean():.1f} %"
             f", median bits {np.nanmedian(bits) if np.isfinite(bits).any() else float('nan'):.1f}"]
    counts, _ = np.histogram(mv, bins=MV_BINS)
    labels = [f"{MV_BINS[i]:g}-{MV_BINS[i + 1]:g}" for i in range(len(MV_BINS) - 1)]
    lines.append("  their coded vector (largest component, samples): "
                 + ", ".join(f"{label} {100 * c / n:.1f} %" for label, c in zip(labels, counts)))
    zero_resid = ((mv == 0) & residual).mean()
    moved_clean = ((mv > 0) & ~residual).mean()
    lines.append(f"  zero vector with a residual {100 * zero_resid:.1f} %, moved without a "
                 f"residual {100 * moved_clean:.1f} %, moved with a residual "
                 f"{100 * ((mv > 0) & residual).mean():.1f} %")
    return lines


def report(blocks: list[Blocks], seed: str, neighbour_feature: str = "neighbours") -> list[str]:
    halves = {h: [b for b in blocks if half_of(b.family, seed) == h] for h in ("FIT", "CHECK")}
    lines = []
    for codec in sorted({b.codec for b in blocks}):
        fit_set = [b for b in halves["FIT"] if b.codec == codec]
        check = [b for b in halves["CHECK"] if b.codec == codec]
        if not fit_set or not check:
            continue
        rule = fit(fit_set, neighbour_feature=neighbour_feature)
        feats, truth = pooled(check)
        p, r, share = score(rule, feats, truth)
        lines += [f"\n{codec}: rule fitted on FIT ({len(fit_set)} clip sets) at precision >= "
                  f"{PRECISION}: {rule}",
                  f"  CHECK ({len(check)} clip sets): precision {p:.4f}  recall {r:.3f}  "
                  f"area selected {100 * share:.1f} %  (copies are {100 * truth.mean():.1f} % "
                  f"of the area)"]
        lines += false_positive_lines(check, rule)
        for key, of in (("rung", lambda b: [str(b.rung)]), ("content", lambda b: [b.content])):
            groups: dict[str, list[Blocks]] = {}
            for b in check:
                for g in of(b):
                    groups.setdefault(g, []).append(b)
            lines.append(f"  by {key}:")
            for g, bs in sorted(groups.items()):
                gp, gr, gs = score(rule, *pooled(bs))
                lines.append(f"    {g:<12} precision {gp:.4f}  recall {gr:.3f}  selected "
                             f"{100 * gs:5.1f} %")
        lines.append("  by layer:")
        feats_all, truth_all = pooled(check)
        layer = np.concatenate([b.layer for b in check])
        sel = rule.select(feats_all)
        for t in sorted(set(layer.tolist())):
            m = layer == t
            n = (sel & m).sum()
            lines.append(f"    T{t}  precision {((sel & truth_all & m).sum() / n if n else float('nan')):.4f}"
                         f"  recall {(sel & truth_all & m).sum() / max((truth_all & m).sum(), 1):.3f}"
                         f"  selected {100 * n / max(m.sum(), 1):5.1f} %")
    return lines

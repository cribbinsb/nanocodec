"""The static / zero-vector gate as a classifier, offline, against the exhaustive MV oracle:
which normaliser of a block's zero-vector change gives ONE operating point that holds across
rate, content and codec (tools/dev/mv_range.py `gate`; docs/handoff/planner-fit.md).

Data: per clip a record (`mv_range.py record`: per frame the quantizer's sample step, λ and
noise sigma; per 16x16 block of every frame its reconstruction's coded SSE) and its oracle
(`mv_range.py oracle`: per 16x16 block of every Nth inter frame the exhaustive best whole-sample
SAD and vector against the reference's reconstruction, and the SAD at zero).

Ground truths, per block (each printed with the result):

- **zero-good**: the zero vector is as good as the oracle's best in RD cost: its SAD plus the
  SAD-domain λ (sqrt of the frame's λ) times a vector's bits exceeds the best's by at most
  `TOLERANCE_BITS` such bits. Bits are a codec-free estimate (`vector_bits`: signed Exp-Golomb
  of each quarter-sample component against the median candidate), not any codec's table.
- **static** (the owner's definition, 2026-12-03: "fully refined means it would not be chosen
  to be improved at the current QP anyway"): zero-good AND the reference's coded error at the
  block is within what a coding at the current frame's step leaves anyway, MSE <= step^2 / 12
  (a uniform quantiser's error) x `REFINED_SLACK`.

Gate forms (each a score; a block is called static where score < a threshold):

- `scene`: today's gate input, the superblock's gated scene change (level SAD per level
  sample, source against the reference's source; `sb_gated_per_sample`), per superblock;
- `recon`: zero SAD against the reconstruction per sample (the luma reading before the
  scene view);
- `recon/step`: that over the current step: the v0.12.0 AV1 rate-relative static floor
  (`analysis.recon_static_step` 0.15) is the point score < 0.15;
- `recon-ref/step`: the change with the reference's own coded error taken out (its mean
  absolute error estimated as sqrt(2/pi) x RMS), over the step: v0.12.0's measured
  reference error plus floor;
- `recon/noise`: over the luma noise sigma (2 x the level sigma);
- `refined`: `recon-ref/step`, with blocks whose reference error exceeds the refined bound
  never static: the owner's predicate made computable at gate time.

Splits: FIT and CHECK halves of the pool by clip family (a hash of the family and seed); the
threshold is chosen on FIT and every figure is reported on CHECK.
"""

from __future__ import annotations

import hashlib
from dataclasses import dataclass

import numpy as np

#: Oracle candidate columns (`mv_range.CANDIDATES`): zero and the median predictor.
ZERO, MEDIAN = 0, 6
#: Luma samples of a 16x16 block.
BLOCK_SAMPLES = 256
#: Quarter samples per luma sample (oracle vectors are whole samples).
QUARTER = 4
#: A vector's cost tolerance of "as good as the best", in SAD-λ bits.
TOLERANCE_BITS = 2.0
#: A uniform quantiser's error variance per step squared.
UNIFORM_ERROR = 1.0 / 12.0
#: The refined bound's slack over the uniform error.
REFINED_SLACK = 1.0
#: Mean absolute value per RMS of a Gaussian error, sqrt(2 / pi).
MEAN_ABS_PER_RMS = float(np.sqrt(2.0 / np.pi))
#: Luma sigma per level-sample sigma (the half level averages 2x2 samples).
LUMA_PER_LEVEL_SIGMA = 2.0
#: Smallest noise sigma a score divides by (a noise-free source).
MIN_SIGMA = 0.25
#: The v0.12.0 AV1 rate-relative static floor (`analysis.recon_static_step`).
V012_STATIC_STEP = 0.15
#: The scene gate's static limit today (`nc_analysis::motion::STATIC_SAD_PER_SAMPLE`).
SCENE_STATIC = 0.5
#: Today's and v0.12.0's rules as points of their forms.
NAMED_POINTS = (("main", "scene", SCENE_STATIC), ("v0.12.0 floor", "recon/step", V012_STATIC_STEP))
#: Loss budgets of the front (fractions of the oracle's RD cost).
FRONT_BUDGETS = (0.0003, 0.001, 0.003, 0.01)
FORMS = ("scene", "recon", "recon/step", "recon-ref/step", "recon/noise", "refined")


def half_of(family: str, seed: str) -> str:
    """FIT or CHECK for a clip family (stable per seed)."""
    digest = hashlib.sha256(f"{seed}:{family}".encode()).digest()
    return "FIT" if digest[0] % 2 == 0 else "CHECK"


def exp_golomb_bits(d: np.ndarray) -> np.ndarray:
    """Bits of signed Exp-Golomb codes of integers `d`."""
    mapped = np.where(d > 0, 2 * d - 1, -2 * d).astype(np.int64)
    return 2 * np.floor(np.log2(mapped + 1)) + 1


def vector_bits(mv: np.ndarray, pred: np.ndarray) -> np.ndarray:
    """Codec-free bits of whole-sample vectors `mv` against `pred` ([..., 2])."""
    d = ((mv - pred) * QUARTER).astype(np.int64)
    return exp_golomb_bits(d[..., 0]) + exp_golomb_bits(d[..., 1])


@dataclass
class Blocks:
    """One clip's oracle blocks, flattened."""
    clip: str
    content: str
    family: str
    codec: str
    rung: int
    loss: np.ndarray        # RD cost of zero over the best, SAD units (>= 0)
    oracle: np.ndarray      # the best RD cost, SAD units
    zero_good: np.ndarray
    static: np.ndarray
    scores: dict[str, np.ndarray]


def clip_blocks(record: dict, oracle: dict, family: str) -> Blocks:
    """The blocks of one clip's oracle frames with their truths and gate scores."""
    index = list(record["frame_index"])
    rows_of = {int(f): i for i, f in enumerate(index)}
    within = oracle["within"]
    frames = oracle["frame"][:, 0, 0].astype(int)
    distance = oracle["distance"][:, 0, 0].astype(int)
    rows, cols = within.shape[1:3]
    per_frame = []
    for k, (frame, d) in enumerate(zip(frames, distance)):
        f = rows_of[frame]
        step = float(record["frame_step"][f])
        lam = float(record["frame_lambda"][f])
        # NaN where the record has no noise estimate (a backfilled dataset).
        sigma = np.fmax(LUMA_PER_LEVEL_SIGMA * float(record["frame_noise_sigma"][f]), MIN_SIGMA)
        sigma = np.nan if np.isnan(record["frame_noise_sigma"][f]) else sigma
        sad_lambda = np.sqrt(lam)
        pred = oracle["candidates"][k, :, :, MEDIAN]
        zero = within[k, :, :, ZERO, 0].astype(np.float64)
        best = oracle["best"][k].astype(np.float64)
        best_mv = oracle["best_mv"][k]
        zero_cost = zero + sad_lambda * vector_bits(np.zeros_like(pred), pred)
        oracle_cost = np.minimum(best + sad_lambda * vector_bits(best_mv, pred), zero_cost)
        loss = zero_cost - oracle_cost
        ref_mse = record["mb_coded_sse"][frame - d, :rows, :cols] / BLOCK_SAMPLES
        zero_good = loss <= TOLERANCE_BITS * sad_lambda
        refined = ref_mse <= REFINED_SLACK * UNIFORM_ERROR * step * step
        change = zero / BLOCK_SAMPLES
        # Not clamped at 0: a block whose change is below its reference's own error
        # ranks below one that only matches it.
        beyond_ref = change - MEAN_ABS_PER_RMS * np.sqrt(ref_mse)
        scores = {
            "scene": oracle["gated"][k].astype(np.float64),
            "recon": change,
            "recon/step": change / step,
            "recon-ref/step": beyond_ref / step,
            "recon/noise": change / sigma,
            "refined": np.where(refined, beyond_ref / step, np.inf),
        }
        per_frame.append((loss, oracle_cost, zero_good, zero_good & refined, scores))
    cat = lambda i: np.concatenate([p[i].ravel() for p in per_frame])
    scores = {name: np.concatenate([p[4][name].ravel() for p in per_frame]) for name in FORMS}
    return Blocks(str(record["clip"]), str(record["content_class"]), family,
                  str(record.get("codec", "h264")), int(record.get("rung", 800)),
                  cat(0), cat(1), cat(2), cat(3), scores)


def operating_point(blocks: list[Blocks], form: str, loss_budget: float) -> float:
    """The largest threshold whose called-static blocks lose at most `loss_budget` of the
    oracle's total RD cost, pooled over `blocks` (the FIT half)."""
    score = np.concatenate([b.scores[form] for b in blocks])
    loss = np.concatenate([b.loss for b in blocks])
    total = sum(b.oracle.sum() for b in blocks)
    order = np.argsort(score, kind="stable")
    ranked = score[order]
    cumulative = np.cumsum(loss[order]) / total
    # A threshold calls a whole run of tied scores: only a run's last block can end it.
    run_end = np.append(ranked[1:] != ranked[:-1], True) & np.isfinite(ranked)
    ok = np.nonzero(run_end & (cumulative <= loss_budget))[0]
    if ok.size == 0:
        return float(ranked[0]) if ranked.size else 0.0
    # Called static is score < threshold: the threshold sits just above the last block.
    return float(np.nextafter(ranked[ok[-1]], np.inf))


def metrics(blocks: list[Blocks], form: str, threshold: float) -> dict[str, float]:
    """At `threshold`: share of blocks called static, RD loss over the oracle (% of its
    cost), precision and recall against each truth."""
    called = np.concatenate([b.scores[form] < threshold for b in blocks])
    loss = np.concatenate([b.loss for b in blocks])
    total = sum(b.oracle.sum() for b in blocks)
    out = {"called": float(called.mean()) if called.size else float("nan"),
           "loss_pct": 100.0 * float(loss[called].sum() / total) if total else float("nan")}
    for truth in ("zero_good", "static"):
        t = np.concatenate([getattr(b, truth) for b in blocks])
        hits = (called & t).sum()
        out[f"{truth}_precision"] = float(hits / called.sum()) if called.sum() else float("nan")
        out[f"{truth}_recall"] = float(hits / t.sum()) if t.sum() else float("nan")
    return out


def auc(blocks: list[Blocks], form: str, truth: str) -> float:
    """Area under the ROC of `form`'s score (low = static) against `truth`."""
    score = np.concatenate([b.scores[form] for b in blocks])
    t = np.concatenate([getattr(b, truth) for b in blocks])
    positives, negatives = t.sum(), (~t).sum()
    if not positives or not negatives:
        return float("nan")
    ranks = np.empty(score.size)
    ranks[np.argsort(-score, kind="stable")] = np.arange(1, score.size + 1)
    return float((ranks[t].sum() - positives * (positives + 1) / 2) / (positives * negatives))


def groups(blocks: list[Blocks], key: str) -> dict[str, list[Blocks]]:
    out: dict[str, list[Blocks]] = {}
    for b in blocks:
        out.setdefault(str(getattr(b, key)) or "(none)", []).append(b)
    return dict(sorted(out.items()))


def report(blocks: list[Blocks], seed: str, loss_budget: float) -> list[str]:
    """Per form: the FIT operating point at `loss_budget`, and on CHECK its share called
    static, RD loss, precision and recall, pooled and by rung, codec and content class,
    with the spread of the called share and loss across those groups (the stability the
    owner asks for); then AUC against each truth."""
    halves = {h: [b for b in blocks if half_of(b.family, seed) == h] for h in ("FIT", "CHECK")}
    lines = ["WARNING: losses are single-frame (no carry-over into later frames; real loops "
             "measured +2..+5 % where single-frame columns said 0.03-0.05 %): a ranking of "
             "forms, not an operating point (docs/handoff/planner-fit.md).",
             f"gate forms: {len(blocks)} clip sets ({len(halves['FIT'])} FIT, "
             f"{len(halves['CHECK'])} CHECK), loss budget {100 * loss_budget:.3f} % of the "
             f"oracle's RD cost on FIT; figures on CHECK"]
    available = [f for f in FORMS if not all(np.isnan(b.scores[f]).all() for b in blocks)]
    lines.append("\nfront (CHECK: % of blocks called static / % RD loss, threshold fitted on FIT "
                 "at each budget):")
    lines.append("  budget   " + "".join(f"{f:>18s}" for f in available))
    for budget in FRONT_BUDGETS:
        cells = []
        for form in available:
            m = metrics(halves["CHECK"], form, operating_point(halves["FIT"], form, budget))
            cells.append(f"{100 * m['called']:8.1f} / {m['loss_pct']:6.3f}")
        lines.append(f"  {100 * budget:6.2f} % " + "".join(f"{c:>18s}" for c in cells))
    for form in FORMS:
        if form not in available:
            lines.append(f"\n{form}: not available (no input recorded)")
            continue
        t = operating_point(halves["FIT"], form, loss_budget)
        pooled = metrics(halves["CHECK"], form, t)
        lines.append(f"\n{form}: threshold {t:.4g}  CHECK: called {100 * pooled['called']:.1f} %"
                     f"  loss {pooled['loss_pct']:.3f} %  static P/R "
                     f"{pooled['static_precision']:.3f}/{pooled['static_recall']:.3f}  "
                     f"zero-good P/R {pooled['zero_good_precision']:.3f}/"
                     f"{pooled['zero_good_recall']:.3f}  AUC static "
                     f"{auc(halves['CHECK'], form, 'static'):.3f} zero-good "
                     f"{auc(halves['CHECK'], form, 'zero_good'):.3f}")
        for name, form_, at in NAMED_POINTS:
            if form_ == form:
                m = metrics(halves["CHECK"], form, at)
                lines.append(f"  {name} ({form} < {at}): called {100 * m['called']:.1f} %  "
                             f"loss {m['loss_pct']:.3f} %  static P/R "
                             f"{m['static_precision']:.3f}/{m['static_recall']:.3f}")
        for key in ("rung", "codec", "content"):
            parts = {g: metrics(bs, form, t) for g, bs in groups(halves["CHECK"], key).items()}
            called = [m["called"] for m in parts.values()]
            losses = [m["loss_pct"] for m in parts.values()]
            lines.append(f"  by {key}: called spread {100 * (max(called) - min(called)):.1f} pts,"
                         f" loss spread {max(losses) - min(losses):.3f} pts")
            for g, m in parts.items():
                lines.append(f"    {g:<14} called {100 * m['called']:5.1f} %  loss "
                             f"{m['loss_pct']:.3f} %  static P {m['static_precision']:.3f}")
    return lines

"""The scene rule's offline fit (tools/dev/fit_gate.py --decision scene): which test on a
block's change at the half level reproduces source analysis' static flag, and which scale
turns a level SAD into the luma SAD rate control's temporal hint expects.

With analysis on the reconstruction the scene's change is measured source against source at
the half level (`PreAnalysis::scene_sads`): a block's 4x4 of level samples against the same
4x4 of its reference's source. The 2x2 mean shrinks noise by 2 and a smooth change not at
all, so one scale cannot stand for the luma SAD on every content (4 x level SAD <= luma SAD
always; 8 for pure noise). This fits the rule on recorded blocks instead of guessing.

A record joins two encodes of one condition, block by block:

- with source analysis (`analysis.recon_reference=0`): pre-analysis' static flag (THE LABEL:
  luma SAD against the reference's source within the noise limit, each 4x4 quarter within
  its limit, chroma still) and its luma SAD (`s_src`);
- with analysis on the reconstruction (`=1`): the level SAD and its four 2x2 quarters, the
  luma SAD against the reconstruction (`s_rec`), the frame's static limit from the source
  noise as that path estimates it (`limit`), and the static flag the encoder itself set
  (`flag`: the shipped rule, reported per clip beside the label as a check of the encoder).

Only frames both encodes analysed against a reference at the same distance are joined (the
level SADs of the two dumps are then the same measurement; the join checks it).

Reported per rule and parameter, by area (every block counts the same), per clip and per
clip class: the static share by the label and by the rule, FALSE STATIC (rule static, label
not: a moving block offered to the static readers, the costly error) and MISSED STATIC (label
static, rule not: lost savings). Rules are compared at the smallest summed error over the clip
classes, each class weighing the same.
"""

from __future__ import annotations

import numpy as np

#: The cell table's columns a record keeps of each dump.
CELL_COLUMNS = ("frame", "position", "level_sad", "level_quarters", "sad_prev", "is_static",
                "sum_sq_dev")
#: `sad_prev` of a block pre-analysis measured no change for.
UNMEASURED = 0xFFFF
#: Clip classes by a part of the clip's name (first match).
CLASSES = (("meva", "still noisy"), ("chad", "still noisy"), ("chirla", "still noisy"),
           ("aboda", "still noisy"), ("drone", "moving camera"), ("handheld", "moving camera"),
           ("bodycam", "moving camera"), ("lowlight", "moving camera"),
           ("android", "fast motion"), ("ducks", "fast motion"), ("ios", "fast motion"))


def clip_class(clip: str) -> str:
    return next((cls for part, cls in CLASSES if part in clip), "other")


def frame_rows(dump) -> dict[int, tuple[int, int, int, float]]:
    """{frame index: (static limit, reference distance, temporal layer, noise sigma)} of a
    dump's frames that measured the scene. The sigma is the estimate after the frame (the
    limit came from the one before it; the estimate moves a quarter of the way per frame)."""
    index = np.load(dump / "frame" / "index.npy")
    scene = np.load(dump / "frame" / "scene.npy")
    layer = np.load(dump / "frame" / "temporal_layer.npy")
    sigma = np.load(dump / "frame" / "noise_sigma.npy")
    return {int(f): (int(s[0]), int(s[1]), int(t), float(n))
            for f, s, t, n in zip(index, scene, layer, sigma) if s[1] > 0}


def joined(source_dump, recon_dump, share: float, seed: int) -> dict[str, np.ndarray]:
    """The blocks of the frames both dumps measured at one reference distance, a `share` of
    them kept (each weighing 1 / share)."""
    src = {c: np.load(source_dump / "cell" / f"{c}.npy") for c in CELL_COLUMNS}
    rec = {c: np.load(recon_dump / "cell" / f"{c}.npy") for c in CELL_COLUMNS}
    src_frames, rec_frames = frame_rows(source_dump), frame_rows(recon_dump)
    common = sorted(f for f in src_frames if f in rec_frames
                    and src_frames[f][1] == rec_frames[f][1])
    if not common:
        raise SystemExit(f"{source_dump}: no frame analysed at one distance on both paths")
    parts = []
    for frame in common:
        a, b = src["frame"] == frame, rec["frame"] == frame
        if not (np.array_equal(src["position"][a], rec["position"][b])
                and np.array_equal(src["level_sad"][a], rec["level_sad"][b])):
            raise SystemExit(f"{source_dump}: frame {frame}'s level SADs differ between the "
                             "paths (not the same two source levels)")
        limit, distance, layer, sigma = rec_frames[frame]
        n = int(a.sum())
        parts.append({
            "label": src["is_static"][a].astype(bool), "s_src": src["sad_prev"][a],
            "flag": rec["is_static"][b].astype(bool),
            "level": rec["level_sad"][b], "quarters": rec["level_quarters"][b],
            "s_rec": rec["sad_prev"][b], "sum_sq_dev": rec["sum_sq_dev"][b],
            "limit": np.full(n, limit, np.uint32), "sigma": np.full(n, sigma, np.float32),
            "limit_src": np.full(n, src_frames[frame][0], np.uint32),
            "distance": np.full(n, distance, np.uint8), "layer": np.full(n, layer, np.uint8),
            "frame": np.full(n, frame, np.uint32)})
    rows = {k: np.concatenate([p[k] for p in parts]) for k in parts[0]}
    keep = np.random.default_rng(seed).random(rows["label"].size) < share
    rows = {k: v[keep] for k, v in rows.items()}
    rows["weight"] = np.full(rows["label"].size, 1.0 / share)
    rows["quarter_max"] = rows.pop("quarters").max(axis=1).astype(np.uint16)
    return rows


# --- the candidate rules -----------------------------------------------------------------

def _scale(r: dict, s: float) -> np.ndarray:
    return s * r["level"] <= r["limit"]


def _quarter(r: dict, p: tuple[float, float]) -> np.ndarray:
    scale, share = p
    return _scale(r, scale) & (scale * r["quarter_max"] <= share * r["limit"])


def _recon(r: dict, p: tuple[float, float]) -> np.ndarray:
    loose, k = p
    return _scale(r, 8) | (_scale(r, loose) & (r["s_rec"] <= k * r["limit"]))


#: Mean |difference| of two independent samples per unit of noise sigma (`nc_analysis::noise`).
MEAN_ABS_DIFF_PER_SIGMA = 1.128
#: Samples of a block at the half level, and the factor the 2x2 mean shrinks noise by.
LEVEL_SAMPLES, NOISE_SHRINK = 16, 2.0
#: The level SAD per sample the 2x2 mean's rounding hides whatever the noise: half a step.
ROUNDING_PER_SAMPLE = 0.5


def luma_sad(level: np.ndarray, sigma: np.ndarray, c: float, samples: int = LEVEL_SAMPLES,
             rounding: float = ROUNDING_PER_SAMPLE):
    """The luma SAD a level SAD stands for, by the hidden-part model: a level sample covers
    four luma samples, and the part of the level SAD that uncorrelated change produces was
    halved by the 2x2 mean and counts twice. That part is at most what the mean's rounding
    hides (`rounding` a level sample) or the source noise alone gives (`c` times its
    expectation), whichever is more: 4 * L + 4 * min(L, hidden)."""
    noise = c * MEAN_ABS_DIFF_PER_SIGMA * sigma / NOISE_SHRINK
    return 4.0 * level + 4.0 * np.minimum(level, samples * np.maximum(rounding, noise))


def _plain_noise(r: dict, c: float) -> np.ndarray:
    return luma_sad(r["level"], r["sigma"], c, rounding=0.0) <= r["limit"]


def _noise(r: dict, c: float) -> np.ndarray:
    return luma_sad(r["level"], r["sigma"], c) <= r["limit"]


def _noise_quarter(r: dict, p: tuple[float, float]) -> np.ndarray:
    c, share = p
    quarter = luma_sad(r["quarter_max"], r["sigma"], c, LEVEL_SAMPLES // 4)
    return _noise(r, c) & (quarter <= share * r["limit"])


#: name -> (parameters, rule, note). A block is static where the rule holds.
RULES = {
    "hidden": ((0, 0.5, 0.75, 1, 1.25, 1.5, 2, 3), _noise,
               "4L + 4 min(L, max(rounding's 8, c * noise's level SAD)) <= T"),
    "noise": ((1, 1.5, 2, 3), _plain_noise, "4L + 4 min(L, c * noise's level SAD) <= T"),
    "hidden_quarter": (tuple((c, q) for c in (0.75, 1, 1.5) for q in (0.4, 0.5, 0.6, 0.75)),
                       _noise_quarter, "hidden, and the same of the max quarter <= q*T"),
    "scale": ((4, 4.5, 5, 5.66, 6.5, 7, 8), _scale, "s*L <= T"),
    "quarter": (tuple((s, q) for s in (4, 4.5, 5, 5.66, 6.5) for q in (0.3, 0.4, 0.5, 0.6)),
                _quarter, "s*L <= T and s*max quarter <= q*T"),
    "recon": (tuple((s, k) for s in (4, 4.5, 5, 5.66) for k in (0.5, 1, 1.5, 2, 3)),
              _recon, "8L <= T, or s*L <= T and luma SAD against the reconstruction <= k*T"),
}


#: The noise shares the hint's model is reported at.
HINT_NOISE_SHARES = (0, 0.75, 1, 1.25, 1.5, 2, 3)


def errors(rows: dict, static: np.ndarray) -> dict[str, float]:
    """Shares of the blocks' area: static by the label and by the rule, false and missed."""
    w, label = rows["weight"], rows["label"]
    total = w.sum()
    return {"label": float((w * label).sum() / total),
            "rule": float((w * static).sum() / total),
            "false": float((w * (static & ~label)).sum() / total),
            "missed": float((w * (label & ~static)).sum() / total)}


def class_masks(rows: dict) -> dict[str, np.ndarray]:
    classes = np.array([clip_class(c) for c in np.unique(rows["clip"])])
    names = np.unique(rows["clip"])
    by_clip = dict(zip(names, classes))
    row_class = np.array([by_clip[c] for c in rows["clip"]])
    return {cls: row_class == cls for cls in sorted(set(classes))}


def weigh(rows: dict, masks: dict[str, np.ndarray], static: np.ndarray,
          false_weight: float) -> tuple[float, dict[str, dict[str, float]]]:
    """The rule's score (mean over the classes of `false_weight` x false + missed, in %)
    and its errors per class."""
    per = {cls: errors({k: v[m] for k, v in rows.items()}, static[m])
           for cls, m in masks.items()}
    score = 100 * float(np.mean([false_weight * e["false"] + e["missed"]
                                 for e in per.values()]))
    return score, per


def hint_ratio(rows: dict, c: float) -> float:
    """The temporal hint from the level by the hidden-part model at `c` over source analysis'
    own: the sums of `1 + sqrt(luma SAD)` over the blocks."""
    m = rows["s_src"] != UNMEASURED
    have = (1 + np.sqrt(luma_sad(rows["level"][m], rows["sigma"][m], c))).sum()
    return float(have / (1 + np.sqrt(rows["s_src"][m].astype(np.float64))).sum())


def hint_scales(rows: dict) -> dict[str, float]:
    """Per reference distance: the scale `a` at which the hint from the level, the sum of
    `1 + sqrt(a * L)`, equals source analysis' own, the sum of `1 + sqrt(luma SAD)`."""
    out = {}
    measured = rows["s_src"] != UNMEASURED
    for distance in np.unique(rows["distance"]):
        m = measured & (rows["distance"] == distance)
        want = np.sqrt(rows["s_src"][m].astype(np.float64)).sum()
        have = np.sqrt(rows["level"][m].astype(np.float64)).sum()
        out[str(int(distance))] = float((want / have) ** 2) if have else float("nan")
    return out


def fit(rows: dict, a) -> dict:
    """Print each rule's best lines and the hint scales; returns the report."""
    masks = class_masks(rows)
    report = {"false_weight": a.false_weight, "rules": {}, "clips": {}, "hint": {}}
    print(f"{rows['label'].size:,} recorded blocks ({rows['weight'].sum():,.0f} weighted), "
          f"classes: {', '.join(f'{c} {m.mean():.0%}' for c, m in masks.items())}")
    print(f"score = mean over classes of {a.false_weight:g} x false static + missed static, "
          "% of area\n")
    best = None
    for name, (parameters, rule, note) in RULES.items():
        lines = []
        for p in parameters:
            score, per = weigh(rows, masks, rule(rows, p), a.false_weight)
            lines.append({"parameter": p, "score": score, "classes": per})
        lines.sort(key=lambda line: line["score"])
        report["rules"][name] = lines
        print(f"{name}: {note}")
        for line in lines[:a.show]:
            cells = "  ".join(
                f"{cls}: {100 * e['rule']:.1f} vs {100 * e['label']:.1f}"
                f" (false {100 * e['false']:.2f}, missed {100 * e['missed']:.2f})"
                for cls, e in line["classes"].items())
            print(f"  {str(line['parameter']):12s} score {line['score']:6.2f}  {cells}")
        if best is None or lines[0]["score"] < best[2]["score"]:
            best = (name, rule, lines[0])
    name, rule, line = best
    print(f"\nbest: {name} {line['parameter']}, per clip (static % by rule vs label, false, "
          "missed; hint scale per reference distance):")
    static = rule(rows, line["parameter"])
    for clip in np.unique(rows["clip"]):
        m = rows["clip"] == clip
        sub = {k: v[m] for k, v in rows.items()}
        e, scales = errors(sub, static[m]), hint_scales(sub)
        report["clips"][str(clip)] = {**e, "hint": scales}
        print(f"  {str(clip)[:44]:44s} {100 * e['rule']:5.1f} vs {100 * e['label']:5.1f}  "
              f"false {100 * e['false']:5.2f}  missed {100 * e['missed']:5.2f}  hint "
              + " ".join(f"d{d}: {s:.2f}" for d, s in scales.items()))
    print("\nthe encoder's own flag against the label (static % of area, false, missed):")
    for clip in np.unique(rows["clip"]):
        sub = {k: v[rows["clip"] == clip] for k, v in rows.items()}
        e = errors(sub, sub["flag"])
        report["clips"][str(clip)]["encoder"] = e
        print(f"  {str(clip)[:44]:44s} {100 * e['rule']:5.1f} vs {100 * e['label']:5.1f}  "
              f"false {100 * e['false']:5.2f}  missed {100 * e['missed']:5.2f}")
    report["hint"] = hint_scales(rows)
    print("hint scale over every clip: "
          + " ".join(f"d{d}: {s:.2f}" for d, s in report["hint"].items()))
    print("\nthe hint by the hidden-part model over source analysis' (1 = equal), per c:")
    report["hint_model"] = {}
    for clip in np.unique(rows["clip"]):
        sub = {k: v[rows["clip"] == clip] for k, v in rows.items()}
        ratios = {c: hint_ratio(sub, c) for c in HINT_NOISE_SHARES}
        report["hint_model"][str(clip)] = ratios
        print(f"  {str(clip)[:44]:44s} sigma {sub['sigma'].mean():5.2f}  "
              + "  ".join(f"{c:g}: {r:.3f}" for c, r in ratios.items()))
    return report

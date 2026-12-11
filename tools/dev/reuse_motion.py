#!/usr/bin/env python3
"""Does above-target reconstruction error persist along coherent motion? Offline measurement
from `tools/dev/mv_range.py record` records (per 16x16 block of every frame: the coded vector,
residual or not, and the reconstruction's squared error against the source). Diagnosis for the
reuse term (`crates/nc-encoder/src/reuse.rs`), which forgets a cell's history when its source
moves; it decides nothing and changes no stream.

    python3 tools/dev/reuse_motion.py DIR [DIR ...] [--json OUT]

Each DIR is a record set (`<set>/records/<clip>.npz`).

Definitions (docs/analysis/reuse-through-motion-2026-12-04.md):
- **Above target.** A block's mean squared luma error exceeds the frame quantiser's expected
  distortion, `step^2 / 12` (reuse.rs `expected_distortion`), by more than a 16x16 block's
  measurement spread (reuse.rs `SPREAD`, here over 256 samples): what the reuse term calls a
  cell its price step can still lower. No source-noise allowance (the records hold no
  motion-compensated source change), so noisy content counts as above target: an upper bound.
- **Chain.** An inter block's ancestor is the block of its reference frame its coded vector
  (the leaf at its top-left) points at, rounded to the 16x16 grid; the ancestor's error is the
  overlap-weighted mean of the up to four blocks the displaced block covers. A block is
  persistent for `n` reference frames when it and its last `n` ancestors are all above target.
- **Link class** (the vector at frame t): `zero` (what the reuse term follows), `pel8` (whole
  samples, both components multiples of 8 samples, not zero: the first population of the
  review), `pel` (other whole-sample vectors), `subpel`; a moving vector is `coherent` when it
  is within one sample of the median of its four neighbours' vectors.
- **Prize (upper bound).** Each moving coherent chain is repaired once, at the frame where its
  carried history is first verified (persistent for 1 reference frame), down to the target;
  every later block of the same chain then has the target's error instead of its own. Saved
  squared error against the high-rate bits of the repair, `256 / 2 * log2(error / target)` a
  block, priced at the frame's lambda.
"""
from __future__ import annotations

import argparse
import json
from collections import defaultdict
from pathlib import Path

import numpy as np

#: Macroblock side, luma samples.
MB = 16
#: Samples in a macroblock.
MB_SAMPLES = MB * MB
#: Coded vector units per luma sample (quarter samples).
QUARTER = 4
#: Uniform quantiser noise per squared step (reuse.rs UNIFORM_NOISE_PER_SQUARED_STEP).
NOISE_PER_SQUARED_STEP = 1 / 12
#: reuse.rs SPREAD over a 16x16 block: three standard deviations of a mean of 256 squares.
SPREAD = 1 + 3 * np.sqrt(2) / MB
#: Link classes.
CLASSES = ("zero", "pel8", "pel", "subpel")
#: Persistence bins in reference frames (0: not persistent).
BINS = ((1, 1), (2, 3), (4, 7), (8, 10**6))
#: A coherent vector's largest distance from its neighbours' median, quarter samples.
COHERENT = QUARTER
#: Longest survival followed, frames (later ages are counted here).
SURVIVAL_MAX = 16
#: Frames either side whose steps give a frame's inter level (the AV1 medium cadence is 8).
LEVEL_WINDOW = 4
#: The step's column in `frame_rate` (rate control at the frame's start): the level quantizer.
RATE_LEVEL = 2


def link_class(mv: np.ndarray) -> np.ndarray:
    """Index into CLASSES of each vector [..., 2] (quarter samples)."""
    whole = (mv % QUARTER == 0).all(-1)
    zero = (mv == 0).all(-1)
    pel8 = whole & ((mv // QUARTER) % 8 == 0).all(-1)
    return np.select([zero, pel8, whole], [0, 1, 2], 3)


def coherent(mv: np.ndarray) -> np.ndarray:
    """Whether each vector of one frame [rows, cols, 2] is within COHERENT of the median of
    its four neighbours (edges replicated)."""
    p = np.pad(mv, ((1, 1), (1, 1), (0, 0)), mode="edge").astype(np.int32)
    n = np.stack([p[:-2, 1:-1], p[2:, 1:-1], p[1:-1, :-2], p[1:-1, 2:]])
    med = np.median(n, axis=0)
    return (np.abs(mv - med) <= COHERENT).all(-1)


def ancestor(mv: np.ndarray, rows: int, cols: int):
    """For each block of one frame, the overlap weights over the four blocks its displaced
    position covers: (row0, col0, weights[4] for (0,0) (0,1) (1,0) (1,1)), and the block it
    overlaps most (nearest row, col); clamped to the picture."""
    r, c = np.mgrid[0:rows, 0:cols]
    y = r * MB + mv[..., 1] / QUARTER
    x = c * MB + mv[..., 0] / QUARTER
    y = np.clip(y, 0, (rows - 1) * MB)
    x = np.clip(x, 0, (cols - 1) * MB)
    r0, c0 = np.floor(y / MB).astype(int), np.floor(x / MB).astype(int)
    fy, fx = y / MB - r0, x / MB - c0
    r1, c1 = np.minimum(r0 + 1, rows - 1), np.minimum(c0 + 1, cols - 1)
    w = np.stack([(1 - fy) * (1 - fx), (1 - fy) * fx, fy * (1 - fx), fy * fx])
    near_r = np.where(fy > 0.5, r1, r0)
    near_c = np.where(fx > 0.5, c1, c0)
    return (r0, c0, r1, c1, w), (near_r, near_c)


def expected_distortion(step):
    """reuse.rs `expected_distortion`: a uniform quantiser's mean squared error."""
    return NOISE_PER_SQUARED_STEP * step * step


def prize(chains: dict, later_ids: np.ndarray, later_mse: np.ndarray) -> dict:
    """The oracle repair of every moving chain worth it: repaired at its first verified frame
    to its target, never finer than the reuse price of its measured later length `R` gives
    (the step over `sqrt(1 + R)`); saved squared error over its later blocks against the
    repair's high-rate bits at the frame's lambda; only chains whose saving beats their bits'
    price are counted."""
    if not chains["mse"]:
        return {}
    c = {k: np.asarray(v) for k, v in chains.items()}
    reuse = np.bincount(later_ids, minlength=len(c["mse"])).astype(np.float64)
    repaired = np.maximum(c["target"], expected_distortion(c["level"]) / (1 + reuse))
    gain = c["mse"] > repaired
    bits = np.where(gain, MB_SAMPLES / 2 * np.log2(np.maximum(c["mse"], 1e-9)
                                                    / np.maximum(repaired, 1e-9)), 0)
    saved_each = np.maximum(later_mse - repaired[later_ids], 0) * gain[later_ids] * MB_SAMPLES
    saved = np.bincount(later_ids, weights=saved_each, minlength=len(c["mse"]))
    saved += np.where(gain, (c["mse"] - repaired) * MB_SAMPLES, 0)  # the repaired block
    worth = saved > c["lambda"] * bits
    return {"prize/chains": float(len(c["mse"])), "prize/worth": float(worth.sum()),
            "prize/saved_sse": float(saved[worth].sum()),
            "prize/bits": float(bits[worth].sum()),
            "prize/lambda_bits": float((c["lambda"] * bits)[worth].sum()),
            "prize/reuse_median": float(np.median(reuse)) if len(reuse) else 0.,
            # Every repairable chain, for pricing with the measured survival instead.
            "prize/gain_repair_sse": float(np.where(gain, (c["mse"] - repaired)
                                                    * MB_SAMPLES, 0).sum()),
            "prize/gain_lambda_bits": float((c["lambda"] * bits).sum())}


def level_steps(step: np.ndarray, key: np.ndarray) -> np.ndarray:
    """Each frame's inter level step: the median of the inter frames' steps within
    LEVEL_WINDOW frames (the QP cadence codes its frames finer and coarser about it)."""
    out = step.copy()
    inter = np.flatnonzero(~key)
    for t in range(len(step)):
        near = inter[np.abs(inter - t) <= LEVEL_WINDOW]
        if len(near):
            out[t] = np.median(step[near])
    return out


def clip_stats(path: Path) -> dict:
    d = np.load(path)
    sse = d["mb_coded_sse"].astype(np.float64)
    frames, rows, cols = sse.shape
    mse = sse / MB_SAMPLES
    step = d["frame_step"].astype(np.float64)
    key = d["frame_key"].astype(bool)
    level = level_steps(step, key)
    dist = d["frame_reference_distance"].astype(int)
    mv = d["mb_coded_mv"].astype(np.int32)
    residual = d["mb_coded_residual"].astype(bool)
    lam = d["frame_lambda"].astype(np.float64)
    shape = (frames, rows, cols)
    restore = np.full(shape, np.inf)
    coded_error = np.full(shape, np.inf)
    coded_step = np.ones(shape)
    above = np.zeros(shape, bool)
    target = np.full(shape, np.inf)
    persist = np.zeros(shape, np.int32)   # reference frames the error was carried through
    chain_id = -np.ones(shape, np.int64)  # the moving chain's repair, if any
    # Natural repairs: a block re-coded with a residual whose error fell beyond two spreads
    # below its ancestor's; followed along the chain while it stays below that error.
    fixed_from = np.full(shape, np.inf)
    fixed_age = np.zeros(shape, np.int32)
    fixed_moving = np.zeros(shape, bool)
    chains: dict[str, list[float]] = {"mse": [], "target": [], "level": [], "lambda": []}
    later_ids: list[int] = []
    later_mse: list[float] = []
    out = defaultdict(float)
    for t in range(frames):
        if key[t] or dist[t] <= 0 or t - dist[t] < 0:
            coded_error[t], coded_step[t] = mse[t], step[t]
            continue
        a = t - dist[t]
        (r0, c0, r1, c1, w), (nr, nc) = ancestor(mv[t], rows, cols)
        before = (w[0] * mse[a, r0, c0] + w[1] * mse[a, r0, c1] + w[2] * mse[a, r1, c0]
                  + w[3] * mse[a, r1, c1])
        # reuse.rs `follow` along the chain (no source-change allowance).
        owed = restore[a, nr, nc]
        error = mse[t]
        jumped = error > before * SPREAD
        restore[t] = np.where(jumped, np.minimum(owed, before),
                              np.where(error <= owed * SPREAD, np.inf, owed))
        # reuse.rs `plan`'s target: the owed error, or the last coding's scaled to the level.
        coded_error[t], coded_step[t] = coded_error[a, nr, nc], coded_step[a, nr, nc]
        at_level = coded_error[t] * (level[t] / coded_step[t]) ** 2
        target[t] = np.minimum(restore[t], at_level)
        above[t] = error > SPREAD * target[t]
        carried = above[t] & above[a, nr, nc]
        persist[t] = np.where(carried, persist[a, nr, nc] + 1, 0)
        cls = link_class(mv[t])
        moving_coh = (cls != 0) & coherent(mv[t])
        prior = fixed_from[a, nr, nc]
        alive = np.isfinite(prior) & (error * SPREAD < prior)
        fixed_from[t] = np.where(alive, prior, np.inf)
        fixed_age[t] = np.where(alive, fixed_age[a, nr, nc] + 1, 0)
        fixed_moving[t] = alive & fixed_moving[a, nr, nc]
        event = ~alive & residual[t] & (error * SPREAD * SPREAD < before)
        fixed_from[t][event] = before[event]
        fixed_moving[t][event] = moving_coh[event]
        for kind, sel in (("zero", ~fixed_moving[t]), ("moving", fixed_moving[t])):
            live = np.isfinite(fixed_from[t]) & sel
            ages = np.minimum(fixed_age[t][live], SURVIVAL_MAX)
            for age, n in zip(*np.unique(ages, return_counts=True)):
                out[f"survival/{kind}/{age}"] += n
        out["inter_blocks"] += rows * cols
        out["inter_sse"] += sse[t].sum()
        out["above_blocks"] += above[t].sum()
        out["above_sse"] += sse[t][above[t]].sum()
        out["incoherent/blocks"] += ((cls != 0) & ~moving_coh).sum()
        for k, name in enumerate(CLASSES):
            sel = cls == k
            if k:
                sel = sel & moving_coh
            out[f"{name}/blocks"] += sel.sum()
            p = sel & (persist[t] > 0)
            out[f"{name}/persist_blocks"] += p.sum()
            out[f"{name}/persist_sse"] += sse[t][p].sum()
            out[f"{name}/persist_excess_sse"] += ((mse[t] - target[t]) * MB_SAMPLES)[p].sum()
            out[f"{name}/persist_noresid"] += (p & ~residual[t]).sum()
            for lo, hi in BINS:
                out[f"{name}/len{lo}"] += (p & (persist[t] >= lo) & (persist[t] <= hi)).sum()
        mov_p = moving_coh & (persist[t] > 0)
        refinable = error > expected_distortion(level[t]) / (1 + persist[t])
        out["moving/refinable"] += (mov_p & refinable).sum()
        # Prize (upper bound): a moving coherent chain is repaired where its carried history
        # is first verified (persistent for one reference frame); its later blocks keep the
        # repair. Priced after the loop with each chain's measured length.
        first = moving_coh & (persist[t] == 1)
        ids = np.arange(len(chains["mse"]), len(chains["mse"]) + first.sum())
        chain_id[t][first] = ids
        chains["mse"].extend(mse[t][first].tolist())
        chains["target"].extend(target[t][first].tolist())
        chains["level"].extend([level[t]] * len(ids))
        chains["lambda"].extend([lam[t]] * len(ids))
        later = (persist[t] > 1) & (chain_id[a, nr, nc] >= 0)
        chain_id[t][later] = chain_id[a, nr, nc][later]
        later_ids.extend(chain_id[t][later].tolist())
        later_mse.extend(mse[t][later].tolist())
    out.update(prize(chains, np.asarray(later_ids, np.int64), np.asarray(later_mse)))
    if "frame_bytes" in d.files:
        fb = d["frame_bytes"].astype(np.float64)[:frames]
        out["bits_total"] = fb.sum() * 8
        out["bits_inter"] = fb[~key[: len(fb)]].sum() * 8
    out["frames"] = frames
    return {"clip": str(d["clip"]), "class": str(d["content_class"]), **out}


def summarise(rows: list[dict]) -> dict:
    by = defaultdict(list)
    for r in rows:
        by[r["class"]].append(r)
        by["ALL"].append(r)
    table = {}
    for cls, rs in sorted(by.items()):
        s = defaultdict(float)
        for r in rs:
            for k, v in r.items():
                if isinstance(v, (int, float, np.integer, np.floating)):
                    s[k] += float(v)
        mov = ("pel8", "pel", "subpel")
        mp_blocks = sum(s[f"{m}/persist_blocks"] for m in mov)
        mp_sse = sum(s[f"{m}/persist_sse"] for m in mov)
        mp_nores = sum(s[f"{m}/persist_noresid"] for m in mov)
        lens = {f"{lo}-{hi}" if hi < 10**6 else f"{lo}+":
                sum(s[f"{m}/len{lo}"] for m in mov) for lo, hi in BINS}
        cum = np.cumsum(list(lens.values()))
        median = list(lens)[int(np.searchsorted(cum, cum[-1] / 2))] if cum[-1] else "-"
        z = "zero"
        mp_excess = sum(s[f"{m}/persist_excess_sse"] for m in mov)
        pct = lambda x, of: 100 * x / of if of else 0.  # noqa: E731
        surv = {}
        for kind in ("zero", "moving"):
            n0 = s[f"survival/{kind}/0"]
            surv[kind] = {k: s[f"survival/{kind}/{k}"] / n0 if n0 else 0.
                          for k in (1, 2, 4, 8, SURVIVAL_MAX)}
            surv[kind]["frames"] = sum(s[f"survival/{kind}/{k}"]
                                       for k in range(1, SURVIVAL_MAX + 1)) / n0 if n0 else 0.
            surv[kind]["events_area_pct"] = pct(n0, s["inter_blocks"])
        lam_bits = s["prize/gain_lambda_bits"]
        surv_saved = s["prize/gain_repair_sse"] * (1 + surv["moving"]["frames"])
        table[cls] = {
            "survival": surv,
            "prize_survival_d_over_lambda_bits": surv_saved / lam_bits if lam_bits else 0.,
            "prize_survival_net_sse_pct": pct(surv_saved - lam_bits, s["inter_sse"]),
            "clips": len(rs),
            "above_area_pct": pct(s["above_blocks"], s["inter_blocks"]),
            "zero_persist_area_pct": pct(s["zero/persist_blocks"], s["inter_blocks"]),
            "zero_persist_sse_pct": pct(s["zero/persist_sse"], s["inter_sse"]),
            "pel8_area_pct": pct(s["pel8/blocks"], s["inter_blocks"]),
            "pel8_persist_area_pct": pct(s["pel8/persist_blocks"], s["inter_blocks"]),
            "pel8_persist_sse_pct": pct(s["pel8/persist_sse"], s["inter_sse"]),
            "moving_coh_area_pct": pct(sum(s[f"{m}/blocks"] for m in mov), s["inter_blocks"]),
            "moving_persist_area_pct": pct(mp_blocks, s["inter_blocks"]),
            "moving_persist_sse_pct": pct(mp_sse, s["inter_sse"]),
            "moving_persist_excess_sse_pct": pct(mp_excess, s["inter_sse"]),
            "moving_persist_median_refs": median,
            "moving_persist_len_pct": {k: pct(v, mp_blocks) for k, v in lens.items()},
            "moving_persist_noresid_pct": pct(mp_nores, mp_blocks),
            "moving_persist_subpel_pct": pct(s["subpel/persist_blocks"], mp_blocks),
            "moving_persist_refinable_pct": pct(s["moving/refinable"], mp_blocks),
            "prize_saved_sse_pct": pct(s["prize/saved_sse"], s["inter_sse"]),
            "prize_net_sse_pct": pct(s["prize/saved_sse"] - s["prize/lambda_bits"],
                                     s["inter_sse"]),
            "prize_saved_over_lambda_bits": s["prize/saved_sse"] / s["prize/lambda_bits"]
            if s["prize/lambda_bits"] else 0.,
            "prize_bits_pct": pct(s["prize/bits"], s["bits_inter"]) if s["bits_inter"] else None,
        }
    return table


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("dirs", type=Path, nargs="+")
    ap.add_argument("--json", type=Path)
    a = ap.parse_args()
    result = {}
    for d in a.dirs:
        rows = [clip_stats(p) for p in sorted((d / "records").glob("*.npz"))]
        result[d.name] = {"summary": summarise(rows), "clips": rows}
        print(f"== {d.name}: {len(rows)} clips")
        for cls, t in result[d.name]["summary"].items():
            print(f"{cls:9s} n={t['clips']:3d} above {t['above_area_pct']:4.1f}% "
                  f"zeroP {t['zero_persist_area_pct']:4.1f}%/{t['zero_persist_sse_pct']:4.1f}%sse "
                  f"movCoh {t['moving_coh_area_pct']:4.1f}% "
                  f"pel8 {t['pel8_area_pct']:4.1f}%/P {t['pel8_persist_area_pct']:4.2f}% "
                  f"movP {t['moving_persist_area_pct']:5.2f}%/{t['moving_persist_sse_pct']:5.2f}%sse"
                  f"/{t['moving_persist_excess_sse_pct']:5.2f}%exc "
                  f"med {t['moving_persist_median_refs']} "
                  f"noRes {t['moving_persist_noresid_pct']:3.0f}% "
                  f"sub {t['moving_persist_subpel_pct']:3.0f}% "
                  f"refin {t['moving_persist_refinable_pct']:3.0f}% "
                  f"prize {t['prize_saved_sse_pct']:5.2f}%/net {t['prize_net_sse_pct']:5.2f}%sse "
                  f"D/lR {t['prize_saved_over_lambda_bits']:4.1f} "
                  f"surv mov {t['survival']['moving']['frames']:4.1f}f "
                  f"(>=4 {t['survival']['moving'][4]:.2f}, ev {t['survival']['moving']['events_area_pct']:.2f}%) "
                  f"zero {t['survival']['zero']['frames']:4.1f}f "
                  f"survPrize D/lR {t['prize_survival_d_over_lambda_bits']:4.1f} "
                  f"net {t['prize_survival_net_sse_pct']:5.2f}% "
                  f"bits {t['prize_bits_pct'] if t['prize_bits_pct'] is None else round(t['prize_bits_pct'], 2)}")
    if a.json:
        a.json.write_text(json.dumps(result, indent=1, default=float))


if __name__ == "__main__":
    main()

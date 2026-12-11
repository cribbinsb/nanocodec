"""The skip test's offline model: any form of the test replayed on test-off records of the
whole active dev set (`fit_gate.py record --decision static`, its default clips), judged against what
the full path actually coded there, in distortion and bits, not in the encoder's lambda.

    python3 tools/dev/fit_gate.py model RECORDS --preset veryfast --form new
        [--form main ...] [--validate SCREEN.json ...] [--costs DECLINE,ACCEPT] [--json OUT]

Why (owner, 2026-12-03: "it takes MOMENTS to collect the stats from 20 clips, or 100, or
500 ... the whole point of me telling you to build an offline model was to make it cheap to
screen against all this content"): the lambda replay (`--rule`) ranked residual tests wrongly
(an error bound it called 10x better lost in every real encode), because J in the encoder's
own lambda is not what the benchmark measures. This model measures what the benchmark does,
to first order, per clip:

- The records are coded with the test and the static background's test off
  (`--param decision.early_skip=0 --param decision.static_skip=0`), so every macroblock
  carries the full path's coding (squared error, bits) and the evidence at its skip
  candidate (`fit_gate_static.at_candidate`).
- A form ([`FORMS`]) gives each macroblock a verdict and the level that decided it. Its
  change against the shipped encoder (the static background's test alone, `shipped`) is,
  per macroblock that one accepts and the other does not, the candidate copy's error
  against the coded error, and one bit against the coded bits (a `P_Skip`); a macroblock the
  full path coded residual-free at the candidate changes nothing.
- Quality: each rung's PSNR (from the P-frame leaves' summed error) and stream bits move by
  those sums; the two rungs' log-rate against PSNR line gives the BD offset in rate,
  `dlogR - slope * dPSNR`, averaged over the rungs, as a % (positive: worse). First order:
  a skip's effect on later frames that predict from it is not in a test-off record.
- CPU: `--costs DECLINE,ACCEPT` in shares of an average macroblock's whole encode cost
  (each decline costs DECLINE, each new accept saves ACCEPT), from the decline and level
  counts per macroblock coded; without it, fitted on the validation screens' per-clip dCPU.

`--validate` reads screen results (`nceval.quick --json`), matches their clips with the
records' and reports predicted against measured dJ (and dCPU) per clip: rank correlation,
mean error and the worst misses. A form is called better than another only after the model
reproduces the screens it is validated on.
"""

from __future__ import annotations

import json
import math
from pathlib import Path

import numpy as np

import fit_gate_static as static

#: The static background's shipped test (`decision.static_skip`, H.264 every preset: 1;
#: `decision.static_skip_chroma_scale`: veryfast 1.56, the rest the default 1).
SHIPPED_SCALE = 1.0
CHROMA_SCALE = {"veryfast": 1.56}
#: The early test's whole-block reject, in the codec's 4x4 luma bounds a 4x4 block
#: (`static_skip.rs` TOTAL_REJECT_BOUNDS).
TOTAL_REJECT = 2.0
#: Main's form (d6fd07695): a zero candidate's cell reject, in 4x4 bounds a 4x4 block of
#: the worst 8x8 cell (`static_test::cell_rejects` at the reject scale), and its free accept.
CELL_REJECT = 3.0
CELL_ACCEPT = 1.0
#: `leaf/search` of a superblock the analysis search bypassed (`SbSearch::Static`).
SEARCH_BYPASSED = static.SEARCH_BYPASSED
#: Bits of an H.264 `P_Skip` macroblock (a skip run's share).
SKIP_BITS = 1.0
#: Samples of a macroblock, and its side; the cell grid's side.
MB = 256.0
MB_SIDE = 16
CELL_SIDE = 8
#: The record columns the model reads (`fit_gate.load_records`).
COLUMNS = ("weight", "area", "static_block", "search", "zero_skip", "loss", "error", "bits",
           "copy_error", "luma_sad", "chroma_sad", "limit_luma", "limit_chroma",
           "limit_chroma_dc", "dead_luma", "dead_chroma", "analysis_best", "skip_moves",
           "skip_recorded", "skip_agrees", "coded_there", "at_loss", "at_copy_error",
           "at_luma_sad", "at_chroma_sad", "analysis_mv_x", "analysis_mv_y", "skip_mv_x",
           "skip_mv_y", "frame", "layer", "x", "y", "no_residual", "intra",
           *static.EVIDENCE, *(f"at_{name}" for name in static.EVIDENCE))
#: `--propagation`: how a skip's distortion is carried to the frames that predict from it.
PROPAGATIONS = ("first", "reuse", "refresh", "realised")
#: `realised`: the horizon (frames) realised reuse is counted over
#: (`reuse_calibration.py`'s `realised_h16`).
REALISED_HORIZON = 16
#: Levels a form decides at, in order.
LEVELS = ("not offered", "free reject", "shipped accepts", "comparison rejects",
          "SADs accept", "Hadamard accepts", "Hadamard rejects")


def candidate_rows(rows: dict) -> dict:
    """The macroblocks at their skip candidate, with the columns the forms read."""
    out = static.at_candidate(rows)
    out["mb"] = out["area"] / MB
    out["known"] = out["analysis_best"] != static.NO_ANALYSIS_SAD
    out["cand_error"] = np.where(out["skip_moves"], out["at_copy_error"], out["copy_error"])
    out["vectors_differ"] = (out["analysis_mv_x"] != np.where(out["skip_moves"],
                                                              out["skip_mv_x"], 0)) \
        | (out["analysis_mv_y"] != np.where(out["skip_moves"], out["skip_mv_y"], 0))
    return out


def sads_within(rows: dict, luma: float, chroma: float) -> np.ndarray:
    """Every 4x4 SAD within `luma` times the codec's luma bound, the chroma 4x4 and DC cells
    within `chroma` times theirs (`static_test::within_limits`)."""
    return (rows["luma_block"] <= luma * rows["limit_luma"]) \
        & (rows["chroma_block"] <= chroma * rows["limit_chroma"]) \
        & (rows["chroma_cell"] <= chroma * rows["limit_chroma_dc"])


def frequencies(rows: dict, threshold: float) -> tuple[np.ndarray, np.ndarray]:
    """The Hadamard level's luma and chroma verdicts at `threshold` dead zones."""
    luma = threshold * static.LOW_FREQUENCY_GAIN * rows["dead_luma"]
    chroma = threshold * static.LOW_FREQUENCY_GAIN * rows["dead_chroma"]
    return ((rows["luma_dc"] <= luma) & (rows["luma_ac"] <= luma),
            (rows["chroma_dc"] <= chroma) & (rows["chroma_ac"] <= chroma))


def shipped(rows: dict, preset: str) -> np.ndarray:
    """The static background's test: a static block at its candidate, 4x4 SADs within the
    shipped scales."""
    chroma = SHIPPED_SCALE * CHROMA_SCALE.get(preset, 1.0)
    return rows["static_block"] & sads_within(rows, SHIPPED_SCALE, chroma)


def decide(rows: dict, form: str, preset: str, threshold: float = 1.0) -> np.ndarray:
    """Each macroblock's level (an index into LEVELS) under `form`."""
    n = rows["mb"].size
    level = np.zeros(n, np.int8)
    left = np.ones(n, bool)

    def settle(mask: np.ndarray, name: str) -> None:
        nonlocal left
        hit = left & mask
        level[hit] = LEVELS.index(name)
        left = left & ~hit

    ships = shipped(rows, preset)
    blocks = rows["area"] / 16.0
    total = TOTAL_REJECT * blocks * rows["limit_luma"]
    luma_ok, chroma_ok = frequencies(rows, threshold)
    moves = rows["skip_moves"]
    if form == "shipped":
        settle(~ships, "not offered")
        settle(ships, "shipped accepts")
        return level
    if form == "new":  # a5377117b: no analysis match, or one over the bounds: not offered
        settle(~rows["known"], "not offered")
        settle(rows["analysis_best"] > total, "free reject")
        settle(ships, "shipped accepts")
        settle(~rows["skip_agrees"], "free reject")
        better = (rows["vectors_differ"] & (rows["luma_sad"] > rows["analysis_best"])) \
            | (rows["luma_sad"] > total)
        settle(better, "comparison rejects")
        settle(sads_within(rows, 1.0, 1.0), "SADs accept")
    elif form == "main":  # d6fd07695: the scene gate at zero, the vector gate when moving
        zero_offer = rows["static_block"] | (rows["search"] == SEARCH_BYPASSED)
        offered = np.where(moves, rows["known"] & rows["skip_agrees"], zero_offer)
        settle(~offered & ~ships, "not offered")
        settle(~offered | ~moves & ships, "shipped accepts")
        settle(moves & (rows["luma_sad"] > rows["analysis_best"]), "comparison rejects")
        settle(ships, "shipped accepts")
        cell = rows["luma_cell"] / (static.BLOCKS_PER_CELL * rows["limit_luma"].clip(1))
        settle(~moves & (cell > CELL_REJECT), "free reject")
        luma_ok = luma_ok | (~moves & (cell <= CELL_ACCEPT))
    else:
        raise SystemExit(f"no form {form!r} (have {', '.join(FORMS)})")
    passes = luma_ok & chroma_ok
    settle(passes, "Hadamard accepts")
    settle(np.ones(n, bool), "Hadamard rejects")
    return level


#: The forms `decide` replays.
FORMS = ("shipped", "new", "main")
ACCEPTS = {LEVELS.index(n) for n in ("shipped accepts", "SADs accept", "Hadamard accepts")}


def accepted(level: np.ndarray) -> np.ndarray:
    return np.isin(level, list(ACCEPTS))


def realised_horizon(rows: dict, record: Path, frames_left: np.ndarray) -> np.ndarray:
    """Per row, R from the clip's reuse-calibration record (`reuse_calibration.py record`,
    the same clip and preset coded with the test off): the cells later frames carried from the
    macroblock's four cells, per frame, over the next REALISED_HORIZON frames, times the
    frames the skip record still has after this one (capped at the horizon). NaN-free: a
    frame or cell the record lacks gives 0."""
    with np.load(record, allow_pickle=True) as z:
        base = z["base_frames"].astype(np.int64)
        reuse = z[f"realised_h{REALISED_HORIZON}"].astype(np.float32)
        width = int(z["width"])
    cols = -(-width // CELL_SIDE)
    position = {int(f): i for i, f in enumerate(base)}
    out = np.zeros(rows["frame"].size)
    x = rows["x"].astype(np.int64) // CELL_SIDE
    y = rows["y"].astype(np.int64) // CELL_SIDE
    for k, frame in enumerate(rows["frame"].astype(np.int64)):
        i = position.get(int(frame))
        if i is None:
            continue
        cells = [(y[k] + dy) * cols + x[k] + dx for dy in (0, 1) for dx in (0, 1)]
        cells = [c for c in cells if c < reuse.shape[1]]
        if cells:
            out[k] = float(reuse[i, cells].mean())
    return out * np.minimum(frames_left, REALISED_HORIZON)


def reuse_horizon(rows: dict, how: str, realised: Path | None = None) -> np.ndarray:
    """Per row, R: the frames a skip's distortion is expected to live on in (`--propagation`).
    `first`: 0, the frame alone. `reuse`: the macroblock's still run so far (the frames it has
    been coded residual-free at the zero vector in a row, as reuse.rs counts a still cell's
    reuse), capped by the frames left in the record. `refresh`: the frames until the full path
    next codes that macroblock with a residual or intra in the record's encode (to the
    record's end if never). Either is 0 on the top temporal layer of a layered stream (nothing
    predicts from it)."""
    n = rows["frame"].size
    if how == "first":
        return np.zeros(n)
    if how == "realised":
        if realised is None:
            raise SystemExit("--propagation realised needs --realised DIR (reuse-calibration "
                             "records of the same clips and preset)")
        clip = str(rows["clip"][0])
        record = realised / f"{clip}.npz"
        if not record.exists():
            return np.full(n, np.nan)
        last = int(rows["frame"].max())
        return realised_horizon(rows, record, (last - rows["frame"].astype(np.int64)))
    out = np.zeros(n)
    encode = np.char.add(rows["clip"].astype(str), np.char.add("|", rows["rung"].astype(str)))
    for key in np.unique(encode):
        idx = np.flatnonzero(encode == key)
        frame = rows["frame"][idx].astype(np.int64)
        cell = (rows["y"][idx].astype(np.int64) // MB_SIDE) * 4096 \
            + rows["x"][idx].astype(np.int64) // MB_SIDE
        frames = np.unique(frame)
        cells, at = np.unique(cell, return_inverse=True)
        f_at = np.searchsorted(frames, frame)
        last = frames.size
        coded = np.zeros((last, cells.size), bool)   # coded with a residual or intra
        still = np.zeros((last, cells.size), bool)   # residual-free at the zero vector
        coded[f_at, at] = ~rows["no_residual"][idx] | rows["intra"][idx]
        still[f_at, at] = rows["zero_skip"][idx]
        if how == "refresh":
            until = np.full((last + 1, cells.size), 0)
            for f in range(last - 1, -1, -1):
                until[f] = np.where(coded[f], 0, until[f + 1] + 1)
            # frames after this one until the next coded one (to the end if none)
            horizon = until[np.minimum(f_at + 1, last), at]
        else:
            run = np.zeros((last, cells.size))
            for f in range(last):
                run[f] = np.where(still[f], (run[f - 1] if f else 0) + 1, 0)
            horizon = np.minimum(run[f_at, at], last - 1 - f_at)
        top = rows["layer"][idx]
        layered = top.max() > 0
        out[idx] = np.where(layered & (top == top.max()), 0, horizon)
    return out


def per_clip(rows: dict, form: str, preset: str, totals: dict, against: str = "shipped",
             propagation: tuple[str, float] = ("first", 0.0), threshold: float = 1.0,
             realised: Path | None = None) -> dict:
    """Per clip: the form's area accepted, levels and its first-order quality change (BD
    offset in rate, %, positive worse) against `against`: the shipped encoder (the static
    background's test alone) or `none` (nothing skipped: the records' own encodes).
    `threshold`: the Hadamard level's dead-zone multiple (`decide`)."""
    level = decide(rows, form, preset, threshold)
    new = accepted(level)
    base = accepted(decide(rows, "shipped", preset)) if against == "shipped" \
        else np.zeros(new.size, bool)
    w = rows["weight"]
    changed = ~rows["skipped"]
    how, weight = propagation
    horizon = reuse_horizon(rows, how, realised)
    if np.isnan(horizon).all():
        return {}  # no realised record for this clip
    carried = 1 + weight * horizon
    d_error = (rows["cand_error"] - rows["error"]) * changed * carried
    d_bits = (SKIP_BITS - rows["bits"]) * changed
    sign = new.astype(np.float64) - base.astype(np.float64)
    out = {}
    clips = rows["clip"]
    for clip in np.unique(clips):
        at = clips == clip
        rungs = {}
        for rung in np.unique(rows["rung"][at]):
            r = at & (rows["rung"] == rung)
            # The encode's own totals where the record has them, else its P-frame leaves'.
            total = totals.get((str(clip), int(rung)), {})
            error = total.get("error", float((w * rows["error"])[r].sum()))
            bits = total.get("bits", float((w * rows["bits"])[r].sum()))
            rungs[int(rung)] = {
                "error": error + float((w * d_error * base)[r].sum()),
                "bits": bits + float((w * d_bits * base)[r].sum()),
                "d_error": float((w * d_error * sign)[r].sum()),
                "d_bits": float((w * d_bits * sign)[r].sum())}
        mb = float((w * rows["mb"])[at].sum())
        line = {"mb": mb, "accept_pct": float((w * rows["mb"] * new)[at].sum() / mb * 100),
                "new_accept_pct": float((w * rows["mb"] * (new & ~base))[at].sum() / mb * 100),
                "levels": {name: float((w * rows["mb"] * (level == i))[at].sum() / mb)
                           for i, name in enumerate(LEVELS)},
                "dj_pct": bd_offset(rungs)}
        out[str(clip)] = line
    return out


def measured_offsets(off: dict, on: dict) -> dict[str, float]:
    """Per clip, the BD offset in rate, % (PSNR over every frame and plane), of the test-on
    encodes against the test-off ones: the real change, later frames included."""
    out = {}
    for clip in sorted({c for c, _ in off}):
        rungs = {}
        for (c, rung), base in off.items():
            there = on.get((c, rung))
            if c != clip or there is None or "error" not in base or "error" not in there:
                continue
            rungs[rung] = {"error": base["error"], "bits": base["bits"],
                           "d_error": there["error"] - base["error"],
                           "d_bits": there["bits"] - base["bits"]}
        out[clip] = bd_offset(rungs)
    return out


def bd_offset(rungs: dict) -> float:
    """The BD offset in rate, %, of the rungs' points moved by their changes, against the
    line through the base points in (PSNR, log rate). NaN with fewer than two rungs."""
    if len(rungs) < 2:
        return math.nan
    psnr = lambda error: -10 * math.log10(error)
    points = sorted(rungs.items())
    (_, lo), (_, hi) = points[0], points[-1]
    gap = psnr(hi["error"]) - psnr(lo["error"])
    slope = (math.log(hi["bits"]) - math.log(lo["bits"])) / gap if gap else 0.0
    offsets = []
    for _, r in points:
        d_psnr = psnr(r["error"] + r["d_error"]) - psnr(r["error"])
        d_log_rate = math.log((r["bits"] + r["d_bits"]) / r["bits"])
        offsets.append(d_log_rate - slope * d_psnr)
    return (math.exp(sum(offsets) / len(offsets)) - 1) * 100


def cpu_features(line: dict) -> tuple[float, float]:
    """(declines, new accepts) per macroblock coded: the model's CPU regressors."""
    levels = line["levels"]
    declines = sum(levels[n] for n in ("free reject", "comparison rejects", "Hadamard rejects"))
    return declines, line["new_accept_pct"] / 100


def predicted_cpu(line: dict, costs: tuple[float, float]) -> float:
    declines, accepts = cpu_features(line)
    return 100 * (costs[0] * declines - costs[1] * accepts)


def fit_costs(pairs: list[tuple[dict, float]]) -> tuple[float, float]:
    """Least-squares DECLINE, ACCEPT costs from (model line, measured dCPU %) pairs."""
    x = np.array([[d, -a] for d, a in (cpu_features(line) for line, _ in pairs)]) * 100
    y = np.array([cpu for _, cpu in pairs])
    solution, *_ = np.linalg.lstsq(x, y, rcond=None)
    return float(solution[0]), float(solution[1])


def ranks(values: list[float]) -> np.ndarray:
    return np.argsort(np.argsort(np.asarray(values)))


#: The clip whose PSNR and screen dJ disagree most (shown apart: PSNR barely sees its loss).
DARK_CLIP = "darklight_1280x720"


def pearson(a: list[float], b: list[float]) -> float:
    if len(a) < 3:
        return math.nan
    return float(np.corrcoef(np.asarray(a, float), np.asarray(b, float))[0, 1])


def spearman(a: list[float], b: list[float]) -> float:
    if len(a) < 3:
        return math.nan
    return float(np.corrcoef(ranks(a), ranks(b))[0, 1])


def screen_clips(path: Path) -> tuple[str, dict]:
    """A screen result's preset and per-clip {clip: (dJ %, dCPU %)}."""
    result = json.loads(path.read_text())
    if "arms" not in result:  # a pool_ab.py result: its per-clip quality, no CPU
        return None, {c: (v["dj_pct"], math.nan) for c, v in result["clips"].items()}
    arm = result["arms"][0]
    clips = next(iter(arm["chips"].values()))["per_clip"]
    return arm.get("preset") or result.get("preset"), {
        c: (v["dj_pct"], v["dcpu_pct"]) for c, v in clips.items()}


def validate(model: dict, screen: Path, costs: tuple[float, float] | None) -> dict:
    """Predicted against measured per clip for one screen."""
    _, measured = screen_clips(screen)
    common = sorted(set(model) & set(measured))
    pairs = [(model[c], measured[c][1]) for c in common if np.isfinite(measured[c][1])]
    costs = costs or (fit_costs(pairs) if len(pairs) >= 3 else (math.nan, math.nan))
    dark = [c for c in common if DARK_CLIP not in c]
    rows = [{"clip": c, "dj": measured[c][0], "dj_model": model[c]["dj_pct"],
             "dcpu": measured[c][1], "dcpu_model": predicted_cpu(model[c], costs),
             "new_accept_pct": model[c]["new_accept_pct"]} for c in common]
    mean = lambda key: float(np.mean([r[key] for r in rows])) if rows else math.nan
    return {"screen": str(screen), "clips": len(rows), "missing": len(measured) - len(rows),
            "costs": costs,
            "dj": {"measured": mean("dj"), "model": mean("dj_model"),
                   "spearman": spearman([r["dj"] for r in rows], [r["dj_model"] for r in rows]),
                   "pearson": pearson([r["dj"] for r in rows], [r["dj_model"] for r in rows]),
                   "pearson_without_dark": pearson(
                       [measured[c][0] for c in dark], [model[c]["dj_pct"] for c in dark])},
            "dcpu": {"measured": mean("dcpu"), "model": mean("dcpu_model"),
                     "spearman": spearman([r["dcpu"] for r in rows],
                                          [r["dcpu_model"] for r in rows])},
            "worst": sorted(rows, key=lambda r: -abs(r["dj"] - r["dj_model"]))[:5],
            "rows": rows}


def report(a, clips, totals: dict, measured: dict | None, shipped: dict | None = None) -> dict:
    """`fit_gate.py model`: each form per clip and pooled, the real test-on change beside the
    model's (`--on`), and each validation. `clips` yields one clip's rows at a time (the
    whole pool's rows at once took 29 GB)."""
    models: dict[str, dict] = {form: {} for form in a.form}
    unshipped: dict[str, dict] = {}
    for rows in clips:
        rows = candidate_rows(rows)
        for form in a.form:
            models[form].update(per_clip(rows, form, a.preset, totals,
                                         propagation=(a.propagation, a.propagation_weight),
                                         realised=a.realised))
        if measured is not None:
            against = "shipped" if shipped is not None else "none"
            unshipped.update(per_clip(rows, "new", a.preset, totals, against=against,
                                      propagation=(a.propagation, a.propagation_weight),
                                      realised=a.realised))
    out = {"forms": {}, "validation": []}
    if measured is not None:
        real = measured_offsets(shipped if shipped is not None else totals, measured)
        model = unshipped
        common = [c for c in real if c in model and np.isfinite(real[c])]
        pairs = [(real[c], model[c]["dj_pct"]) for c in common]
        light = [c for c in common if DARK_CLIP not in c]
        check = {"clips": len(common),
                 "measured": float(np.mean([p[0] for p in pairs])) if pairs else math.nan,
                 "model": float(np.mean([p[1] for p in pairs])) if pairs else math.nan,
                 "spearman": spearman([p[0] for p in pairs], [p[1] for p in pairs]),
                 "pearson": pearson([p[0] for p in pairs], [p[1] for p in pairs]),
                 "pearson_without_dark": pearson([real[c] for c in light],
                                                 [model[c]["dj_pct"] for c in light]),
                 "dark": {c: {"measured": real[c], "model": model[c]["dj_pct"]}
                          for c in common if DARK_CLIP in c},
                 "rows": {c: {"measured": real[c], "model": model[c]["dj_pct"]} for c in common}}
        out["on_against_off"] = check
        base = "shipped" if shipped is not None else "off"
        print(f"\nnew form, test on against {base}, {check['clips']} clips (PSNR BD of the "
              f"records' own encodes, every frame): measured {check['measured']:+.2f} %, "
              f"model ({a.propagation}, a {a.propagation_weight:g}) {check['model']:+.2f} %; "
              f"Pearson r {check['pearson']:+.2f} ({check['pearson_without_dark']:+.2f} without "
              f"the dark clip), rank r {check['spearman']:+.2f}; dark clip: " + ", ".join(
                  f"measured {v['measured']:+.2f} model {v['model']:+.2f}"
                  for v in check["dark"].values()))
        for screen in a.validate.get("new", []):
            _, screened = screen_clips(Path(screen))
            both = [c for c in screened if c in real and np.isfinite(real[c])]
            r = spearman([screened[c][0] for c in both], [real[c] for c in both])
            out.setdefault("records_against_screens", []).append(
                {"screen": screen, "clips": len(both), "spearman": r,
                 "rows": {c: {"screen": screened[c][0], "records": real[c]} for c in both}})
            print(f"  the records' own change against {Path(screen).name}: {len(both)} clips, "
                  f"rank r {r:+.2f}; screen mean {np.mean([screened[c][0] for c in both]):+.2f}, "
                  f"records {np.mean([real[c] for c in both]):+.2f}")
    for form in a.form:
        model = models[form]
        values = list(model.values())
        pooled = {"clips": len(values),
                  "dj_pct": float(np.nanmean([v["dj_pct"] for v in values])),
                  "accept_pct": float(np.mean([v["accept_pct"] for v in values])),
                  "new_accept_pct": float(np.mean([v["new_accept_pct"] for v in values])),
                  "levels": {n: float(np.mean([v["levels"][n] for v in values])) * 100
                             for n in LEVELS}}
        worst = sorted(model.items(), key=lambda kv: -np.nan_to_num(kv[1]["dj_pct"]))[:5]
        print(f"\n{form} at {a.preset}: {pooled['clips']} clips, model dJ "
              f"{pooled['dj_pct']:+.2f} %, accepts {pooled['accept_pct']:.1f} % of the "
              f"macroblocks ({pooled['new_accept_pct']:.1f} new)")
        print("  levels, % of macroblocks: " + ", ".join(
            f"{n} {v:.1f}" for n, v in pooled["levels"].items()))
        print("  worst: " + ", ".join(f"{c} {v['dj_pct']:+.2f}" for c, v in worst))
        out["forms"][form] = {"pooled": pooled, "clips": model}
        for screen in a.validate.get(form, []):
            check = validate(model, Path(screen), a.costs)
            out["validation"].append({"form": form, **check})
            print(f"  validate {Path(screen).name}: {check['clips']} clips "
                  f"({check['missing']} not in the records); dJ measured "
                  f"{check['dj']['measured']:+.2f} model {check['dj']['model']:+.2f} "
                  f"(rank r {check['dj']['spearman']:+.2f}, Pearson {check['dj']['pearson']:+.2f}, "
                  f"{check['dj']['pearson_without_dark']:+.2f} without the dark clip); dCPU measured "
                  f"{check['dcpu']['measured']:+.2f} model {check['dcpu']['model']:+.2f} "
                  f"(rank r {check['dcpu']['spearman']:+.2f}, costs "
                  f"{check['costs'][0]:.3f},{check['costs'][1]:.3f})")
            for r in check["worst"]:
                print(f"    miss {r['clip'][:44]:44} dJ {r['dj']:+.2f} model "
                      f"{r['dj_model']:+.2f}  dCPU {r['dcpu']:+.2f} model "
                      f"{r['dcpu_model']:+.2f}  new accepts {r['new_accept_pct']:.1f} %")
    return out

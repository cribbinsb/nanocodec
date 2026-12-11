"""The `static` decision of tools/dev/fit_gate.py: an offline replay of the shared static test
(`crates/nc-encoder/src/static_test.rs`, `encoder/static_skip.rs`) on the label dump's
`leaf/static_*` columns (`--label-static-trials`, docs/analysis/nn-dataset-schema.md).

Every inter leaf the test covers carries the test's inputs (the zero-vector SADs of its worst
8x8 cell and worst 4x4 block, luma and chroma, and the codec's bounds) beside what the full
path made of it (its squared error and bits as coded, and the zero-vector copy's error). So a
bound is replayed without coding anything:

- accepted: offered (pre-analysis static; with `--offer bypassed` also every leaf of a
  superblock the analysis motion search bypassed on its zero-vector SAD
  (`nc_analysis::motion::SbSearch::Static`); with `--offer near` also those it searched at the
  zero position only (`OnePosition`); with `--offer all` every leaf) and every SAD
  within `scale` times the codec's bounds, chroma at `scale * chroma_scale`
  (`decision.static_skip`, `decision.static_skip_chroma_scale`);
- `--unit superblock` replays the early test (`decision.early_skip`: the test at the
  whole superblock, before the partition plan): a superblock is skipped only when every
  leaf the full path made of it is offered and passes, and then all of it is; needs records
  made with `--sample 1` (every leaf of a superblock);
- its loss: `(copy error + lambda) - (coded error + lambda * coded bits)`, the J the skip costs
  against the full decision; 0 where the full path coded a zero-vector skip itself (a static
  skip, a skip CU at the zero vector, or a zero vector whose coded error is the copy's: H.264
  reports no skip flag). Record with `--param decision.static_skip=0`, so every leaf carries
  the full path's outcome;
- false accept: accepted where the full path coded something else at a lower J. Its loss is
  reported as a share of the WHOLE FRAME's J (every covered leaf's J as coded, in the frames
  of the group), not of the decided leaves';
- `--band HI,T,WHICH` adds the band test to each scale: a leaf over the bounds at the scale
  but within `HI` times them is also accepted when its low frequencies predict an all-zero
  block (`band_passes`); the `false fr%` column is the falsely accepted share of ALL the area;
- `--skip-vector` says what the test does where the codec's cheapest skip syntax predicts a
  vector that is not zero (`leaf/static_skip_mv`: merge candidate 0, the nearest vector):
  `zero` (the default) tests the zero vector whatever the predictor is; `refuse` does not
  offer such a leaf; `at` tests it AT that vector: against the reference displaced by it
  (`leaf/static_skip_sads`, `static_skip_low`, recorded where the vector is a copy in every
  plane: a multiple of two luma samples), offered where the analysis motion field's vector
  for the leaf is that vector, with the loss of the displaced copy against what the full
  path coded (0 where it coded a residual-free block at that vector); a fractional or odd
  skip vector is not offered. The report then adds the shares of the area by skip vector;
- `--context skip|either` replays openh264's free gate (a neighbour or the co-located area
  was coded with no residual: `skip_context`) in place of, or beside, the analysis vector,
  and `--sad-accept` its cheap accept (the candidate's SAD under the SAD predicted from those
  skips);
- `--coded-as` splits the accepted area by what the full path coded there (a zero-vector
  skip, a skip or residual-free block at another vector, a coded block at another vector, a
  coded block at the zero vector, intra) with the loss in each;
- false reject: offered, not accepted, and coded as a zero-vector skip by the full path;
- levels: the share of the offered area the analysis SAD gates settle (worst 8x8 cell over
  four 4x4 bounds: rejected; within one: luma passes, `static_test::luma_implied`) and the
  undecided middle that runs the 4x4 test; `--gate G` widens the accept gate to G 4x4 bounds
  per cell (1: exact; 4: every offered leaf is settled by its cell SADs). With `--level-ir GATE,TEST,FULL` (instructions per
  16x16 unit of a leaf settled by a gate, by the test, and decided by the full path; from
  `tools/dev/frame_cost.py`) the report prices each bound in instructions per frame.

The fitted bound of a group is the largest scale whose loss stays within `--max-loss-pct` of
the frame's J in every sub-group (clip, layer); a kept summary (`--summary OUT`, checked with
`--check FILE`) is the regression record: the replay of the same records must reproduce it.
"""

from __future__ import annotations

import json
from pathlib import Path

import numpy as np

#: label-dump leaf columns the replay reads.
COLUMNS = {
    "log2": "log2", "sides": "log2", "mode": "mode", "skip": "skip", "mv": "mv",
    "frame": "frame", "qp_offset": "qp_offset", "static_block": "static_block",
    "sads": "static_sads", "limits": "static_limits", "low": "static_low",
    "dead_zones": "static_dead_zones", "step": "static_step", "lambda": "static_lambda",
    "copy_error": "static_copy_error", "coded_error": "static_coded_error",
    "coded_bits": "static_coded_bits", "analysis_sad": "static_analysis_sad",
    "superblock": "sb", "search": "search",
    "skip_mv": "static_skip_mv", "analysis_mv": "static_analysis_mv",
    "skip_sads": "static_skip_sads", "skip_low": "static_skip_low",
    "skip_copy_error": "static_skip_copy_error", "x": "x", "y": "y",
    "analysis_best": "static_analysis_best_sad", "skip_predicted": "static_skip_predicted",
}
#: Side of the cells the skip context is kept on (the smallest leaf any codec's test covers).
CONTEXT_CELL = 8
#: `leaf/static_skip_mv` of a codec that reports no skip vector (`labels::NO_SKIP_VECTOR`).
NO_SKIP_VECTOR = -32768
#: Vector units (quarter samples) of one luma sample.
MV_UNITS = 4
#: `--skip-vector`: the test where the codec's skip vector is not zero.
SKIP_VECTORS = ("zero", "refuse", "at")
#: The evidence columns the test reads, each with its twin measured at the skip vector.
EVIDENCE = ("luma_cell", "luma_block", "chroma_cell", "chroma_block", "luma_dc", "luma_low",
            "luma_ac", "chroma_dc", "chroma_low", "chroma_ac")
#: `leaf/mode`: inter from the primary reference; the static skip.
MODE_INTER, MODE_STATIC = 1, 4
#: `leaf/search`: the analysis motion search bypassed the leaf's superblock (zero-vector SAD
#: gate, no search; `nc_analysis::motion::SbSearch::Static`).
SEARCH_BYPASSED = 0
#: `--offer`: which leaves the test is offered.
OFFERS = ("static", "bypassed", "near", "all")
#: `leaf/search`: the analysis search measured the zero position only (a tiny zero-vector SAD;
#: `SbSearch::OnePosition`).
SEARCH_ONE_POSITION = 1
#: `--unit`: the block the test decides.
UNITS = ("leaf", "superblock")
#: Samples of the test's unit (16x16), the area unit of `--level-ir`.
UNIT_SAMPLES = 256
#: 4x4 luma blocks whose bounds one 8x8 cell's SAD is gated against (`static_test::luma_implied`).
BLOCKS_PER_CELL = 4
#: Candidate scales of the codec's bounds (`decision.static_skip`).
SCALES = (0.25, 0.35, 0.5, 0.7, 1.0, 1.4, 2.0, 2.8, 4.0, 5.6, 8.0)
#: Candidate chroma scales (`decision.static_skip_chroma_scale`).
CHROMA_SCALES = (0.5, 1.0, 1.56, 2.0)


def derive(raw: dict, context: bool = True) -> dict:
    """The replay's one-dimensional columns of a dump's covered leaves, with each leaf's loss
    as a skip and its J as coded; with `context`, openh264's skip context (`skip_context`: a
    loop over the rows, about a minute a 1080p record)."""
    sads, limits, low = raw["sads"], raw["limits"], raw["low"]
    static = raw["mode"] == MODE_STATIC
    copy, lam = raw["copy_error"].astype(np.float64), raw["lambda"].astype(np.float64)
    coded_error = np.where(static, copy, raw["coded_error"].astype(np.float64))
    bits = np.where(static, 1.0, np.nan_to_num(raw["coded_bits"].astype(np.float64), nan=1.0))
    zero_vector = (raw["mv"] == 0).all(axis=1)
    zero_skip = static | ((raw["mode"] == MODE_INTER) & zero_vector
                          & ((raw["skip"] != 0) | (coded_error == copy)))
    coded_j = coded_error + lam * bits
    loss = np.where(zero_skip, 0.0, copy + lam - coded_j)
    rows = {
        "log2": raw["sides"][:, 0] if raw["sides"].ndim == 2 else raw["sides"],
        "area": np.exp2(raw["sides"].astype(np.float64).sum(axis=1)) if raw["sides"].ndim == 2
        else np.exp2(2 * raw["sides"].astype(np.float64)),
        "frame": raw["frame"], "qp_offset": raw["qp_offset"], "x": raw["x"], "y": raw["y"],
        "static_block": raw["static_block"].astype(bool), "zero_skip": zero_skip,
        "search": raw["search"], "superblock": raw["superblock"],
        # What the full path coded: at another vector, and as a skip CU or with no residual.
        "moving": ~static & ~zero_vector, "intra": raw["mode"] == 0,
        "no_residual": static | (raw["skip"] != 0) | (coded_error == copy),
        "luma_cell": sads[:, 1], "luma_block": sads[:, 2],
        "chroma_cell": sads[:, 4], "chroma_block": sads[:, 5],
        "limit_luma": limits[:, 0], "limit_chroma": limits[:, 1], "limit_chroma_dc": limits[:, 2],
        "low_luma": low[:, :3].max(axis=1), "low_chroma": low[:, 3:].max(axis=1),
        # The band test's inputs (`LowFrequencies`): DC, the two lowest AC, every AC.
        "luma_dc": low[:, 0], "luma_low": low[:, 1], "luma_ac": low[:, 2],
        "chroma_dc": low[:, 3], "chroma_low": low[:, 4], "chroma_ac": low[:, 5],
        "dead_luma": raw["dead_zones"][:, 0], "dead_chroma": raw["dead_zones"][:, 1],
        "lambda": lam, "coded_j": coded_j, "loss": loss,
        "error": coded_error, "bits": bits, "static_skip": static,
        "copy_error": copy, "chroma_sad": sads[:, 3],
    }
    # The vectors, a column a component (a record keeps one-dimensional columns).
    for name in ("mv", "skip_mv", "analysis_mv"):
        rows[f"{name}_x"], rows[f"{name}_y"] = raw[name][:, 0], raw[name][:, 1]
    rows.update(at_skip_vector(raw, coded_j, rows["no_residual"]))
    if context:
        rows.update(skip_context(raw, rows))
    return rows


def skip_context(raw: dict, rows: dict) -> dict:
    """openh264's free gate and SAD accept, replayed (`WelsMdInterJudgePskip`,
    `PredictSadSkip`): per leaf, whether a left, top, top-left or top-right neighbour coded
    before it in its frame, or its co-located area in the record's previous frame, was coded
    with no residual (`ctx_neighbour`, `ctx_colocated`), and the SAD per sample such skips
    had at their own vectors (`pred_sad`: the median of left, top and top-right, or the one
    of them that is a skip; `colocated_sad`), 0 where there is none. A skip's SAD is known
    where its vector is zero or its evidence at the skip vector was recorded.

    The co-located frame is the one coded before (the reference on a flat stream; with
    layers a nearer frame than a base frame's reference)."""
    n = raw["frame"].size
    x, y = raw["x"].astype(np.int64) // CONTEXT_CELL, raw["y"].astype(np.int64) // CONTEXT_CELL
    sides = raw["sides"] if raw["sides"].ndim == 2 else np.stack([raw["sides"]] * 2, axis=1)
    w = (1 << sides[:, 0].astype(np.int64)) // CONTEXT_CELL
    h = (1 << sides[:, 1].astype(np.int64)) // CONTEXT_CELL
    area = (w * h * CONTEXT_CELL * CONTEXT_CELL).astype(np.float64)
    zero = (raw["mv"] == 0).all(axis=1)
    there = rows["skip_recorded"] & (raw["mv"] == raw["skip_mv"]).all(axis=1)
    total = lambda sads: sads[:, 0].astype(np.float64) + sads[:, 3]
    sad = np.where(zero, total(raw["sads"]), np.where(there, total(raw["skip_sads"]), -1.0)) / area
    skipped = rows["no_residual"] & ~rows["intra"]
    cols, grid_rows = int((x + w).max()), int((y + h).max())
    out = {"ctx_neighbour": np.zeros(n, bool), "ctx_colocated": np.zeros(n, bool),
           "pred_sad": np.zeros(n), "colocated_sad": np.zeros(n),
           "sad_per_sample": total(raw["sads"]) / area,
           "at_sad_per_sample": total(raw["skip_sads"]) / area}
    previous = None
    for frame in np.unique(raw["frame"]):
        # A padded map of the cells coded so far in this frame: the SAD per sample of the
        # skip covering each (-1: a skip whose SAD is not known), NaN where none.
        coded = np.full((grid_rows + 1, cols + 2), np.nan)
        for i in np.flatnonzero(raw["frame"] == frame):
            cx, cy = int(x[i]) + 1, int(y[i]) + 1
            left, top = coded[cy, cx - 1], coded[cy - 1, cx]
            corner = coded[cy - 1, cx + int(w[i])]
            if np.isnan(corner):
                corner = coded[cy - 1, cx - 1]
            near = [v for v in (left, top, corner) if not np.isnan(v)]
            out["ctx_neighbour"][i] = bool(near) or not np.isnan(coded[cy - 1, cx - 1])
            known = [max(v, 0.0) for v in near]
            if len(known) == 1:
                out["pred_sad"][i] = known[0]
            elif known:
                out["pred_sad"][i] = float(np.median(known + [0.0] * (3 - len(known))))
            if previous is not None:
                under = previous[cy:cy + int(h[i]), cx:cx + int(w[i])]
                if (~np.isnan(under)).mean() >= 0.5:
                    out["ctx_colocated"][i] = True
                    out["colocated_sad"][i] = max(float(np.nanmean(under)), 0.0)
            if skipped[i]:
                coded[cy:cy + int(h[i]), cx:cx + int(w[i])] = sad[i]
        previous = coded
    return out


def at_skip_vector(raw: dict, coded_j: np.ndarray, no_residual: np.ndarray) -> dict:
    """The replay's columns of each leaf's codec skip vector: whether it moves, whether the
    evidence against the reference displaced by it was recorded (`at_*`: the twins of
    `EVIDENCE`), whether the analysis vector agrees with it, and the loss of a skip there."""
    skip_mv, sads, low = raw["skip_mv"], raw["skip_sads"], raw["skip_low"]
    copy = raw["skip_copy_error"].astype(np.float64)
    moves = (skip_mv != 0).any(axis=1) & (skip_mv != NO_SKIP_VECTOR).all(axis=1)
    # A residual-free block at the skip vector: flagged as a skip, or coded with the displaced
    # copy's own error (H.264 reports no skip flag and its CAVLC `P_Skip` writes no bits of
    # its own, so the copy's error is the only mark: the zero vector's rule in `derive`).
    # Without the second form a `P_Skip` the full path coded itself was charged a whole
    # lambda as a false accept (2026-12-03, H.264 veryfast, a pan clip: 0.605 of the 0.656 %
    # of J the moving candidates seemed to lose).
    there = (raw["mv"] == skip_mv).all(axis=1)
    coded_error = np.where(raw["mode"] == MODE_STATIC, raw["copy_error"],
                           raw["coded_error"]).astype(np.float64)
    coded_there = there & (no_residual | (coded_error == copy))
    out = {
        "skip_moves": moves, "skip_recorded": moves & np.isfinite(copy),
        "skip_predicted": raw["skip_predicted"].astype(bool),
        # A candidate under a sample in both directions: the block has not moved a sample.
        "skip_small": moves & (np.abs(skip_mv.astype(np.int32)) < MV_UNITS).all(axis=1),
        # The analysis vector (whole samples) is the skip vector to within a sample.
        "skip_agrees": (np.abs(raw["analysis_mv"].astype(np.int32) - skip_mv) <= MV_UNITS).all(axis=1),
        "at_loss": np.where(coded_there, 0.0,
                            np.nan_to_num(copy, nan=0.0) + raw["lambda"] - coded_j),
        "luma_sad": raw["sads"][:, 0], "at_luma_sad": sads[:, 0],
        "analysis_best": raw["analysis_best"], "at_copy_error": copy,
        "at_chroma_sad": sads[:, 3], "coded_there": coded_there,
        "at_luma_cell": sads[:, 1], "at_luma_block": sads[:, 2],
        "at_chroma_cell": sads[:, 4], "at_chroma_block": sads[:, 5],
    }
    for i, name in enumerate(("luma_dc", "luma_low", "luma_ac", "chroma_dc", "chroma_low",
                              "chroma_ac")):
        out[f"at_{name}"] = low[:, i]
    return out


#: `--context`: the free gate of a leaf tested at a skip vector that is not zero.
CONTEXTS = ("analysis", "skip", "either")


def retargeted(rows: dict, skip_vector: str, context: str = "analysis",
               sad_accept: bool = False, better: float = 0.0,
               analysis_reject: float = 0.0, scene_small: bool = False) -> dict:
    """`rows` as `--skip-vector` tests them: `offer_rule` per leaf is -1 (never offered), 0
    (the `--offer` rule), 1 (offered), 2 (the `--offer` rule or the skip context) or 3 (the
    `--offer` rule, tested at the skip vector: `scene_small`, a candidate under a sample); with
    `at`, a leaf tested at its skip vector carries that vector's evidence and loss.

    `context` is the free gate at a skip vector that is not zero: the analysis vector for
    the leaf is that vector (`analysis`), a neighbour or the co-located area was a skip
    (`skip`: openh264's gate, which then also offers the zero-vector leaves), or either.
    `sad_accept` adds openh264's cheap accept: an offered leaf whose SAD per sample at its
    candidate is under the neighbours' predicted skip SAD or the co-located skip's.
    `better` (0: off) is the free reject on the analysis search's own result: a leaf with a
    moving candidate whose analysis luma SAD times `better` is under its candidate's luma SAD
    is not offered.
    `analysis_reject` (0: off) keeps a leaf offered on its analysis vector only where its
    analysis SAD is within that many 4x4 luma bounds a 4x4 block."""
    if skip_vector == "zero" and context == "analysis" and not sad_accept and not better \
            and not analysis_reject:
        return rows
    if "skip_moves" not in rows:
        raise SystemExit("--skip-vector needs records with the leaf/static_skip_* columns")
    rows = dict(rows)
    moves = rows["skip_moves"]
    in_context = rows["ctx_neighbour"] | rows["ctx_colocated"]
    by_context = np.where(in_context, 2, 0).astype(np.int8) if context != "analysis" \
        else np.zeros(moves.size, np.int8)
    if skip_vector == "zero":
        rows["offer_rule"] = by_context
    elif skip_vector == "refuse":
        rows["offer_rule"] = np.where(moves, -1, by_context).astype(np.int8)
    else:
        gate = {"analysis": rows["skip_agrees"], "skip": in_context,
                "either": rows["skip_agrees"] | in_context}[context]
        there = rows["skip_recorded"] & gate
        rule = np.where(there, 1, np.where(moves, -1, by_context))
        if scene_small:
            # A sub-sample candidate keeps the zero candidate's scene gate (`--offer`).
            rule = np.where(there & rows["skip_small"], 3, rule)
        rows["offer_rule"] = rule.astype(np.int8)
        for name in (*EVIDENCE, "sad_per_sample", "luma_sad"):
            rows[name] = np.where(there, rows[f"at_{name}"], rows[name])
        rows["loss"] = np.where(there, rows["at_loss"], rows["loss"])
    if analysis_reject:
        # The analysis SAD of the leaf over the reject level: this many 4x4 luma bounds a
        # 4x4 block (`analysis_best` is the leaf's luma SAD at the analysis vector).
        blocks = rows["area"] / 16.0
        over = rows["analysis_best"].astype(np.float64) > analysis_reject * blocks * rows["limit_luma"]
        gated = rows["offer_rule"] == 1
        rows["offer_rule"] = np.where(gated & over, -1, rows["offer_rule"])
    if better:
        # The free reject: the analysis search already found a materially better match
        # than the candidate (its luma SAD times `better` is under the candidate's).
        # Moving candidates only, as the engine asks it (`Encoder::found_better`): at the
        # zero candidate the search's SAD at any vector it preferred is under the zero
        # SAD, and the reject would drop static blocks (H.264 veryfast, 2026-12-03: 88.0 ->
        # 84.7 % of a static clip's area).
        found = rows["analysis_best"].astype(np.float64) * better < rows["luma_sad"]
        rows["found_better"] = found & moves \
            & (rows["analysis_best"] != np.iinfo(np.uint32).max)
        rows["offer_rule"] = np.where(rows["found_better"], -1, rows["offer_rule"])
    if sad_accept:
        sad = rows["sad_per_sample"]
        rows["sad_accept"] = (sad == 0) | (sad < rows["pred_sad"]) | (sad < rows["colocated_sad"])
    return rows


def skip_vector_shares(rows: dict) -> str:
    """The area by codec skip vector, as shares of all of it (`--skip-vector at`)."""
    w = rows["weight"] * rows["area"]
    share = lambda mask: float(w[mask].sum() / w.sum() * 100)
    moves, predicted = rows["skip_moves"], rows["skip_recorded"] & rows["skip_predicted"]
    recorded = rows["skip_recorded"] & ~rows["skip_predicted"]
    unread = moves & ~rows["skip_recorded"]
    in_context = rows["ctx_neighbour"] | rows["ctx_colocated"]
    coded_there = rows["at_loss"] == 0
    return (f"skip vector not zero {share(moves):.1f} % of the area: a copy in every plane "
            f"{share(recorded):.1f} (the analysis vector agrees {share(recorded & rows['skip_agrees']):.1f}, "
            f"skip context {share(recorded & in_context):.1f}, the full path coded a "
            f"residual-free block there {share(recorded & coded_there):.1f}); the codec's "
            f"prediction (fractional or odd) {share(predicted):.1f} (the analysis vector "
            f"within a sample {share(predicted & rows['skip_agrees']):.1f}, coded "
            f"residual-free there {share(predicted & coded_there):.1f}, both "
            f"{share(predicted & coded_there & rows['skip_agrees']):.1f}); not recorded "
            f"{share(unread):.1f} (coded residual-free there {share(unread & coded_there):.1f}); "
            f"skip context over all the area {share(in_context):.1f}")


def offered_leaves(rows: dict, offer: str) -> np.ndarray:
    """The leaves `offer` offers the test (`OFFERS`)."""
    if offer == "static":
        offered = rows["static_block"]
    elif offer == "bypassed":
        offered = rows["static_block"] | (rows["search"] == SEARCH_BYPASSED)
    elif offer == "near":
        offered = rows["static_block"] | (rows["search"] <= SEARCH_ONE_POSITION)
    else:
        offered = np.ones(rows["loss"].size, bool)
    # `--skip-vector` (`retargeted`): leaves never offered, and leaves offered on their vector.
    rule = rows.get("offer_rule")
    if rule is None:
        return offered
    return (offered & (rule >= 0)) | (rule == 1) | (rule == 2)


def codes(column: np.ndarray) -> tuple[np.ndarray, np.ndarray]:
    """`(values, per-row index into them)` of a column, without a string copy of it."""
    return np.unique(column, return_inverse=True)


def superblock_groups(rows: dict) -> np.ndarray:
    """Per row, the index of its superblock among the records' (one per record, frame and
    superblock), for `--unit superblock`."""
    record = np.zeros(rows["frame"].size, np.int64)
    for column in ("codec", "preset", "clip", "layers", "rung"):
        if column in rows:
            values, index = codes(rows[column])
            record = record * values.size + index
    key = (rows["frame"].astype(np.int64) << 32 | rows["superblock"].astype(np.int64))
    _, key = np.unique(key, return_inverse=True)
    return np.unique(record * (int(key.max()) + 1) + key, return_inverse=True)[1]


def whole_superblocks(rows: dict) -> np.ndarray:
    """Rows of the superblocks the records hold whole: their leaves' area is the codec's
    superblock (the largest area any of its superblocks sums to). A superblock with a leaf
    the test does not cover, or across the picture's edge, is not one the early test takes."""
    if (rows["weight"] != 1).any():
        raise SystemExit("--unit superblock needs records made with --sample 1")
    group = rows["group"]
    area = np.bincount(group, weights=rows["area"])
    full = np.zeros(area.size)
    values, codec = codes(rows["codec"]) if "codec" in rows else (np.array([""]), 0)
    for name in range(values.size):
        of_codec = np.unique(group[codec == name] if values.size > 1 else group)
        full[of_codec] = area[of_codec].max()
    return (area == full)[group]


def every(rows: dict, mask: np.ndarray) -> np.ndarray:
    """Rows of the superblocks where `mask` holds for every row."""
    return (np.bincount(rows["group"], weights=(~mask).astype(np.float64)) == 0)[rows["group"]]


#: A `LowFrequencies` magnitude over an orthonormal 8x8 transform's coefficient: the 4x4
#: Walsh-Hadamard sums of the 2:1 downscaled residual are a quarter of the cell's own sums,
#: and an orthonormal 8x8 coefficient is the cell's sum over 8 (`static_test.rs`).
LOW_FREQUENCY_GAIN = 2.0


def band_passes(rows: dict, hi: float, chroma_hi: float, threshold: float,
                which: str) -> np.ndarray:
    """The band test (`--band HI,T,WHICH`): the leaves whose 4x4 SADs are within `hi` times
    the codec's bounds (chroma `chroma_hi`) and whose low frequencies predict an all-zero
    block: the DC and the AC magnitudes of each cell's 2:1 downscaled residual (WHICH `low`:
    the two lowest AC; `ac`: every AC of the 4x4 Walsh-Hadamard transform) within `threshold`
    times the quantizer's dead zone for that plane."""
    bound = lambda column, by: np.floor(rows[column].astype(np.float32) * np.float32(by))
    sads = (rows["luma_block"] <= bound("limit_luma", hi)) \
        & (rows["chroma_block"] <= bound("limit_chroma", chroma_hi)) \
        & (rows["chroma_cell"] <= bound("limit_chroma_dc", chroma_hi))
    luma = threshold * LOW_FREQUENCY_GAIN * rows["dead_luma"]
    chroma = threshold * LOW_FREQUENCY_GAIN * rows["dead_chroma"]
    return sads & (rows["luma_dc"] <= luma) & (rows[f"luma_{which}"] <= luma) \
        & (rows["chroma_dc"] <= chroma) & (rows[f"chroma_{which}"] <= chroma)


def levels(rows: dict, scale: float, chroma_scale: float, offer: str,
           gate: float = 1.0, unit: str = "leaf", band: tuple | None = None,
           ) -> tuple[np.ndarray, np.ndarray, np.ndarray, np.ndarray]:
    """The test at `scale` as masks `(offered, accepted, gate rejected, gate accepted)`.

    The bounds are the codec's at `scale` (as `static_test::scaled` rounds them). The gates
    read 8x8 cell SADs alone: a luma cell over four 4x4 bounds, or a chroma cell over its DC
    bound or four 4x4 bounds, rejects; cells within `gate` 4x4 bounds accept (`gate` 1: what
    the 4x4 test would find, exactly; up to 4: the cheap accept that leaves no middle). The
    rest runs the 4x4 test. With `unit` "superblock" the block is the whole superblock
    (rows carry `group`, `whole`): offered when every leaf is, rejected by its worst cell,
    accepted when every cell is within the gate or every 4x4 block within its bound."""
    bound = lambda column, by: np.floor(rows[column].astype(np.float32) * np.float32(by))
    offered = offered_leaves(rows, offer)
    chroma = scale * chroma_scale
    luma, block, dc = (bound("limit_luma", scale), bound("limit_chroma", chroma),
                       bound("limit_chroma_dc", chroma))
    over = (rows["luma_cell"] > BLOCKS_PER_CELL * luma) \
        | (rows["chroma_cell"] > np.minimum(dc, BLOCKS_PER_CELL * block))
    within_gate = (rows["luma_cell"] <= gate * luma) \
        & (rows["chroma_cell"] <= np.minimum(gate * block, dc))
    tested = (rows["luma_block"] <= luma) & (rows["chroma_block"] <= block) \
        & (rows["chroma_cell"] <= dc)
    if "sad_accept" in rows:
        tested = tested | rows["sad_accept"]
        over = over & ~tested
    if band is not None:
        hi, threshold, which = band
        tested = tested | band_passes(rows, hi, hi * chroma_scale, threshold, which)
        over = over & ~tested
    if unit == "superblock":
        offered = rows["whole"] & every(rows, offered)
        reject = offered & ~every(rows, ~over)
        gate_accept = offered & every(rows, ~over & within_gate)
        return offered, gate_accept | (offered & every(rows, ~over & tested)), reject, \
            gate_accept
    reject = offered & over
    gate_accept = offered & ~reject & within_gate
    return offered, gate_accept | (offered & ~reject & tested), reject, gate_accept


def accepted(rows: dict, scale: float, chroma_scale: float, offer: str,
             gate: float = 1.0, unit: str = "leaf") -> np.ndarray:
    """Where the test at `scale` skips ([`levels`])."""
    return levels(rows, scale, chroma_scale, offer, gate, unit)[1]


def replay(rows: dict, scale: float, chroma_scale: float, offer: str,
           level_ir: tuple[float, float, float] | None = None, gate: float = 1.0,
           unit: str = "leaf", band: tuple | None = None) -> dict:
    """One bound's outcome on `rows`: shares of the offered area, losses as shares of the
    frames' J."""
    w = rows["weight"] * rows["area"]
    offered, skip, gate_reject, gate_accept = levels(rows, scale, chroma_scale, offer, gate,
                                                     unit, band)
    total_j = float((rows["weight"] * rows["coded_j"]).sum())
    offered_area = max(float(w[offered].sum()), 1.0)
    loss = rows["weight"] * rows["loss"]
    false_accept = skip & (rows["loss"] > 0)
    middle = offered & ~gate_reject & ~gate_accept
    share = lambda mask: float(w[mask].sum() / offered_area * 100)
    out = {
        "scale": scale, "chroma_scale": chroma_scale, "gate": gate,
        "offered_pct": float(w[offered].sum() / w.sum() * 100),
        "accept_pct": share(skip),
        "accept_frame_pct": float(w[skip].sum() / w.sum() * 100),
        "false_accept_pct": share(false_accept),
        "false_accept_frame_pct": float(w[false_accept].sum() / w.sum() * 100),
        "j_lost_pct": float(loss[false_accept].sum() / total_j * 100),
        "j_net_pct": float(loss[skip].sum() / total_j * 100),
        "false_reject_pct": share(offered & ~skip & rows["zero_skip"]),
        "gate_reject_pct": share(gate_reject), "gate_accept_pct": share(gate_accept),
        "middle_pct": share(middle),
    }
    # What the full path made of the accepted area (shares of it), and the loss in each kind.
    accepted_area = max(float(w[skip].sum()), 1.0)
    for name, kind in (("zero_skip", rows["zero_skip"]),
                       ("moving_skip", rows["moving"] & rows["no_residual"]),
                       ("moving_coded", rows["moving"] & ~rows["no_residual"]),
                       ("zero_coded", ~rows["moving"] & ~rows["zero_skip"] & ~rows["intra"]),
                       ("intra", rows["intra"])):
        out[f"as_{name}_pct"] = float(w[skip & kind].sum() / accepted_area * 100)
        out[f"lost_{name}_pct"] = float(loss[skip & kind & (rows["loss"] > 0)].sum()
                                        / total_j * 100)
    if level_ir is not None:
        units = lambda mask: float(w[mask].sum()) / UNIT_SAMPLES
        frames = max(np.unique(rows["frame"]).size, 1)
        gate_ir, test_ir, full_ir = level_ir
        spent = gate_ir * units(gate_reject | gate_accept) + test_ir * units(middle) \
            + full_ir * units(offered & ~skip)
        out["ir_per_frame"] = (spent - full_ir * units(offered)) / frames
    return out


def fitted(lines: list[dict], max_loss_pct: float) -> dict | None:
    """The line skipping most whose loss is within `max_loss_pct` (None: no bound is)."""
    within = [line for line in lines if line["worst_j_lost_pct"] <= max_loss_pct]
    return max(within, key=lambda line: line["accept_pct"], default=None)


def group_masks(rows: dict, by: list[str]) -> dict[str, np.ndarray]:
    """Row masks per distinct value of the `by` columns (named by the values, space-separated)."""
    if not by:
        return {"all": np.ones(rows["weight"].size, bool)}
    key, names = np.zeros(rows["weight"].size, np.int64), [""]
    for column in by:
        values, index = codes(rows[column])
        key = key * values.size + index
        names = [f"{name} {value}".strip() for name in names for value in values]
    return {names[k]: key == k for k in np.unique(key)}


def per_frame(rows: dict) -> None:
    """Each frame of `rows` as coded (`--frames`; record with `--sample 1`): its quantizer,
    the covered leaves' squared error per sample (before the loop filters) and bits (a static
    skip priced at one), and the share of the area the static skip and the intra leaves took.
    Two records of one clip, the test off and on, are compared frame by frame with it."""
    area = rows["weight"] * rows["area"]
    print(f"{'frame':>6}{'qp':>5}{'mse':>9}{'bits':>10}{'static skip %':>15}{'intra %':>9}")
    for frame in np.unique(rows["frame"]):
        m = rows["frame"] == frame
        total = float(area[m].sum())
        share = lambda mask: float(area[m & mask].sum() / total * 100)
        print(f"{int(frame):>6}{int(np.median(rows['qp'][m] - rows['qp_offset'][m])):>5}"
              f"{float((rows['weight'][m] * rows['error'][m]).sum() / total):>9.3f}"
              f"{float((rows['weight'][m] * rows['bits'][m]).sum()):>10.0f}"
              f"{share(rows['static_skip']):>15.1f}{share(rows['intra']):>9.1f}")


#: `--coverage`: what the full path made of a leaf, in the order shown.
OUTCOMES = ("skip at candidate (zero)", "skip at candidate (moving)", "residual-free elsewhere",
            "coded inter", "intra", "skip test")


def outcomes(rows: dict) -> dict[str, np.ndarray]:
    """Each leaf's outcome (`OUTCOMES`), one mask each: coded with no residual at the vector
    of the codec's cheapest skip syntax (zero, or moving), with no residual at another
    vector, inter with a residual, intra, or taken by the skip test itself (a record made
    with the test on)."""
    test, moves = rows["static_skip"], rows["skip_moves"]
    at_zero = ~test & ~moves & rows["zero_skip"]
    at_moving = ~test & moves & rows["coded_there"]
    at_candidate = at_zero | at_moving
    free = ~test & ~rows["intra"] & rows["no_residual"] & ~at_candidate
    return dict(zip(OUTCOMES, (
        at_zero, at_moving, free,
        ~test & ~rows["intra"] & ~rows["no_residual"] & ~at_candidate, rows["intra"], test)))


def coverage(rows: dict, by: list[str]) -> dict:
    """`--coverage`: per group and frame layer, the covered area by the size of the leaf the
    encoder coded and by what it coded there (`outcomes`), as shares of the group's covered
    area (inter leaves of whole 16x16 units: smaller leaves and key frames are not in the
    records). A record made with the test off shows the full path's own skips, the ceiling
    of the test, at each size; one made with it on, what the test took."""
    report = {}
    kinds = outcomes(rows)
    for group, mask in group_masks(rows, [*by, "layer"]).items():
        w = np.where(mask, rows["weight"] * rows["area"], 0.0)
        total = float(w.sum())
        lines = {}
        print(f"\ncoverage, {group}: {int(mask.sum())} leaves; % of the covered area")
        print(f"  {'leaf':>6}{'area':>7}" + "".join(f"{name:>29}" for name in OUTCOMES))
        for log2 in (*np.unique(rows["log2"][mask]), None):
            sized = w if log2 is None else np.where(rows["log2"] == log2, w, 0.0)
            name = "all" if log2 is None else str(1 << int(log2))
            lines[name] = {"area_pct": float(sized.sum() / total * 100), **{
                kind: float(sized[kinds[kind]].sum() / total * 100) for kind in OUTCOMES}}
            print(f"  {name:>6}{lines[name]['area_pct']:>7.1f}"
                  + "".join(f"{lines[name][kind]:>29.1f}" for kind in OUTCOMES))
        report[group] = lines
    return report


#: `--hierarchy`: the bins of a SAD over its bound (upper edges; the last is open).
SAD_BINS = (0.5, 1.0, 1.5, 2.0, 3.0, 4.0, 6.0, 8.0, 12.0)
#: Luma 4x4 blocks of one 16x16 unit.
BLOCKS_PER_UNIT = 16


def at_candidate(rows: dict) -> dict:
    """The rows the skip test can ask at the codec's skip candidate, every one carrying that
    candidate's evidence and outcome: the zero-vector columns where the candidate is zero,
    the `at_*` twins where it moves and was recorded (a moving candidate with no recorded
    evidence is left out). Adds `skipped` (the full path coded the leaf residual-free at the
    candidate) and `candidate_loss` (the J a skip there costs against the full path)."""
    moves = rows["skip_moves"]
    keep = ~moves | rows["skip_recorded"]
    out = {k: v[keep] for k, v in rows.items()}
    moves = moves[keep]
    for name in (*EVIDENCE, "luma_sad", "chroma_sad"):
        out[name] = np.where(moves, out[f"at_{name}"], out[name])
    out["skipped"] = np.where(moves, out["coded_there"], out["zero_skip"])
    out["candidate_loss"] = np.where(out["skipped"], 0.0,
                                     np.where(moves, out["at_loss"], out["loss"]))
    return out


def frequencies_pass(rows: dict, threshold: float) -> np.ndarray:
    """The Hadamard level alone: every cell's downscaled DC and AC within `threshold` dead
    zones, luma and chroma (`static_test::frequencies_within`)."""
    luma = threshold * LOW_FREQUENCY_GAIN * rows["dead_luma"]
    chroma = threshold * LOW_FREQUENCY_GAIN * rows["dead_chroma"]
    return (rows["luma_dc"] <= luma) & (rows["luma_ac"] <= luma) \
        & (rows["chroma_dc"] <= chroma) & (rows["chroma_ac"] <= chroma)


def sad_ratios(rows: dict) -> dict[str, np.ndarray]:
    """Each SAD level's measure over its bound, in the codec's 4x4 luma bounds: the block's
    luma SAD a 4x4 block (`total`), its worst 8x8 cell's a 4x4 block (`cell`), its worst 4x4
    block's (`block`), and the worst of the chroma cell and 4x4 block over theirs
    (`chroma`)."""
    luma = np.maximum(rows["limit_luma"].astype(np.float64), 1.0)
    blocks = rows["area"] / 16.0
    chroma = np.maximum(
        rows["chroma_block"] / np.maximum(rows["limit_chroma"].astype(np.float64), 1.0),
        rows["chroma_cell"] / np.maximum(rows["limit_chroma_dc"].astype(np.float64), 1.0))
    return {"total": rows["luma_sad"] / (blocks * luma),
            "cell": rows["luma_cell"] / (BLOCKS_PER_CELL * luma),
            "block": rows["luma_block"] / luma, "chroma": chroma}


def hierarchy(rows: dict, by: list[str], threshold: float) -> dict:
    """`--hierarchy T`: what each SAD level knows of the skip test's answer, per group. Every
    leaf is asked at its codec's skip candidate (`at_candidate`); per bin of each SAD
    measure over its bound (`sad_ratios`): the share of the leaves and of the area, the share
    the full path coded residual-free at the candidate, the share the Hadamard level passes
    at `T` dead zones, how the full path coded those it passes and those it fails, and the J
    lost (% of the frames' J) by accepting the whole bin and by accepting what the Hadamard
    passes. A bin the Hadamard passes or fails nearly whole needs no Hadamard."""
    rows = at_candidate(rows)
    passes = frequencies_pass(rows, threshold)
    report = {}
    for group, mask in group_masks(rows, by).items():
        sub = {k: v[mask] for k, v in rows.items()}
        ok, skipped, loss = passes[mask], sub["skipped"], sub["candidate_loss"]
        w = sub["weight"] * sub["area"]
        total_j = float((sub["weight"] * sub["coded_j"]).sum())
        pct = lambda part, whole: float(w[part].sum() / max(w[whole].sum(), 1.0) * 100)
        everything = np.ones(ok.size, bool)
        print(f"\nhierarchy, {group}: {ok.size} leaves at their skip candidate, Hadamard at "
              f"{threshold:g} dead zones: skipped by the full path {pct(skipped, everything):.1f} "
              f"% of the area, Hadamard passes {pct(ok, everything):.1f} %")
        report[group] = {}
        for measure, ratio in sad_ratios(sub).items():
            print(f"  {measure + ' SAD / bound':>20}{'area %':>8}{'skipped %':>10}{'had pass %':>11}"
                  f"{'skipped | pass':>15}{'skipped | fail':>15}{'J lost all':>11}{'J lost had':>11}")
            lines, low = [], 0.0
            for high in (*SAD_BINS, np.inf):
                bin_ = (ratio > low if low else ratio >= 0) & (ratio <= high)
                line = {"over": low, "to": high, "area_pct": pct(bin_, everything),
                        "skipped_pct": pct(bin_ & skipped, bin_),
                        "pass_pct": pct(bin_ & ok, bin_),
                        "skipped_of_pass_pct": pct(bin_ & ok & skipped, bin_ & ok),
                        "skipped_of_fail_pct": pct(bin_ & ~ok & skipped, bin_ & ~ok),
                        "j_lost_all_pct": float(loss[bin_ & (loss > 0)].sum() / total_j * 100),
                        "j_lost_pass_pct": float(loss[bin_ & ok & (loss > 0)].sum()
                                                 / total_j * 100)}
                lines.append(line)
                print(f"  {f'{low:g} - {high:g}':>20}{line['area_pct']:>8.1f}"
                      f"{line['skipped_pct']:>10.1f}{line['pass_pct']:>11.1f}"
                      f"{line['skipped_of_pass_pct']:>15.1f}{line['skipped_of_fail_pct']:>15.1f}"
                      f"{line['j_lost_all_pct']:>11.3f}{line['j_lost_pass_pct']:>11.3f}")
                low = high
            report[group][measure] = lines
    return report


#: `--rule`: the levels of the skip test, in the order they decide a block.
RULE_LEVELS = ("not offered", "analysis SAD implies the error", "search found better",
               "error rejects", "total SAD rejects", "cell SAD rejects",
               "SADs accept luma", "Hadamard")
#: `analysis_best` of a leaf the analysis motion field has no block for.
NO_ANALYSIS_SAD = np.iinfo(np.uint32).max


def skip_rule(rows: dict, by: list[str], rule: dict) -> dict:
    """`--rule`: the skip test as one hierarchy, replayed per group on every leaf at its
    codec's skip candidate (`at_candidate`). `rule`:

    - `gate`: `agree` offers a leaf whose analysis vector is the candidate to within a
      sample, `all` every leaf;
    - `better`: `all`, `moving` or `none`: the candidates rejected where the analysis
      search's SAD at its own vector is under the candidate's luma SAD by more than
      `margin` (in 4x4 bounds a 4x4 block); `cost`: every candidate, the margin being the
      rate of the search's vector (`vector_bits` times the square root of lambda): the
      skip must cost no more than the search's vector coded with no residual;
    - `error`: the candidate's squared error (every plane), in the mode decision's lambdas a
      16x16 unit, over which the block is rejected (0: not asked): a skip whose error is
      under the bits any other coding spends cannot lose to it. In front of it, free: a
      block whose analysis SAD already implies more error (its square over the samples);
    - `total`: the block's luma SAD, in 4x4 bounds a 4x4 block, over which it is rejected;
    - `cell_reject`, `cell_accept`: the worst 8x8 cell's luma SAD, in 4x4 bounds a 4x4
      block, over which the block is rejected, and (in 4x4 bounds a cell) within which its
      luma is accepted without the Hadamard;
    - `block_accept`: the scale of the codec's 4x4 SAD bounds within which a plane set is
      accepted without the Hadamard (0: not asked): every 4x4 luma SAD for luma; every 4x4
      chroma SAD and each chroma cell's for chroma (`static_test::within_limits`);
    - `threshold`: the Hadamard level's dead zones, luma where the cells did not accept it,
      chroma always.

    Per level: the area it decides (% of all), then what is accepted: its area, the falsely
    accepted area (the full path coded something else at a lower J) and the J lost (% of the
    frames' J). The Hadamard's value is shown against the two SAD-only rules for the blocks
    that reach it: accepting them all (J lost) and rejecting them all (accepted area lost)."""
    rows = at_candidate(rows)
    ratios = sad_ratios(rows)
    moves = rows["skip_moves"]
    known = rows["analysis_best"] != NO_ANALYSIS_SAD
    offered = rows["skip_agrees"] & known if rule["gate"] == "agree" else np.ones(moves.size, bool)
    asked = {"all": True, "cost": True, "moving": moves, "none": False}[rule["better"]]
    margin = rule["margin"] * rows["limit_luma"] * rows["area"] / 16.0
    if rule["better"] == "cost":
        margin = margin + np.sqrt(rows["lambda"]) * vector_bits(rows)
    found = rows["analysis_best"].astype(np.float64)
    better = known & asked & (found + margin < rows["luma_sad"])
    allowed = rule["error"] * rows["lambda"] * rows["area"] / UNIT_SAMPLES
    # A SAD implies a squared error of at least its square over the samples.
    implied = known & (rule["error"] > 0) & (found * found > allowed * rows["area"])
    luma_free = (rows["luma_cell"] <= rule["cell_accept"] * rows["limit_luma"]) \
        | (rows["luma_block"] <= rule["block_accept"] * rows["limit_luma"])
    chroma_free = (rule["block_accept"] > 0) \
        & (rows["chroma_block"] <= rule["block_accept"] * rows["limit_chroma"]) \
        & (rows["chroma_cell"] <= rule["block_accept"] * rows["limit_chroma_dc"])
    luma = rule["threshold"] * LOW_FREQUENCY_GAIN * rows["dead_luma"]
    chroma = rule["threshold"] * LOW_FREQUENCY_GAIN * rows["dead_chroma"]
    luma_passes = (rows["luma_dc"] <= luma) & (rows["luma_ac"] <= luma)
    chroma_passes = chroma_free | ((rows["chroma_dc"] <= chroma) & (rows["chroma_ac"] <= chroma))
    left = offered
    level = {"not offered": ~offered}
    copy = np.where(moves, rows["at_copy_error"], rows["copy_error"])
    costly = (copy > allowed) if rule["error"] else np.zeros(moves.size, bool)
    for name, rejects in (("analysis SAD implies the error", implied),
                          ("search found better", better), ("error rejects", costly),
                          ("total SAD rejects", ratios["total"] > rule["total"]),
                          ("cell SAD rejects", ratios["cell"] > rule["cell_reject"])):
        level[name] = left & rejects
        left = left & ~rejects
    level["SADs accept luma"] = left & luma_free
    level["Hadamard"] = left & ~luma_free
    accept = left & (luma_free | luma_passes) & chroma_passes
    report = {}
    for group, mask in group_masks(rows, by).items():
        w = np.where(mask, rows["weight"] * rows["area"], 0.0)
        loss = np.where(mask, rows["weight"] * rows["candidate_loss"], 0.0)
        total_j = float((rows["weight"] * rows["coded_j"])[mask].sum())
        pct = lambda part: float(w[part].sum() / w.sum() * 100)
        lost = lambda part: float(loss[part & (loss > 0)].sum() / total_j * 100)
        false = accept & (rows["candidate_loss"] > 0)
        reach = level["Hadamard"]
        line = {"levels": {name: pct(level[name]) for name in RULE_LEVELS},
                "skipped_pct": pct(rows["skipped"]), "accept_pct": pct(accept),
                "accept_skipped_pct": pct(accept & rows["skipped"]),
                "false_accept_pct": pct(false), "j_lost_pct": lost(accept),
                "hadamard": {"reach_pct": pct(reach), "accept_pct": pct(reach & accept),
                             "j_lost_pct": lost(reach & accept),
                             "accept_all_j_lost_pct": lost(reach & chroma_passes),
                             "accept_all_pct": pct(reach & chroma_passes)},
                "chroma_rejects_pct": pct(left & (luma_free | luma_passes) & ~chroma_passes)}
        report[group] = line
        print(f"\nskip rule, {group}: the full path skips {line['skipped_pct']:.1f} % of the "
              f"area at the candidate; the rule accepts {line['accept_pct']:.1f} % "
              f"({line['accept_skipped_pct']:.1f} of those skips), falsely "
              f"{line['false_accept_pct']:.2f} %, J lost {line['j_lost_pct']:.3f} %")
        print("  decided by, % of the area: " + ", ".join(
            f"{name} {line['levels'][name]:.1f}" for name in RULE_LEVELS)
            + f"; chroma rejects {line['chroma_rejects_pct']:.1f} of what luma passed")
        had = line["hadamard"]
        print(f"  Hadamard on luma: reaches {had['reach_pct']:.1f} %, accepts "
              f"{had['accept_pct']:.1f} % at {had['j_lost_pct']:.3f} % J; a SAD-only rule there "
              f"accepts {had['accept_all_pct']:.1f} % at {had['accept_all_j_lost_pct']:.3f} % J, "
              f"or none")
    return report


def vector_bits(rows: dict) -> np.ndarray:
    """A stand-in for the bits of coding each leaf's analysis vector in place of its skip
    vector: the signed exp-Golomb lengths of their difference in quarter samples (the
    encoder prices the vectors with `CodecBackend::mode_bits`, which the records do not
    hold)."""
    none = rows["skip_mv_x"] == NO_SKIP_VECTOR
    bits = np.zeros(none.size)
    for axis in ("x", "y"):
        skip = np.where(none, 0, rows[f"skip_mv_{axis}"]).astype(np.int64)
        apart = np.abs(rows[f"analysis_mv_{axis}"].astype(np.int64) - skip)
        bits += 2 * np.floor(np.log2(2 * apart + 1)) + 1
    return bits


def parse_rule(text: str) -> dict:
    """`--rule gate=agree,better=all,margin=0,total=2,cell_reject=3,cell_accept=1,threshold=1`."""
    rule = {"gate": "agree", "better": "all", "margin": 0.0, "error": 0.0, "total": 2.0, "cell_reject": 3.0,
            "cell_accept": 1.0, "block_accept": 0.0, "threshold": 1.0}
    for item in filter(None, text.split(",")):
        key, value = item.split("=", 1)
        if key not in rule:
            raise SystemExit(f"--rule: no level {key!r} (have {', '.join(rule)})")
        rule[key] = value if key in ("gate", "better") else float(value)
    return rule


def fit(rows: dict, a) -> dict:
    """The replay report of `rows` per `--by` group; the worst sub-group (clip and layer)
    bounds each line's loss."""
    if a.frames:
        per_frame(rows)
    by = [c for c in ("codec", "preset", *(a.by.split(",") if a.by else [])) if c in rows]
    by = list(dict.fromkeys(by))
    if getattr(a, "coverage", False):
        return {"decision": "static", "coverage": coverage(rows, by)}
    if getattr(a, "rule", None) is not None:
        return {"decision": "static", "rule": skip_rule(rows, by, parse_rule(a.rule))}
    if getattr(a, "hierarchy", None):
        return {"decision": "static", "hierarchy": hierarchy(rows, by, a.hierarchy)}
    level_ir = tuple(float(v) for v in a.level_ir.split(",")) if a.level_ir else None
    unit = getattr(a, "unit", "leaf")
    band = None
    if getattr(a, "band", None):
        hi, threshold, which = a.band.split(",")
        band = (float(hi), float(threshold), which)
    if unit == "superblock":
        rows["group"] = superblock_groups(rows)
        rows["whole"] = whole_superblocks(rows)
    skip_vector = getattr(a, "skip_vector", "zero")
    rows = retargeted(rows, skip_vector, getattr(a, "context", "analysis"),
                      getattr(a, "sad_accept", False), getattr(a, "better", 0.0),
                      getattr(a, "analysis_reject", 0.0), getattr(a, "scene_small", False))
    report = {"decision": "static", "offer": a.offer, "max_loss_pct": a.max_loss_pct,
              "groups": {}}
    for group, mask in group_masks(rows, by).items():
        sub = {k: v[mask] for k, v in rows.items()}
        parts = group_masks(sub, ["clip", "layer"])
        lines = []
        for chroma in CHROMA_SCALES:
            for scale in SCALES:
                line = replay(sub, scale, chroma, a.offer, level_ir, a.gate, unit, band)
                line["worst_j_lost_pct"] = max(
                    replay({k: v[m] for k, v in sub.items()}, scale, chroma, a.offer,
                           gate=a.gate, unit=unit, band=band)["j_lost_pct"]
                    for m in parts.values())
                lines.append(line)
        best = fitted(lines, a.max_loss_pct)
        report["groups"][group] = {"leaves": float(sub["weight"].sum()), "lines": lines,
                                   "fitted": best}
        print(f"\nstatic test, {group}: {sub['weight'].sum():.0f} leaves, offer {a.offer}, "
              f"unit {unit}, {lines[0]['offered_pct']:.1f} % of the area offered "
              f"(shares of the offered area, `frame%`: accepted share of the whole area; "
              f"J of the whole frames)")
        if "skip_moves" in sub and "offer_rule" in sub:
            print(f"  --skip-vector {skip_vector}: {skip_vector_shares(sub)}")
        print(f"  {'scale':>6}{'chroma':>7}{'accept%':>9}{'frame%':>8}{'false fr%':>10}{'false acc%':>11}{'J lost%':>9}"
              f"{'worst%':>8}{'net%':>8}{'false rej%':>11}{'gate rej%':>10}{'gate acc%':>10}"
              f"{'middle%':>9}" + (f"{'Ir/frame':>11}" if level_ir else ""))
        for line in lines:
            if line["chroma_scale"] != (best or lines[0])["chroma_scale"] and not a.all_lines:
                continue
            mark = "  <- fitted" if line is best else ""
            if a.coded_as:
                mark += "   coded as (% of accepted / J lost %): " + ", ".join(
                    f"{kind} {line[f'as_{kind}_pct']:.1f}/{line[f'lost_{kind}_pct']:.3f}"
                    for kind in ("zero_skip", "moving_skip", "moving_coded", "zero_coded",
                                 "intra"))
            print(f"  {line['scale']:>6g}{line['chroma_scale']:>7g}{line['accept_pct']:>9.1f}"
                  f"{line['accept_frame_pct']:>8.1f}{line['false_accept_frame_pct']:>10.2f}"
                  f"{line['false_accept_pct']:>11.2f}{line['j_lost_pct']:>9.3f}"
                  f"{line['worst_j_lost_pct']:>8.3f}{line['j_net_pct']:>8.3f}"
                  f"{line['false_reject_pct']:>11.1f}{line['gate_reject_pct']:>10.1f}"
                  f"{line['gate_accept_pct']:>10.1f}{line['middle_pct']:>9.1f}"
                  + (f"{line['ir_per_frame']:>11.0f}" if level_ir else "") + mark)
    if a.summary:
        a.summary.write_text(json.dumps(summary(report), indent=1, sort_keys=True) + "\n")
    if a.check:
        check(report, a.check)
    return report


#: What `--summary` keeps of each group's fitted line.
SUMMARY_KEYS = ("scale", "chroma_scale", "accept_pct", "j_lost_pct", "worst_j_lost_pct",
                "false_reject_pct")
#: `--check`: how far a share (in % points) may move from the kept summary.
CHECK_TOLERANCE = 0.02


def summary(report: dict) -> dict:
    """The regression record of a report: each group's fitted bound and its replayed figures."""
    return {"offer": report["offer"], "max_loss_pct": report["max_loss_pct"],
            "groups": {g: (None if v["fitted"] is None else
                           {k: round(v["fitted"][k], 4) for k in SUMMARY_KEYS})
                       for g, v in report["groups"].items()}}


def check(report: dict, kept: Path) -> None:
    """Fail unless the replay reproduces the kept summary (same fitted bounds, same figures)."""
    want, got = json.loads(kept.read_text()), summary(report)
    bad = []
    for group, line in want["groups"].items():
        now = got["groups"].get(group)
        if line is None or now is None:
            if line != now:
                bad.append(f"{group}: fitted {now}, kept {line}")
            continue
        bad += [f"{group}: {k} {now[k]} against the kept {line[k]}" for k in SUMMARY_KEYS
                if abs(now[k] - line[k]) > CHECK_TOLERANCE]
    if bad:
        raise SystemExit("static replay differs from " + str(kept) + ":\n  " + "\n  ".join(bad))
    print(f"static replay reproduces {kept} ({len(want['groups'])} groups)")

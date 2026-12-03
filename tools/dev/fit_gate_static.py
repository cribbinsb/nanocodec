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
- `--unit superblock` replays the early test (`decision.static_skip_early`: the test at the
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
}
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


def derive(raw: dict) -> dict:
    """The replay's one-dimensional columns of a dump's covered leaves, with each leaf's loss
    as a skip and its J as coded."""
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
        "frame": raw["frame"], "qp_offset": raw["qp_offset"],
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
    }
    return rows


def offered_leaves(rows: dict, offer: str) -> np.ndarray:
    """The leaves `offer` offers the test (`OFFERS`)."""
    if offer == "static":
        return rows["static_block"]
    if offer == "bypassed":
        return rows["static_block"] | (rows["search"] == SEARCH_BYPASSED)
    if offer == "near":
        return rows["static_block"] | (rows["search"] <= SEARCH_ONE_POSITION)
    return np.ones(rows["loss"].size, bool)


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


def fit(rows: dict, a) -> dict:
    """The replay report of `rows` per `--by` group; the worst sub-group (clip and layer)
    bounds each line's loss."""
    if a.frames:
        per_frame(rows)
    by = [c for c in ("codec", "preset", *(a.by.split(",") if a.by else [])) if c in rows]
    by = list(dict.fromkeys(by))
    level_ir = tuple(float(v) for v in a.level_ir.split(",")) if a.level_ir else None
    unit = getattr(a, "unit", "leaf")
    band = None
    if getattr(a, "band", None):
        hi, threshold, which = a.band.split(",")
        band = (float(hi), float(threshold), which)
    if unit == "superblock":
        rows["group"] = superblock_groups(rows)
        rows["whole"] = whole_superblocks(rows)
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

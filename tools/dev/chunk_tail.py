"""The tail-first verdict of a chunk evaluation (owner, 2026-12-05: "are you hiding catastrophic
failures in averages"): a table's headline is its worst cells, and a catastrophic cell fails the
chunk whatever the mean. Used by tools/dev/chunk_eval.py (pool cells) and for the curve check's
per-clip results on the benchmark history clips (nceval.curvecheck JSON).

- **Rule (`TAIL`, the one place its thresholds live):** FAIL when any cell's score is above
  `catastrophic_pct`, or two or more cells of one clip, or of one class, are above
  `severe_pct`; each such case is explained and fixed inside the chunk, or accepted by the
  owner by name. Cells above `warn_pct` are listed (WARN). Only then does the mean rule apply.
- **Coverage:** a class with fewer than `min_class_clips` clips in the draw is flagged "under-covered:
  verdict not supported for this class".
- **Single rate points:** beside each cell's BD over the ladder, its worst single point: the
  candidate point's rate against the base curve's rate at the same quality (log-linear
  interpolation per metric, mean over the metrics that fall inside the base's range), so a
  collapse at one rate is not averaged away by the others.
"""

from __future__ import annotations

import math
from dataclasses import dataclass

import numpy as np


@dataclass(frozen=True)
class TailRule:
    """The tail verdict's thresholds (score or J %, positive = worse)."""
    catastrophic_pct: float = 10.0
    severe_pct: float = 5.0
    warn_pct: float = 3.0
    bands: tuple[float, ...] = (3.0, 5.0, 10.0)
    min_class_clips: int = 8


TAIL = TailRule()


def point_deltas(base: list[tuple[float, dict]], cand: list[tuple[float, dict]]) -> list[float]:
    """Per candidate point: its rate against the base curve's at the same quality (%), the mean
    over the metrics inside the base's quality range; a point with no such metric is left out.
    `base`, `cand`: [(kbps, {metric: value})] (report.bdj_curve)."""
    out = []
    for rate, values in cand:
        changes = []
        for metric, quality in values.items():
            curve = sorted((v[metric], r) for r, v in base if v.get(metric) is not None)
            if quality is None or len(curve) < 2:
                continue
            qs = [q for q, _ in curve]
            if not qs[0] <= quality <= qs[-1]:
                continue
            base_log = float(np.interp(quality, qs, [math.log(r) for _, r in curve]))
            changes.append(math.log(rate) - base_log)
        if changes:
            out.append(100 * math.expm1(float(np.mean(changes))))
    return out


def tail_lines(values: list[float], rule: TailRule = TAIL) -> dict:
    """Counts and shares beyond each band (worse and better), and p5 / p50 / p95 / max."""
    v = np.array(values, dtype=float)
    if not v.size:
        return {"n": 0}
    out = {"n": int(v.size), "p5": float(np.percentile(v, 5)), "p50": float(np.percentile(v, 50)),
           "p95": float(np.percentile(v, 95)), "max": float(v.max()), "min": float(v.min())}
    for band in rule.bands:
        out[f"worse_{band:g}"] = int((v > band).sum())
        out[f"better_{band:g}"] = int((v < -band).sum())
    return out


def format_tail(label: str, values: list[float], rule: TailRule = TAIL) -> str:
    t = tail_lines(values, rule)
    if not t["n"]:
        return f"{label:24} no cells"
    bands = "  ".join(f">+{b:g}: {t[f'worse_{b:g}']} ({100 * t[f'worse_{b:g}'] / t['n']:.0f} %)"
                      for b in rule.bands)
    better = " ".join(f"{t[f'better_{b:g}']}" for b in rule.bands)
    return (f"{label:24} n {t['n']:3}  {bands}  better <-{'/-'.join(f'{b:g}' for b in rule.bands)}:"
            f" {better}  p5 {t['p5']:+.2f} p50 {t['p50']:+.2f} p95 {t['p95']:+.2f} "
            f"max {t['max']:+.2f}")


def verdict(cells: list[dict], key: str = "score", rule: TailRule = TAIL) -> dict:
    """FAIL / WARN / PASS-to-mean by the tail rule. `cells`: dicts with `clip`, `class`,
    `cell` (codec@rung) and `key`."""
    catastrophic = [c for c in cells if c[key] > rule.catastrophic_pct]
    severe: dict[str, list[dict]] = {}
    for c in cells:
        if c[key] > rule.severe_pct:
            severe.setdefault(f"clip {c['clip']}", []).append(c)
            if c["class"]:  # an unknown class groups nothing
                severe.setdefault(f"class {c['class']}", []).append(c)
    clustered = {group: members for group, members in severe.items() if len(members) >= 2}
    warn = [c for c in cells if rule.warn_pct < c[key] <= rule.catastrophic_pct]
    failed = bool(catastrophic or clustered)
    return {"verdict": "FAIL" if failed else ("WARN" if warn else "PASS"),
            "catastrophic": catastrophic, "clustered": clustered, "warn": warn}


def coverage(class_clips: dict[str, int], rule: TailRule = TAIL) -> dict[str, str]:
    """{class: "ok" or the under-covered flag} for the draw's clips per class."""
    return {name: ("ok" if n >= rule.min_class_clips else
                   f"under-covered ({n} < {rule.min_class_clips} clips): verdict not supported "
                   "for this class")
            for name, n in sorted(class_clips.items())}


def identical_pairs(encodes: list[dict]) -> set[tuple[str, str]]:
    """{(family without the arm suffix, clip)} whose candidate and main streams are byte-equal at
    every rate both coded (curve-check run records: ids `RUN/FAMILY|CLIP|RATE`, families
    `nanocodec-C@R~cand[~kN]` / `~main`): there the paired change is exactly 0, even where the
    curve check could not place a point on the baseline curve."""
    streams: dict[tuple[str, str, str], dict[str, str]] = {}
    for record in encodes:
        sha = record.get("stream_sha256")
        if not sha:
            continue
        family, clip, rate = record["id"].split("/", 1)[1].split("|")
        for arm in ("~cand", "~main"):
            if arm in family:
                key = (family.replace(arm, "", 1), clip, rate)
                streams.setdefault(key, {})[arm] = sha
    by_cell: dict[tuple[str, str], bool] = {}
    for (family, clip, _), arms in streams.items():
        same = len(arms) == 2 and arms["~cand"] == arms["~main"]
        by_cell[(family, clip)] = by_cell.get((family, clip), True) and same
    return {cell for cell, same in by_cell.items() if same}


def curvecheck_cells(result: dict, codec: str,
                     identical: set[tuple[str, str]] = frozenset()
                     ) -> tuple[list[dict], dict[str, str]]:
    """The curve check's per-clip paired J changes (candidate minus main at the same points,
    %) as cells, one per family and clip (nceval.curvecheck JSON), and every expected
    observation without one ({"family clip": why}): a clip whose pair is missing, null or not
    finite, or that the family lists as not judged or missing on main's side. Nothing is
    dropped silently (Astra 2026-12-05: a result with only unresolved pairs read PASS)."""
    cells, missing = [], {}
    for family, data in result.get("families", {}).items():
        cell = family.removeprefix("nanocodec-")
        for clip, entry in data.get("clips", {}).items():
            paired = entry.get("paired")
            if isinstance(paired, (int, float)) and math.isfinite(paired):
                cells.append({"clip": clip, "class": history_class(clip), "cell": cell,
                              "codec": codec, "score": float(paired)})
            elif (family, clip) in identical:
                cells.append({"clip": clip, "class": history_class(clip), "cell": cell,
                              "codec": codec, "score": 0.0, "identical": True})
            else:
                missing[f"{cell} {clip}"] = f"paired {paired!r} ({entry.get('verdict')})"
        for key in ("not_judged", "main_missing"):
            for clip in data.get(key) or []:
                if (family, clip) not in identical:
                    missing.setdefault(f"{cell} {clip}", key.replace("_", " "))
    if not result.get("families"):
        missing[f"{codec} (no family)"] = "the result has no families"
    return cells, missing


def complete_verdict(cells: list[dict], missing: dict[str, str], key: str = "score",
                     rule: TailRule = TAIL) -> dict:
    """`verdict` over the resolved cells, failing closed: an established FAIL stands, else any
    unresolved observation makes it INCOMPLETE (it could change the verdict)."""
    v = verdict(cells, key, rule)
    if missing and v["verdict"] != "FAIL":
        v = {**v, "verdict": "INCOMPLETE"}
    return {**v, "missing": missing, "resolved": len(cells),
            "expected": len(cells) + len(missing)}


def history_class(clip: str) -> str:
    """A history clip's content class where its name states one (`ho_wm_<class>_...`), else ""
    (the history set records no class)."""
    parts = clip.split("_")
    return parts[2] if len(parts) > 3 and parts[1] == "wm" else ""

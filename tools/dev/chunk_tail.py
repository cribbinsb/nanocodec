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


def identical_pairs(result: dict, jobs: list[dict], encodes: list[dict]
                    ) -> set[tuple[str, str]]:
    """{(family, clip)} the curve check proves byte-identical between the candidate and main at
    every planned rate, where the paired change is exactly 0 even without a point on the
    baseline curve.

    The producer's own verified identity comes first: a clip whose `paired_points` all carry
    `identical: True` (tools/bench/curvecheck.py binds them to the builds). For an older result
    without them, a planned rate counts only when the LAST record of each arm's planned job
    itself succeeded (status 0, a stream hash), was coded by that arm's manifest binary
    (`candidate_sha256` / `main_sha256`) and matches its counterpart; a failed retry after an
    identical stream leaves the pair unresolved (review 2026-12-05)."""
    out: set[tuple[str, str]] = set()
    for family, data in result.get("families", {}).items():
        for clip, entry in data.get("clips", {}).items():
            points = entry.get("paired_points")
            if points and all(q.get("identical") is True for q in points):
                out.add((family, clip))
    if any(e.get("paired_points") is not None for d in result.get("families", {}).values()
           for e in d.get("clips", {}).values()):
        return out  # the producer states identity: nothing is inferred from records
    builds = {"~cand": result.get("candidate_sha256"), "~main": result.get("main_sha256")}
    last = {r["id"]: r for r in encodes if "id" in r}
    planned: dict[tuple[str, str], dict[str, dict[str, str | None]]] = {}
    for job in jobs:
        family, clip, rate = job["id"].split("/", 1)[1].split("|")
        arm = next((a for a in builds if a in family), None)
        if arm is None:
            continue
        record = last.get(job["id"], {})
        good = (record.get("status") == 0 and record.get("stream_sha256")
                and builds[arm] and record.get("binary_sha256") == builds[arm])
        key = (family.replace(arm, "", 1), clip)
        planned.setdefault(key, {}).setdefault(rate, {})[arm] = (
            record["stream_sha256"] if good else None)
    for (family, clip), rates in planned.items():
        if rates and all(len(arms) == 2 and None not in arms.values()
                         and arms["~cand"] == arms["~main"] for arms in rates.values()):
            out.add((family, clip))
    return out


def curvecheck_cells(result: dict, codec: str,
                     identical: set[tuple[str, str]] = frozenset()
                     ) -> tuple[list[dict], dict[str, str]]:
    """The curve check's per-clip paired J changes (candidate minus main at the same points,
    %) as cells, one per family and clip (nceval.curvecheck JSON), and every expected
    observation without one ({"family clip": why}). Nothing is dropped silently (review
    2026-12-05): a pair missing, null or not finite, a clip listed as not judged or missing
    on main's side, a result that is not the full one (no families or no `expected_clips`), and
    a count of distinct family/clip rows that differs from `expected_clips` are all unresolved."""
    cells, missing = [], {}
    families = result.get("families") or {}
    rows = 0
    for family, data in families.items():
        cell = family.removeprefix("nanocodec-")
        for clip, entry in (data.get("clips") or {}).items():
            rows += 1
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
    expected = result.get("expected_clips")
    if not families:
        missing[f"{codec} (no family)"] = "the result has no families"
    if not isinstance(expected, int):
        missing[f"{codec} (expected count)"] = "not the full result: no expected_clips"
    elif rows != expected:
        missing[f"{codec} (rows)"] = f"{rows} family/clip rows, {expected} expected"
    if not rows:
        missing.setdefault(f"{codec} (rows)", "no family/clip rows at all")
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

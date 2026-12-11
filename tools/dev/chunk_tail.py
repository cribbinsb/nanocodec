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

    Only for a legacy result (no per-rung `paired_points`; a direct-pair result states identity
    per rung itself, `rung_cell`): a planned rate counts only when the LAST record of each arm's
    planned job
    itself succeeded (status 0, a stream hash), was coded by that arm's manifest binary
    (`candidate_sha256` / `main_sha256`) and matches its counterpart; a failed retry after an
    identical stream leaves the pair unresolved (review 2026-12-05)."""
    out: set[tuple[str, str]] = set()
    if is_direct(result):
        return out  # the producer states identity per rung (`rung_cell`): nothing is inferred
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
                     ) -> tuple[list[dict], dict[str, str], list[dict]]:
    """The curve check's per-clip J changes against main as cells, one per family and clip
    (nceval.curvecheck JSON): the per-rung direct pairs judged by `rung_cell` where the result
    has them, else the legacy scalar `paired` (labelled `measure`); and every expected
    observation without one ({"family clip": why}). Nothing is dropped silently (review
    2026-12-05): a pair missing, null or not finite, a clip listed as not judged or missing
    on main's side, a result that is not the full one (no families or no `expected_clips`), and
    a count of distinct family/clip rows that differs from `expected_clips` are all unresolved.
    Third: the unresolved clips' proven floors (`rung_cell`), which can still establish a FAIL."""
    cells, missing, floors = [], {}, []
    families = result.get("families") or {}
    direct = is_direct(result)
    rows = 0
    for family, data in families.items():
        cell = family.removeprefix("nanocodec-")
        for clip, entry in (data.get("clips") or {}).items():
            rows += 1
            base = {"clip": clip, "class": history_class(clip), "cell": cell, "codec": codec}
            paired = entry.get("paired")
            if direct:
                judged = rung_cell(entry)
                if judged.pop("resolved"):
                    cells.append({**base, **judged})
                else:
                    missing[f"{cell} {clip}"] = "a coded rung without a decisive direct pair"
                    if "floor" in judged:
                        floors.append({**base, "score": judged["floor"],
                                       "measure": judged["measure"]})
            elif isinstance(paired, (int, float)) and math.isfinite(paired):
                cells.append({**base, "score": float(paired), "measure": "legacy paired"})
            elif (family, clip) in identical:
                cells.append({**base, "score": 0.0, "measure": "identical", "identical": True})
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
    return cells, missing, floors


def is_direct(result: dict) -> bool:
    """Whether the result carries the guard curve check's per-rung direct pairs."""
    return any("paired_points" in e for d in result.get("families", {}).values()
               for e in (d.get("clips") or {}).values())


def valid_pair(q: dict) -> dict | None:
    """A direct pair's figures if they are usable evidence, else None (malformed: the rung stays
    unresolved, review 2026-12-05): every supplied number finite, the lower bound not above the
    upper, an estimate inside any supplied bound. Identity needs no figure."""
    if q.get("identical") is True:
        return {"identical": True}
    figures = {k: q.get(k) for k in ("j", "low", "high")}
    for value in figures.values():
        if value is not None and not (isinstance(value, (int, float)) and math.isfinite(value)):
            return None
    j, low, high = figures["j"], figures["low"], figures["high"]
    if low is not None and high is not None and low > high:
        return None
    if j is not None and ((low is not None and j < low) or (high is not None and j > high)):
        return None
    return figures


def rung_cell(entry: dict, rule: TailRule = TAIL) -> dict:
    """A clip judged from its per-rung direct pairs (`paired_points`: a J estimate, a proven
    interval, or producer-verified identity per rung; each validated by `valid_pair`), as the
    landing guard judges it. Returns the cell's figures, with `resolved` False when it is not
    decided, and `floor`: the largest valid proven lower bound (or estimate) on any rung, which
    establishes a FAIL (one rung above `catastrophic_pct`, or with other cells the clustered
    rule above `severe_pct`) whatever else is unknown.
    - resolved: every coded rung (`points`) has a valid pair that is identical (0), an estimate,
      or a proven upper bound at most `warn_pct`; the cell is the worst rung;
    - a missing rung, a malformed or empty pair, or an upper bound above `warn_pct` without an
      estimate leaves it unresolved."""
    pairs = {q["rung"]: valid_pair(q) for q in entry.get("paired_points") or []}
    floors = [(f["j"] if f.get("j") is not None else f["low"],
               "estimate" if f.get("j") is not None else "bound >=")
              for f in pairs.values() if f and not f.get("identical")
              and (f.get("j") is not None or f.get("low") is not None)]
    floor = max(floors) if floors else None
    if floor and floor[0] > rule.catastrophic_pct:
        return {"resolved": True, "score": floor[0], "measure": floor[1]}
    coded = {p["rung"] for p in entry.get("points") or []} | set(pairs)
    figures = []
    for rung in sorted(coded):
        f = pairs.get(rung)
        if f is None:
            figures = None
            break
        if f.get("identical"):
            figures.append((0.0, "identical"))
        elif f.get("j") is not None:
            figures.append((f["j"], "estimate"))
        elif f.get("high") is not None and f["high"] <= rule.warn_pct:
            figures.append((f["high"], "bound <="))
        else:
            figures = None
            break
    if not figures:
        return {"resolved": False, **({"floor": floor[0], "measure": floor[1]} if floor else {})}
    score, kind = max(figures)
    return {"resolved": True, "score": score, "measure": kind,
            **({"identical": True} if all(k == "identical" for _, k in figures) else {})}


def complete_verdict(cells: list[dict], missing: dict[str, str], key: str = "score",
                     rule: TailRule = TAIL, declared: int | None = None,
                     floors: list[dict] = ()) -> dict:
    """`verdict` over the resolved cells, failing closed: an established FAIL stands, else any
    unresolved observation makes it INCOMPLETE (it could change the verdict). `declared`: the
    results' own expected count, the denominator reported. `floors`: unresolved cells' proven
    lower bounds, judged with the resolved cells for an established FAIL only."""
    v = verdict(cells, key, rule)
    if v["verdict"] != "FAIL" and floors:
        # proven floors of unresolved cells are lower bounds: a FAIL on them is established
        with_floors = verdict([*cells, *floors], key, rule)
        if with_floors["verdict"] == "FAIL":
            v = with_floors
    if missing and v["verdict"] != "FAIL":
        v = {**v, "verdict": "INCOMPLETE"}
    return {**v, "missing": missing, "resolved": len(cells),
            "expected": len(cells) + len(missing) if declared is None else declared}


def history_class(clip: str) -> str:
    """A history clip's content class where its name states one (`ho_wm_<class>_...`), else ""
    (the history set records no class)."""
    parts = clip.split("_")
    return parts[2] if len(parts) > 3 and parts[1] == "wm" else ""

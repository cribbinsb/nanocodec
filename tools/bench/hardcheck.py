"""The adoption screen's hard check: the fixed hard clips, judged before stage 1, apart from it.

Owner's coordinator, 2026-12-03 (on the proposal to start stage 1 with the fast loop's fixed
half): the hard clips run as a SEPARATE early check. The rotating draw stays exactly as it is
and decides alone: the hard clips' results are never counted in the stage-1 or stage-2 mean,
bound or verdict. Their value is a cheap early stop for a change that is clearly broken on
known difficult content, and a printed look at it otherwise.

  - **Clips (`plan`):** the first HARD_CLIPS of eval/configs/fast-loop-fixed.json
    (nceval.devclips.fixed_half), at the windows the draw codes them, all in one hard run
    judged first. A hard clip that is also in the day's draw (`in_draw`; 1 to 7 of the 8 on
    the dates checked) is coded once, in the hard run: its stage leaves it out of its own jobs
    and takes the hard run's points for it, so it counts in that stage as the draw clip it is,
    and only there.
  - **Rule (`summarise`):** the screen stops before stage 1 (local mode: nothing more coded;
    on the paid chips stage 1 was submitted with it and is judged, but nothing more is coded)
    only when the change is clearly broken on the hard clips: their chip-averaged mean score
    above STOP_MEAN_SCORE, or any one clip's chip-averaged dJ above STOP_CLIP_DJ_PCT. A clip
    above LOOK_DJ_PCT is named for a LOOK. An incomplete check never stops a screen.
  - **The flat-curve clip (FLAT_CURVE_CLIP):** the fixed list's dark phone call (VC-1K's dark
    stratum, whose rate-quality curves were nearly flat on the old pool's dark call
    ..._3684123115), so a tiny quality change is a large BD-rate change. It never stops a screen
    by itself, and it is always printed with each metric's BD-rate beside its dJ.
  - `--no-hard-check` leaves it out (exact or identity-only checks).
"""

from __future__ import annotations

import sys
from pathlib import Path

import numpy as np

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(HERE.parents[1] / "eval"))
import report  # noqa: E402  (beside this file)
from nceval import bdj, devclips  # noqa: E402

#: The hard clips: the fast loop's fixed half at its default size.
HARD_CLIPS = devclips.LOOP_CLIPS // 2
#: Stop when the hard clips' chip-averaged mean score (dJ + k dCPU) is above this (the
#: coordinator's rule, 2026-12-03: clearly broken, not marginal; a marginal change is stage 1's
#: to stop, at any mean not below the allowance).
STOP_MEAN_SCORE = 1.0
#: Stop when any one hard clip's chip-averaged dJ is above this (percent).
STOP_CLIP_DJ_PCT = 5.0
#: Name a hard clip for a look above this dJ (percent).
LOOK_DJ_PCT = 2.0
#: The documented flat-curve clip: never a stop by itself, always shown per metric.
FLAT_CURVE_CLIP = "vc1k_android_indoor_slowmotion_darklight_720x1280_30_3685263465"
#: The early stop's verdict.
HARD_STOP = "DOES NOT IMPROVE (hard check: clearly broken on the hard clips)"


def plan(pool: list, made: dict[str, int], drawn: list[dict]) -> tuple[list[dict], list[str]]:
    """(the hard clips, the names of those the draw holds too)."""
    hard = devclips.fixed_half(HARD_CLIPS, pool, made)
    in_draw = {c["name"] for c in drawn}
    return hard, sorted(c["name"] for c in hard if c["name"] in in_draw)


def metric_bds(points: dict[str, dict], base: str, cand: str, clip: str) -> dict[str, float]:
    """{metric: the candidate's BD-rate % against the base} on one clip, the mean over its
    windows (the per-metric figures dJ averages)."""
    test, _ = report.curves(report.with_windows(points))
    found: dict[str, list[float]] = {}
    for window, b in test.get(base, {}).items():
        c = test.get(cand, {}).get(window, [])
        if report.base_clip(window) != clip or not b or not c:
            continue
        for metric in bdj.METRICS:
            try:
                found.setdefault(metric, []).append(report.clip_bd(c, b, metric).bd_rate_percent)
            except (report.NoOverlap, report.CurveRefusal):
                continue
    return {m: float(np.mean(v)) for m, v in found.items()}


def per_clip(chips: dict[str, dict], k: float) -> dict[str, dict]:
    """{clip: chip-averaged dJ, dCPU and score} from a verdict's chips."""
    out: dict[str, dict] = {}
    for chip in chips.values():
        for clip, c in chip.get("per_clip", {}).items():
            out.setdefault(clip, []).append(c)
    return {clip: {"dj_pct": float(np.mean([c["dj_pct"] for c in cs])),
                   "dcpu_pct": float(np.mean([c["dcpu_pct"] for c in cs])),
                   "score": float(np.mean([c["dj_pct"] + k * c["dcpu_pct"] for c in cs]))}
            for clip, cs in out.items()}


def summarise(judged: dict, k: float, flat_metrics: dict[str, float] | None) -> dict:
    """The hard check of a verdict on the hard clips (`judged`, devscreen.verdict): each
    clip's figures, the half's chip-averaged score (each chip's by the screen's own
    aggregation), the LOOK clips and whether the screen stops (module doc)."""
    clips = per_clip(judged.get("chips", {}), k)
    chips = judged.get("chips", {})
    mean = float(np.mean([c["score"] for c in chips.values()])) if chips else None
    complete = bool(chips) and not judged.get("missing")
    looks = sorted(c for c, f in clips.items() if f["dj_pct"] > LOOK_DJ_PCT)
    broken = sorted(c for c, f in clips.items()
                    if f["dj_pct"] > STOP_CLIP_DJ_PCT and c != FLAT_CURVE_CLIP)
    reasons = ([f"mean score {mean:+.2f} above {STOP_MEAN_SCORE:+.2f}"]
               if mean is not None and mean > STOP_MEAN_SCORE else []) + \
        [f"{c} dJ {clips[c]['dj_pct']:+.2f} % above +{STOP_CLIP_DJ_PCT:g} %" for c in broken]
    return {"clips": clips, "chips": chips, "mean_score": mean, "complete": complete,
            "looks": looks, "stop": complete and bool(reasons),
            "reason": ("; ".join(reasons) or "not broken") if complete else
            "incomplete: never a stop",
            **({"flat_curve_metrics": flat_metrics} if flat_metrics else {})}


def describe(summary: dict) -> list[str]:
    """The hard check's lines in a screen's report."""
    mean = summary.get("mean_score")
    lines = [f"  hard check ({len(summary['clips'])} clips, never counted in the verdict): "
             + (f"mean score {mean:+.2f}; " if mean is not None else "") + summary["reason"]]
    shared = set(summary.get("in_draw") or [])
    for clip, f in sorted(summary["clips"].items()):
        lines.append(f"    {clip}: dJ {f['dj_pct']:+.2f} %, dCPU {f['dcpu_pct']:+.2f} %, "
                     f"score {f['score']:+.2f}" + flat_note(clip, summary)
                     + (" (also in the draw: counted there, as a draw clip)" if clip in shared
                        else "") + ("  LOOK" if clip in summary["looks"] else ""))
    return lines


def flat_note(clip: str, holder: dict) -> str:
    """The flat-curve clip's per-metric BD-rates, beside its dJ."""
    if clip != FLAT_CURVE_CLIP:
        return ""
    metrics = holder.get("flat_curve_metrics") or {}
    shown = ", ".join(f"{m} {v:+.2f} %" for m, v in metrics.items()) or "no per-metric figures"
    return f" [flat-curve clip, never a stop: {shown}]"

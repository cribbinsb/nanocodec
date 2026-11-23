#!/usr/bin/env python3
"""The report stage of BP-3: checks every stored point, then BD, compliance and speed tables.

    python3 tools/bench/report.py RUN_DIR [--out report.json]

RUN_DIR holds the plan's `jobs.json` and `manifest.json`, and one directory per machine series
(`series/<name>/`) with the box stages' `encodes.jsonl` and `scores.jsonl`
(docs/benchmark-procedure.md section 13). The report reads stored records only: nothing is
encoded, decoded or measured here. Its checks refuse the whole report (section 10):

  - V13 every planned point of every series has an encode record and a score record;
  - V23 every score was taken from a stream that series' boxes coded (the stream's SHA-256 is
        among that series' encode records), so no series borrows another's quality;
  - V6  each series' canary times at the middle and end are within CANARY_SET of the start
        (geometric mean) and each canary encoder within CANARY_ONE;
  - V14 the curve rules of section 4 and one clip set per view: a clip without a full curve
        for some family is out for every family, and the counts are printed;
  - V15 one bucket replay for every encoder (section 7), published as continuous compliance
        figures beside the BD; no encoder's own rate log is read.

Aggregation is section 8's: per-clip BD against the x264 medium zero line with the tune
matched to the metric, the composite BD-J against the default tune, the set mean of the
per-clip log rate ratio with equal weight per clip, a seeded 95 % bootstrap over clips, and
speed as the geometric mean over clips of megapixels per CPU-second.
"""

from __future__ import annotations

import argparse
import json
import math
import sys
from collections import defaultdict
from pathlib import Path

import numpy as np

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "eval"))
from nceval.bdrate import bd_rate  # noqa: E402
from nceval.jreal import ms_ssim_db  # noqa: E402
from nceval.metrics import weighted_yuv  # noqa: E402

#: Section 4: curve rules.
MIN_POINTS = 4
#: Section 8: statistics (a test compares them with the procedure's text, V20).
BOOTSTRAP_RESAMPLES = 10_000
INTERVAL = 0.95
BOOTSTRAP_SEED = 20261123
#: Section 8: the zero line, x264 medium, with the tune matched to each metric.
ZERO_FAMILY = {"psnr_yuv": "x264-medium~psnr", "ms_ssim": "x264-medium~ssim",
               "vmaf_v1": "x264-medium", "j": "x264-medium"}
METRICS = ("psnr_yuv", "vmaf_v1", "ms_ssim")
RAW = {"psnr_yuv": lambda p: weighted_yuv(p["psnr_y"], p["psnr_u"], p["psnr_v"]),
       "vmaf_v1": lambda p: p["vmaf_v1"], "ms_ssim": lambda p: p["ms_ssim"]}
#: The quality each BD interpolates: MS-SSIM in dB (`nceval.jreal.BD_TRANSFORMS`).
QUALITY = {**RAW, "ms_ssim": lambda p: ms_ssim_db(p["ms_ssim"])}
#: Section 4: a curve is monotone when each metric falls by no more than this between rising
#: rates; within it, a point that does not improve quality (a quantizer ceiling) is dropped.
MONOTONE_TOLERANCE = {"psnr_yuv": 0.05, "vmaf_v1": 0.1, "ms_ssim": 0.0005}
#: V6 (section 10): canary drift limits.
CANARY_SET, CANARY_ONE = 0.02, 0.04
BUCKET_S = 1.0


class ReportRefusal(RuntimeError):
    """A check failed: no report is written."""


def read_jsonl(path: Path) -> list[dict]:
    return [json.loads(line) for line in path.read_text().splitlines() if line.strip()]


def load_series(run: Path, jobs: dict[str, dict]) -> dict[str, dict[str, dict]]:
    """{series: {job id: point}} after V13 and V23."""
    out = {}
    for series_dir in sorted((run / "series").iterdir()):
        series = series_dir.name
        encodes = [r for r in read_jsonl(series_dir / "encodes.jsonl")
                   if "stream_sha256" in r and "canary" not in r]
        scores = {r["id"]: r for r in read_jsonl(series_dir / "scores.jsonl")}
        coded = {r["id"]: r for r in encodes}
        missing = [j for j in jobs if j not in coded or j not in scores or "refused" in scores[j]]
        if missing:
            raise ReportRefusal(f"V13: {series}: {len(missing)} points incomplete, e.g. {missing[0]}")
        hashes = {r["stream_sha256"] for r in encodes}
        points = {}
        for job_id, enc in coded.items():
            score = scores[job_id]
            if score["series"] != series or score["stream_sha256"] not in hashes:
                raise ReportRefusal(f"V23: {series}: {job_id} was scored from another stream")
            points[job_id] = {**jobs[job_id], **enc, **score}
        check_canaries(series, read_jsonl(series_dir / "encodes.jsonl"))
        out[series] = points
    return out


def check_canaries(series: str, records: list[dict]) -> None:
    """V6: the canary set's drift from the start to the middle and end."""
    runs: dict[str, dict[str, list[float]]] = defaultdict(lambda: defaultdict(list))
    for r in records:
        if "canary" in r and "cpu_s" in r:
            runs[r["canary"]][r["id"].split("|", 1)[1]].append(r["cpu_s"])
    times = {where: {k: float(np.median(v)) for k, v in by_id.items()}
             for where, by_id in runs.items()}
    if not times:
        raise ReportRefusal(f"V6: {series} has no canary records")
    start = times["start"]
    for where in ("middle", "end"):
        ratios = {k: times[where][k] / start[k] for k in start}
        overall = math.exp(np.mean([math.log(v) for v in ratios.values()]))
        worst = max(ratios.items(), key=lambda kv: abs(kv[1] - 1))
        if abs(overall - 1) > CANARY_SET or abs(worst[1] - 1) > CANARY_ONE:
            raise ReportRefusal(f"V6: {series} canaries at {where}: set {overall:.3f}, "
                                f"{worst[0]} {worst[1]:.3f}")


def replay(frame_bytes: list[int], kbps: float, fps: float, init_s: float) -> dict:
    """Section 7's bucket: 1 s at the target, starting `init_s` full on the decoder's side."""
    size, drain = kbps * 1000 * BUCKET_S, kbps * 1000 / fps
    level, peak, over = (BUCKET_S - init_s) * kbps * 1000, 0.0, 0
    for b in frame_bytes:
        level += 8 * b
        peak = max(peak, level)
        over += level > size
        level = max(0.0, level - drain)
    seconds = len(frame_bytes) / fps
    return {"frames_over": over, "frames": len(frame_bytes), "peak_buffers": peak / size,
            "rate_over_target": 8 * sum(frame_bytes) / (kbps * 1000 * seconds)}


def compliance(points: list[dict], init_s: float) -> dict:
    """Continuous figures, one rule, the denominator stated (section 7)."""
    runs = [replay(p["frame_bytes"], p["kbps"], fraction(p["fps"]), init_s) for p in points]
    frames = sum(r["frames"] for r in runs)
    peaks = sorted(r["peak_buffers"] for r in runs)
    return {"points": len(runs), "frames": frames,
            "share_frames_over": sum(r["frames_over"] for r in runs) / frames,
            "share_points_over": sum(r["frames_over"] > 0 for r in runs) / len(runs),
            "worst_excess_buffers": max(0.0, peaks[-1] - 1),
            "p95_peak_buffers": peaks[min(len(peaks) - 1, int(0.95 * len(peaks)))],
            "mean_rate_over_target": float(np.mean([r["rate_over_target"] for r in runs]))}


def fraction(fps: str) -> float:
    num, den = fps.split("/")
    return int(num) / int(den)


def curves(points: dict[str, dict]) -> dict[str, dict[str, list[dict]]]:
    """{family: {clip: points sorted by rate}}."""
    out: dict[str, dict[str, list[dict]]] = defaultdict(lambda: defaultdict(list))
    for p in points.values():
        p["kbps_coded"] = 8 * sum(p["frame_bytes"]) / (len(p["frame_bytes"]) / fraction(p["fps"])) / 1000
        out[p["family"]][p["input"]].append(p)
    for family in out.values():
        for clip in family:
            family[clip].sort(key=lambda p: p["kbps_coded"])
    return out


class CurveRefusal(ValueError):
    """A curve breaks section 4's rules: its clip leaves the view for every family."""


def rd_curve(curve: list[dict], metric: str) -> tuple[list[float], list[float]]:
    """Rates and qualities by rising rate, section 4's rules applied: a point whose quality
    does not rise keeps the lower-rate one; a fall beyond MONOTONE_TOLERANCE (in the metric's
    own units) refuses."""
    rates, quality, raw = [], [], []
    for p in curve:
        value = RAW[metric](p["pooled"])
        if raw and value <= raw[-1]:
            if raw[-1] - value > MONOTONE_TOLERANCE[metric]:
                raise CurveRefusal(f"{p['family']} {metric} falls {raw[-1] - value:.4f} "
                                   f"as its rate rises")
            continue
        rates.append(p["kbps_coded"])
        quality.append(QUALITY[metric](p["pooled"]))
        raw.append(value)
    if len(rates) < MIN_POINTS:
        raise CurveRefusal(f"{curve[0]['family']} {metric}: {len(rates)} rising points")
    return rates, quality


def clip_bd(test: list[dict], zero: list[dict], metric: str) -> float | None:
    """BD-rate of `test` against `zero`; None when the overlap is too small (section 4)."""
    zr, zq = rd_curve(zero, metric)
    tr, tq = rd_curve(test, metric)
    result = bd_rate(zr, zq, tr, tq, min_points=MIN_POINTS)
    return result.bd_rate_percent if result.reliable else None


def per_clip_bds(fam: dict[str, dict[str, list[dict]]], family: str, clips: list[str]) -> dict:
    """{metric: [per-clip log rate ratio]} on `clips`; BD-J is the mean of the three BDs
    against the default tune."""
    out: dict[str, list[float]] = {m: [] for m in (*METRICS, "j")}
    for clip in clips:
        for metric in METRICS:
            out[metric].append(math.log1p(clip_bd(fam[family][clip], fam[ZERO_FAMILY[metric]][clip],
                                                  metric) / 100))
        default = [clip_bd(fam[family][clip], fam[ZERO_FAMILY["j"]][clip], m) for m in METRICS]
        out["j"].append(math.log1p(float(np.mean(default)) / 100))
    return out


def one_clip_set(fam: dict[str, dict[str, list[dict]]]) -> tuple[list[str], dict[str, str]]:
    """V14: the clips every family has a reliable curve on, for every metric and zero."""
    clips = sorted({c for f in fam.values() for c in f})
    excluded = {}
    for clip in clips:
        for family, by_clip in fam.items():
            curve = by_clip.get(clip, [])
            if len(curve) < MIN_POINTS:
                excluded[clip] = f"{family}: {len(curve)} points"
                break
            try:
                unreliable = any(clip_bd(curve, fam[ZERO_FAMILY[m]][clip], m) is None
                                 for m in METRICS) or \
                    any(clip_bd(curve, fam[ZERO_FAMILY["j"]][clip], m) is None for m in METRICS)
            except CurveRefusal as why:
                excluded[clip] = str(why)
                break
            if unreliable:
                excluded[clip] = f"{family}: BD unreliable (overlap)"
                break
    return [c for c in clips if c not in excluded], excluded


def mean_interval(logs: list[float], rng: np.random.Generator) -> dict:
    """Set mean of per-clip log ratios as a percentage, with a bootstrap over clips."""
    x = np.asarray(logs)
    draws = x[rng.integers(0, len(x), size=(BOOTSTRAP_RESAMPLES, len(x)))].mean(axis=1)
    lo, hi = np.quantile(draws, [(1 - INTERVAL) / 2, (1 + INTERVAL) / 2])
    pct = lambda v: 100 * math.expm1(v)  # noqa: E731
    return {"mean": pct(x.mean()), "low": pct(lo), "high": pct(hi)}


def speed(fam: dict[str, list[dict]], clips: list[str]) -> float:
    """Geometric mean over clips of megapixels per CPU-second over the curve's points."""
    rates = []
    for clip in clips:
        curve = fam[clip]
        pixels = sum(p["w"] * p["h"] * p["frames"] for p in curve)
        rates.append(math.log(pixels / 1e6 / sum(p["cpu_s"] for p in curve)))
    return math.exp(float(np.mean(rates)))


def report(run: Path) -> dict:
    jobs = {j["id"]: j for j in json.loads((run / "jobs.json").read_text())}
    manifest = json.loads((run / "manifest.json").read_text())
    init_s = manifest["phase"]["INIT_MS"] / 1000
    out = {"manifest": manifest, "series": {}}
    for series, points in load_series(run, jobs).items():
        fam = curves(points)
        clips, excluded = one_clip_set(fam)
        if not clips:
            raise ReportRefusal(f"V14: {series}: no clip has a full curve for every family")
        rng = np.random.default_rng(BOOTSTRAP_SEED)
        rows = {}
        for family in sorted(fam):
            bds = per_clip_bds(fam, family, clips)
            pts = [p for c in clips for p in fam[family][c]]
            rows[family] = {"bd": {m: mean_interval(v, rng) for m, v in bds.items()},
                            "speed_mpix_per_cpu_s": speed(fam[family], clips),
                            "compliance": compliance(pts, init_s) if pts[0]["mode"] == "cbr" else None}
        out["series"][series] = {"clips": len(clips), "excluded": excluded, "families": rows,
                                 "zero_line": ZERO_FAMILY}
    return out


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("run", type=Path)
    ap.add_argument("--out", type=Path)
    a = ap.parse_args()
    try:
        result = report(a.run)
    except ReportRefusal as why:
        print(f"refused: {why}", file=sys.stderr)
        return 1
    (a.out or a.run / "report.json").write_text(json.dumps(result, indent=1) + "\n")
    for series, s in result["series"].items():
        print(f"{series}: {s['clips']} clips ({len(s['excluded'])} excluded, listed)")
        for family, row in s["families"].items():
            j = row["bd"]["j"]
            print(f"  {family:32s} BD-J {j['mean']:+7.2f} % [{j['low']:+.2f}, {j['high']:+.2f}]"
                  f"  {row['speed_mpix_per_cpu_s']:7.2f} Mpx/CPU-s")
    return 0


if __name__ == "__main__":
    sys.exit(main())

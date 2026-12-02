"""The fast loop's long-window mode: key and rate-control ideas ranked on long windows at both
key shares, through the benchmark's own path (owner, 2026-12-02: nothing makes up its own
measurement; a private window scorer that took MS-SSIM on every 8th frame steered decisions).

    python3 -m nceval.quick --codec av1 --preset medium --param rate.x=1 --fast-loop --long-window
    python3 tools/bench/devscreen.py select-long   # (re)write eval/clipset/dev-long.json

`devscreen.py screen --fast-loop --long-window` is the fast loop (devscreen.py) with three
differences, all defined here:

  - **Clips (`share_clips`):** the fixed long set (LONG_SET, chosen by `select-long` from the
    dev pool: one clip per source family, LONG_COUNTS per class, each with the longest share's
    frames, every ladder rung within the 50 % cap, never sealed or held out, no family of the
    DEV set). Each source is coded once per key share (`nceval.key_shares`:
    1 key in 150 frames on its first 600 frames, 1 in 300 on its first 900), as its own raw
    clip `<source>-w<frames>` (`window_name`): a raw clip holds exactly the frames a job codes
    (box.py V9), so the two lengths are two clips.
  - **Arms:** each arm is screened once per share (devscreen `Arm.key_period`): the plan codes
    the share's window with a key every period (`plan.plan` keyint and long frames), and the
    clip's dJ is the BD-J of that window alone (the 150-frame prefix is not judged). Each share
    is ranked on its own; `shares_summary` ranks the change BETTER only when every share's
    score is below 0 (PROCEDURES "Key shares": a change may not lose at either share), with the
    shares' equal-weight mean beside it.
  - **Key report (`key_report`):** from the same points' stored frame sizes and every-frame
    scores (score.py, the benchmark's metrics; nothing computed from pixels here), per share:
    the first key's bytes as a share of the 1 s buffer at the target rate (base and candidate
    medians), the periodic keys' bytes (candidate over base), and the PSNR-YUV (6:1:1) and
    VMAF v1 change on the first key and on the periodic keys, over every clip and rung both
    sides scored. Keys are the frames at multiples of the period (forced by --intra-period).
    It describes; it never ranks.

Ranking only, never an adoption: the CPU is the instruction fast loop's (perf instructions:u
of every encode) unless `--timed-fast-loop`.
"""

from __future__ import annotations

import json
import os
import statistics
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(REPO / "eval"))
import report  # noqa: E402
from nceval import key_shares  # noqa: E402
from nceval.metrics import weighted_yuv  # noqa: E402

#: The long set (checked in; `devscreen.py select-long`), or NC_DEV_LONG_SET.
LONG_SET = Path(os.environ.get("NC_DEV_LONG_SET", REPO / "eval" / "clipset" / "dev-long.json"))
#: Clips per class: the dev pool's families with 900 frames or more are static, crowd,
#: lowlight and pan only (2026-12-02: 11, 7, 6 and 3 of 27), so the mix follows them.
LONG_COUNTS = {"static": 4, "crowd": 3, "lowlight": 3, "pan": 2}
#: The key shares every long-window arm is screened at (owner minimum: 1/150 and 1/300).
SHARES = tuple(key_shares.KeyShare(p) for p in key_shares.KEY_SHARES)
#: Frames a long-set source must hold: the longest share's window.
LONGEST = max(s.window for s in SHARES)


def window_name(source: str, frames: int) -> str:
    """The raw clip of `source`'s first `frames` frames."""
    return f"{source}-w{frames}"


def share_of(period: int) -> key_shares.KeyShare:
    return key_shares.KeyShare(period)


def long_clips() -> list[dict]:
    return json.loads(LONG_SET.read_text())["clips"]


def share_clips(share: key_shares.KeyShare, clips: list[dict] | None = None) -> list[dict]:
    """The long set as one share's clip entries: each source's window as its own raw clip."""
    return [{**c, "name": window_name(c["name"], share.window), "source": c["name"],
             "frames_available": share.window} for c in (clips or long_clips())]


def all_share_clips(clips: list[dict] | None = None) -> list[dict]:
    return [c for share in SHARES for c in share_clips(share, clips)]


def label(period: int) -> str:
    share = share_of(period)
    return f"key share {share.label}, {share.window}-frame window"


# --- the key report ------------------------------------------------------------------------

def scored_records(run: Path, series: str, jobs: dict[str, dict]) -> dict[str, dict]:
    """{job id: score record} with its per-frame scores (the report drops them)."""
    records: dict[str, dict] = {}
    for r in report.read_jsonl(run / "series" / series / "scores.jsonl", report.with_id_in(jobs)):
        if "refused" not in r and r.get("per_frame") and r.get("id") in jobs:
            records[r["id"]] = r
    return records


def frame_quality(rec: dict, index: int) -> tuple[float, float]:
    """(PSNR-YUV 6:1:1, VMAF v1) of one frame from its stored per-frame scores."""
    pf = rec["per_frame"]
    return (weighted_yuv(pf["psnr_y"][index], pf["psnr_u"][index], pf["psnr_v"][index]),
            pf["vmaf_v1"][index])


def key_report(run: Path, series: str, base: str, cand: str, period: int) -> dict:
    """The share's key figures (module doc) over every clip and rung both families scored."""
    jobs = {j["id"]: j for j in json.loads((run / "jobs.json").read_text())}
    records = scored_records(run, series, jobs)
    pairs = []
    for jid, job in jobs.items():
        if job["family"] != base:
            continue
        twin = jid.replace(base, cand, 1)
        if jid in records and twin in records:
            pairs.append((job, records[jid], records[twin]))
    if not pairs:
        return {"label": label(period), "pairs": 0}
    share_b, share_c, d_first, periodic_ratio, d_periodic = [], [], [], [], []
    for job, b, c in pairs:
        buffer_bytes = job["kbps"] * 1000 / 8 * report.BUCKET_S
        share_b.append(b["frame_bytes"][0] / buffer_bytes)
        share_c.append(c["frame_bytes"][0] / buffer_bytes)
        qb, qc = frame_quality(b, 0), frame_quality(c, 0)
        d_first.append((qc[0] - qb[0], qc[1] - qb[1]))
        keys = range(period, min(len(b["frame_bytes"]), len(c["frame_bytes"])), period)
        bytes_b = sum(b["frame_bytes"][i] for i in keys)
        if keys and bytes_b:
            periodic_ratio.append(sum(c["frame_bytes"][i] for i in keys) / bytes_b)
            for i in keys:
                qb, qc = frame_quality(b, i), frame_quality(c, i)
                d_periodic.append((qc[0] - qb[0], qc[1] - qb[1]))
    mean = lambda xs, k: statistics.fmean(x[k] for x in xs) if xs else None  # noqa: E731
    return {"label": label(period), "pairs": len(pairs),
            "first_key_buffer_share": {"base": statistics.median(share_b),
                                       "candidate": statistics.median(share_c)},
            "first_key_dpsnr_yuv": mean(d_first, 0), "first_key_dvmaf_v1": mean(d_first, 1),
            "periodic_key_bytes_ratio": statistics.fmean(periodic_ratio) if periodic_ratio
            else None,
            "periodic_key_dpsnr_yuv": mean(d_periodic, 0),
            "periodic_key_dvmaf_v1": mean(d_periodic, 1)}


def describe_key_report(r: dict) -> str:
    """The key report's lines, each saying what it measures."""
    if not r.get("pairs"):
        return f"  key report ({r['label']}): no pair scored on both sides"
    fmt = lambda v, spec: "n/a" if v is None else format(v, spec)  # noqa: E731
    share = r["first_key_buffer_share"]
    return "\n".join([
        f"  key report ({r['label']}; {r['pairs']} clip-rung pairs; per-frame benchmark "
        "scores, descriptive only):",
        f"    first key bytes / 1 s buffer at target (median): base {share['base']:.2f}, "
        f"candidate {share['candidate']:.2f}; first key dPSNR-YUV "
        f"{fmt(r['first_key_dpsnr_yuv'], '+.2f')} dB, dVMAF v1 "
        f"{fmt(r['first_key_dvmaf_v1'], '+.2f')}",
        f"    periodic keys: bytes candidate/base x{fmt(r['periodic_key_bytes_ratio'], '.3f')}"
        f", dPSNR-YUV {fmt(r['periodic_key_dpsnr_yuv'], '+.2f')} dB, dVMAF v1 "
        f"{fmt(r['periodic_key_dvmaf_v1'], '+.2f')}"])


# --- the shares together -------------------------------------------------------------------

def shares_summary(results: list[dict]) -> list[dict]:
    """Per change (rung, parameters, base), its shares together: BETTER only when every share
    was ranked and every series' score is below 0 at each; the shares' equal-weight mean of
    the series-averaged scores beside it."""
    grouped: dict[tuple, dict[int, dict]] = {}
    for r in results:
        if r.get("key_period"):
            key = (r["preset"], tuple(r["params"]), tuple(r["base_params"]))
            grouped.setdefault(key, {})[r["key_period"]] = r
    out = []
    for (preset, params, base_params), by_period in grouped.items():
        scores = {}
        for period, r in by_period.items():
            chips = r.get("chips") or {}
            if chips and not r.get("missing"):
                scores[period] = [c["score"] for c in chips.values()]
        complete = sorted(scores) == sorted(s.period for s in SHARES)
        better = complete and all(s < 0 for v in scores.values() for s in v)
        out.append({"preset": preset, "params": list(params), "base_params": list(base_params),
                    "ranking": ("LONG WINDOW BETTER at both shares (ranking only)" if better
                                else "LONG WINDOW NOT BETTER (ranking only)" if complete
                                else "NO VERDICT (a share is missing)"),
                    "share_scores": {share_of(p).label: statistics.fmean(v)
                                     for p, v in sorted(scores.items())},
                    "mean_score": statistics.fmean(statistics.fmean(v) for v in scores.values())
                    if complete else None})
    return out


def describe_summary(row: dict) -> str:
    shares = ", ".join(f"{k} {v:+.2f}" for k, v in row["share_scores"].items())
    mean = "" if row["mean_score"] is None else f"; mean {row['mean_score']:+.2f}"
    return (f"long window {row['preset']} {' '.join(row['params'])}: {row['ranking']} "
            f"(score per share: {shares or 'none'}{mean})")

"""The shared A/B screen: candidate vs anchor encoder settings, BD-rate per clip.

Every agent used to keep a private screen.py/tr.py/ab.py with its own point
loop, gates, caching and BD code. This is the one runner:

    python3 -m nceval.screen --codec av1 --binary BIN --param a.b=1 \
        [--anchor-binary BIN0] [--anchor-param ...] [--clips train|val|a,b,c] \
        [--frames 150|full] [--qps 40,65,...] [--gate sample|full] [--json OUT]

  - Each (binary, params, clip, frames, QP grid, gate, measurement
    fingerprint) curve is measured once through the streamed point engine
    (tune.measure_curve with a fixed grid: our own decoder on every point,
    standard decoders per the gate policy, no video files) and cached in
    ~/nanocodec-data/screen-cache, so the anchor is measured once and reused
    by every candidate screened against it.
  - BD-rate on PSNR-YUV and native VMAF v1 per clip (over-cap points are
    gated but excluded), class means and the mean, printed and as JSON.
  - Workers run curves in parallel; CPU use is bounded by the shared slots.

Screens are for deciding what to try; reported or adopted numbers come from
`nceval sweep --gate full` on VAL (docs/PROCEDURES.md).
"""

from __future__ import annotations

import argparse
import hashlib
import json
import tempfile
from concurrent.futures import ThreadPoolExecutor
from dataclasses import asdict, replace
from pathlib import Path

from . import tune
from .bdrate import bd_rate
from .codecs import Codec
from .config import load_paths
from .fingerprint import measurement_fingerprint
from .gatepolicy import GatePolicy, file_sha256

DEFAULT_QPS = {Codec.H264: (22, 26, 30, 34, 38, 42, 46, 50),
               Codec.HEVC: (22, 26, 30, 34, 38, 42, 46, 50),
               Codec.AV1: (40, 65, 90, 115, 140, 165, 190, 215, 240, 255)}
METRICS = ("psnr", "vmaf_v1")
MIN_POINTS = 4
MAX_WORKERS = 8


def cache_root() -> Path:
    return load_paths().data_root / "screen-cache"


def curve_identity(binary: Path, codec: Codec, overrides: dict[str, float], clip: tune.ClipRef,
                   frames: int, qps: tuple[int, ...], gate: GatePolicy) -> dict:
    reference = replace(clip, yuv=clip.clean_reference) if clip.clean_reference else clip
    return {"binary_sha256": file_sha256(binary), "codec": codec.value,
            "overrides": sorted(overrides.items()), "clip": tune.clip_fingerprint(clip),
            "reference": tune.clip_fingerprint(reference), "frames": frames,
            "quantizers": list(qps), "gate": gate.value,
            "intra_period_seconds": tune.INTRA_PERIOD_SECONDS,
            "measurement": measurement_fingerprint()}


def cached_curve(binary: Path, codec: Codec, overrides: dict[str, float], clip: tune.ClipRef,
                 frames: int, qps: tuple[int, ...], gate: GatePolicy) -> tune.Curve:
    """The curve from the cache, or measured (streamed, gated) and cached."""
    # Round-trip through JSON so the comparison with a stored identity is exact.
    identity = json.loads(json.dumps(curve_identity(binary, codec, overrides, clip, frames,
                                                    qps, gate), sort_keys=True))
    key = hashlib.sha256(json.dumps(identity, sort_keys=True).encode()).hexdigest()
    path = cache_root() / codec.value / f"{clip.name}-{key[:20]}.json"
    if path.is_file():
        record = json.loads(path.read_text())
        if record["identity"] == identity:
            return tune.Curve(**record["curve"])
    work_root = load_paths().work
    work_root.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="nc-screen-", dir=work_root) as work:
        try:
            curve = tune.measure_curve(binary, codec, clip, frames, overrides, Path(work),
                                       list(qps), fixed_grid=True, gate=gate)
        except ValueError as error:  # no grid point under the source-rate cap
            print(f"{clip.name}: {error}", flush=True)
            curve = tune.Curve(kbps=[], psnr=[], vmaf_v1=[])
    path.parent.mkdir(parents=True, exist_ok=True)
    pending = path.with_suffix(".pending")
    pending.write_text(json.dumps({"identity": identity, "curve": asdict(curve)}))
    pending.replace(path)
    return curve


def bd_rates(test: tune.Curve, anchor: tune.Curve) -> dict[str, float | None]:
    """BD-rate % per metric, None when either curve or the overlap is too small."""
    result: dict[str, float | None] = {}
    for metric in METRICS:
        a, t = getattr(anchor, metric), getattr(test, metric)
        if len(a) < MIN_POINTS or len(t) < MIN_POINTS:
            result[metric] = None
            continue
        bd = bd_rate(anchor.kbps, a, test.kbps, t)
        result[metric] = bd.bd_rate_percent if bd.reliable else None
    return result


def select_clips(spec: str) -> list[tune.ClipRef]:
    if spec == "train":
        return tune.proxy_clips()
    if spec == "val":
        return [c for c in tune.load_clips("val") if not c.clean_reference]
    available = {c.name: c for split in ("train", "val") for c in tune.load_clips(split)}
    names = spec.split(",")
    missing = [n for n in names if n not in available]
    if missing:
        raise SystemExit(f"unknown TRAIN/VAL clips: {', '.join(missing)}")
    return [available[n] for n in names]


def parse_params(pairs: list[str]) -> dict[str, float]:
    overrides = {}
    for pair in pairs:
        name, _, value = pair.partition("=")
        if not value:
            raise SystemExit(f"--param needs name=value, got {pair!r}")
        overrides[name] = float(value)
    return overrides


def screen(args: argparse.Namespace) -> dict:
    codec = Codec(args.codec)
    binary = Path(args.binary).resolve()
    anchor_binary = Path(args.anchor_binary).resolve() if args.anchor_binary else binary
    candidate, anchor = parse_params(args.param), parse_params(args.anchor_param)
    if (binary, candidate) == (anchor_binary, anchor):
        raise SystemExit("candidate and anchor are identical")
    clips = select_clips(args.clips)
    qps = tuple(int(q) for q in args.qps.split(",")) if args.qps else DEFAULT_QPS[codec]
    gate = GatePolicy(args.gate)

    def frames_of(clip: tune.ClipRef) -> int:
        return clip.frames if args.frames == "full" else min(clip.frames, int(args.frames))

    jobs = [(side, b, o, c) for c in clips
            for side, b, o in (("anchor", anchor_binary, anchor), ("test", binary, candidate))]
    with ThreadPoolExecutor(min(args.workers, MAX_WORKERS)) as pool:
        curves = list(pool.map(lambda j: cached_curve(j[1], codec, j[2], j[3], frames_of(j[3]),
                                                      qps, gate), jobs))
    by_clip: dict[str, dict] = {}
    for (side, _, _, clip), curve in zip(jobs, curves):
        by_clip.setdefault(clip.name, {"class": clip.content_class})[side] = curve
    rows = {name: {"class": entry["class"], **bd_rates(entry["test"], entry["anchor"]),
                   "gate_levels": sorted(set(entry["test"].gate_levels))}
            for name, entry in by_clip.items()}
    summary = {}
    for metric in METRICS:
        values = [r[metric] for r in rows.values() if r[metric] is not None]
        classes: dict[str, list[float]] = {}
        for r in rows.values():
            if r[metric] is not None:
                classes.setdefault(r["class"], []).append(r[metric])
        summary[metric] = {"mean": sum(values) / len(values) if values else None,
                           "classes": {k: sum(v) / len(v) for k, v in sorted(classes.items())},
                           "clips_scored": len(values), "clips": len(rows)}
    return {"codec": codec.value, "binary": str(binary), "params": candidate,
            "anchor_binary": str(anchor_binary), "anchor_params": anchor,
            "clips": args.clips, "frames": args.frames, "quantizers": list(qps),
            "gate": gate.value, "per_clip": rows, "summary": summary}


def format_result(result: dict) -> str:
    fmt = lambda v: "   n/a" if v is None else f"{v:+6.2f}%"
    lines = [f"{'clip':28s} {'class':10s} {'PSNR-YUV':>8s} {'VMAFv1n':>8s}"]
    for name, row in sorted(result["per_clip"].items(), key=lambda kv: (kv[1]["class"], kv[0])):
        lines.append(f"{name:28s} {row['class']:10s} {fmt(row['psnr']):>8s} {fmt(row['vmaf_v1']):>8s}")
    for metric, label in (("psnr", "PSNR-YUV"), ("vmaf_v1", "VMAF v1 native")):
        s = result["summary"][metric]
        classes = ", ".join(f"{k} {fmt(v)}" for k, v in s["classes"].items())
        lines.append(f"{label}: mean {fmt(s['mean'])} over {s['clips_scored']}/{s['clips']} "
                     f"clips; {classes}")
    lines.append(f"gate: {result['gate']} (screen numbers are not for reporting)")
    return "\n".join(lines)


def main() -> None:
    p = argparse.ArgumentParser(prog="python3 -m nceval.screen", description=__doc__,
                                formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--codec", required=True, choices=[c.value for c in Codec])
    p.add_argument("--binary", required=True, help="candidate nanocodec binary")
    p.add_argument("--param", action="append", default=[], help="candidate name=value")
    p.add_argument("--anchor-binary", help="anchor binary (default: the candidate binary)")
    p.add_argument("--anchor-param", action="append", default=[], help="anchor name=value")
    p.add_argument("--clips", default="train",
                   help="train (class-balanced proxy), val, or comma-separated TRAIN/VAL names")
    p.add_argument("--frames", default=str(tune.PROXY_FRAMES), help="frames per clip, or 'full'")
    p.add_argument("--qps", help="comma-separated fixed quantizer grid (default per codec)")
    p.add_argument("--gate", choices=[g.value for g in GatePolicy], default=GatePolicy.SAMPLE.value)
    p.add_argument("--workers", type=int, default=MAX_WORKERS)
    p.add_argument("--json", help="also write the result here")
    args = p.parse_args()
    result = screen(args)
    print(format_result(result))
    if args.json:
        Path(args.json).write_text(json.dumps(result, indent=2) + "\n")


if __name__ == "__main__":
    main()

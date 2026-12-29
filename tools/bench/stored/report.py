#!/usr/bin/env python3
"""Tables of a stored-video run (run.py): `report.py results.json`.

Bits at equal PSNR-YUV (BD-rate, the mean over clips with its standard error), CPU time
relative to the anchor, and how the rate-controlled arms keep their ceiling.
"""

from __future__ import annotations

import json
import math
import statistics
import sys
from collections import defaultdict
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[3] / "eval"))
from nceval.bdrate import bd_rate  # noqa: E402
from run import ANCHOR_LAYOUTS, ANCHOR_RATE_LAYOUTS, ANCHOR_RUNGS, FOCUS, FPS, KEY_SECONDS, RUNGS, anchor_name, window_kbps  # noqa: E402

ARM_FIELDS = ("codec", "preset", "delay", "key", "size", "mode")


def bd(anchor: list[dict], test: list[dict]) -> float | None:
    curves = [([r["kbps"] for r in rows], [r["psnr"] for r in rows]) for rows in (anchor, test)]
    return bd_rate(*curves[0], *curves[1]).bd_rate_percent


def compare(curves: dict, anchor: tuple, test: tuple, clips: list[dict]) -> str:
    """Mean BD-rate (standard error), its worst clip, by class, and CPU."""
    values = {c["name"]: bd(curves[anchor][c["name"]], curves[test][c["name"]]) for c in clips}
    have = [v for v in values.values() if v is not None]
    if len(have) < 2:
        return "no overlap"
    classes = defaultdict(list)
    for clip in clips:
        if values[clip["name"]] is not None:
            classes[clip["content_class"]].append(values[clip["name"]])
    cpu = [math.log(t["cpu_ms"] / a["cpu_ms"]) for c in clips
           for a, t in zip(curves[anchor][c["name"]], curves[test][c["name"]])]
    parts = " ".join(f"{k} {statistics.mean(v):+.1f}" for k, v in classes.items())
    return (f"{statistics.mean(have):+6.1f} % (se {statistics.stdev(have) / math.sqrt(len(have)):.1f}, "
            f"worst {max(have):+.1f}, n {len(have)})  {parts}  cpu x{math.exp(statistics.mean(cpu)):.2f}")


def pictures_decoded(curves: dict, arm: tuple, clips: list[dict]) -> str:
    """Pictures decoded to show one at any moment: the mean, by class, and the most."""
    classes = defaultdict(list)
    for clip in clips:
        classes[clip["content_class"]] += [n for r in curves[arm][clip["name"]] for n in r["decoded"]]
    every = [n for needed in classes.values() for n in needed]
    parts = ", ".join(f"{statistics.mean(needed):.1f}" for needed in classes.values())
    return f"decoded {statistics.mean(every):4.1f} ({parts}), most {max(every):3}"


def report_anchors(clips: list[dict], curves: dict) -> None:
    """The `--anchors` arms against a key every KEY_SECONDS."""
    for codec, preset in ANCHOR_RUNGS:
        base = (codec, preset, 0, KEY_SECONDS, "full", "qp")
        print(f"{codec} {preset}, against a key every {KEY_SECONDS} s")
        for key, *anchor in ANCHOR_LAYOUTS:
            arm = (codec, preset, 0, key, "full", anchor_name(*anchor) or "qp")
            print(f"  key {key:2} s, {anchor_name(*anchor):15} {pictures_decoded(curves, arm, clips)}  "
                  f"{compare(curves, base, arm, clips)}")
    for codec, preset in FOCUS:
        for mode in ("cbr30s", "quality"):
            base = (codec, preset, 0, KEY_SECONDS, "full", mode)
            for key, *anchor in ANCHOR_RATE_LAYOUTS[1:]:
                arm = (codec, preset, 0, key, "full", f"{mode}-{anchor_name(*anchor)}".rstrip("-"))
                print(f"{codec} {preset} {mode}, key {key} s, {anchor_name(*anchor)}, against a key every {KEY_SECONDS} s: "
                      f"{pictures_decoded(curves, arm, clips)} "
                      f"{compare(curves, base, arm, clips)}")


def main() -> None:
    data = json.loads(Path(sys.argv[1]).read_text())
    clips, curves = data["clips"], defaultdict(lambda: defaultdict(list))
    for record in data["records"]:
        curves[tuple(record[f] for f in ARM_FIELDS)][record["clip"]].append(record)
    if any(record["mode"].startswith("anchor") for record in data["records"]):
        report_anchors(clips, curves)
        return
    anchor = ("h264", "veryfast", 0, KEY_SECONDS, "full", "qp")
    print("Codec, preset and delay against", anchor)
    for codec, preset in RUNGS:
        for delay in (0, 1):
            arm = (codec, preset, delay, KEY_SECONDS, "full", "qp")
            print(f"  {codec:5}{preset:9} delay {delay}  {compare(curves, anchor, arm, clips)}")
    print("One frame of delay, against none")
    for codec, preset in RUNGS:
        plain, delayed = ((codec, preset, d, KEY_SECONDS, "full", "qp") for d in (0, 1))
        print(f"  {codec:5}{preset:9} {compare(curves, plain, delayed, clips)}")
    for codec, preset in FOCUS:
        base = (codec, preset, 0, KEY_SECONDS, "full", "qp")
        print(f"Key spacing, {codec} {preset}, against {KEY_SECONDS} s")
        for key in (1, 2, 16):
            print(f"  {key:2} s  {compare(curves, base, (codec, preset, 0, key, 'full', 'qp'), clips)}")
        print(f"Rate modes, {codec} {preset}, against the fixed quantizer")
        for mode in sorted({arm[5] for arm in curves} - {"qp"}):
            arm = base[:5] + (mode,)
            print(f"  {mode:12} {compare(curves, base, arm, clips)}")
            rows = [r for c in clips for r in curves[arm][c["name"]]]
            over = [max(window_kbps(r["bytes"], r["buffer_ms"] // 1000)) / r["kbps_target"] for r in rows]
            print(f"  {'':12} rate/target {statistics.mean(r['kbps'] / r['kbps_target'] for r in rows):.2f}, "
                  f"worst buffer-long window/target: mean {statistics.mean(over):.2f}, max {max(over):.2f}, "
                  f"over 1.0 in {sum(o > 1 for o in over)}/{len(over)}")
    print("Mean rate, PSNR, ms and MB for each encode")
    for arm, by_clip in curves.items():
        rows = [r for rs in by_clip.values() for r in rs]
        mean = {k: statistics.mean(r[k] for r in rows) for k in ("kbps", "psnr", "cpu_ms")}
        print(f"  {' '.join(map(str, arm)):44} {mean['kbps']:7.0f} kbit/s {mean['psnr']:5.2f} dB "
              f"{mean['cpu_ms']:6.2f} ms/picture ({FPS} pictures/s)")


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
"""Benchmark job plan: every encode's command, built from the fairness record only.

    python3 tools/bench/plan.py --clips CLIPS.json --out JOBS.json [--families a,b|all]
        [--mode cbr|qp] [--rungs 150,300,...] [--frames 150] [--keyint 300]

The first piece of BP-3's `tools/bench` (docs/benchmark-procedure.md section 13): it turns a clip
list and a family list into one job per encode, each command taken from
`nceval.fairness.command` (docs/benchmark-fairness.toml) and nothing else, so a run cannot use a
command the record does not hold.

CLIPS.json: [{"name", "width", "height", "fps": "num/den", "source_kbps" (optional), "class"}].
A CBR rung is named by its 720p30 rate; the clip's target is rung x (pixels / 1280x720)^0.75 x
(fps / 30)^0.5 (BP-3 section 4). A rung above half the clip's source bitrate is not planned. Fixed QP plans one base
quantizer per encoder scale (`QP_BY_SCALE`).

Each job: id, family, variant ("record"), input, w, h, fps, frames, kbps, rung, class, codec,
container, decoder, argv (placeholders {BIN} {CFG} {INPUT} {OUTPUT} for the box).
"""

from __future__ import annotations

import argparse
import fnmatch
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "eval"))
from nceval import fairness  # noqa: E402

#: BP-3 ladder (owner, 2026-11-23, final): 300/500/800/1200 kbps at 720p30, the only ladder, scaled
#: per clip SUB-LINEARLY, fixed in
#: advance: target = rung x (pixels / 1280x720)^0.75 x (fps / 30)^0.5. The owner's real-time
#: judgement: the bits needed grow less than proportionally with resolution and frame rate.
HEADLINE_720P30 = (300, 500, 800, 1200)
PIXEL_EXPONENT, FPS_EXPONENT = 0.75, 0.5
LADDER_720P30 = HEADLINE_720P30
REPO = Path(__file__).resolve().parents[2]
#: Clips that left a sealed set because they were seen (docs/results/sealed-log.md).
SEALED_EXCLUSIONS = REPO / "eval" / "clipset" / "sealed_exclusions.json"
SOURCE_RATE_SHARE = 0.5
#: (codec, container) per tool; ours takes the codec from the family name.
TOOL_STREAM = {"x264": ("h264", "annexb264"), "openh264-harness": ("h264", "annexb264"),
               "x265": ("hevc", "annexb265"), "kvazaar": ("hevc", "annexb265"),
               "vvencFFapp": ("vvc", "annexb266"), "SvtAv1EncApp": ("av1", "ivf"),
               "aomenc": ("av1", "ivf"), "vpxenc": ("vp9", "ivf")}
OURS_CONTAINER = {"h264": "annexb264", "hevc": "annexb265", "vvc": "annexb266", "av1": "ivf",
                  "vp9": "ivf", "av2": "ivf"}
#: One base quantizer per scale for a fixed-QP probe: H.264/HEVC/VVC QP, AV1/VP9/AV2 qindex
#: (ours), and the 0-63 quantizer of SVT-AV1, libaom and libvpx.
QP_BY_SCALE = {"qp": 32, "qindex": 128, "q63": 40}


#: A rate within this of N*1000/1001 is that NTSC rate, for every encoder alike: VVenC refuses a
#: non-standard rate such as 2997/100 ("Detected non-standard Frame Rate", tested 2026-11-23),
#: and the clip sets store NTSC rates rounded (29.97).
NTSC_TOLERANCE = 0.005


def frame_rate(fps: str | float) -> tuple[int, int]:
    """A clip's rate as a fraction: "num/den" from a manifest, or a clip set's float rate
    (an NTSC rate within NTSC_TOLERANCE becomes N*1000/1001)."""
    if "/" in str(fps):
        num, den = map(int, str(fps).split("/"))
    else:
        num, den = round(float(fps) * 1000), 1000
    rate = num / den
    ntsc = round(rate * 1001 / 1000) * 1000
    if ntsc and abs(rate - ntsc / 1001) < NTSC_TOLERANCE and den != 1:
        return ntsc, 1001
    if rate == round(rate):
        return round(rate), 1
    return num, den


def qp_for(tool: str, codec: str) -> int:
    if tool in ("SvtAv1EncApp", "aomenc", "vpxenc"):
        return QP_BY_SCALE["q63"]
    if tool == "nanocodec" and codec in ("av1", "vp9", "av2"):
        return QP_BY_SCALE["qindex"]
    return QP_BY_SCALE["qp"]


def scaled_kbps(rung: int, clip: dict) -> int:
    """The clip's target for a 720p30-named rung (PIXEL_EXPONENT, FPS_EXPONENT)."""
    num, den = frame_rate(clip["fps"])
    pixels = clip["width"] * clip["height"] / (1280 * 720)
    return max(1, round(rung * pixels ** PIXEL_EXPONENT * (num / den / 30) ** FPS_EXPONENT))


def stream_kind(family: str, tool: str) -> tuple[str, str]:
    if tool == "nanocodec":
        codec = family.removeprefix("nanocodec-").split("@")[0]
        return codec, OURS_CONTAINER[codec]
    return TOOL_STREAM[tool]


def plan(clips: list[dict], families: list[str], mode: str, rungs: list[int], frames: int,
         keyint: int) -> list[dict]:
    record = fairness.load()
    known = fairness.families()
    jobs = []
    for clip in clips:
        num, den = frame_rate(clip["fps"])
        targets = [(r, scaled_kbps(r, clip)) for r in rungs] if mode == "cbr" else [(0, 0)]
        if mode == "cbr" and clip.get("source_kbps"):
            targets = [(r, k) for r, k in targets if k <= SOURCE_RATE_SHARE * clip["source_kbps"]]
        for family in families:
            tool, _ = known[family]
            codec, container = stream_kind(family, tool)
            for rung, kbps in targets:
                values = {"BIN": "{BIN}", "CFG": "{CFG}", "INPUT": "{INPUT}", "OUTPUT": "{OUTPUT}",
                          "W": clip["width"], "H": clip["height"], "FPS_NUM": num, "FPS_DEN": den,
                          "N": frames, "KEYINT": keyint}
                values.update({"KBPS": kbps} if mode == "cbr" else {"QP": qp_for(tool, codec)})
                jobs.append({"id": f"{family}|{clip['name']}|{rung if mode == 'cbr' else 'qp'}",
                             "family": family, "variant": "record", "input": clip["name"],
                             "w": clip["width"], "h": clip["height"], "fps": f"{num}/{den}",
                             "frames": frames, "kbps": kbps, "rung": rung,
                             "class": clip.get("class", ""), "codec": codec, "container": container,
                             "decoder": "ours" if tool == "nanocodec" else "ffmpeg", "mode": mode,
                             "argv": fairness.command(family, mode, values, record)})
    return jobs


def select(patterns: str) -> list[str]:
    names = sorted(fairness.families())
    if patterns == "all":
        return names
    chosen = [n for p in patterns.split(",") for n in names if fnmatch.fnmatchcase(n, p)]
    if not chosen:
        raise SystemExit(f"no family matches {patterns}")
    return list(dict.fromkeys(chosen))


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--clips", required=True, type=Path)
    ap.add_argument("--out", required=True, type=Path)
    ap.add_argument("--families", default="all")
    ap.add_argument("--mode", choices=("cbr", "qp"), default="cbr")
    ap.add_argument("--rungs", default=",".join(map(str, LADDER_720P30)))
    ap.add_argument("--frames", type=int, default=150)
    ap.add_argument("--keyint", type=int, default=300)
    ap.add_argument("--sealed", action="store_true",
                    help="a sealed (publishable) run: refuse any clip in sealed_exclusions.json")
    a = ap.parse_args()
    data = json.loads(a.clips.read_text())
    clips = data["clips"] if isinstance(data, dict) else data  # a clip set file or a plain list
    if a.sealed:
        seen = {e["name"] for e in json.loads(SEALED_EXCLUSIONS.read_text())["clips"]}
        bad = sorted(seen & {c["name"] for c in clips})
        if bad:
            raise SystemExit(f"refused: {len(bad)} clips were seen before sealing, e.g. {bad[0]}")
    jobs = plan(clips, select(a.families), a.mode,
                [int(r) for r in a.rungs.split(",")], a.frames, a.keyint)
    a.out.write_text(json.dumps(jobs, indent=0) + "\n")
    print(f"{len(jobs)} jobs -> {a.out}")


if __name__ == "__main__":
    main()

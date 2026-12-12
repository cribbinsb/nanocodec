#!/usr/bin/env python3
"""The README's chart and headline figures, from the benchmark's results.

    PYTHONPATH=eval python3 tools/bench/readme_chart.py --reports /abs/reports/dir \\
        --out docs/images/bd-vs-speed-bp4.svg
    PYTHONPATH=eval python3 tools/bench/readme_chart.py --readme          # rewrite README's figures
    PYTHONPATH=eval python3 tools/bench/readme_chart.py --check-readme    # exit 1 if they differ

The README's headline and "Where we're behind" paragraphs sit between markers
(`<!-- readme_chart.py NAME -->` ... `<!-- /readme_chart.py -->`) and are written from the
results site's data (web/results/data/bp3.json, tools/bench/preview.py): every figure in them
is computed here, none typed by hand; eval/tests/test_readme_figures.py fails when the README
and the data disagree.

Reads the report stage's JSON (tools/bench/report.py, docs/benchmark-procedure.md sections
8-9), `<dataset>-<machine>.json` of one timing machine (Arm, Graviton 4, by default: one panel reads
at README width, two did not), and draws each family's BD-J on the report's headline set (the
common set) against its loaded speed (megapixels per CPU-second), with our Pareto front and the
references' own. The +drop rows (frames
dropped, their own clip sets) and the metric-tuned variants are left out, as on the results
site's default view. Nothing is measured or averaged here: every figure is the report's own.
"""

from __future__ import annotations

import argparse
import json
import re
import sys
import textwrap
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from nceval.chart_svg import ChartPoint, RateCounts, SpeedPlatform, fronts, svg_chart  # noqa: E402
from preview import describe  # noqa: E402  (the results site's family labels)

#: The timing machines as the reports name them: the chart title's machine and its axis.
MACHINES = {
    "c8i": SpeedPlatform("", "", "encode speed, megapixels per CPU-second, half load (log scale; faster →)",
                         "AWS c8i.metal-48xl (Intel Granite Rapids), half load", unit="Mpx/CPU-s"),
    "c8g": SpeedPlatform("", "", "encode speed, megapixels per CPU-second, half load (log scale; faster →)",
                         "AWS c8g.metal-24xl (Graviton 4), half load", unit="Mpx/CPU-s"),
}
HEADING = "Bitrate vs encode speed"
ZERO_LINE = "x264 medium (tune psnr)"
NOTE = "Same clips for every point (the common set). Speed: timed with half the machine's cores busy."


def points(report: Path, machine: str) -> list[ChartPoint]:
    """The report's charted families on its headline set, as chart points (speed in the
    chart's fps slot: the axis is megapixels per CPU-second)."""
    series = json.loads(report.read_text())["series"][machine]
    out = []
    for family, row in series["families"].items():
        about = describe(family)
        j = (row.get("bd") or {}).get("j") or {}
        if about["drop"] or about["tune"] or j.get("mean") is None \
                or not row.get("speed_mpix_per_cpu_s"):
            continue
        label = about["label"].removeprefix("nanocodec ") if about["ours"] else about["label"]
        out.append(ChartPoint(
            family=family, label=label, ours=about["ours"], bd_j=j["mean"],
            bd_psnr=((row["bd"].get("psnr_yuv") or {}).get("mean")),
            bd_vmaf=((row["bd"].get("vmaf_v1") or {}).get("mean")), iqr=None,
            scored=row.get("clips", 0), clips=row.get("clips", 0), missing_classes=(),
            rate=RateCounts(), refused=0, fps=row["speed_mpix_per_cpu_s"]))
    return out


REPO = Path(__file__).resolve().parents[2]
README = REPO / "README.md"
SITE_DATA = REPO / "web" / "results" / "data" / "bp3.json"
#: The README's machine and datasets: the held-out set, and VC-1K beside it.
README_MACHINE = "c8g"
HELD_OUT, VC1K = "ours", "vc1k"
#: Our medium presets the headline quotes, and the formats' own references beside them.
HEADLINE_CODECS = ("vvc", "av2", "av1", "hevc")
OWN_REFERENCES = {"hevc": "x265-medium", "av1": "svtav1-m10", "vp9": "libvpx-vp9-cpu7"}
#: The fastest settings of the projects the README names as faster than our medium presets.
FASTEST = {"SVT-AV1": "svtav1-m13", "libvpx": "libvpx-vp9-cpu9", "openh264": "openh264-baseline"}
ZERO = "x264-medium~psnr"
#: The first thing to know about every figure here (owner, 2026-12-12): ours is tuned on the
#: metrics the benchmark scores, the references for viewers, and nobody has compared the pictures.
MEASURED_NOT_VIEWED = (
    "**What these numbers are:** nanocodec was developed and tuned by machine against measured, "
    "objective quality (PSNR-YUV, VMAF and MS-SSIM, the metrics scored here), while x264, x265, "
    "SVT-AV1 and the other established encoders were tuned over many years for how the picture "
    "looks to people. No viewing test has been run: the figures say fewer bits for the same "
    "measured quality, not a better-looking picture.")
#: A BD-rate this close to 0 reads as "about the same bits".
SAME_BITS = 0.5
WRAP = 110
MARKER = re.compile(r"(<!-- readme_chart\.py (\w+) -->\n)(.*?)(<!-- /readme_chart\.py -->)", re.S)


def medium(codec: str) -> str:
    return f"nanocodec-{codec}@medium"


def bits(bd: float) -> str:
    """A BD-rate against x264 in words."""
    if abs(bd) < SAME_BITS:
        return "about the same bits as x264"
    return f"{abs(bd):.0f} % {'fewer' if bd < 0 else 'more'} bits than x264"


def view_values(data: dict, dataset: str) -> tuple[dict, int]:
    view = next(v for v in data["views"] if v["dataset"] == dataset and v["machine"] == README_MACHINE)
    return view["values"], view["common_clips"]


def wrapped(text: str, bullet: bool) -> str:
    lines = textwrap.wrap(text, WRAP, initial_indent="- " if bullet else "",
                          subsequent_indent="  " if bullet else "", break_on_hyphens=False)
    return "\n".join(lines) + "\n"


def headline_blocks(data: dict) -> dict[str, str]:
    """The README's generated paragraphs, by marker name."""
    from nceval.rate_ladder import LADDER_720P30_KBPS
    held, clips = view_values(data, HELD_OUT)
    calls, call_clips = view_values(data, VC1K)
    j = lambda values, family: values[family]["bd"]["j"]["mean"]  # noqa: E731
    speed = lambda family: held[family]["speed"]  # noqa: E731
    ours = [j(held, medium(c)) for c in HEADLINE_CODECS]
    ratios = [speed(medium(c)) / speed(ZERO) for c in HEADLINE_CODECS]
    mean = -sum(ours) / len(ours)
    share = "a third" if 28 <= mean <= 38 else f"{mean:.0f} %"
    rel = lambda ref, codec: speed(ref) / speed(medium(codec))  # noqa: E731
    x265, svt, vpx = (OWN_REFERENCES[c] for c in ("hevc", "av1", "vp9"))
    headline = (
        f"**About {share} fewer bits than x264 in live, low-delay encoding.** In single-thread, "
        f"low-delay CBR (1 s buffer, {min(LADDER_720P30_KBPS)}–{max(LADDER_720P30_KBPS)} kbps at "
        f"720p30, scaled per clip) on our {clips} held-out camera clips (audited once, never tuned "
        f"on), our VVC, AV2, AV1 and HEVC `medium` presets need {-max(ours):.0f}–{-min(ours):.0f} % "
        f"fewer bits than x264 `medium` (tuned for PSNR) for the same quality (BD-rate on PSNR-YUV, "
        f"VMAF and MS-SSIM), at {min(ratios):.1f}–{max(ratios):.1f}× its speed on Graviton 4. "
        f"Against each format's own encoders in the same setting: x265 `medium` needs "
        f"{bits(j(held, x265))}, at {rel(x265, 'hevc'):.2f}× our HEVC's speed; SVT-AV1 M10 "
        f"{bits(j(held, svt))}, at {rel(svt, 'av1'):.2f}× our AV1's speed; libvpx VP9 rt 7 "
        f"{bits(j(held, vpx))}, at {rel(vpx, 'vp9'):.2f}× our VP9's speed (our VP9: "
        f"{bits(j(held, medium('vp9')))}). ([All results](https://cribbinsb.github.io/nanocodec/results/))")
    others = [j(calls, medium(c)) for c in ("vvc", "av2", "av1", "hevc", "vp9")]
    edge = (f"; x265 `medium` edges our HEVC `medium` there, {j(calls, x265):.1f} % against "
            f"{j(calls, medium('hevc')):.1f} %" if j(calls, x265) < j(calls, medium("hevc")) else "")
    fastest_ours = max(speed(medium(c)) for c in ("h264", "hevc", "vvc", "av1", "vp9", "av2"))
    faster = [name for name, family in FASTEST.items() if speed(family) > fastest_ours]
    behind = (
        f"{MEASURED_NOT_VIEWED} **Where we're behind:** our H.264 is close to x264 rather than ahead of it: "
        f"{bits(j(held, medium('h264')))} on the held-out clips, {bits(j(calls, medium('h264')))} "
        f"on the {call_clips} VC-1K phone-call clips (our other formats save "
        f"{-max(others):.0f}–{-min(others):.0f} % there too{edge}). "
        + (f"The fastest settings of {', '.join(faster[:-1])} and {faster[-1]} run faster than "
           "any of our `medium` presets. " if len(faster) > 1 else
           f"The fastest setting of {faster[0]} runs faster than any of our `medium` presets. "
           if faster else "")
        + "These are our own measurements, not an independent benchmark.")
    return {"headline": wrapped(headline, bullet=True), "behind": wrapped(behind, bullet=False)}


def readme_with(text: str, blocks: dict[str, str]) -> str:
    """`text` with every marked block replaced by its generated paragraph."""
    found = {m[2] for m in MARKER.finditer(text)}
    if found != set(blocks):
        raise SystemExit(f"README markers {sorted(found)}, expected {sorted(blocks)}")
    return MARKER.sub(lambda m: m[1] + blocks[m[2]] + m[4], text)


def main(argv: list[str] | None = None) -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--readme", action="store_true",
                        help="rewrite the README's generated paragraphs from the site data")
    parser.add_argument("--check-readme", action="store_true",
                        help="exit 1 if the README's generated paragraphs differ from the data")
    parser.add_argument("--reports", type=Path,
                        help="directory with <dataset>-<machine>.json report files")
    parser.add_argument("--dataset", default="ours", help="report dataset (default: ours)")
    parser.add_argument("--machine", default="c8g", choices=MACHINES)
    parser.add_argument("--out", type=Path, help="SVG file to write")
    parser.add_argument("--subtitle", default="held-out camera clips, common set; CBR, "
                        "benchmark procedure BP-4")
    args = parser.parse_args(argv)
    if args.readme or args.check_readme:
        current = README.read_text()
        expected = readme_with(current, headline_blocks(json.loads(SITE_DATA.read_text())))
        if args.check_readme:
            if current != expected:
                sys.exit("README.md's generated figures differ from web/results/data/bp3.json: "
                         "run tools/bench/readme_chart.py --readme")
            return
        README.write_text(expected)
        print(f"wrote {README}")
        return
    if not (args.reports and args.out):
        parser.error("the chart needs --reports and --out")
    chart = points(args.reports / f"{args.dataset}-{args.machine}.json", args.machine)
    args.out.write_text(svg_chart(chart, fronts(chart), args.subtitle, MACHINES[args.machine],
                                  heading=HEADING, note=NOTE, anchor_label=ZERO_LINE))
    print(f"wrote {args.out}")


if __name__ == "__main__":
    main(sys.argv[1:])

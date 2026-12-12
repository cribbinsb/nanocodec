#!/usr/bin/env python3
"""The README's chart and headline figures, from the benchmark's results.

    PYTHONPATH=eval python3 tools/bench/readme_chart.py --reports /abs/reports/dir \\
        --out docs/images/bd-vs-speed-bp4.svg
    PYTHONPATH=eval python3 tools/bench/readme_chart.py --readme          # rewrite README's figures
    PYTHONPATH=eval python3 tools/bench/readme_chart.py --check-readme    # exit 1 if they differ

The README's benchmark conditions and observations sit between markers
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
README_MACHINE = "c8g"
MARKER = re.compile(r"(<!-- readme_chart\.py (\w+) -->\n)(.*?)(<!-- /readme_chart\.py -->)", re.S)


def headline_blocks(data: dict) -> dict[str, str]:
    """Use family counts because common_clips counts windows, including two for some clips."""
    from nceval.rate_ladder import LADDER_720P30_KBPS

    def view(dataset: str) -> dict:
        return next(v for v in data["views"]
                    if v["dataset"] == dataset and v["machine"] == README_MACHINE)

    held = view("ours")
    build = held["build"]["nanocodec"]
    rates = LADDER_720P30_KBPS
    headline = (
        f"We tested one thread, no B-frames or lookahead, and constant bitrate with a one-second buffer.\n"
        f"Rates ranged from {min(rates)} to {max(rates)} kbps at 720p30, scaled for each clip.\n"
        f"The chart shows {build['version']} on AWS Graviton 4 across "
        f"{held['values']['nanocodec-h264@medium']['clips']} held-out camera clips.\n")

    def h264(dataset: str) -> str:
        row = view(dataset)["values"]["nanocodec-h264@medium"]
        rate = row["bd"]["j"]["mean"]
        delta = "about the same number of" if abs(rate) < 0.05 else (
            f"{abs(rate):.1f}% {'fewer' if rate < 0 else 'more'}")
        return f"{delta} bits on {row['clips']}"

    def speed(codec: str, reference: str) -> str:
        rows = held["values"]
        ratio = rows[f"nanocodec-{codec}@medium"]["speed"] / rows[reference]["speed"]
        return f"{ratio:.2f}×"

    behind = (
        f"- **H.264 varies by dataset.** At equivalent measured quality, our `medium` preset used\n"
        f"  {h264('ours')} camera clips, {h264('vc1k')} VC-1K video calls and\n"
        f"  {h264('aomctc')} AOM-CTC clips compared with x264 `medium`.\n"
        f"- **Speed varies by format.** On the camera clips, our HEVC `medium` ran at\n"
        f"  {speed('hevc', 'x265-medium')} the speed of x265 `medium`. Our AV1 `medium` ran at\n"
        f"  {speed('av1', 'svtav1-m10')} the speed of SVT-AV1 M10 and our VP9 `medium` at\n"
        f"  {speed('vp9', 'libvpx-vp9-cpu7')} the speed of libvpx VP9 realtime 7.\n")
    return {"headline": headline, "behind": behind}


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

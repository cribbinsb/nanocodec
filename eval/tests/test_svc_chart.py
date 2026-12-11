"""The SVC chart: libaom's temporal-unit framing, the reference encoders' commands, and its BDs
(the benchmark's)."""

from __future__ import annotations

import json
import math
import shutil
import subprocess
from pathlib import Path

import pytest

from nceval import bdj, svc_chart, svcbase
from nceval.clips import Clip


def test_merge_temporal_units_joins_layers_of_one_pts(tmp_path: Path):
    path = tmp_path / "s.ivf"
    header = b"DKIF" + bytes(28)
    frames = [(0, b"a"), (0, b"bb"), (1, b"c"), (1, b"dd"), (2, b"e")]
    svcbase.write_ivf(path, header, frames)
    svc_chart.merge_temporal_units(path)
    assert svcbase.ivf_frames(path.read_bytes()) == [(0, b"abb"), (1, b"cdd"), (2, b"e")]
    assert int.from_bytes(path.read_bytes()[24:28], "little") == 3


def test_aom_l2t3_layer_rates_end_at_each_layer_target(tmp_path: Path):
    clip = Clip(name="c", yuv=tmp_path / "c.yuv", width=1280, height=720, fps=30.0, frames=150,
                source_kbps=10000, content_class="pan", split="val")
    bench = svc_chart.SvcBench.__new__(svc_chart.SvcBench)
    bench.paths, bench.frames, bench.intra = None, 150, 300
    bench.aom_tool = lambda: Path("svc_encoder_rtc")
    l2t3 = next(p for p in svc_chart.POINTS if p.kind == "aom" and p.temporal_layers == 3)
    cmd = bench.aom_command(l2t3, clip, 600, tmp_path / "o.ivf")
    rates = [int(r) for r in cmd[cmd.index("-bl") + 1].split(",")]
    base, full = svcbase.split_rate(600)
    assert rates[2] == base and rates[5] == full
    assert cmd[cmd.index("-b") + 1] == "600" and cmd[-1] == "-"
    assert f"--max-q={svc_chart.AOM_MAX_Q}" in cmd and "--test-decode=0" in cmd


def test_vpx_l2t1_command_splits_the_rate_by_spatial_layer(tmp_path: Path):
    clip = Clip(name="c", yuv=tmp_path / "c.yuv", width=1280, height=720, fps=29.97, frames=150,
                source_kbps=10000, content_class="pan", split="val")
    bench = svc_chart.SvcBench.__new__(svc_chart.SvcBench)
    bench.paths, bench.frames, bench.intra = None, 150, 300
    bench.vpx_tool = lambda: Path("vp9_spatial_svc_encoder")
    point = next(p for p in svc_chart.POINTS if p.kind == "vpx")
    cmd = bench.vpx_command(point, clip, 600, tmp_path / "o.ivf")
    base, full = svcbase.split_rate(600)
    assert cmd[cmd.index("-bl") + 1] == f"{base},{full}" and cmd[cmd.index("-b") + 1] == "600"
    assert cmd[cmd.index("-t") + 1] == "1000/29970" and cmd[cmd.index("-f") + 1] == "150"
    assert cmd[-1] == str(clip.yuv) and f"--max-q={svc_chart.VPX_MAX_Q},{svc_chart.VPX_MAX_Q}" in cmd


def test_aom_l3t3_command_codes_three_layers_at_the_three_layer_shares(tmp_path: Path):
    clip = Clip(name="c", yuv=tmp_path / "c.yuv", width=1280, height=720, fps=30.0, frames=150,
                source_kbps=10000, content_class="pan", split="val")
    bench = svc_chart.SvcBench.__new__(svc_chart.SvcBench)
    bench.paths, bench.frames, bench.intra = None, 150, 300
    bench.aom_tool = lambda: Path("svc_encoder_rtc")
    l3t3 = next(p for p in svc_chart.POINTS
                if p.kind == "aom" and p.layers == 3 and p.temporal_layers == 3)
    cmd = bench.aom_command(l3t3, clip, 600, tmp_path / "o.ivf")
    rates = [int(r) for r in cmd[cmd.index("-bl") + 1].split(",")]
    assert len(rates) == 9 and rates[2::3] == list(svcbase.split_rate3(600))
    assert cmd[cmd.index("-sl") + 1] == "3" and cmd[cmd.index("-lm") + 1] == "9"


def test_layer_rates_follow_the_point_layer_count(tmp_path: Path):
    two = next(p for p in svc_chart.POINTS if p.kind == "simulcast" and p.layers == 2)
    three = next(p for p in svc_chart.POINTS if p.kind == "simulcast" and p.layers == 3)
    assert two.layer_rates(600) == svcbase.split_rate(600)
    assert three.layer_rates(600) == svcbase.split_rate3(600)


def test_a_point_measured_on_another_build_is_credited_to_that_build(monkeypatch, tmp_path: Path):
    # site --binary-for: the results page must name the build each point's quality was measured
    # on (its row's `quality_build`; speeds come from a separate timing summary)
    lines = {tmp_path / "default": "nanocodec 1.0.0 " + "a" * 40,
             tmp_path / "other": "nanocodec 2.0.0 " + "b" * 40,
             tmp_path / "unversioned": "nanocodec " + "c" * 40}
    monkeypatch.setattr(svc_chart.buildinfo, "info_of",
                        lambda binary: svc_chart.buildinfo.parse_version(lines[Path(binary)]) | {"binary": str(binary)})
    builds = svc_chart.own_builds(tmp_path / "default",
                                  {"l2-fast": tmp_path / "other", "l3-fast": tmp_path / "unversioned"},
                                  ["l2-medium", "l2-fast", "l3-fast"])
    assert builds == {"l2-medium": {"commit": "a" * 40, "version": "nanocodec 1.0.0"},
                      "l2-fast": {"commit": "b" * 40, "version": "nanocodec 2.0.0"},
                      "l3-fast": {"commit": "c" * 40}}  # no release named: none recorded


def svc_result(kbps: float, quality: float, base: dict | None = None) -> dict:
    """A stored point with one quality on every metric scale (dB-like PSNR, VMAF, MS-SSIM)."""
    out = {"kbps": kbps, "psnr_y": quality, "psnr_u": quality, "psnr_v": quality,
           "vmaf_v1": 2 * quality, "ms_ssim": 1 - 10 ** (-quality / 10)}
    return out | ({"base": base} if base else {})


def zero_and_row(row_quality_shift: float, rungs=(300, 500, 800, 1200)) -> dict:
    results = {}
    for zero in svc_chart.ZERO_LINES:
        for kbps in (150, *rungs, 2400):
            results[(zero, "clip", kbps)] = svc_result(kbps, 30 + 4 * math.log2(kbps / 300))
    for kbps in rungs:
        results[("row", "clip", kbps)] = svc_result(
            kbps, 30 + 4 * math.log2(kbps / 300) + row_quality_shift)
    return results


def test_the_headline_is_the_benchmarks_bd_against_the_zero_lines():
    """A row 1 dB-equivalent better everywhere saves the same rate on every metric, as the
    benchmark's own bdj computes it; the zero line against itself is 0."""
    results = zero_and_row(1.0)
    extra = {(z, "clip", k) for z in svc_chart.ZERO_LINES for k in (150, 2400)}
    figures, common, _ = svc_chart.headline(svc_chart.Measured(results, extra),
                                            [svc_chart.ZERO_PSNR, "row"])
    assert common == ["clip"]
    assert abs(figures[svc_chart.ZERO_PSNR].bd["j"]["mean"]) < 1e-9
    curve = lambda name: [(k, {"psnr_yuv": r["psnr_y"], "vmaf_v1": r["vmaf_v1"],  # noqa: E731
                               "ms_ssim": r["ms_ssim"]})
                          for (n, _, k), r in sorted(results.items()) if n == name
                          and (n, "clip", k) not in extra]
    zero = [(k, {"psnr_yuv": r["psnr_y"], "vmaf_v1": r["vmaf_v1"], "ms_ssim": r["ms_ssim"]})
            for (n, _, k), r in sorted(results.items()) if n == svc_chart.ZERO_PSNR]
    expected = bdj.bd(curve("row"), zero, "psnr_yuv").bd_rate_percent
    assert figures["row"].bd["psnr_yuv"]["mean"] == pytest.approx(expected)
    assert figures["row"].bd["j"]["mean"] < 0


def test_a_row_without_a_bd_shows_no_figure_with_its_reason():
    results = zero_and_row(1.0, rungs=(500,))
    figures, _, _ = svc_chart.headline(svc_chart.Measured(results, set()),
                                       [svc_chart.ZERO_PSNR, "row"])
    assert figures["row"].bd is None and "1 points coded" in figures["row"].none_why


@pytest.mark.skipif(shutil.which("node") is None, reason="needs node")
def test_the_page_never_ranks_a_no_figure_row_best():
    """2026-12-09 review: a "no figure" row's null BD-J sorted as 0 in svc.js and beat every
    finite positive figure in the "at best" sentence. The page ranks with common.js
    lowestFinite: finite values only, nothing when none is finite."""
    common = Path(__file__).resolve().parents[2] / "web" / "results" / "common.js"
    script = (f"import {{ lowestFinite }} from {json.dumps(common.as_uri())};\n"
              "const j = (r) => r.bd.j;\n"
              "const rows = [{n: 'none', bd: {j: null}}, {n: 'a', bd: {j: 12.5}}, {n: 'b', bd: {j: 3.1}}];\n"
              "console.log(JSON.stringify([lowestFinite(rows, j).n,"
              " lowestFinite([{bd: {j: null}}], j) ?? 'none']));\n")
    out = subprocess.run(["node", "--input-type=module", "-e", script], capture_output=True,
                         text=True, check=True).stdout
    assert json.loads(out) == ["b", "none"]

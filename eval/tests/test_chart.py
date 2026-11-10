"""The bitrate-vs-speed chart: preset anchors, aggregation, Pareto front, outputs."""

from __future__ import annotations

from pathlib import Path
from unittest.mock import patch

import pytest

from nceval import cbr, chart


def point(name, bd, fps=None, scored=11, ours=False, missing=()):
    return chart.ChartPoint(family=name, label=name, ours=ours, bd_j=bd, bd_psnr=bd,
                            iqr=(bd - 2, bd + 2) if bd is not None else None, scored=scored,
                            clips=11, missing_classes=missing, rate_invalid=0, refused=0,
                            fps=fps, speed=fps and fps / 10)


def test_preset_anchor_names_pick_the_program_and_preset(tmp_path):
    with patch.object(cbr, "find_tool", side_effect=lambda name, paths: Path("/" + name)):
        x264 = cbr.preset_anchor("x264-medium", None)
        svt = cbr.preset_anchor("svtav1-m8", None)
        with pytest.raises(ValueError):
            cbr.preset_anchor("x266-fast", None)
    assert x264.kind == "x264" and x264.anchor_preset == "medium"
    assert svt.kind == "svt" and svt.anchor_preset == "8" and svt.codec is cbr.Codec.AV1


def test_default_presets_keep_their_cache_identity(tmp_path):
    clip_file = tmp_path / "c.yuv"
    clip_file.write_bytes(b"\0" * 16)
    tool = tmp_path / "x264"
    tool.write_bytes(b"x264")
    bench = cbr.Bench(paths=None, frames=150, intra=300, work=tmp_path)
    clip = type("Clip", (), {"name": "c", "yuv": clip_file})()
    legacy = cbr.Family("x264-veryfast", cbr.Codec.H264, tool, kind="x264")
    named = cbr.Family("x264-veryfast", cbr.Codec.H264, tool, kind="x264", preset="veryfast")
    medium = cbr.Family("x264-medium", cbr.Codec.H264, tool, kind="x264", preset="medium")
    key = lambda f: bench.identity(f, clip, "cbr600")  # noqa: E731
    assert key(legacy) == key(named) != key(medium)


def test_preset_reaches_the_command_line(tmp_path):
    clip = type("Clip", (), {"name": "c", "yuv": Path("/c.yuv"), "width": 1280,
                             "height": 720, "fps": 30.0})()
    medium = cbr.Family("x265-medium", cbr.Codec.HEVC, Path("/x265"), kind="x265",
                        preset="medium")
    cmd = medium.command(clip, 150, 300, Path("o.hevc"), None, kbps=600)
    assert cmd[cmd.index("--preset") + 1] == "medium" and "zerolatency" in cmd


def test_pareto_front_skips_flagged_and_dominated_points():
    fast, slow, dominated = point("a", 10, fps=100), point("b", -20, fps=10), \
        point("c", 15, fps=50)
    flagged = point("d", -40, fps=200, scored=5)
    assert chart.pareto([fast, slow, dominated, flagged]) == [fast, slow]
    partial = point("e", 0, scored=8, missing=("static",))
    assert not point("f", 0, scored=10).partial
    assert flagged.flagged and partial.partial and not partial.flagged


def test_per_clip_bd_j_needs_both_terms():
    assert chart.per_clip_j({"quality": -10.0, "quality_low": -20.0}) == -15.0
    assert chart.per_clip_j({"quality": -10.0, "quality_low": None}) is None


def test_speed_uses_the_paired_anchor_runs():
    timing = {"points": {"x264-medium": {"ms_per_frame": {"a": 40.0}},
                         "b": {"ms_per_frame": {"a": 20.0}, "anchor_ms_per_frame": {"a": 50.0}}}}
    timed = chart.with_speed([point("b", -5)], timing)[0]
    assert timed.speed == pytest.approx(2.5) and timed.fps == pytest.approx(50.0)


def test_outputs_list_every_point():
    points = [point("x264-medium", 0.0, fps=30), point("nanocodec-av1", -30, fps=20, ours=True),
              point("svtav1-m8", None, fps=5, scored=0)]
    front = chart.pareto(points)
    assert len(chart.csv_text(points, front).splitlines()) == 4
    table = chart.markdown_table(points, front)
    assert "FLAGGED" in table and "**nanocodec-av1**" in table
    svg = chart.svg_chart(points, front, "test")
    assert svg.startswith("<svg") and "nanocodec-av1" in svg and "Pareto" in svg


def test_x86_outputs_name_their_platform():
    points = [point("x264-medium", 0.0, fps=30), point("nanocodec-av1", -30, fps=20, ours=True)]
    x86 = [point("x264-medium", 0.0, fps=90), point("nanocodec-av1", -30, fps=120, ours=True)]
    assert chart.csv_text(x86, chart.pareto(x86), chart.X86).startswith(
        "family,label,ours,bd_j_pct,bd_psnr_yuv_pct,iqr_low_pct,iqr_high_pct,clips_scored,"
        "clips,fps_x86")
    table = chart.markdown_table(points, chart.pareto(points), x86)
    assert "fps (x86, 1 core)" in table and "| 120.0 | 12.00× |" in table
    assert "Ryzen" in chart.svg_chart(x86, chart.pareto(x86), "test", chart.X86)


def test_pairs_table_marks_partial_pairs():
    table = chart.pairs_table([("openh264", point("nanocodec-av1", -52.0, scored=10,
                                                     ours=True, missing=("static",)))])
    assert "| nanocodec-av1 | openh264 | -52.0%† |" in table


def test_labels_are_unambiguous_or_get_a_leader():
    # three markers in a row: a label right of A would sit beside B
    items = [(point("A", -40, ours=True), 100.0, 200.0), (point("B", -40, ours=True), 118.0, 200.0),
             (point("C", -40), 136.0, 200.0)]
    labels = chart.place_labels(items, bars=[])
    for p, cx, cy in items:
        tx, ty, _, leader = labels[p.family]
        nearest = min(items, key=lambda i: (i[1] - tx) ** 2 + (i[2] - ty) ** 2)
        assert leader or nearest[0].family == p.family or abs(tx - cx) <= 16


def test_labels_avoid_bars():
    p = point("A", -40, ours=True)
    bar = (108.0, 150.0, 300.0, 250.0)  # blocks everything right of the marker
    x, _, anchor, _ = chart.place_labels([(p, 100.0, 200.0)], bars=[bar])["A"]
    assert x <= 100.0 or anchor != "start"

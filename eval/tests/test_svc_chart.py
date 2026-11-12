"""The SVC chart: temporal-unit framing, per-layer bytes, rate split, reference command."""

from __future__ import annotations

from pathlib import Path

from nceval import svc_chart
from nceval.clips import Clip


def obu(obu_type: int, payload: bytes, spatial_id: int | None = None) -> bytes:
    """An OBU with a size field and, for a layer's OBU, an extension header."""
    header = (obu_type << 3) | svc_chart.OBU_HAS_SIZE
    extension = b""
    if spatial_id is not None:
        header |= svc_chart.OBU_HAS_EXTENSION
        extension = bytes([spatial_id << 3])
    return bytes([header]) + extension + bytes([len(payload)]) + payload


def test_layer_bytes_split_by_spatial_id():
    delimiter = obu(2, b"")  # no extension: counted with the base
    base, enhancement = obu(6, b"x" * 10, 0), obu(6, b"y" * 20, 1)
    assert svc_chart.layer_bytes(delimiter + base + enhancement) == (
        len(delimiter) + len(base), len(enhancement))


def test_merge_temporal_units_joins_layers_of_one_pts(tmp_path: Path):
    path = tmp_path / "s.ivf"
    header = b"DKIF" + bytes(28)
    frames = [(0, b"a"), (0, b"bb"), (1, b"c"), (1, b"dd"), (2, b"e")]
    svc_chart.write_ivf(path, header, frames)
    svc_chart.merge_temporal_units(path)
    assert svc_chart.ivf_frames(path.read_bytes()) == [(0, b"abb"), (1, b"cdd"), (2, b"e")]
    assert int.from_bytes(path.read_bytes()[24:28], "little") == 3


def test_split_rate_keeps_the_total():
    for total in (40, 150, 301, 1200):
        base, full = svc_chart.split_rate(total)
        assert base + full == total
        assert abs(base - total * svc_chart.BASE_RATE_SHARE) <= 0.5


def test_aom_l2t3_layer_rates_end_at_each_layer_target(tmp_path: Path):
    clip = Clip(name="c", yuv=tmp_path / "c.yuv", width=1280, height=720, fps=30.0, frames=150,
                source_kbps=10000, content_class="pan", split="val")
    bench = svc_chart.SvcBench.__new__(svc_chart.SvcBench)
    bench.paths, bench.frames, bench.intra = None, 150, 300
    bench.aom_tool = lambda: Path("svc_encoder_rtc")
    l2t3 = next(p for p in svc_chart.POINTS if p.kind == "aom" and p.temporal_layers == 3)
    cmd = bench.aom_command(l2t3, clip, 600, tmp_path / "o.ivf")
    rates = [int(r) for r in cmd[cmd.index("-bl") + 1].split(",")]
    base, full = svc_chart.split_rate(600)
    assert rates[2] == base and rates[5] == full
    assert cmd[cmd.index("-b") + 1] == "600" and cmd[-1] == "-"
    assert f"--max-q={svc_chart.AOM_MAX_Q}" in cmd and "--test-decode=0" in cmd

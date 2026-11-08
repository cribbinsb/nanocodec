"""Tests for quantiser picking, target fitting, coding structures, bitrate
accounting and the YUV MD5 helpers."""

import sys
import tempfile
from pathlib import Path

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from nceval.clips import Clip  # noqa: E402
from nceval.codecs import Codec  # noqa: E402
from nceval.sweep import (SweepConfig, _coarse_grid, fit_targets, payload_bytes,  # noqa: E402
                          pick_quantizers)
from nceval.yuv import YuvFormat, first_mismatch, frame_md5s  # noqa: E402


def _synthetic_rates() -> dict[int, float]:
    # Bitrate halves every 6 QP steps, as H.264/HEVC roughly do.
    return {q: 4000.0 * 2 ** (-(q - 10) / 6) for q in _coarse_grid((10, 51))}


def test_pick_quantizers_hits_targets():
    rates = _synthetic_rates()
    # 4000 * 2^(-(q-10)/6): q=28 -> 500 kbps, q=34 -> 250 kbps.
    assert pick_quantizers(rates, [500.0, 250.0], (10, 51)) == [28, 34]


def test_pick_quantizers_dedupes_and_stays_in_range():
    rates = _synthetic_rates()
    picked = pick_quantizers(rates, [1.0, 1.1, 100000.0], (10, 51))
    assert picked == [10, 51]


def test_fit_targets_respects_cap_and_floor():
    nominal = [150.0, 210.0, 300.0, 420.0, 590.0, 800.0]
    assert fit_targets(nominal, floor_kbps=50.0, cap_kbps=10000.0) == \
        list(np.geomspace(150.0, 800.0, 6))
    raised = fit_targets(nominal, floor_kbps=400.0, cap_kbps=10000.0)
    assert abs(raised[0] - 440.0) < 1e-9 and abs(raised[-1] / raised[0] - 800 / 150) < 1e-9
    capped = fit_targets(nominal, floor_kbps=50.0, cap_kbps=500.0)
    assert capped[-1] == 500.0
    assert fit_targets(nominal, floor_kbps=400.0, cap_kbps=600.0) == []


def test_frame_md5s_and_first_mismatch():
    fmt = YuvFormat(16, 8)
    frames = np.zeros((3, fmt.frame_size), dtype=np.uint8)
    frames[2, 5] = 1
    with tempfile.TemporaryDirectory() as tmp:
        a, b = Path(tmp) / "a.yuv", Path(tmp) / "b.yuv"
        frames.tofile(a)
        frames[:2].tofile(b)
        md5_a, md5_b = frame_md5s(a, fmt), frame_md5s(b, fmt)
    assert len(md5_a) == 3 and md5_a[0] == md5_a[1] != md5_a[2]
    assert first_mismatch(md5_a, md5_a) is None
    assert first_mismatch(md5_a, md5_b) == 2  # lengths differ
    assert first_mismatch(md5_a, [md5_a[0], md5_a[2], md5_a[2]]) == 1


def _clip(fps: float) -> Clip:
    return Clip(name="c", yuv=Path("/x.yuv"), width=1280, height=720, fps=fps, frames=300,
                source_kbps=4000.0, content_class="static", split="train")


def test_intra_period_rounds_up_to_whole_temporal_gops():
    tl3 = SweepConfig(intra_period_seconds=10, temporal_layers=3)
    assert tl3.structure_for(_clip(25.0)).intra_period_frames == 252   # 250 -> 4-frame GOPs
    assert tl3.structure_for(_clip(30.0)).intra_period_frames == 300
    tl1 = SweepConfig(intra_period_seconds=2, temporal_layers=1)
    assert tl1.structure_for(_clip(25.0)).intra_period_frames == 50
    assert tl1.structure_tag == "ip2s-tl1-vmaf-v1n"


def test_payload_bytes_strips_ivf_framing_only():
    with tempfile.TemporaryDirectory() as tmp:
        stream = Path(tmp) / "s.bin"
        stream.write_bytes(b"\0" * 1000)
        assert payload_bytes(stream, Codec.AV1, 10) == 1000 - 32 - 12 * 10
        assert payload_bytes(stream, Codec.HEVC, 10) == 1000


if __name__ == "__main__":
    for name, fn in list(globals().items()):
        if name.startswith("test_"):
            fn()
            print(f"ok  {name}")

"""VP9 reference adapter and conformance integration, without codec executables."""
import sys
from pathlib import Path
from unittest.mock import patch

import pytest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from nceval.clips import Clip
from nceval.codecs import Codec
from nceval.conformance import DECODERS, vp9_forwarded_layers
from nceval.encoders.anchors import LibvpxRealtime
from nceval.encoders.base import CodingStructure, EncodeJob
from nceval.sweep import payload_bytes


def test_realtime_job_and_unsupported_layers():
    clip = Clip("synthetic", Path("/in.yuv"), 64, 48, 30, 5, 1000, "synthetic", "train")
    encoder = LibvpxRealtime(8)
    with patch("nceval.encoders.anchors.find_tool", return_value=Path("/vpxenc")):
        cmd = encoder.command(EncodeJob(clip, 40, CodingStructure(3), 5, Path("/out.ivf")), None)
        assert "--lag-in-frames=0" in cmd and "--auto-alt-ref=0" in cmd
        assert "--passes=1" in cmd and "--threads=1" in cmd
        assert "--min-q=40" in cmd and "--max-q=40" in cmd
        with pytest.raises(ValueError, match="temporal layers"):
            encoder.command(EncodeJob(clip, 40, CodingStructure(4, 2), 5, Path("/out.ivf")), None)
        with pytest.raises(ValueError, match="quantizer"):
            encoder.command(EncodeJob(clip, 64, CodingStructure(3), 5, Path("/out.ivf")), None)


def test_gate_uses_independent_native_ffmpeg_decoder():
    fake = lambda tool, _: Path("/" + tool)  # noqa: E731
    with patch("nceval.conformance.find_tool", side_effect=fake), \
            patch("nceval.conformance.find_anchor_tool", side_effect=fake):
        first, second = DECODERS[Codec.VP9]
        cmd = first.command(Path("/in.ivf"), Path("/out.yuv"), Codec.VP9, None)
        assert cmd[0] == "/ffmpeg-decode"
        assert cmd[cmd.index("-c:v") + 1] == "vp9"
        assert "libvpx-vp9" not in cmd
        assert second.command(Path("/in.ivf"), Path("/out.yuv"), Codec.VP9, None)[0] == "/vpxdec"


def test_vp9_bitrate_excludes_ivf_container(tmp_path):
    packet = tmp_path / "packet.ivf"
    frame = (22).to_bytes(4, "little") + bytes(8 + 22)
    packet.write_bytes(bytes(32) + 2 * frame)
    assert payload_bytes(packet, Codec.VP9, 2) == 100 - 32 - 24


def _row(sid: int, inter_layer_ref: int, frame_type: str):
    return (sid, 0, 32 << sid, 24 << sid, f"md5-s{sid}", 1, inter_layer_ref, frame_type)


def test_vp9_key_unit_enhancement_keeps_the_base_key():
    """Independent layers: a key unit's enhancement frame refers to the base
    key's slots (a shown VP9 frame cannot be intra-only), so the extractor
    forwards S0 with it; a later unit's goes alone, and predicted layers keep
    their chain (the 2026-11-27 syntax-stress L3T1-indep and sparse il0 cases)."""
    key = [_row(0, 0, "Key"), _row(1, 0, "Key"), _row(2, 0, "Key")]
    assert [e[0] for e in vp9_forwarded_layers(key[2], key, True)] == [0, 2]
    assert [e[0] for e in vp9_forwarded_layers(key[1], key[:2], True)] == [0, 1]
    assert [e[0] for e in vp9_forwarded_layers(key[0], key[:1], True)] == [0]
    inter = [_row(0, 0, "Inter"), _row(1, 0, "Inter"), _row(2, 0, "Inter")]
    assert [e[0] for e in vp9_forwarded_layers(inter[2], inter, False)] == [2]
    chained = [_row(0, 0, "Inter"), _row(1, 1, "Inter"), _row(2, 1, "Inter")]
    assert [e[0] for e in vp9_forwarded_layers(chained[2], chained, False)] == [0, 1, 2]

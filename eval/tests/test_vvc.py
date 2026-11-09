"""VVC uses the normal streamed adapters and both independent decoder gates."""
import sys
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from nceval.codecs import Codec
from nceval.conformance import DECODERS
from nceval.encoders.nanocodec import nanocodec_encoders
from nceval.tune import quantizer_bounds


def test_vvc_registration_and_capabilities():
    encoder = next(e for e in nanocodec_encoders() if e.codec == Codec.VVC)
    assert encoder.name == "nanocodec-vvc"
    assert encoder.quantizer_range == quantizer_bounds(Codec.VVC) == (10, 63)
    assert encoder.supports_recon() and encoder.verify_recon()
    assert encoder.supports_temporal_layers(1)
    assert not encoder.supports_temporal_layers(2)
    assert Codec.VVC.bitstream_suffix == ".vvc"


def test_vvc_gates_use_native_ffmpeg_and_vvdec_single_thread():
    def fake(tool, _):
        return Path("/" + tool)
    with patch("nceval.conformance.find_tool", side_effect=fake), \
            patch("nceval.conformance.find_anchor_tool", side_effect=fake):
        first, second = DECODERS[Codec.VVC]
        cmd = first.command(Path("/in.vvc"), Path("/dev/fd/7"), Codec.VVC, None)
        assert cmd[cmd.index("-c:v") + 1] == "vvc"
        assert cmd[cmd.index("-f") + 1] == "vvc"
        assert "-xerror" in cmd
        cmd = second.command(Path("/in.vvc"), Path("/dev/fd/7"), Codec.VVC, None)
        assert cmd[0] == "/vvdecapp"
        assert cmd[cmd.index("-t") + 1] == "1"
        assert cmd[cmd.index("-o") + 1] == "/dev/fd/7"


def test_vvdec_resolves_from_anchors_only(tmp_path, monkeypatch):
    from nceval.config import Paths, find_anchor_tool
    import pytest
    paths = Paths(data_root=tmp_path, anchors=tmp_path / "anchors", nanocodec_bin=tmp_path / "bin")
    on_path = tmp_path / "path"
    on_path.mkdir()
    (on_path / "vvdecapp").write_text("#!/bin/sh\n")
    (on_path / "vvdecapp").chmod(0o755)
    monkeypatch.setenv("PATH", str(on_path))
    with pytest.raises(FileNotFoundError):
        find_anchor_tool("vvdecapp", paths)
    (tmp_path / "anchors" / "bin").mkdir(parents=True)
    pinned = tmp_path / "anchors" / "bin" / "vvdecapp"
    pinned.write_text("#!/bin/sh\n")
    pinned.chmod(0o755)
    assert DECODERS[Codec.VVC][1].binary(paths) == pinned


def test_untyped_vvc_frames_take_their_packet_key_flag():
    from nceval.framestats import frame_type
    # FFmpeg 7.1's VVC decoder leaves frames untyped; the parser flags IDR packets.
    packet_keys = [True, False]
    assert frame_type({"key_frame": 0, "pict_type": "?"}, packet_keys, 0) == "I"
    assert frame_type({"key_frame": 0, "pict_type": "?"}, packet_keys, 1) == "P"
    # Typed frames (H.264/HEVC/AV1) keep the decoder's answer.
    assert frame_type({"key_frame": 1, "pict_type": "I"}, [False], 0) == "I"
    assert frame_type({"key_frame": 0, "pict_type": "P"}, [True], 0) == "P"

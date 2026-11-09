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
    with patch("nceval.conformance.find_tool", side_effect=lambda tool, _: Path("/" + tool)):
        first, second = DECODERS[Codec.VVC]
        cmd = first.command(Path("/in.vvc"), Path("/dev/fd/7"), Codec.VVC, None)
        assert cmd[cmd.index("-c:v") + 1] == "vvc"
        assert cmd[cmd.index("-f") + 1] == "vvc"
        assert "-xerror" in cmd
        cmd = second.command(Path("/in.vvc"), Path("/dev/fd/7"), Codec.VVC, None)
        assert cmd[0] == "/vvdecapp"
        assert cmd[cmd.index("-t") + 1] == "1"
        assert cmd[cmd.index("-o") + 1] == "/dev/fd/7"

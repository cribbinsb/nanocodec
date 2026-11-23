"""tools/bench/score.py: frame sizes, dropped-frame filling and decoder argv."""
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "tools" / "bench"))
import score  # noqa: E402
from nceval.codecs import Codec  # noqa: E402


def ivf(frames, rate=30, scale=1):
    head = b"DKIF" + bytes(12) + rate.to_bytes(4, "little") + scale.to_bytes(4, "little") + bytes(8)
    body = b"".join(len(p).to_bytes(4, "little") + pts.to_bytes(8, "little") + p for pts, p in frames)
    return head + body


def test_ivf_frame_bytes_and_slots():
    data = ivf([(0, b"aaaa"), (1, b"bb"), (3, b"c")])
    assert score.frame_bytes(Path("x.ivf"), Codec.AV1, data) == [4, 2, 1]
    assert score.ivf_slots(data, 30.0) == [0, 1, 3]


def test_dropped_frames_show_the_previous_picture(tmp_path):
    raw = tmp_path / "dec.yuv"
    raw.write_bytes(b"A" * 6 + b"B" * 6 + b"C" * 6)
    dropped = score.fill_dropped(raw, [0, 1, 3], 6, 5)
    assert dropped == 2
    assert raw.read_bytes() == b"A" * 6 + b"B" * 6 + b"B" * 6 + b"C" * 6 + b"C" * 6


def test_every_stream_is_scored_by_the_standard_decoder_first():
    assert score.CROSS_DECODERS[Codec.AV2][0] == ["{BIN}/avmdec"]
    assert all(d[0] in (["ffmpeg"], ["{BIN}/avmdec"]) for d in score.CROSS_DECODERS.values())


def test_ffmpeg_gives_one_frame_per_coded_frame(tmp_path):
    argv = score.decode_argv(["ffmpeg"], tmp_path / "s.ivf", tmp_path / "d.yuv")
    assert argv[argv.index("-fps_mode") + 1] == "passthrough"

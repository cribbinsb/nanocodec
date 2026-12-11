"""tools/bench/score.py: frame sizes, dropped-frame filling and decoder argv."""
import sys
from pathlib import Path

import pytest

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "tools" / "bench"))
import score  # noqa: E402
from nceval.codecs import Codec  # noqa: E402
from nceval.yuv import YuvFormat  # noqa: E402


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


def test_no_scoring_decoder_is_ffmpeg():
    """Owner, 2026-12-10: never ffmpeg for a scoring decode (tools/ci/check_scoring_decoders.py
    checks the rest of the tree)."""
    tables = [*score.STANDARD_DECODERS.values(), *score.SIZED_DECODERS.values(),
              score.OURS_DECODER]
    assert not any("ffmpeg" in arg or "ffprobe" in arg for argv in tables for arg in argv)
    assert set(score.STANDARD_DECODERS) == set(Codec)


def test_the_decoder_argv_fills_its_placeholders(tmp_path):
    argv = score.decode_argv(score.OURS_DECODER, tmp_path / "s.ivf", tmp_path / "d.yuv",
                             Codec.AV1, Path("/b/nanocodec"))
    assert argv == ["/b/nanocodec", "decode", "--codec", "av1", "--input",
                    str(tmp_path / "s.ivf"), "--output", str(tmp_path / "d.yuv")]


def test_ours_decodes_unless_forced_or_named(tmp_path):
    verified = tmp_path / "verified"
    verified.write_text("")
    frozen = tmp_path / "frozen"
    frozen.write_text("")
    choose = lambda env, v=verified: score.scoring_decoder(  # noqa: E731
        env, lambda: v, frozen, tmp_path / "none")[0]
    assert choose({}) == verified
    assert choose({}, None) == frozen  # no verified build cached
    assert choose({score.OURS_DECODER_ENV: "/x/nanocodec"}) == Path("/x/nanocodec")
    assert choose({score.STANDARD_DECODER_ENV: "1"}) is None


def _fake_decoder(tmp_path, name, pictures, frame, code=0):
    """A decoder that writes `pictures` black pictures to its --output / -o, or exits `code`."""
    tool = tmp_path / name
    tool.write_text(f"""#!/bin/sh
[ {code} = 0 ] || exit {code}
while [ $# -gt 0 ]; do case "$1" in --output|-o) out="$2";; esac; shift; done
head -c {pictures * frame} /dev/zero > "$out"
""")
    tool.chmod(0o755)
    return tool


def test_a_stream_ours_refuses_goes_to_the_standard_decoder(tmp_path, monkeypatch):
    shown = YuvFormat(16, 16)
    frame = shown.luma_size * 3 // 2
    ours = _fake_decoder(tmp_path, "ours", 3, frame, code=1)
    _fake_decoder(tmp_path, "vpxdec", 3, frame)
    monkeypatch.setattr(score, "BIN", tmp_path)
    raw = tmp_path / "dec.yuv"
    sizes, fields = score.decode(tmp_path / "s.ivf", Codec.VP9, shown, raw, 3, tmp_path, ours)
    assert sizes == [] and fields["decoder"] == "standard" and "ours_refused" in fields
    assert raw.stat().st_size == 3 * frame
    sizes, fields = score.decode(tmp_path / "s.ivf", Codec.VP9, shown, raw, 3, tmp_path,
                                 _fake_decoder(tmp_path, "ours2", 3, frame))
    assert fields == {"decoder": "ours"}


def test_scoring_workers_are_capped_by_memory():
    """2026-11-24: 90 workers' 1080p decodes filled a scoring box's disk; decodes now live in
    memory, so the workers are capped by what fits (two decodes plus overhead each)."""
    hd = {"w": 1920, "h": 1080, "frames": 130}  # 404 MB per decode
    meminfo = f"MemAvailable: {146 * 2**20} kB\n"  # the c6i.24xlarge diagnostic box
    assert score.worker_cap(90, [hd], meminfo, cpus=96) == \
        (138 << 30) // (2 * 404_352_000 + (1 << 30))
    assert score.worker_cap(4, [hd], meminfo, cpus=96) == 4
    assert score.worker_cap(0, [hd], meminfo, cpus=32) == 32  # 0: one per CPU
    assert score.worker_cap(90, [hd], f"MemAvailable: {4 * 2**20} kB\n", cpus=96) == 1


def test_an_annex_b_drop_row_is_placed_from_its_coded_frame_list():
    """T16: openh264's '+drop' stream has no timestamps; the encoder's list places it."""
    job = {"fps": "30/1", "frames": 5}
    assert score.drop_slots({"coded_frames": [0, 1, 3]}, job, Codec.H264, b"") == [0, 1, 3]


def test_an_annex_b_drop_row_without_its_list_is_refused():
    with pytest.raises(score.StreamRefusal):
        score.drop_slots({}, {"fps": "30/1", "frames": 5}, Codec.H264, b"")


def test_a_dropped_slot_counts_zero_bytes_over_the_whole_duration():
    assert score.bytes_per_slot([40, 10, 20], [0, 1, 3], 5) == [40, 10, 0, 20, 0]
    with pytest.raises(score.StreamRefusal):
        score.bytes_per_slot([40, 10], [0, 1, 3], 5)


def test_the_pc_scores_directly_unless_opted_out(monkeypatch):
    """2026-12-03: only the dev screens set NC_SCORE_DIRECT=1, so pool_ab, the history and a
    standalone `fleet.py score` pumped every frame through Python; direct is now the default."""
    monkeypatch.delenv(score.DIRECT_ENV, raising=False)
    assert score.direct_metrics()
    monkeypatch.setenv(score.DIRECT_ENV, "0")
    assert not score.direct_metrics()

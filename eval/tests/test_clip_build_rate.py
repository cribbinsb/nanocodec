"""Clip builds take a source's real frame rate and never invent or drop frames
(eval/clipset/build_pool.py, dupcheck.py; 2026-12-05: a ~30 fps VC-1K call was built at 60 fps from
its r_frame_rate of 120/1, every other frame a near-copy, and a 30.02 fps one at 15.01 fps)."""

import json
import shutil
import subprocess
import sys
from pathlib import Path

import numpy as np
import pytest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "clipset"))
import build_pool  # noqa: E402
import dupcheck  # noqa: E402


def test_a_variable_rate_phone_file_takes_its_average_not_its_base_rate():
    # the defective clip's own ffprobe readings: 577 frames in 19.24 s, avg 29.99, r 120/1
    fps, vfr = build_pool.frame_rate(577, 19.2402, 17310000 / 577193, 120.0)
    assert fps == pytest.approx(29.99, abs=0.01) and vfr


def test_a_constant_rate_file_keeps_its_rate():
    assert build_pool.frame_rate(300, 10.0, 30.0, 30.0) == (30.0, False)
    # a webm whose average reads 0/0 takes its base rate when frames over duration agree
    assert build_pool.frame_rate(1404, 58.568, 0.0, 24000 / 1001)[0] == pytest.approx(24000 / 1001)


def test_a_variable_rate_file_whose_declared_rates_lie_takes_frames_over_duration():
    # a vcd2 call: 226 frames in 15.033 s, declared 30/1 average and base
    fps, vfr = build_pool.frame_rate(226, 15.033, 30.0, 30.0)
    assert fps == pytest.approx(15.03, abs=0.01) and vfr


def test_no_frame_count_or_duration_is_refused():
    with pytest.raises(build_pool.RateError):
        build_pool.frame_rate(0, 0.0, 30.0, 30.0)
    with pytest.raises(build_pool.RateError):
        build_pool.frame_rate(577, 0.0, 30.0, 120.0)


def test_30_02_fps_is_not_halved():
    assert not 30.02 > build_pool.MAX_FPS * (1 + build_pool.RATE_TOLERANCE)
    assert 50.0 > build_pool.MAX_FPS * (1 + build_pool.RATE_TOLERANCE)


def test_repeats_flag_copies_among_moving_frames_not_a_still_camera():
    rng = np.random.default_rng(0)
    moving = rng.uniform(1.0, 2.0, 200)
    doubled = moving.copy()
    doubled[::2] = 0.01  # every other frame a near-copy (the 60 fps build)
    still = rng.uniform(0.15, 0.3, 200)  # a static camera: every difference small together
    assert dupcheck.repeats(doubled).mean() == pytest.approx(0.5, abs=0.02)
    assert dupcheck.repeats(moving).mean() == 0
    assert dupcheck.repeats(still).mean() < 0.02
    held = moving.copy()
    held[[50, 120]] = 0.0  # two held frames in a call: real content, under the limit
    assert dupcheck.repeats(held).mean() < dupcheck.MAX_REPEAT_SHARE


def test_the_build_reads_the_final_progress_record():
    progress = "frame=60\ndup_frames=0\ndrop_frames=0\nprogress=continue\n" \
               "frame=120\ndup_frames=29\ndrop_frames=0\nprogress=end\n"
    assert build_pool.resampled(progress) == {"dup_frames": 29, "drop_frames": 0}


@pytest.mark.parametrize("progress", [
    "frame=60\ndup_frames=0\ndrop_frames=0\nprogress=continue\n",  # no final record
    "frame=60\ndrop_frames=0\nprogress=end\n",  # a count missing
    "frame=60\ndup_frames=x\ndrop_frames=0\nprogress=end\n",  # malformed
    ""])
def test_an_incomplete_progress_record_is_an_integrity_failure(progress):
    with pytest.raises(build_pool.IntegrityError):
        build_pool.resampled(progress)


def test_an_integrity_failure_fails_the_build_and_publishes_nothing(tmp_path, monkeypatch):
    source = tmp_path / "src.mp4"
    source.write_bytes(b"s")
    selection = tmp_path / "sel.json"
    selection.write_text(json.dumps({"name": "t_set", "clips": [
        {"name": "a", "source": str(source), "content_class": "static"}]}))
    inventory = tmp_path / "inv.json"
    inventory.write_text(json.dumps({"clips": []}))

    def refuse(*_args, **_kwargs):
        raise build_pool.IntegrityError("the encode duplicated 1 and dropped 0 frames")
    monkeypatch.setattr(build_pool, "encode", refuse)
    monkeypatch.setattr(sys, "argv", ["build_pool.py", str(selection), "--data-root",
                                      str(tmp_path), "--inventory", str(inventory)])
    assert build_pool.main() == 1
    assert not (tmp_path / "clips" / "t_set.json").exists()


def vfr_fixture(tmp_path, colours=("black", "white")):
    """8 s of one colour at 10 fps, then 8 s of another at 30 fps, as one file (Astra's
    fixture)."""
    parts = []
    for colour, rate, name in ((colours[0], 10, "a.mkv"), (colours[1], 30, "b.mkv")):
        subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i",
                        f"color=c={colour}:s=16x16:r={rate}:d=8", "-c:v", "ffv1",
                        str(tmp_path / name)], check=True)
        parts.append(f"file '{tmp_path / name}'")
    (tmp_path / "list.txt").write_text("\n".join(parts) + "\n")
    source = tmp_path / "vfr.mkv"
    subprocess.run(["ffmpeg", "-v", "error", "-f", "concat", "-safe", "0", "-i",
                    str(tmp_path / "list.txt"), "-c", "copy", str(source)], check=True)
    return source


def luma(path):
    raw = subprocess.run(["ffmpeg", "-v", "error", "-i", str(path), "-fps_mode", "passthrough",
                          "-pix_fmt", "gray", "-f", "rawvideo", "-"], capture_output=True,
                         check=True).stdout
    return np.frombuffer(raw, np.uint8).reshape(-1, 16 * 16)


@pytest.mark.skipif(shutil.which("ffmpeg") is None, reason="needs ffmpeg")
def test_a_window_across_sparse_and_dense_frames_records_its_true_span(tmp_path):
    """6-9 s of the fixture: 20 sparse dark frames (6-8 s) then 30 dense lighter ones (8-9 s),
    the two greys close enough that the builder's scene-cut check does not shorten the clip."""
    source = vfr_fixture(tmp_path, ("0x101010", "0x1c1c1c"))
    job = {"name": "w2", "source": str(source), "start": 6.0, "seconds": 3.0,
           "content_class": "static", "form": "camera", "max_height": 16}
    build_pool.MIN_SECONDS, saved = 1.0, build_pool.MIN_SECONDS
    try:
        entry = build_pool.encode(job, tmp_path / "w2.mp4", {}, tmp_path)
    finally:
        build_pool.MIN_SECONDS = saved
    frames = luma(tmp_path / "w2.mp4")
    assert len(frames) == 50 and entry["frames"] == 50
    dark = frames.mean(1) < 22
    assert dark.sum() == 20 and dark[:20].all()
    assert entry["source_first"] == pytest.approx(6.0, abs=1e-3)
    assert entry["source_last"] == pytest.approx(9.0 - 1 / 30, abs=1e-3)
    assert entry["source_end"] == pytest.approx(9.0, abs=1e-3)


@pytest.mark.skipif(shutil.which("ffmpeg") is None, reason="needs ffmpeg")
def test_a_window_is_cut_in_source_time(tmp_path):
    """Astra's case: a 5-second window from 0 holds 50 black frames and nothing of second 8
    onwards (the fixture averages 20 fps, so an output-time limit would reach second 8)."""
    source = vfr_fixture(tmp_path)
    job = {"name": "w", "source": str(source), "start": 0.0, "seconds": 5.0,
           "content_class": "static", "form": "camera", "max_height": 16}
    out = tmp_path / "w.mp4"
    # a 5 s clip is above MIN_SECONDS (4 s): no minimum to lower, but keep the call explicit
    build_pool.MIN_SECONDS, saved = 1.0, build_pool.MIN_SECONDS
    try:
        entry = build_pool.encode(job, out, {}, tmp_path)
    finally:
        build_pool.MIN_SECONDS = saved
    assert entry is not None and entry["source_end"] == 5.0
    frames = luma(out)
    assert len(frames) == 50
    assert frames.max() < 64  # all black: nothing from source second 8 onwards

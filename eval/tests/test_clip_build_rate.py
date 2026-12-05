"""Clip builds take a source's real frame rate and never invent or drop frames
(eval/clipset/build_pool.py, dupcheck.py; 2026-12-05: a ~30 fps VC-1K call was built at 60 fps from
its r_frame_rate of 120/1, every other frame a near-copy, and a 30.02 fps one at 15.01 fps)."""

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


def test_the_build_reads_ffmpegs_duplicate_and_drop_counts():
    progress = "frame=60\ndup_frames=0\ndrop_frames=0\nprogress=continue\n" \
               "frame=120\ndup_frames=29\ndrop_frames=0\nprogress=end\n"
    assert build_pool.resampled(progress) == {"dup_frames": 29, "drop_frames": 0}

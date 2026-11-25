"""Hold-inert windows (owner, 2026-11-25): proven from the frames, at least as permissive
as hold.rs, so an "inert" verdict is never wrong."""

import numpy as np

from nceval import holdinert


def frames(n, step):
    rng = np.random.default_rng(1)
    base = rng.integers(0, 200, size=(40, 48), dtype=np.int32)
    return [np.clip(base + k * step, 0, 255).astype(np.uint8) for k in range(n)]


def test_moving_content_is_inert_and_a_repeat_is_not():
    moving = frames(12, 3)  # every sample changes by 3 per frame: mean abs 3 > 1
    assert holdinert.window_is_inert(moving)
    with_repeat = moving[:6] + [moving[5]] + moving[6:]
    assert not holdinert.window_is_inert(with_repeat)


def test_a_change_within_one_per_sample_could_hold():
    assert not holdinert.window_is_inert(frames(5, 1))  # mean abs 1 <= max_mean_abs


def test_a_repeat_of_a_frame_a_few_frames_back_could_hold():
    moving = frames(12, 3)
    assert not holdinert.window_is_inert(moving[:8] + [moving[4]])


def test_even_row_sads_count_as_the_encoder_scales_them():
    a = frames(1, 0)[0]
    b = a.copy()
    b[1::2, :] = np.clip(b[1::2, :].astype(int) + 50, 0, 255)  # only odd rows change
    assert not holdinert.window_is_inert([a, b])  # even-row SAD 0: the encoder could hold


def test_hold_flags_canonicalize_to_hold_off():
    assert holdinert.canonical_hold(["--param", "hold.enable=1", "--param", "hold.code_skip=1",
                                     "--strict-buffer"]) == \
        ["--param", "hold.enable=0", "--strict-buffer"]
    assert holdinert.canonical_hold(["--param", "hold.enable=0"]) == ["--param", "hold.enable=0"]


def test_adaptive_resolution_codecs_are_never_inert(tmp_path):
    assert not holdinert.is_inert(None, 150, "av1", tmp_path)

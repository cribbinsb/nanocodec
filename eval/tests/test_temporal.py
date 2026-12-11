"""nceval.temporal: worst runs, flicker and key pulses of per-frame series."""
import pytest

from nceval import temporal


def test_temporal_stats_exclude_the_key_frame():
    psnr = [45.0] + [40.0, 39.0, 41.0, 38.0] * 25
    vmaf = [99.0] + [80.0] * 99 + [10.0]
    keys = [True] + [False] * 100
    stats = temporal.temporal_stats(psnr, vmaf, keys)
    # the 4-frame cadence averages out in every window; the last window
    # holds the one bad VMAF frame
    assert stats["worst_psnr_y"] == pytest.approx(39.5)
    assert stats["worst_vmaf_v1"] == pytest.approx((3 * 80.0 + 10.0) / 4)
    assert stats["worst_frame_psnr_y"] == 38.0  # 1% of 100 P frames: the single worst
    assert stats["worst_frame_vmaf_v1"] == 10.0
    assert stats["first_key_pulse_psnr_y"] == pytest.approx(45.0 - 39.5)
    assert stats["periodic_key_pulse_psnr_y"] is None  # one key: no periodic data
    # the pair (0, 1) touches the key frame and is skipped; the cadence steps
    # are 1, 2, 3, 2 dB
    assert stats["flicker_frame_psnr_y"] == pytest.approx(2.0)
    # every 8-frame window holds two whole cadence cycles: no pumping
    assert stats["flicker_psnr_y"] == pytest.approx(0.0)


def test_window_flicker_sees_slow_pumping_and_restarts_at_keys():
    window = temporal.FLICKER_WINDOW
    # 40 dB and 38 dB windows alternate: 2 dB between every pair of windows
    pumping = ([40.0] * window + [38.0] * window) * 3
    assert temporal.window_flicker(pumping, [False] * len(pumping)) == pytest.approx(2.0)
    # a key starts new windows; the step across it is not counted, nor a
    # trailing partial window
    psnr = [45.0] + [40.0] * window + [30.0] * window + [45.0] + [36.0] * (2 * window) + [1.0]
    keys = [True] + [False] * (2 * window) + [True] + [False] * (2 * window + 1)
    assert temporal.window_flicker(psnr, keys) == pytest.approx(10.0 / 2)


def test_worst_windows_see_a_run_of_bad_frames_not_a_layer_sawtooth():
    window = temporal.WORST_WINDOW
    keys = [True] + [False] * 100
    # L1T2: every other frame 2 dB coarser, by design
    sawtooth = [45.0] + [40.0, 38.0] * 50
    # the same mean, but one run of a whole window 4 dB down
    run = [45.0] + [39.0] * 60 + [35.0] * window + [39.0] * (40 - window)
    vmaf = [90.0] * 101
    assert temporal.temporal_stats(sawtooth, vmaf, keys)["worst_psnr_y"] == pytest.approx(39.0)
    assert temporal.temporal_stats(sawtooth, vmaf, keys)["worst_frame_psnr_y"] == 38.0
    assert temporal.temporal_stats(run, vmaf, keys)["worst_psnr_y"] == pytest.approx(35.0)


def test_periodic_key_pulse_is_the_jump_over_the_frames_before_each_later_key():
    psnr = ([45.0] + [38.0] * 59) * 2 + [40.0] + [38.0] * 29
    keys = ([True] + [False] * 59) * 2 + [True] + [False] * 29
    psnr[60] = 39.0  # the second key stands 1 dB over its neighbours, the third 2 dB
    stats = temporal.temporal_stats(psnr, [80.0] * len(psnr), keys)
    assert stats["first_key_pulse_psnr_y"] == pytest.approx(7.0)
    assert stats["periodic_key_pulse_psnr_y"] == pytest.approx(1.5)


def periodic_point(kbps, p_psnr, key_psnr, frames=600, period=300):
    """A CBR point whose P frames sit at `p_psnr` and whose later key at `key_psnr`."""
    keys = [i % period == 0 for i in range(frames)]
    psnr = [key_psnr if k else p_psnr for k in keys]
    return {"kbps": kbps, "target_kbps": kbps, "psnr_yuv": p_psnr, "vmaf_v1": 80.0,
            "ms_ssim": 0.95, "overruns": 0, "max_fullness": 0.5, "rate_valid": True,
            **temporal.temporal_stats(psnr, [80.0] * frames, keys)}

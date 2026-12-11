"""Packed per-frame metrics (nceval.perframe): the precision kept, the size, missing frames,
and records of the older form read the same way."""
import json
import random
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from nceval import perframe  # noqa: E402


def sample(frames: int, seed: int = 1) -> dict[str, list[float]]:
    rng = random.Random(seed)
    return {"psnr_y": [rng.uniform(20, 60) for _ in range(frames)],
            "psnr_u": [rng.uniform(30, 60) for _ in range(frames)],
            "psnr_v": [rng.uniform(30, 60) for _ in range(frames)],
            "vmaf_v1": [rng.uniform(0, 100) for _ in range(frames)],
            "ms_ssim": [rng.uniform(0.5, 1.0) for _ in range(frames)]}


def test_values_keep_the_printed_precision():
    original = sample(150)
    back = perframe.unpack(perframe.pack(original))
    for metric in perframe.HUNDREDTHS:
        assert all(abs(a - b) <= 0.005 + 1e-9 for a, b in zip(original[metric], back[metric]))
    assert all(abs(a - b) < 1e-7 for a, b in zip(original["ms_ssim"], back["ms_ssim"]))


def test_packed_metrics_are_under_a_quarter_of_the_text():
    original = sample(150)
    text = json.dumps({"per_frame": original})
    assert len(perframe.pack(original)) < len(text) / 4


def test_missing_frames_and_the_older_form():
    original = {"psnr_y": [40.0, None], "ms_ssim": [0.9, None]}
    back = perframe.unpack(perframe.pack(original))
    assert back["psnr_y"] == [40.0, None]
    assert abs(back["ms_ssim"][0] - 0.9) < 1e-7 and back["ms_ssim"][1] is None
    assert perframe.frames({"per_frame": original}) == original
    assert perframe.frames({}) == {}


def test_metrics_without_a_packed_form_stay_as_written():
    lens = {"per_frame": {"psnr_y": [40.0], "psnr_cb": [41.0]}}
    assert perframe.packed(lens) is lens
    uncapped = {"per_frame": {"psnr_y": [float("inf")]}}
    assert perframe.packed(uncapped) is uncapped

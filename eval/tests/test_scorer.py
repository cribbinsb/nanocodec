"""nceval.scorer, the door to the one scorer: each backend owns its GPU slot once, the frame
window reaches every backend, and the PSNR-only score takes no GPU (2026-12-09 review)."""

from __future__ import annotations

import threading
from pathlib import Path

import numpy as np

from nceval import metrics, scorer, slots
from nceval.metrics import Measurement
from nceval.yuv import YuvFormat

FMT = YuvFormat(64, 64)


def write_frames(path: Path, values: list[int]) -> Path:
    path.write_bytes(b"".join(np.full(FMT.frame_size, v, np.uint8).tobytes() for v in values))
    return path


class FakeGpuMetric(metrics.PsnrMetric):
    """A metric that holds the GPU (as VMAFx does) and reports VMAF v1 and MS-SSIM rows."""

    uses_gpu = True

    def measurement(self, processes) -> Measurement:
        rows = self._sink.per_plane_psnr()
        return Measurement({"vmaf_v1": 90.0, "ms_ssim": 0.99},
                           [{"vmaf_v1": 90.0, "ms_ssim": 0.99} for _ in rows])


def run_bounded(call, seconds: float = 20.0):
    """`call()`'s value, or a failure if it has not returned in `seconds` (a deadlock)."""
    out: dict = {}
    thread = threading.Thread(target=lambda: out.update(value=call()), daemon=True)
    thread.start()
    thread.join(seconds)
    assert not thread.is_alive(), "the scorer did not return: deadlocked on its GPU slot"
    return out["value"]


def pipe_backend(monkeypatch, tmp_path):
    """The frame-pipe fallback (NC_SCORE_DIRECT=0) on one GPU slot, with a fake GPU metric."""
    monkeypatch.setenv("NC_SCORE_DIRECT", "0")
    monkeypatch.setenv("NC_GPU_SLOTS", "1")
    monkeypatch.setenv("NC_SLOT_DIR", str(tmp_path / "slots"))
    monkeypatch.setattr(metrics, "vmaf_v1_and_ms_ssim",
                        lambda spec, **_: [FakeGpuMetric(spec)])


def test_the_pipe_fallback_takes_its_gpu_slot_once(monkeypatch, tmp_path):
    pipe_backend(monkeypatch, tmp_path)
    source = write_frames(tmp_path / "src.yuv", [100])
    shown = write_frames(tmp_path / "dec.yuv", [102])
    measured = run_bounded(lambda: scorer.score_pictures(source, shown, FMT, 1, 30.0, tmp_path))
    assert measured.summary["vmaf_v1"] == 90.0
    assert len(measured.per_frame) == 1


def test_the_pipe_fallback_scores_the_first_frames_of_a_longer_source(monkeypatch, tmp_path):
    pipe_backend(monkeypatch, tmp_path)
    source = write_frames(tmp_path / "src.yuv", [100, 50])
    shown = write_frames(tmp_path / "dec.yuv", [100])
    measured = run_bounded(lambda: scorer.score_pictures(source, shown, FMT, 1, 30.0, tmp_path))
    assert measured.summary["psnr_y"] == metrics.PSNR_CAP_DB  # frame 0 only: identical


def test_psnr_only_scores_a_prefix_and_holds_no_gpu_slot(monkeypatch, tmp_path):
    held = []
    monkeypatch.setattr(slots, "_machine_slots", lambda *a: held.append(a))
    monkeypatch.setattr(scorer, "gpu_slots", lambda *a: held.append(a))
    source = write_frames(tmp_path / "src.yuv", [100, 50])
    shown = write_frames(tmp_path / "dec.yuv", [100])
    measured = scorer.score_psnr(source, shown, FMT, 1)
    assert measured.summary["psnr_y"] == metrics.PSNR_CAP_DB
    assert held == []


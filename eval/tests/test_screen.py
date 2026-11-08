"""The shared screen: cached curves, BD per clip, honest gaps."""
import argparse
import sys
from pathlib import Path
from unittest.mock import patch

import pytest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from nceval import screen, tune
from nceval.config import Paths


def curve(scale: float) -> tune.Curve:
    kbps = [100.0, 200.0, 400.0, 800.0]
    return tune.Curve(kbps=[k * scale for k in kbps], psnr=[30, 33, 36, 39],
                      vmaf_v1=[60, 70, 80, 90], quantizers=[40, 36, 32, 28],
                      gate_levels=["full", "own-decoder", "own-decoder", "full"])


def args(tmp_path, **changes):
    binary = tmp_path / "nanocodec"
    binary.write_bytes(b"encoder")
    base = dict(codec="h264", binary=str(binary), param=["decision.lambda_scale=1.2"],
                anchor_binary=None, anchor_param=[], clips="one,two", frames="150",
                qps="28,32,36,40", gate="sample", workers=2, json=None)
    base.update(changes)
    return argparse.Namespace(**base)


@pytest.fixture
def clips(tmp_path):
    made = [tune.ClipRef(name, tmp_path / f"{name}.yuv", 16, 16, 30, 300, kind, 2000)
            for name, kind in (("one", "crowd"), ("two", "static"))]
    paths = Paths(tmp_path / "data", tmp_path / "anchors", tmp_path / "bin", tmp_path / "work")
    with patch.object(screen, "select_clips", return_value=made), \
         patch.object(screen, "load_paths", return_value=paths), \
         patch.object(screen, "measurement_fingerprint", return_value="m"), \
         patch.object(tune, "clip_fingerprint", side_effect=lambda c: c.name):
        yield made


def test_screen_reports_bd_and_reuses_cached_curves(tmp_path, clips):
    def measure(binary, codec, clip, frames, overrides, work, qps, **options):
        assert frames == 150 and qps == [28, 32, 36, 40] and options["gate"].value == "sample"
        return curve(0.9 if overrides else 1.0)  # the candidate needs 10% less rate
    with patch.object(tune, "measure_curve", side_effect=measure) as measured:
        result = screen.screen(args(tmp_path))
        assert measured.call_count == 4  # two clips x (anchor, candidate)
        assert result["summary"]["psnr"]["mean"] == pytest.approx(-10.0)
        assert result["per_clip"]["one"]["gate_levels"] == ["full", "own-decoder"]
        screen.screen(args(tmp_path, param=["decision.lambda_scale=1.3"]))
        assert measured.call_count == 6  # the anchor came from the cache
        screen.screen(args(tmp_path))
        assert measured.call_count == 6  # a repeated screen is served entirely from the cache
    assert "mean -10.00%" in screen.format_result(result)


def test_too_few_legal_points_is_reported_not_guessed(tmp_path, clips):
    def measure(binary, codec, clip, frames, overrides, work, qps, **options):
        if overrides and clip.name == "two":
            raise ValueError("no requested points below source ceiling")
        return curve(1.0)
    with patch.object(tune, "measure_curve", side_effect=measure):
        result = screen.screen(args(tmp_path))
    assert result["per_clip"]["two"]["psnr"] is None
    assert result["summary"]["psnr"]["clips_scored"] == 1


def test_identical_candidate_and_anchor_is_refused(tmp_path, clips):
    with pytest.raises(SystemExit, match="identical"):
        screen.screen(args(tmp_path, param=[]))

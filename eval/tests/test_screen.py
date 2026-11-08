"""The shared screen: staged decisions, cached points, paired signal, honest gaps."""
import argparse
import sys
from pathlib import Path
from unittest.mock import patch

import pytest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from nceval import screen, tune
from nceval.conformance import GateResult
from nceval.config import Paths
from nceval.metrics import Measurement
from nceval.point import PointResult

GRID = [26, 30, 34, 38]


class FakeEncoder:
    """Rate 1000/2^((q-26)/6) kbps, quality 50-q; the candidate scales the rate."""

    def __init__(self, factor):
        self.factor, self.calls = factor, []

    def encode(self, binary, codec, clip, q, frames, overrides, stream, metrics=None,
               own_decoder=None, standard=True):
        self.calls.append((clip.name, q, bool(overrides), standard))
        scale = self.factor if overrides else 1.0
        stream.write_text(str(1000 * scale / 2 ** ((q - 26) / 6)))
        quality = {"psnr_yuv": 50.0 - q, "vmaf_v1": 100.0 - 2 * q}
        return PointResult(GateResult(True, level="full" if standard else "own-decoder"),
                           "sha", Measurement(quality))

    def payload(self, stream, codec, frames):
        return float(stream.read_text()) * 1000 / 8 * frames / 30


@pytest.fixture
def world(tmp_path):
    clips = [tune.ClipRef(name, tmp_path / f"{name}.yuv", 16, 16, 30, 300, "static", 1e6)
             for name in tune.PROXY_CLIPS]
    paths = Paths(tmp_path / "data", tmp_path / "anchors", tmp_path / "bin", tmp_path / "work")
    with patch.object(tune, "proxy_clips", return_value=clips), \
         patch.object(screen, "load_paths", return_value=paths), \
         patch.object(screen, "measurement_fingerprint", return_value="m"), \
         patch.object(tune, "clip_fingerprint", side_effect=lambda c: c.name), \
         patch.object(tune, "calibrate_quantizers", return_value=GRID) as calibrate:
        yield tmp_path, calibrate


def run(tmp_path, factor, **changes):
    binary = tmp_path / "nanocodec"
    binary.write_bytes(b"encoder")
    fake = FakeEncoder(factor)
    args = dict(codec="h264", binary=str(binary), param=["decision.lambda_scale=1.2"],
                anchor_binary=None, anchor_param=[], clips="train", staged=True,
                frames="150", qps=None, gate="sample", workers=2, json=None)
    args.update(changes)
    with patch.object(tune, "encode_point", side_effect=fake.encode), \
         patch.object(screen, "payload_bytes", side_effect=fake.payload):
        result = screen.screen(argparse.Namespace(**args))
    return result, fake


def test_clear_win_stops_after_four_clips_and_three_qps(world):
    tmp_path, calibrate = world
    result, fake = run(tmp_path, 0.8)
    assert [s["stage"] for s in result["stages"]] == ["proxy-4"]
    assert result["decision"] == "better"
    assert len(fake.calls) == 4 * 3 * 2
    assert {q for _, q, _, _ in fake.calls} == {26, 30, 38}  # outer three of four
    assert result["stages"][0]["summary"]["psnr"]["mean"] == pytest.approx(-20, abs=0.5)
    assert calibrate.call_count == 4  # one anchor grid per clip


def test_clear_loss_stops_early(world):
    result, _ = run(world[0], 1.1)
    assert result["decision"] == "worse" and len(result["stages"]) == 1


def test_small_effect_escalates_to_full_train_reusing_points(world):
    tmp_path, _ = world
    result, fake = run(tmp_path, 0.995)
    assert [s["stage"] for s in result["stages"]] == ["proxy-4", "proxy-6", "train"]
    assert result["decision"] == "better"  # exact at the last stage
    assert len(fake.calls) == 15 * 4 * 2  # every point encoded exactly once
    _, again = run(tmp_path, 0.995)
    assert again.calls == []  # all served from the cache


def test_matched_qp_signal_and_gate_sampling(world):
    result, fake = run(world[0], 0.8)
    row = next(iter(result["stages"][0]["per_clip"].values()))
    assert row["matched"]["bits_pct"] == pytest.approx(-20)
    assert row["matched"]["d_psnr"] == 0
    standard = [(c, q) for c, q, _, s in fake.calls if s]
    assert {q for _, q in standard} == {26}  # standard decoders on each curve's first QP


def test_unstaged_screen_measures_the_whole_fixed_grid_at_once(world):
    result, fake = run(world[0], 0.9, staged=False, qps="26,30,34,38,42")
    assert [s["stage"] for s in result["stages"]] == ["all"]
    assert len(fake.calls) == 15 * 5 * 2


def test_identical_candidate_and_anchor_is_refused(world):
    with pytest.raises(SystemExit, match="identical"):
        run(world[0], 1.0, param=[])


def test_decision_rule():
    assert screen.decide({"psnr": -5.0, "vmaf_v1": -4.7}, 2.3) == "better"
    assert screen.decide({"psnr": -5.0, "vmaf_v1": -4.5}, 2.3) == "ambiguous"
    assert screen.decide({"psnr": -9.0, "vmaf_v1": 4.7}, 2.3) == "worse"
    assert screen.decide({"psnr": None, "vmaf_v1": -9.0}, 2.3) == "ambiguous"
    assert screen.decide({"psnr": 0.0, "vmaf_v1": 0.0}, 0.0) == "neutral"

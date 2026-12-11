"""The rate-controller dev tools (tools/dev/rc_size_model_fit.py, rc_budget_replay.py): the
reviewer's fixtures of 2026-12-06."""

import importlib.util
import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[2]


def load(name):
    spec = importlib.util.spec_from_file_location(name, ROOT / "tools" / "dev" / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


size_fit = load("rc_size_model_fit")
replay = load("rc_budget_replay")


def test_budget_replay_follows_a_rate_switch():
    """30 kb/s then 15 kb/s at 30 fps, a ledger with exactly a 1 % margin."""
    margin, fps = 0.01, 30.0
    rows, debt, previous_bits = [], 5000.0, None
    for frame, (bps, bits) in enumerate([(30000, 1200), (15000, 600), (15000, 400)]):
        drain = bps / fps
        if previous_bits is not None:
            debt += previous_bits - drain * (1 - margin)
        rows.append({"frame": str(frame), "type": "Inter", "bytes": str(bits // 8),
                     "target_bps": str(bps), "target_bits": str(bits),
                     "controller_state": f"drain={drain};debt={debt}"})
        previous_bits = bits
    result = replay.summarise(rows, fps)
    assert result["margin"] == pytest.approx(margin)
    assert result["granted"] is None


def test_a_failing_encoder_makes_capture_exit_nonzero(tmp_path, monkeypatch):
    fake = tmp_path / "encoder"
    fake.write_text("#!/bin/sh\nexit 1\n")
    fake.chmod(0o755)
    fake_clip(monkeypatch)
    with pytest.raises(SystemExit) as raised:
        size_fit.gen(fake, tmp_path / "out", [1])
    assert raised.value.code not in (0, None)
    assert not list((tmp_path / "out" / "runs").glob("*.meta"))


def test_budget_replay_follows_irregular_input_intervals():
    """30 kb/s at a nominal 30 fps, but two inputs 50 ms apart; exactly a 1 % margin."""
    margin, fps, bps = 0.01, 30.0, 30000
    rows, debt, previous = [], 5000.0, None
    for frame, (time_us, bits) in enumerate([(0, 1200), (50000, 800), (100000, 900)]):
        if previous is not None:
            previous_time, previous_bits = previous
            debt += previous_bits - bps * (time_us - previous_time) / 1e6 * (1 - margin)
        rows.append({"frame": str(frame), "type": "Inter", "bytes": str(bits // 8),
                     "target_bps": str(bps), "target_bits": str(bits), "time_us": str(time_us),
                     "controller_state": f"drain={bps / fps};debt={debt};budget_share=1.0"})
        previous = (time_us, bits)
    assert replay.summarise(rows, fps)["margin"] == pytest.approx(margin)


#: An encoder that succeeds after writing a one-row rate log of the 150 frames asked.
SHORT = """#!/bin/sh
while [ "$1" != "--rate-log" ]; do shift; done
printf 'frame,type,bytes,attempts\\n0,Key,100,800@10\\n' > "$2"
exit 0
"""


def fake_clip(monkeypatch):
    clip = dict(name="clip_a", frames=150, width=64, height=64)
    t = size_fit.t
    monkeypatch.setattr(t, "manifest", lambda: [clip])
    monkeypatch.setattr(t, "FULL_CLIPS", ("clip_a",))
    monkeypatch.setattr(t, "decode_command", lambda c, frames: [sys.executable, "-c", ""])
    monkeypatch.setattr(t, "fps_of", lambda c: (30, 1))
    monkeypatch.setattr(t, "kbps_for", lambda c, rung: 100)
    monkeypatch.setattr(t.fairness, "own_conditions", lambda kind: [])
    monkeypatch.setattr(t, "STRUCTURES", {"flat": [], "l1t3": []})


def test_a_short_capture_is_never_published_or_fitted(tmp_path, monkeypatch):
    fake_clip(monkeypatch)
    short = tmp_path / "encoder"
    short.write_text(SHORT)
    short.chmod(0o755)
    out = tmp_path / "out"
    with pytest.raises(SystemExit):
        size_fit.gen(short, out, [1])
    runs = out / "runs"
    assert not list(runs.glob("*.rate.csv")) and not list(runs.glob("*.meta"))
    assert not list(runs.glob("*.key"))
    # A leftover from another build in the same directory does not enter the fit either.
    (runs / "clip_a__h264-flat-100-c3.rate.csv").write_text("frame,type,bytes,attempts\n")
    (runs / "clip_a__h264-flat-100-c3.meta").write_text("64 64\n")
    assert size_fit.load(out) == []

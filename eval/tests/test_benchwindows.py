"""The sealed benchmark windows (nceval.benchwindows): a dev window of a benchmark clip's source is
refused when it overlaps, or comes within GUARD_S of, a sealed window; a window beyond it passes."""

import json

import pytest

from nceval import benchwindows

SOURCE = "/videos/drone.webm"


@pytest.fixture
def sealed(tmp_path, monkeypatch):
    """One sealed window: 30-50 s of SOURCE (600 frames at 30 fps), and a CTC sequence."""
    (tmp_path / "bench.json").write_text(json.dumps({"clips": [
        {"name": "ho_drone", "source": SOURCE, "start": 30.0, "frames": 600, "fps": 30},
        {"name": "Ctc_1280x720", "source": None, "start": 0, "frames": 130, "fps": "60/1"}]}))
    monkeypatch.setattr(benchwindows, "CLIPSET_DIR", tmp_path)
    monkeypatch.setattr(benchwindows, "MANIFESTS", ("bench.json",))
    benchwindows.sealed_windows.cache_clear()
    yield
    benchwindows.sealed_windows.cache_clear()


def dev(start, frames=150, fps=30, source=SOURCE):
    return {"name": f"tw_{start}", "source": source, "start": start, "frames": frames, "fps": fps}


@pytest.mark.parametrize("start", [25.0, 35.0, 49.0, 50.5, 24.5])
def test_overlapping_or_too_close_is_refused(sealed, start):
    # 150 frames = 5 s: 25-30 touches 30, 50.5 starts 0.5 s after the end, 24.5-29.5 ends 0.5 s
    # before the start: all inside the 1 s guard
    with pytest.raises(benchwindows.SealedWindowError):
        benchwindows.check([dev(start)])


@pytest.mark.parametrize("start", [0.0, 23.9, 51.0, 80.0])
def test_window_beyond_the_guard_passes(sealed, start):
    benchwindows.check([dev(start)])


def test_other_source_and_gap(sealed):
    benchwindows.check([dev(31.0, source="/videos/other.webm")])
    assert benchwindows.gap(SOURCE, 60.0, 65.0) == pytest.approx(10.0)
    assert benchwindows.gap("/videos/other.webm", 0, 5) is None


def test_ctc_sequence_windows_are_sealed_by_name(sealed):
    assert benchwindows.conflicts("ctc:Ctc_1280x720", 1.0, 2.0)
    assert not benchwindows.conflicts("ctc:Ctc_1280x720", 4.0, 6.0)


def test_real_manifests_load():
    benchwindows.sealed_windows.cache_clear()
    windows = benchwindows.sealed_windows()
    assert sum(len(v) for v in windows.values()) >= 97 + 100 + 34

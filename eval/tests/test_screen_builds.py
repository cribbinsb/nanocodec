"""The builds a timed screen waits for: candidate and base made at the same time, and the
screen's x86_64 release build startable ahead of need under the name the screen asks for
(2026-12-04: base then candidate one after the other, ~12-14 min before the first encode).
No build box: release_build's box step is faked; the cache is a temporary directory."""
import sys
import threading
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "bench"))
sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "dev"))
import aws_cpu_ab  # noqa: E402
import build_cache  # noqa: E402
import devscreen  # noqa: E402

BUILD_S = 0.5


def fake_box(tmp_path, monkeypatch) -> list[tuple[str, str, str]]:
    """Each box build takes BUILD_S; returns the (commit, machine, profile) built."""
    monkeypatch.setattr(aws_cpu_ab, "BUILD_CACHE", tmp_path)
    made, lock = [], threading.Lock()

    def build(commit, machine, name, binary, profile=aws_cpu_ab.TIMING_PROFILE):
        with lock:
            made.append((commit, machine, profile))
        time.sleep(BUILD_S)
        binary.write_text("elf")
    monkeypatch.setattr(aws_cpu_ab, "build_on_box", build)
    return made


def test_candidate_and_base_build_at_the_same_time(tmp_path, monkeypatch):
    made = fake_box(tmp_path, monkeypatch)
    series = {"c8i": ("x86_64", "c8i")}
    started = time.monotonic()
    cand, base = devscreen.side_binaries("a" * 40, "b" * 40, series)
    assert time.monotonic() - started < 1.8 * BUILD_S  # side by side, not 2 x BUILD_S
    assert sorted(c for c, _, _ in made) == ["a" * 40, "b" * 40]
    assert cand["x86_64"].parent.name == "a" * 12 and base["x86_64"].parent.name == "b" * 12


def test_no_base_or_the_same_commit_builds_once(tmp_path, monkeypatch):
    made = fake_box(tmp_path, monkeypatch)
    series = {"c8i": ("x86_64", "c8i")}
    assert devscreen.side_binaries("c" * 40, None, series)[1] is None
    cand, base = devscreen.side_binaries("d" * 40, "d" * 40, series)
    assert cand == base
    assert [c for c, _, _ in made] == ["c" * 40, "d" * 40]


def test_the_screen_prebuild_makes_the_release_build_the_screen_asks_for(
        tmp_path, monkeypatch):
    made = fake_box(tmp_path, monkeypatch)
    monkeypatch.setattr(build_cache, "canonical", lambda commit: "e" * 40)
    binary = aws_cpu_ab.prebuild_screen("HEAD")
    assert made == [("e" * 40, "x86_64", aws_cpu_ab.TIMING_PROFILE)]
    # the screen of that commit then finds it: no second build
    assert devscreen.binaries("e" * 40, {"c8i": ("x86_64", "c8i")})["x86_64"] == binary
    assert len(made) == 1

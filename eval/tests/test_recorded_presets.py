"""nceval.encoders.nanocodec.recorded_values: a build record's family names are those of
their day, read in their build's own preset files."""
from pathlib import Path

import pytest

from nceval.encoders.nanocodec import (FROZEN_BUILD_MARKER, preset_cli_args, preset_values,
                                       recorded_values)


def frozen_build_before_the_slow_rename(root: Path) -> Path:
    """A frozen build (presets/ beside COMMIT) from before 2026-11-21: av1/slow.toml is
    today's `veryslow` (`slower` until 2026-12-24), and no file is today's `slow`."""
    (root / FROZEN_BUILD_MARKER).write_text("20d31869\n")
    presets = root / "presets"
    (presets / "av1").mkdir(parents=True)
    (presets / "av1" / "slow.toml").write_text("planner.depth = 3\n")
    return presets


def test_a_recorded_name_reads_its_builds_own_file(tmp_path):
    presets = frozen_build_before_the_slow_rename(tmp_path)
    assert recorded_values(presets, "av1", "slow") == {"planner.depth": 3.0}
    # today's names on that build: `veryslow` is its slow.toml, `slower` and `slow` it does
    # not have
    assert preset_values(presets, "av1", "veryslow") == {"planner.depth": 3.0}
    for newer in ("slower", "slow"):
        with pytest.raises(ValueError):
            preset_values(presets, "av1", newer)


def test_a_recorded_name_the_build_never_had_is_an_error(tmp_path):
    presets = frozen_build_before_the_slow_rename(tmp_path)
    with pytest.raises(ValueError):
        recorded_values(presets, "av1", "slower")


def history_frame(root: Path, files: dict[str, str]) -> Path:
    """A frozen history build: presets/ beside COMMIT."""
    root.mkdir(parents=True, exist_ok=True)
    (root / FROZEN_BUILD_MARKER).write_text("commit\n")
    presets = root / "presets"
    for name, text in files.items():
        (presets / name).parent.mkdir(parents=True, exist_ok=True)
        (presets / name).write_text(text)
    return presets


def ladder_files(presets: Path, codec: str) -> dict[str, Path]:
    """Each of today's rung names the build has -> the file it codes with."""
    from nceval.encoders.nanocodec import preset_path
    stems = ("veryslow", "slower", "slow", "fast", "faster", "veryfast")
    return {s: preset_path(presets, codec, s) for s in stems if preset_path(presets, codec, s).is_file()}


def test_an_old_frames_slow_and_a_new_frames_slow_are_different_series(tmp_path):
    old = history_frame(tmp_path / "old", {"av1/slow.toml": "a = 1\n", "h264/fast.toml": "b = 1\n",
                                           "h264/faster.toml": "c = 1\n"})
    new = history_frame(tmp_path / "new", {"av1/slow.toml": "a = 2\n", "av1/slower.toml": "a = 1\n",
                                           "h264/fast.toml": "b = 2\n",
                                           "h264/faster.toml": "`fast` until 2026-11-21\nb = 1\n"})
    assert ladder_files(old, "av1") == {"veryslow": old / "av1/slow.toml"}
    assert set(ladder_files(new, "av1")) == {"veryslow", "slow"}
    # H.264: the old fast is today's faster; the old faster is retired (no series)
    assert ladder_files(old, "h264") == {"faster": old / "h264/fast.toml"}


def test_a_flat_frame_takes_the_renames_too(tmp_path):
    old = history_frame(tmp_path, {"h264-fast.toml": "b = 1\n", "h264-faster.toml": "c = 1\n",
                                   "vvc-fast.toml": "d = 1\n"})
    assert ladder_files(old, "h264") == {"faster": old / "h264-fast.toml"}
    assert ladder_files(old, "vvc") == {"faster": old / "vvc-fast.toml"}


def test_av2_slower_of_a_release_before_the_seventh_rung_is_todays_veryslow(tmp_path):
    old = history_frame(tmp_path / "0.15.0", {"av2/slow.toml": "a = 1\n", "av2/slower.toml": "a = 2\n"})
    new = history_frame(tmp_path / "new", {"av2/slow.toml": "a = 1\n", "av2/slower.toml": "a = 3\n",
                                           "av2/veryslow.toml": "a = 2\n"})
    # its `slower` is compared as veryslow, never with today's slower, a new preset
    assert ladder_files(old, "av2") == {"slow": old / "av2/slow.toml", "veryslow": old / "av2/slower.toml"}
    assert preset_cli_args("av2", "veryslow", old) == ("--preset", "slower")
    assert ladder_files(new, "av2") == {s: new / f"av2/{s}.toml" for s in ("slow", "slower", "veryslow")}

"""nceval.encoders.nanocodec.recorded_values and own_family(recorded=True): a build
record's family names are those of their day, read in their build's own preset files."""
from pathlib import Path

import pytest

from nceval.encoders.nanocodec import FROZEN_BUILD_MARKER, preset_values, recorded_values
from nceval.realuse import own_family


def frozen_build_before_the_slow_rename(root: Path) -> Path:
    """A frozen build (presets/ beside COMMIT) from before 2026-11-21: av1/slow.toml is
    today's `slower`, and no file is today's `slow`."""
    (root / FROZEN_BUILD_MARKER).write_text("20d31869\n")
    presets = root / "presets"
    (presets / "av1").mkdir(parents=True)
    (presets / "av1" / "slow.toml").write_text("planner.depth = 3\n")
    return presets


def test_a_recorded_name_reads_its_builds_own_file(tmp_path):
    presets = frozen_build_before_the_slow_rename(tmp_path)
    assert recorded_values(presets, "av1", "slow") == {"planner.depth": 3.0}
    # today's names on that build: `slower` is its slow.toml, `slow` it does not have
    assert preset_values(presets, "av1", "slower") == {"planner.depth": 3.0}
    with pytest.raises(ValueError):
        preset_values(presets, "av1", "slow")


def test_a_recorded_family_is_the_one_its_points_were_measured_as(tmp_path):
    presets = frozen_build_before_the_slow_rename(tmp_path)
    family = own_family("nanocodec-av1@slow", Path("nanocodec"), presets, recorded=True)
    assert family.extra == ("--param", "planner.depth=3")
    assert own_family("nanocodec-av1", Path("nanocodec"), presets, recorded=True).extra == ()


def test_a_recorded_name_the_build_never_had_is_an_error(tmp_path):
    presets = frozen_build_before_the_slow_rename(tmp_path)
    with pytest.raises(ValueError):
        recorded_values(presets, "av1", "slower")

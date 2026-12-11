"""tools/ci/check_reuse_off.py: a reuse-term setting other than 0 fails landing."""
import shutil
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "ci"))
import check_reuse_off as check  # noqa: E402

REPO = Path(__file__).resolve().parents[2]


def tree(tmp_path: Path) -> Path:
    """A copy of the files the check reads."""
    for relative in [check.DEFAULTS, Path("crates/nc-vp9/src/backend.rs")]:
        (tmp_path / relative).parent.mkdir(parents=True, exist_ok=True)
        shutil.copy(REPO / relative, tmp_path / relative)
    shutil.copytree(REPO / check.PRESETS, tmp_path / check.PRESETS)
    return tmp_path


def test_the_repository_passes():
    assert check.misses() == []


def test_a_preset_pin_is_found(tmp_path):
    root = tree(tmp_path)
    preset = root / check.PRESETS / "hevc" / "slow.toml"
    preset.write_text(preset.read_text() + "persist.reuse = 1\n")
    found = check.misses(root)
    assert len(found) == 1 and "hevc/slow.toml" in found[0]


def test_an_engine_default_and_a_codec_default_are_found(tmp_path):
    root = tree(tmp_path)
    defaults = root / check.DEFAULTS
    defaults.write_text(defaults.read_text().replace("reuse_keys: 0.0,", "reuse_keys: 2.0,"))
    backend = root / "crates/nc-vp9/src/backend.rs"
    text = backend.read_text()
    start = text.index("const DEFAULT_PARAMS")
    insert = text.index("\n", start) + 1
    backend.write_text(text[:insert] + '    ("persist.reuse_level_price", 1.0),\n' + text[insert:])
    found = check.misses(root)
    assert len(found) == 2
    assert any("engine default persist.reuse_keys" in line for line in found)
    assert any("nc-vp9" in line for line in found)


def test_an_unreadable_table_and_a_tuple_outside_one_fail_closed(tmp_path):
    root = tree(tmp_path)
    backend = root / "crates/nc-vp9/src/backend.rs"
    text = backend.read_text()
    # A reformatted table the check's pattern does not read.
    text = text.replace("const DEFAULT_PARAMS: &[(&str, f32)] = &[",
                        "const DEFAULT_PARAMS: &'static [(&'static str, f32)] = &[", 1)
    # A reuse setting spliced in from another table.
    text += '\nconst MORE: &[(&str, f32)] = &[("persist.reuse", 1.0)];\n'
    backend.write_text(text)
    found = check.misses(root)
    assert any("cannot read" in line for line in found)
    assert any("persist.reuse set to" in line for line in found)


def test_a_profile_prefixed_preset_line_and_a_named_value_are_found(tmp_path):
    root = tree(tmp_path)
    preset = root / check.PRESETS / "hevc" / "slow.toml"
    preset.write_text(preset.read_text() + "fixed_qp.persist.reuse = 1\n")
    backend = root / "crates/nc-vp9/src/backend.rs"
    backend.write_text(backend.read_text() + '\nconst ON: f32 = 1.0;\nconst T: &[(&str, f32)] = &[("persist.reuse", ON)];\n')
    found = check.misses(root)
    assert any("hevc/slow.toml" in line for line in found)
    assert any("not provably 0" in line for line in found)


def test_every_mention_on_one_line_is_checked(tmp_path):
    root = tree(tmp_path)
    backend = root / "crates/nc-vp9/src/backend.rs"
    backend.write_text(backend.read_text() + '\nconst T: &[(&str, f32)] = &[("persist.reuse_keys", 0.), ("persist.reuse", 1.)];\n')
    found = check.misses(root)
    assert len(found) == 1 and "persist.reuse set to" in found[0]

"""tools/ci/check_backend_defaults.py: value defaults are allowlisted, the list only
shrinks, and every backstop sits behind a Support the engine gates on."""
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "ci"))
import check_backend_defaults as defaults  # noqa: E402

TRAIT = """
const ROW_FILTER: Support = Support::Unsupported("rows");
pub trait CodecBackend {
    const COMPOUND: Support;
    fn compound_bits(&mut self) -> f32 {
        unreachable_hook("compound_bits", Self::COMPOUND)
    }
    fn filter_frame(&mut self) {
        unreachable_hook("filter_frame", ROW_FILTER);
    }
    fn old_default(&self) -> bool {
        false
    }
}
"""
ENGINE = ["if B::COMPOUND.provided() { backend.compound_bits(); }"]
LISTED = "old_default  # R: waits for its hook\n"


def test_the_fixture_passes():
    assert defaults.check(TRAIT, LISTED, LISTED, ENGINE) == []


def test_a_new_allowlist_entry_fails_even_with_its_default():
    trait = TRAIT.replace("    fn old_default", "    fn new_default(&self) -> u8 {\n        0\n    }\n    fn old_default")
    current = LISTED + "new_default  # R: added beside its fallback\n"
    problems = defaults.check(trait, current, LISTED, ENGINE)
    assert len(problems) == 1 and "new_default is new" in problems[0]
    # Without the line, the default itself is refused.
    problems = defaults.check(trait, LISTED, LISTED, ENGINE)
    assert len(problems) == 1 and "new_default has a default" in problems[0]


def test_no_base_is_an_error_not_a_pass():
    problems = defaults.check(TRAIT, LISTED, None, ENGINE)
    assert len(problems) == 1 and "shrink-only cannot be checked" in problems[0]


def test_a_backstop_needs_a_gated_support():
    # The engine never reads the constant: nothing gates the hook.
    problems = defaults.check(TRAIT, LISTED, LISTED, ["backend.compound_bits();"])
    assert len(problems) == 1 and "never reads B::COMPOUND" in problems[0]
    # The constant has a default (`Unsupported` for every backend unless overridden).
    trait = TRAIT.replace("const COMPOUND: Support;", 'const COMPOUND: Support = Support::Unsupported("x");')
    problems = defaults.check(trait, LISTED, LISTED, ENGINE)
    assert any("COMPOUND: Support;` of the trait" in p for p in problems)
    # A module constant that is not a Support.
    trait = TRAIT.replace("const ROW_FILTER: Support", "const ROW_FILTER: &str")
    problems = defaults.check(trait, LISTED, LISTED, ENGINE)
    assert len(problems) == 1 and "ROW_FILTER is not a Support" in problems[0]

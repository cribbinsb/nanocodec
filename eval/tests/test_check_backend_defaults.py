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


def test_a_read_in_a_comment_or_string_is_no_read():
    # Only a spelling, not a read: the engine source is a comment and a string literal.
    for engine in ['// B::COMPOUND\nbackend.compound_bits();',
                   '/* B::COMPOUND */ let s = "B::COMPOUND"; backend.compound_bits();',
                   # A diagnostic only: a raw string, and a nested block comment past its
                   # inner close.
                   'log(r#"the option "B::COMPOUND" is absent"#); backend.compound_bits();',
                   '/* outer /* inner */ B::COMPOUND */ backend.compound_bits();']:
        problems = defaults.check(TRAIT, LISTED, LISTED, [engine])
        assert len(problems) == 1 and "never reads B::COMPOUND" in problems[0], engine


def test_current_source_skips_only_the_base_comparison():
    assert defaults.check(TRAIT, LISTED, None, ENGINE, with_base=False) == []
    trait = TRAIT.replace("    fn old_default", "    fn new_default(&self) -> u8 {\n        0\n    }\n    fn old_default")
    problems = defaults.check(trait, LISTED, None, ENGINE, with_base=False)
    assert len(problems) == 1 and "new_default has a default" in problems[0]


# The files the checker reads, copied into a tree of their own.
CHECKED = ["tools/ci/check_backend_defaults.py", "tools/ci/check_analysis_readers.py",
           "tools/ci/backend_defaults_allowlist.txt",
           "crates/nc-encoder/src"] + [f"crates/nc-{codec}/src/backend/codec_backend.rs"
                                       for codec in defaults.CODECS]


def _copy_tree(dest):
    import shutil
    for relative in CHECKED:
        source, target = defaults.ROOT / relative, dest / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        if source.is_dir():
            shutil.copytree(source, target)
        else:
            shutil.copy2(source, target)


def _run(tree, *args):
    import os
    import subprocess
    env = dict(os.environ, GIT_CEILING_DIRECTORIES=str(tree.parent), NC_LAND_TARGET="main")
    return subprocess.run([sys.executable, str(tree / "tools/ci/check_backend_defaults.py"), *args],
                          cwd=tree, env=env, capture_output=True, text=True)


def test_the_split_on_a_history_free_copy(tmp_path):
    """The build box's tree has no git history (land.sh's verifier): check.sh's
    `--current-source` passes there, the full check refuses rather than passes, and the
    same tree with history (the PC's verifier) still finds a new allowlist entry."""
    import subprocess
    tree = tmp_path / "tree"
    _copy_tree(tree)
    assert _run(tree, "--current-source").returncode == 0
    full = _run(tree)
    assert full.returncode == 1 and "no git history" in full.stderr

    def git(*args):
        subprocess.run(["git", "-C", str(tree), "-c", "user.name=t", "-c", "user.email=t@t",
                        *args], check=True, capture_output=True)
    git("init", "-q", "-b", "main")
    git("add", "-A")
    git("commit", "-qm", "base")
    (tree / "notes.txt").write_text("a later commit\n")
    git("add", "-A")
    git("commit", "-qm", "notes")
    assert _run(tree).returncode == 0  # on main: compared with HEAD^
    # A listed item dropped at the base and added back on a branch is new against the base.
    allowlist = tree / "tools/ci/backend_defaults_allowlist.txt"
    name = next(line.split()[0] for line in allowlist.read_text().splitlines()
                if line.strip() and not line.startswith("#"))
    allowlist.write_text("".join(line + "\n" for line in allowlist.read_text().splitlines()
                                 if line.split()[:1] != [name]))
    git("commit", "-qam", "shrink")
    git("checkout", "-qb", "change")
    git("revert", "--no-edit", "HEAD")
    full = _run(tree)
    assert full.returncode == 1 and f"{name} is new" in full.stderr
    assert _run(tree, "--current-source").returncode == 0


def test_a_commented_out_trait_method_is_no_item():
    trait = TRAIT.replace("    fn old_default", "    /* fn removed_hook(&self); */\n"
                          "    /* outer /* inner */ fn nested_removed(&self); */\n    fn old_default")
    items = defaults.declared_items(trait)
    assert "old_default" in items and "removed_hook" not in items and "nested_removed" not in items


def test_a_backstop_guard_is_read_from_its_written_call():
    # The hook name literal is part of the call as written; a commented call is no guard.
    trait = TRAIT.replace('unreachable_hook("compound_bits", Self::COMPOUND)',
                          '/* unreachable_hook("x", Self::COMPOUND) */ unreachable_hook("compound_bits", Self::COMPOUND)')
    assert defaults.check(trait, LISTED, LISTED, ENGINE) == []

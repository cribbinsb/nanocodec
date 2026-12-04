"""tools/ci/check_analysis_readers.py: a view's use needs its own view's comment above it."""
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "ci"))
import check_analysis_readers as readers  # noqa: E402


def test_the_comment_names_the_view_and_carries_the_question():
    lines = [
        "    // Scene: how much of the picture",
        "    // is static?",
        "    let share = analysis",
        "        .scene()",
        "        .static_share();",
    ]
    assert readers.ACQUISITION.search(lines[3])["method"] == "scene"
    assert readers.comment_above(lines, 3, "Scene") == "how much of the picture is static?"
    # A comment naming the other view does not cover the reader.
    assert readers.comment_above(lines, 3, "Residual") is None


def test_a_comment_out_of_reach_does_not_count():
    lines = ["// Residual: the block's zero-vector SAD."]
    lines += ["let x = 1;"] * readers.COMMENT_REACH + ["let sad = pre.residual().zero_sad(0);"]
    assert readers.comment_above(lines, len(lines) - 1, "Residual") is None


def test_raw_accessors_and_block_readers_are_recognised():
    assert readers.FORBIDDEN.search("let sad = block.sad_prev();")
    assert readers.FORBIDDEN.search("if block.is_static() {")
    # The per-record view functions are gone (6960625bb): forbidden by name.
    assert readers.FORBIDDEN.search("let still = Scene::block_is_static(block);")
    assert readers.FORBIDDEN.search("let grid = scene.change_grid();")
    assert readers.FORBIDDEN.search("total += stats.zz_sad;")
    assert not readers.FORBIDDEN.search("total += stats.zz_sad().luma();")
    assert readers.FORBIDDEN.search("let sad = Residual::zero_sad_of(b);")
    assert readers.ACQUISITION.search("let sads = pre.residual().zero_sads();")["method"] == "residual"
    assert readers.ACQUISITION.search("motion.scene(frame.pre?)")["method"] == "scene"


def test_the_tree_passes_and_its_table_is_current():
    rows, errors = readers.scan()
    assert errors == []
    assert f"\n{readers.table(rows)}\n" in readers.HANDOFF.read_text()


READER = [
    "fn production(pre: &PreAnalysis) -> u32 {",
    "    // Residual: what is left to code at the zero vector?",
    "    pre.residual().zero_sad(0)",
    "}",
]
HELPER = [
    "#[cfg(test)]",
    "fn helper(cells: &[u32]) -> u32 {",
    "    if cells.is_empty() {",
    "        return 0;",
    "    }",
    "    cells.iter().sum()",
    "}",
]


def test_a_reader_after_a_test_only_item_is_production():
    # 387fc7517 put `#[cfg(test)]` on the helper before aq.rs' bit_weight_of,
    # and the reader's row dropped out of the table: the attribute covers its
    # item only.
    where = Path("crates/nc-encoder/src/fixture.rs")
    rows, errors = readers.scan_lines(where, HELPER + READER, test_file=False)
    assert errors == []
    assert rows == {("nc-encoder/src/fixture.rs:production", "Residual",
                     "what is left to code at the zero vector?")}
    unannotated = HELPER + [line for line in READER if "// Residual" not in line]
    rows, errors = readers.scan_lines(where, unannotated, test_file=False)
    assert rows == set() and len(errors) == 1 and "no `// Residual" in errors[0]
    # A test-only module declaration (`mod x;`) ends at its `;`.
    rows, _ = readers.scan_lines(where, ["#[cfg(test)]", "mod tests;"] + READER, test_file=False)
    assert len(rows) == 1


def test_a_module_is_test_code_only_where_its_declaration_is_test_gated(tmp_path):
    src = tmp_path / "src"
    (src / "rate").mkdir(parents=True)
    (src / "lib.rs").write_text(
        "#[cfg(test)]\n#[path = \"gated_tests.rs\"]\nmod gated;\nmod plain_tests;\nmod rate;\n"
    )
    (src / "rate.rs").write_text("#[cfg(test)]\n#[allow(unsafe_code)]\nmod tests;\n")
    for name in ("gated_tests.rs", "plain_tests.rs", "rate/tests.rs"):
        (src / name).write_text("")
    files = readers.test_module_files(sorted(src.rglob("*.rs")))
    assert readers.is_test_file(src / "gated_tests.rs", files)
    assert readers.is_test_file(src / "rate" / "tests.rs", files)
    # Named like a test module, declared for production: scanned as production.
    assert not readers.is_test_file(src / "plain_tests.rs", files)
    assert not readers.is_test_file(src / "rate.rs", files)

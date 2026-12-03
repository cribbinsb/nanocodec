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

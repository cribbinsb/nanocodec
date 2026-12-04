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


UNANNOTATED = [line for line in READER if "// Residual" not in line]
# Braces the checker must not count: in strings, raw strings, characters and
# (nested) comments inside the test-only helper (astra-review-verify-fix-2:
# `let _ = "{";` there exempted the unannotated reader after it).
BRACE_DISGUISES = [
    '    let _ = "{";',
    '    let _ = r#"{ "quoted" {"#;',
    "    let _ = '{';",
    "    let _ = b'{';",
    "    /* { /* nested { */ { */",
    "    // {",
    "    let _ = \"\\\"{\";",
]


def test_braces_in_literals_and_comments_do_not_extend_a_test_item():
    where = Path("crates/nc-encoder/src/fixture.rs")
    for disguise in BRACE_DISGUISES:
        helper = HELPER[:2] + [disguise] + HELPER[2:]
        rows, errors = readers.scan_lines(where, helper + UNANNOTATED, test_file=False)
        assert rows == set() and len(errors) == 1 and "no `// Residual" in errors[0], disguise
        rows, errors = readers.scan_lines(where, helper + READER, test_file=False)
        assert errors == [] and len(rows) == 1, disguise


def test_lifetimes_are_not_character_literals():
    where = Path("crates/nc-encoder/src/fixture.rs")
    helper = ["#[cfg(test)]", "fn helper<'a>(x: &'a [u8]) -> &'a [u8] {", "    x", "}"]
    rows, errors = readers.scan_lines(where, helper + UNANNOTATED, test_file=False)
    assert rows == set() and len(errors) == 1


def test_an_item_on_the_attributes_line_ends_where_it_ends():
    # `#[cfg(test)] fn helper() {}` covered the production function after it.
    where = Path("crates/nc-encoder/src/fixture.rs")
    for same_line in ("#[cfg(test)] fn helper() {}", "#[cfg(test)] mod tests;",
                      "#[cfg(test)] #[allow(dead_code)] fn helper() -> u8 { 0 }",
                      "#[cfg(test)] pub(crate) const fn helper() -> u8 { 0 }",
                      "#[cfg(test)] macro_rules! helper { () => {}; }",
                      "#[cfg(test)] impl<A, B> Helper for (A, B) {}"):
        rows, errors = readers.scan_lines(where, [same_line] + UNANNOTATED, test_file=False)
        assert rows == set() and len(errors) == 1, same_line
    # Test-only and production code on one line: the line is scanned.
    mixed = ["#[cfg(test)] fn helper() {} fn production(pre: &PreAnalysis) -> u32 { pre.residual().zero_sad(0) }"]
    _, errors = readers.scan_lines(where, mixed, test_file=False)
    assert len(errors) == 1


def test_a_test_only_field_or_statement_ends_at_its_own_end():
    where = Path("crates/nc-encoder/src/fixture.rs")
    field = ["struct S {", "    #[cfg(test)]", "    probe: u8,", "    kept: u8,", "}"]
    assert readers.test_only_lines("\n".join(field)) == [False, True, True, False, False]
    # Angle brackets are not tracked: a generic's comma ends the field early,
    # so its line is scanned (an error at worst), never the field after it.
    field[2] = "    probe: HashMap<u8, u8>,"
    assert readers.test_only_lines("\n".join(field)) == [False, True, False, False, False]
    statement = ["    #[cfg(test)]", "    let probe = Probe { a: 1 };"]
    rows, errors = readers.scan_lines(where, ["fn production(pre: &PreAnalysis) -> u32 {"] + statement
                                      + UNANNOTATED[1:], test_file=False)
    assert rows == set() and len(errors) == 1


def test_only_a_header_cfg_test_makes_a_file_test_code(tmp_path):
    header = tmp_path / "header.rs"
    header.write_text("//! A test-only file.\n#![cfg(test)]\n#![allow(dead_code)]\nfn a() {}\n")
    assert readers.is_test_file(header, set())
    # An inner attribute of an inline module applies to that module only
    # (astra-review-verify-fix-2, finding 2).
    nested = tmp_path / "nested.rs"
    nested.write_text("mod checks {\n    #![cfg(test)]\n}\nfn production() {}\n")
    assert not readers.is_test_file(nested, set())
    quoted = tmp_path / "quoted.rs"
    quoted.write_text('const S: &str = "#![cfg(test)]";\n')
    assert not readers.is_test_file(quoted, set())


def _classify(src):
    """Each file under `src` that the checker scans as test code, by the
    path relative to `src`."""
    paths = sorted(src.rglob("*.rs"))
    test, production = readers.module_declarations(paths)
    return {str(p.relative_to(src)) for p in paths
            if readers.is_test_file(p, test - production, frozenset(production))}


UNANNOTATED_SCENE = "pub fn still(frame: &Frame) -> f32 {\n    frame.scene().static_share()\n}\n"


def _production_reader_is_flagged(src, name):
    path = src / name
    where = Path("crates/nc-encoder/src") / name
    _, errors = readers.scan_lines(
        where, path.read_text().split("\n"), name in _classify(src))
    return len(errors) == 1 and "no `// Scene" in errors[0]


def test_a_test_module_inside_an_inline_module_does_not_exempt_the_top_level_file(tmp_path):
    # astra-review-verify-fix-3: `mod probes { #[cfg(test)] mod engine; }` is
    # src/probes/engine.rs; src/engine.rs is the production `mod engine;`.
    src = tmp_path / "src"
    (src / "probes").mkdir(parents=True)
    (src / "lib.rs").write_text("mod engine;\nmod probes {\n    #[cfg(test)]\n    mod engine;\n}\n")
    (src / "engine.rs").write_text(UNANNOTATED_SCENE)
    (src / "probes" / "engine.rs").write_text("")
    assert "engine.rs" not in _classify(src)
    assert _production_reader_is_flagged(src, "engine.rs")


def test_a_path_attribute_before_cfg_test_resolves_the_test_declaration(tmp_path):
    # `#[path]` before `#[cfg(test)]` names mock.rs for tests; engine.rs is
    # the production `#[cfg(not(test))] mod engine;`.
    src = tmp_path / "src"
    src.mkdir()
    (src / "lib.rs").write_text(
        "#[cfg(not(test))]\nmod engine;\n#[path = \"mock.rs\"]\n#[cfg(test)]\nmod engine;\n")
    (src / "engine.rs").write_text(UNANNOTATED_SCENE)
    (src / "mock.rs").write_text("")
    assert _classify(src) == {"mock.rs"}
    assert _production_reader_is_flagged(src, "engine.rs")


def test_a_file_declared_both_ways_is_production(tmp_path):
    src = tmp_path / "src"
    src.mkdir()
    (src / "lib.rs").write_text("#[cfg(test)]\nmod engine;\n#[cfg(not(test))]\n#[path = \"engine.rs\"]\nmod live;\n")
    (src / "engine.rs").write_text(UNANNOTATED_SCENE)
    assert _classify(src) == set()
    assert _production_reader_is_flagged(src, "engine.rs")


def test_a_test_target_declaring_the_library_root_does_not_exempt_it(tmp_path):
    # astra-review-verify-fix-4: an integration test's `#[path = "../src/lib.rs"]
    # mod api;` exempted the library root, which no production `mod` declares.
    crate = tmp_path / "crate"
    (crate / "src").mkdir(parents=True)
    (crate / "tests").mkdir()
    (crate / "src" / "lib.rs").write_text(UNANNOTATED_SCENE)
    (crate / "tests" / "api.rs").write_text('#[path = "../src/lib.rs"]\nmod api;\n')
    paths = sorted(crate.rglob("*.rs"))
    test, production = readers.module_declarations(paths)
    lib = crate / "src" / "lib.rs"
    assert not readers.is_test_file(lib, test - production, frozenset(production))
    _, errors = readers.scan_lines(Path("crates/nc-encoder/src/lib.rs"),
                                   lib.read_text().split("\n"), False)
    assert len(errors) == 1 and "no `// Scene" in errors[0]

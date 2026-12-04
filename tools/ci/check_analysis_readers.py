#!/usr/bin/env python3
"""Every reader of a frame's analysis names its view and its question (owner, 2026-12-03).

The analysis result is read through two views (`crates/nc-analysis/src/views.rs`):
`Scene` (the input against its reference's SOURCE: what the scene did) and
`Residual` (the input against the RECONSTRUCTION: what is left to code). A
reader that takes a scene answer from a SAD against the reconstruction, or
the reverse, is the defect this keeps out. Outside `nc-analysis` and `nc-dsp`:

- every place that takes a view (`.scene()`, `.scene(pre)`, `.residual()`,
  `.residual_with(pre)`) has, within the lines just above it, a comment
  `// Scene: <question>` or `// Residual: <question>` naming that view (tests
  and examples are exempt);
- none of the raw accessors the views replaced is called;
- nothing reaches a pre-analysis' raw block grid (`pre.blocks`: a block's
  record holds its SAD against the reconstruction and its static flag beside
  its moments), calls `sad_prev` or `is_static` of a block record, or names
  the record type (`BlockStats`, `AnalysisBlock`) outside its tests, whose
  fixtures build frames from records. The input's own part is read through
  `PreAnalysis`' moments accessors, and the grid's field stays private to
  `nc-analysis` (checked here too: the compiler then refuses any reader);
- the reader table in `docs/handoff/static-detect.md` (function, view,
  question) is the one this script generates.

    python3 tools/ci/check_analysis_readers.py            # check
    python3 tools/ci/check_analysis_readers.py --write    # rewrite the table
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
CRATES = REPO / "crates"
HANDOFF = REPO / "docs" / "handoff" / "static-detect.md"
# The crates that produce the analysis: they read their own results directly.
PRODUCERS = ("nc-analysis", "nc-dsp")
# Only these crates depend on nc-analysis; `.residual(` in a codec's syntax
# code is another method.
READER_CRATES = ("nc-encoder", "nc-cli")
BEGIN, END = "<!-- reader-table:begin -->", "<!-- reader-table:end -->"

ACQUISITION = re.compile(r"\.(?P<method>scene|residual)(?:_with)?\([^()]*\)")
COMMENT = re.compile(r"^\s*// (?P<view>Scene|Residual): (?P<question>.+)$")
CONTINUATION = re.compile(r"^\s*// (?P<text>.+)$")
FUNCTION = re.compile(r"\bfn (\w+)")
# Raw accessors the views replaced.
FORBIDDEN = re.compile(
    r"\.(?:sad_prev|is_static)\(\)|\b(?:reference_sad|scene_change_sum|scene_blocks"
    r"|scene_rows|scene_residual_sum|sampled_fine|change_grid|last_scene_sads)\("
    r"|\.reconstruction_slot\b|\.scene_sads\b"
    # The motion structs' SADs are read through their typed accessors.
    r"|\.(?:zz_sad|me_dist|whole_sad|split_sad)\b(?!\()"
    # A block record's SAD and static flag, by path or through the per-record
    # view functions that are gone.
    r"|\b(?:BlockStats|AnalysisBlock)::(?:sad_prev|is_static)\b"
    r"|\b(?:block_is_static|zero_sad_of)\("
)
# A pre-analysis' raw block grid: the field, on one line or continuing a
# chain from the line above.
RAW_GRID = re.compile(r"\bpre(?:\(\))?\s*\.blocks\b")
GRID_CHAIN = (re.compile(r"^\s*\.blocks\b"), re.compile(r"\bpre(?:\(\))?\s*$"))
# The block record's type: named by a reader's test fixtures only.
RECORD = re.compile(r"\b(?:BlockStats|AnalysisBlock)\b")
# Where the grid's field is declared, and the visibility it must not have.
GRID_OWNER = CRATES / "nc-analysis" / "src" / "preanalysis.rs"
PUBLIC_GRID = re.compile(r"^\s*pub blocks:", re.MULTILINE)
# How far above a view's use its comment may sit: the statement's first
# lines (a builder chain, an `if let` condition).
COMMENT_REACH = 8


# Test-only code: an item under `#[cfg(test)]`, a file whose header carries
# `#![cfg(test)]`, and an external module whose `mod NAME;` declaration is
# under `#[cfg(test)]` (Rust compiles each only for tests). All of it is found
# in the file's code with comments and literals blanked (`code_only`): a brace
# or an attribute inside a string or a comment is not code.
CFG_TEST = re.compile(r"#\s*\[\s*cfg\s*\(\s*test\s*\)\s*\]")
FILE_CFG_TEST = re.compile(r"#!\s*\[\s*cfg\s*\(\s*test\s*\)\s*\]")
PATH_ATTRIBUTE = re.compile(r'#\s*\[\s*path\s*=\s*"(?P<path>[^"]+)"\s*\]')
RAW_STRING_START = re.compile(r"[bc]?r(?P<hashes>#*)\"")
# Items whose end is their block or their `;`, never a `,` (a comma in their
# generics or types is not the end); `let` and the other `;` statements count
# braces inside them.
BLOCK_ITEMS = re.compile(
    r"(?:pub(?:\s*\([^)]*\))?\s+)?(?:(?:unsafe|async|const|extern(?:\s+\"[^\"]*\")?)\s+)*"
    r"(?:(?:fn|impl|mod|trait|struct|enum|union)\b|macro_rules!)"
)
STATEMENT_ITEMS = re.compile(r"(?:pub(?:\s*\([^)]*\))?\s+)?(?:let|const|static|use|type)\b")
OPENERS, CLOSERS = "([{", ")]}"


def code_only(text: str) -> str:
    """`text` with every comment and every string, byte-string and character
    literal replaced by spaces (newlines kept, so offsets and line numbers
    stay): line and nested block comments, raw strings `r#"..."#` and escapes;
    a `'` that opens no character literal is a lifetime or a label."""
    out = list(text)
    i, n = 0, len(text)

    def blank(start: int, end: int) -> None:
        for at in range(start, min(end, n)):
            if out[at] != "\n":
                out[at] = " "

    while i < n:
        c = text[i]
        if text.startswith("//", i):
            end = text.find("\n", i)
            end = n if end < 0 else end
        elif text.startswith("/*", i):
            depth, end = 0, i
            while end < n:
                if text.startswith("/*", end):
                    depth, end = depth + 1, end + 2
                elif text.startswith("*/", end):
                    depth, end = depth - 1, end + 2
                    if depth == 0:
                        break
                else:
                    end += 1
        elif (raw := RAW_STRING_START.match(text, i)) and (i == 0 or not _ident(text[i - 1])):
            close = '"' + raw["hashes"]
            end = text.find(close, raw.end())
            end = n if end < 0 else end + len(close)
        elif c == '"':
            end = i + 1
            while end < n and text[end] != '"':
                end += 2 if text[end] == "\\" else 1
            end += 1
        elif c == "'" and i + 1 < n and text[i + 1] == "\\":
            end = text.find("'", i + 3)
            end = n if end < 0 else end + 1
        elif c == "'" and i + 2 < n and text[i + 2] == "'":
            end = i + 3
        else:
            i += 1
            continue
        blank(i, end)
        i = end
    return "".join(out)


def _ident(c: str) -> bool:
    return c.isalnum() or c == "_"


def _skip_balanced(code: str, start: int) -> int:
    """The offset just after the delimiter group opening at `start`."""
    depth = 0
    for at in range(start, len(code)):
        if code[at] in OPENERS:
            depth += 1
        elif code[at] in CLOSERS:
            depth -= 1
            if depth == 0:
                return at + 1
    return len(code)


def _item_end(code: str, start: int) -> int:
    """The offset just after the item, statement, field or arm at `start`:
    an item's block or `;`; a statement's `;` (braces inside counted); else
    the first `,` or `;` at its own depth, or its first block, or where the
    enclosing group closes."""
    item = BLOCK_ITEMS.match(code, start) is not None
    statement = not item and STATEMENT_ITEMS.match(code, start) is not None
    at = start
    while at < len(code):
        c = code[at]
        if c == "{" and not statement:
            return _skip_balanced(code, at)
        if c in OPENERS:
            at = _skip_balanced(code, at)
            continue
        if c in CLOSERS:
            return at
        if c == ";" or (c == "," and not item and not statement):
            return at + 1
        at += 1
    return len(code)


def test_items(text: str) -> list[tuple[int, int, int, str]]:
    """Each item under `#[cfg(test)]` in `text`: where its attribute starts,
    where the item itself starts and where it ends (offsets into `text`), and
    the attributes between (`#[path = ...]`, `#[allow(...)]`) as written."""
    code = code_only(text)
    items = []
    for match in CFG_TEST.finditer(code):
        at = match.end()
        attributes_start = at
        while True:
            while at < len(code) and code[at].isspace():
                at += 1
            bracket = code.find("[", at)
            if not code.startswith("#", at) or bracket < 0 or code[at + 1 : bracket].strip():
                break
            at = _skip_balanced(code, bracket)
        items.append((match.start(), at, _item_end(code, at), text[attributes_start:at]))
    return items


def test_only_lines(text: str) -> list[bool]:
    """Per line of `text`: whether it is test-only code. A line is test-only
    when all of its code lies in test items; a line with no code (blank, a
    comment, a literal's continuation) when it lies inside one. A line that
    mixes test-only and production code is production (scanned)."""
    code = code_only(text)
    spans = [(start, end) for start, _, end, _ in test_items(text)]
    inside = [False] * (len(code) + 1)
    for start, end in spans:
        for at in range(start, end):
            inside[at] = True
    flags, offset = [], 0
    for line in code.split("\n"):
        positions = [offset + k for k, c in enumerate(line) if not c.isspace()]
        flags.append(all(inside[p] for p in positions) if positions else inside[offset])
        offset += len(line) + 1
    return flags


def in_test_dir(path: Path) -> bool:
    """A file of a tests, examples or benches directory (a test target)."""
    parts = path.relative_to(CRATES).parts if path.is_relative_to(CRATES) else path.parts
    return bool({"tests", "examples", "benches"} & set(parts))


def module_dir(path: Path) -> Path:
    """Where the external modules declared in `path` live (Rust's module path rules)."""
    if path.name in ("lib.rs", "main.rs", "mod.rs"):
        return path.parent
    return path.parent / path.stem


def declared_file(parent: Path, name: str, override: str | None) -> Path | None:
    """The file of module `name` declared in `parent` (`#[path]`: relative to
    the declaring file's directory), if it exists."""
    if override is not None:
        candidates = [parent.parent / override]
    else:
        candidates = [module_dir(parent) / f"{name}.rs", module_dir(parent) / name / "mod.rs"]
    return next((c.resolve() for c in candidates if c.exists()), None)


MODULE_KEYWORD = re.compile(r"(?:pub(?:\s*\([^)]*\))?\s+)?mod\s+(?P<name>\w+)\s*;")
INLINE_MODULE = re.compile(r"\bmod\s+(?P<name>\w+)\s*$")


def _attributes_before(code: str, at: int) -> tuple[int, list[tuple[int, int]]]:
    """The outer attributes directly before offset `at` in `code` (any order,
    whitespace between): their spans, and where the first starts."""
    spans: list[tuple[int, int]] = []
    while True:
        end = at
        while end > 0 and code[end - 1].isspace():
            end -= 1
        if end == 0 or code[end - 1] != "]":
            return at, spans
        depth, start = 0, end - 1
        while start >= 0:
            depth += {"]": 1, "[": -1}.get(code[start], 0)
            if depth == 0:
                break
            start -= 1
        hash_at = start - 1
        while hash_at >= 0 and code[hash_at].isspace():
            hash_at -= 1
        if hash_at < 0 or code[hash_at] != "#":
            return at, spans
        spans.insert(0, (hash_at, end))
        at = hash_at


def _enclosing_modules(code: str, at: int) -> list[str] | None:
    """The inline modules (`mod NAME { ... }`) around offset `at`, outermost
    first; None when some enclosing block is not an inline module."""
    names: list[str] = []
    depth = 0
    for index in range(at - 1, -1, -1):
        c = code[index]
        if c == "}":
            depth += 1
        elif c == "{":
            if depth:
                depth -= 1
                continue
            opener = INLINE_MODULE.search(code[max(0, index - 200) : index])
            if opener is None:
                return None
            names.insert(0, opener["name"])
    return names


def module_declarations(paths: list[Path]) -> tuple[set[Path], set[Path]]:
    """The files `mod NAME;` declarations in `paths` name: (those a test-only
    declaration names unambiguously, every file a production declaration may
    name). A declaration's attributes are its whole outer-attribute group,
    in any order (`#[path]` before or after `#[cfg(test)]`). A test-only
    declaration inside an inline module (or any other block) is left out
    rather than resolved; a production one counts for every file it may
    name: beside the declaring file and under its inline modules. A test
    target's declarations are not counted either way."""
    test: set[Path] = set()
    production: set[Path] = set()
    for path in paths:
        text = path.read_text()
        code = code_only(text)
        for declared in MODULE_KEYWORD.finditer(code):
            if declared.start() and _ident(code[declared.start() - 1]):
                continue
            _, spans = _attributes_before(code, declared.start())
            attributes = [text[start:end] for start, end in spans]
            # A test target's (tests/, examples/, benches/) own files are exempt by
            # their directory; what it declares elsewhere (`#[path = "../src/lib.rs"]`)
            # is not made test code by being declared there, nor production.
            if in_test_dir(path):
                continue
            gated = any(CFG_TEST.fullmatch(" ".join(a.split())) for a in attributes)
            override = next((m["path"] for a in attributes if (m := PATH_ATTRIBUTE.search(a))), None)
            enclosing = _enclosing_modules(code, declared.start())
            name = declared["name"]
            if gated:
                if enclosing == [] and (file := declared_file(path, name, override)):
                    test.add(file)
                continue
            bases = [path.parent] if override is not None else [module_dir(path)]
            for module in enclosing or []:
                bases.append(bases[-1] / module)
            for base in bases:
                for candidate in ([base / override] if override is not None
                                  else [base / f"{name}.rs", base / name / "mod.rs"]):
                    if candidate.exists():
                        production.add(candidate.resolve())
    return test, production


def test_module_files(paths: list[Path]) -> set[Path]:
    """The files only test-only declarations in `paths` name: a file some
    production declaration may also name is scanned as production."""
    test, production = module_declarations(paths)
    return test - production


def has_file_cfg_test(text: str) -> bool:
    """Whether the file's header (its inner attributes, before any item)
    carries `#![cfg(test)]`; an inner attribute further down applies to the
    module it sits in, not the file."""
    code, at = code_only(text), 0
    while True:
        while at < len(code) and code[at].isspace():
            at += 1
        bracket = code.find("[", at)
        if not code.startswith("#!", at) or bracket < 0 or code[at + 2 : bracket].strip():
            return False
        end = _skip_balanced(code, bracket)
        if FILE_CFG_TEST.fullmatch(code[at:end]):
            return True
        at = end


def is_test_file(path: Path, test_files: set[Path], production: frozenset[Path] = frozenset()) -> bool:
    """Whether Rust compiles all of `path` only for tests: in a test target, a
    test-only module's file (`test_module_files`), a file in a test-only
    module's directory that no production declaration names (`production`;
    this tree's layout, not a general module-reachability rule), or a
    `#![cfg(test)]` header."""
    resolved = path.resolve()
    if in_test_dir(path) or resolved in test_files:
        return True
    if resolved not in production and any(module_dir(f) in resolved.parents for f in test_files):
        return True
    return has_file_cfg_test(path.read_text())


def comment_above(lines: list[str], index: int, view: str) -> str | None:
    """The question of the nearest `// <view>:` comment just above line `index`."""
    for start in range(index, max(index - COMMENT_REACH, -1), -1):
        match = COMMENT.match(lines[start])
        if match and match["view"] == view:
            question = [match["question"].strip()]
            for line in lines[start + 1 :]:
                more = CONTINUATION.match(line)
                if not more or COMMENT.match(line):
                    break
                question.append(more["text"].strip())
            return " ".join(question)
    return None


def scan_lines(
    where: Path, lines: list[str], test_file: bool
) -> tuple[set[tuple[str, str, str]], list[str]]:
    """The reader rows and errors of one reader-crate file (`where`, relative
    to the repository) with `lines`; `test_file`: all of it is test code."""
    rows: set[tuple[str, str, str]] = set()
    errors: list[str] = []
    function, test_only = "", test_only_lines("\n".join(lines))
    for index, line in enumerate(lines):
        in_tests = test_file or test_only[index]
        named = FUNCTION.search(line)
        if named and not line.lstrip().startswith("//"):
            function = named[1]
        if line.lstrip().startswith("//"):
            continue
        if FORBIDDEN.search(line):
            errors.append(f"{where}:{index + 1}: raw analysis accessor; read it through a view")
        chained = GRID_CHAIN[0].search(line) and index and GRID_CHAIN[1].search(lines[index - 1])
        if RAW_GRID.search(line) or chained:
            errors.append(
                f"{where}:{index + 1}: a pre-analysis' raw block grid; read its moments "
                "through PreAnalysis' accessors, its SADs and static flags through a view"
            )
        if in_tests:
            continue
        if RECORD.search(line):
            errors.append(f"{where}:{index + 1}: a block record outside a test fixture")
        for match in ACQUISITION.finditer(line):
            view = match["method"].capitalize()
            question = comment_above(lines, index, view)
            if question is None:
                errors.append(f"{where}:{index + 1}: no `// {view}: <question>` comment above this reader")
            else:
                rows.add((f"{where.relative_to('crates')}:{function}", view, question))
    return rows, errors


def scan() -> tuple[list[tuple[str, str, str]], list[str]]:
    rows: set[tuple[str, str, str]] = set()
    errors: list[str] = []
    readers = [p for crate in READER_CRATES for p in sorted((CRATES / crate).rglob("*.rs"))]
    test, production = module_declarations(readers)
    test_files = test - production
    for path in readers:
        file_rows, file_errors = scan_lines(
            path.relative_to(REPO), path.read_text().split("\n"), is_test_file(path, test_files, frozenset(production))
        )
        rows |= file_rows
        errors += file_errors
    if PUBLIC_GRID.search(GRID_OWNER.read_text()):
        errors.append(f"{GRID_OWNER.relative_to(REPO)}: the block grid is public; readers go through accessors and views")
    return sorted(rows), errors


def table(rows: list[tuple[str, str, str]]) -> str:
    out = ["| reader (file:function) | view | question |", "|---|---|---|"]
    out += [f"| `{reader}` | {view} | {question} |" for reader, view, question in rows]
    return "\n".join(out)


def main() -> int:
    rows, errors = scan()
    text = HANDOFF.read_text()
    if BEGIN not in text or END not in text:
        errors.append(f"{HANDOFF.relative_to(REPO)}: reader-table markers missing")
    else:
        head, rest = text.split(BEGIN, 1)
        current, tail = rest.split(END, 1)
        wanted = f"\n{table(rows)}\n"
        if current != wanted:
            if "--write" in sys.argv[1:]:
                HANDOFF.write_text(head + BEGIN + wanted + END + tail)
            else:
                errors.append(
                    f"{HANDOFF.relative_to(REPO)}: reader table is stale; "
                    "run tools/ci/check_analysis_readers.py --write"
                )
    for error in errors:
        print(error, file=sys.stderr)
    if errors:
        return 1
    print(f"analysis readers: {len(rows)} readers name their view and question")
    return 0


if __name__ == "__main__":
    sys.exit(main())

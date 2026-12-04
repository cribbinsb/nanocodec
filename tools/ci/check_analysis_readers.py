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


# Test-only code: an item under `#[cfg(test)]`, a file starting `#![cfg(test)]`,
# and an external module whose `mod NAME;` declaration carries `#[cfg(test)]`
# (Rust compiles each only for tests).
CFG_TEST = re.compile(r"^\s*#\[cfg\(test\)\]")
FILE_CFG_TEST = re.compile(r"^\s*#!\[cfg\(test\)\]")
ATTRIBUTE = re.compile(r"^\s*#\[")
PATH_ATTRIBUTE = re.compile(r'^\s*#\[path\s*=\s*"(?P<path>[^"]+)"\]')
MODULE_DECLARATION = re.compile(r"^\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+(?P<name>\w+)\s*;")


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


def test_module_files(paths: list[Path]) -> set[Path]:
    """The files of external modules declared under `#[cfg(test)]` in `paths`,
    other attributes (`#[path = ...]`, `#[allow(...)]`) allowed between."""
    files: set[Path] = set()
    for path in paths:
        lines = path.read_text().split("\n")
        for index, line in enumerate(lines):
            if not CFG_TEST.match(line):
                continue
            override, at = None, index + 1
            while at < len(lines) and ATTRIBUTE.match(lines[at]):
                if match := PATH_ATTRIBUTE.match(lines[at]):
                    override = match["path"]
                at += 1
            declared = MODULE_DECLARATION.match(lines[at]) if at < len(lines) else None
            if declared and (file := declared_file(path, declared["name"], override)):
                files.add(file)
    return files


def is_test_file(path: Path, test_files: set[Path]) -> bool:
    """Whether Rust compiles all of `path` only for tests: in a test target,
    a test-only module's file or one of its child modules, or `#![cfg(test)]`."""
    resolved = path.resolve()
    if in_test_dir(path) or resolved in test_files:
        return True
    if any(module_dir(file) in resolved.parents for file in test_files):
        return True
    return any(FILE_CFG_TEST.match(line) for line in path.read_text().split("\n")[:40])


class TestItems:
    """Which lines of a file belong to an item under `#[cfg(test)]`: from the
    attribute to the end of the item it applies to (its closing brace at the
    depth it opened, or its `;`), so production code after a test-only item
    is scanned again."""

    def __init__(self) -> None:
        self.inside = False
        self.depth = 0
        self.opened = False

    def step(self, line: str) -> bool:
        """Whether `line` is test-only code; call once per line, in order."""
        if not self.inside:
            if CFG_TEST.match(line):
                self.inside, self.depth, self.opened = True, 0, False
            return self.inside
        code = line.split("//", 1)[0]
        if not self.opened and ATTRIBUTE.match(code):
            return True
        self.depth += code.count("{") - code.count("}")
        self.opened = self.opened or "{" in code
        if (self.opened and self.depth <= 0) or (not self.opened and code.rstrip().endswith(";")):
            self.inside = False
        return True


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
    function, items = "", TestItems()
    for index, line in enumerate(lines):
        in_tests = items.step(line) or test_file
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
    test_files = test_module_files(readers)
    for path in readers:
        file_rows, file_errors = scan_lines(
            path.relative_to(REPO), path.read_text().split("\n"), is_test_file(path, test_files)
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

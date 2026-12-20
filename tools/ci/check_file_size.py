#!/usr/bin/env python3
"""Fail when a Rust source file grows past the size of one cohesive module.

    python3 tools/ci/check_file_size.py          (tools/ci/check.sh runs it)
    python3 tools/ci/check_file_size.py --list   (every file over the limit, largest first)

Project rule (CLAUDE.md "Small modules and functions with one job each"): a file
holds one job. Past LIMIT lines of non-test code a file almost always holds several,
so the check counts each `crates/**/*.rs` file's lines outside its `#[cfg(test)]`
modules (inline test blocks are not counted; a huge test block belongs in a
`tests.rs` submodule anyway) and fails when:

  - a file not listed below is over LIMIT;
  - a file in ALLOWLIST is over its recorded count (offenders may shrink, never grow);
  - a file in ALLOWLIST is now at or under LIMIT (remove it: the list only shrinks).

GENERATED lists the exempt files: generated tables, each with its reason. ALLOWLIST
lists today's offenders, each with its non-test line count; split a file into
cohesive modules and delete its row. Lower a row's count when a file shrinks.
"""

from __future__ import annotations

import argparse
import re
import sys
from pathlib import Path

LIMIT = 1500

# Generated code and data (do not edit by hand): size follows the reference's tables and
# listings, not the design.
GENERATED = {
    "crates/nc-av1/src/tables/generated.rs": "libaom tables, tools/codegen/gen_av1_tables.py",
    "crates/nc-encoder/src/rate_control/default_controller/structure_model_weights.rs":
        "learned structure choice trees, eval/learned/structure_train.py",
    "crates/nc-av2/src/cdf_defaults.rs": "AVM CDF defaults, tools/codegen/check_av2_cdf_models.py",
    "crates/nc-av2/src/general/cdfs/defaults.rs": "AVM CDF defaults, tools/codegen/gen_av2_general_cdfs.py",
    "crates/nc-av2/src/general/cdfs.rs": "AVM CDF models, tools/codegen/gen_av2_general_cdfs.py",
    "crates/nc-av2/src/coeff_tables.rs": "AVM coefficient CDFs, examples/gen_coeff_tables.py",
    "crates/nc-vp9/src/tables.rs": "libvpx probabilities and scans, tools/codegen/gen_vp9_tables.py",
    "crates/nc-dsp/src/txfm/quantizer_matrix/tables.rs": "dav2d quantizer matrices, tools/codegen/gen_av2_qm_tables.py",
    "crates/nc-dsp/src/av2_dec/gdf_tables.rs": "dav2d GDF parameters, tools/codegen/gen_av2_gdf_tables.py",
    "crates/nc-dsp/src/av2_dec/stx_tables.rs": "dav2d secondary transform kernels, tools/codegen/gen_av2_dec_tables.py",
}

# Offenders at the time the check was added (2026-12-01), non-test lines. Shrink only.
ALLOWLIST = {
}

CFG_TEST = re.compile(r"^\s*#\[cfg\(test\)\]\s*$")
MOD_OPEN = re.compile(r"^(\s*)(?:pub(?:\([a-z]+\))?\s+)?mod\s+\w+\s*\{\s*$")
ATTRIBUTE = re.compile(r"^\s*#!?\[")


def code_lines(path: Path) -> int:
    """How many lines of `path` lie outside `#[cfg(test)] mod name { ... }` blocks."""
    return sum(1 for _ in non_test_lines(path))


def non_test_lines(path: Path):
    """(line number, text) of each line of `path` outside `#[cfg(test)] mod name { ... }`
    blocks (also used by check_uniform_settings.py).

    rustfmt puts a module's closing brace alone on a line at the `mod` line's
    indentation, so that line ends the block without parsing Rust.
    """
    lines = path.read_text().splitlines()
    i = 0
    while i < len(lines):
        if CFG_TEST.match(lines[i]):
            j = i + 1
            while j < len(lines) and ATTRIBUTE.match(lines[j]):
                j += 1
            opened = MOD_OPEN.match(lines[j]) if j < len(lines) else None
            if opened:
                close = opened.group(1) + "}"
                k = j + 1
                while k < len(lines) and lines[k].rstrip() != close:
                    k += 1
                i = k + 1
                continue
        yield i + 1, lines[i]
        i += 1


def sizes(repo: Path) -> dict[str, int]:
    return {str(path.relative_to(repo)): code_lines(path)
            for path in sorted((repo / "crates").rglob("*.rs"))
            if "/target/" not in str(path)}


def problems(measured: dict[str, int]) -> list[str]:
    found = []
    for name, lines in measured.items():
        if name in GENERATED:
            continue
        allowed = ALLOWLIST.get(name)
        if allowed is None and lines > LIMIT:
            found.append(f"{name}: {lines} non-test lines, over the {LIMIT}-line limit; "
                         "split it into cohesive modules")
        elif allowed is not None and lines > allowed:
            found.append(f"{name}: {lines} non-test lines, over its allowlisted {allowed}; "
                         "offenders may only shrink (move code out instead)")
        elif allowed is not None and lines <= LIMIT:
            found.append(f"{name}: now {lines} lines, within the limit; delete its ALLOWLIST row")
    for name in sorted(set(ALLOWLIST) | set(GENERATED)):
        if name not in measured:
            found.append(f"{name}: listed in tools/ci/check_file_size.py but no longer exists")
    return found


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--list", action="store_true", help="print every file over the limit")
    args = parser.parse_args()
    repo = Path(__file__).resolve().parents[2]
    measured = sizes(repo)
    if args.list:
        for name, lines in sorted(measured.items(), key=lambda item: -item[1]):
            if lines > LIMIT:
                tag = "generated" if name in GENERATED else ("allowlisted" if name in ALLOWLIST else "NEW")
                print(f"{lines:7d}  {tag:11s}  {name}")
        return 0
    found = problems(measured)
    for line in found:
        print(f"check_file_size: {line}", file=sys.stderr)
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main())

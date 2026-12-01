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

# Generated data (do not edit by hand): size follows the spec's tables, not the design.
GENERATED = {
    "crates/nc-av1/src/tables/generated.rs": "libaom tables, tools/codegen/gen_av1_tables.py",
    "crates/nc-av2/src/cdf_defaults.rs": "AVM CDF defaults, tools/codegen/check_av2_cdf_models.py",
    "crates/nc-av2/src/general/cdfs/defaults.rs": "AVM CDF defaults, tools/codegen/gen_av2_general_cdfs.py",
    "crates/nc-av2/src/general/cdfs.rs": "AVM CDF models, tools/codegen/gen_av2_general_cdfs.py",
    "crates/nc-av2/src/coeff_tables.rs": "AVM coefficient CDFs, examples/gen_coeff_tables.py",
    "crates/nc-vp9/src/tables.rs": "libvpx probabilities and scans, tools/codegen/gen_vp9_tables.py",
    "crates/nc-dsp/src/quantizer_matrix/tables.rs": "dav2d quantizer matrices, tools/codegen/gen_av2_qm_tables.py",
    "crates/nc-dsp/src/av2_dec/gdf_tables.rs": "dav2d GDF parameters, tools/codegen/gen_av2_gdf_tables.py",
    "crates/nc-dsp/src/av2_dec/stx_tables.rs": "dav2d secondary transform kernels, tools/codegen/gen_av2_dec_tables.py",
}

# Offenders at the time the check was added (2026-12-01), non-test lines. Shrink only.
ALLOWLIST = {
    "crates/nc-dsp/src/dispatch.rs": 8266,
    "crates/nc-av1/src/backend.rs": 7802,
    "crates/nc-dsp/src/txfm/dct.rs": 6632,
    "crates/nc-encoder/src/encoder.rs": 6179,
    "crates/nc-av2/src/block_coder.rs": 5061,
    "crates/nc-vp9/src/backend.rs": 4871,
    "crates/nc-hevc/src/backend.rs": 4113,
    "crates/nc-h264/src/backend.rs": 3761,
    "crates/nc-encoder/src/rate_control.rs": 3462,
    "crates/nc-vvc/src/backend.rs": 3277,
    "crates/nc-encoder/src/decision.rs": 3071,
    "crates/nc-dsp/src/av1_mc/high_mc.rs": 2979,
    "crates/nc-dsp/src/simd/avx2.rs": 2572,
    "crates/nc-dsp/src/codec_txfm/generic.rs": 2567,
    "crates/nc-encoder/src/spatial.rs": 2430,
    "crates/nc-encoder/src/spatial_encode.rs": 2382,
    "crates/nc-encoder/src/params.rs": 2316,
    "crates/nc-dsp/src/mc/precision_simd.rs": 2271,
    "crates/nc-av2/src/backend.rs": 2116,
    "crates/nc-hevc/src/dec/ctu.rs": 2008,
    "crates/nc-dsp/src/high_depth/mod.rs": 1833,
    "crates/nc-encoder/src/rd_split.rs": 1783,
    "crates/nc-dsp/src/high_depth/av1.rs": 1719,
    "crates/nc-av2/src/general/block/inter_syntax.rs": 1713,
    "crates/nc-vvc/src/decoder.rs": 1665,
    "crates/nc-av2/src/general/block/coefficients.rs": 1661,
    "crates/nc-checkasm/src/check_high_depth.rs": 1656,
    "crates/nc-dsp/src/simd/neon.rs": 1598,
    "crates/nc-h264/src/macroblock.rs": 1551,
    "crates/nc-dsp/src/mc/generic.rs": 1549,
    "crates/nc-av2/src/general/frame_header.rs": 1545,
    "crates/nc-analysis/src/motion.rs": 1526,
}

CFG_TEST = re.compile(r"^\s*#\[cfg\(test\)\]\s*$")
MOD_OPEN = re.compile(r"^(\s*)(?:pub(?:\([a-z]+\))?\s+)?mod\s+\w+\s*\{\s*$")
ATTRIBUTE = re.compile(r"^\s*#!?\[")


def code_lines(path: Path) -> int:
    """Lines of `path` outside `#[cfg(test)] mod name { ... }` blocks.

    rustfmt puts a module's closing brace alone on a line at the `mod` line's
    indentation, so that line ends the block without parsing Rust.
    """
    lines = path.read_text().splitlines()
    count = 0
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
        count += 1
        i += 1
    return count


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

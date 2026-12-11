#!/usr/bin/env python3
"""The reuse term stays off everywhere (owner, 2026-12-11).

The reuse term of block AQ (`persist.reuse`, crates/nc-encoder/src/rate_control/block_terms/
reuse.rs) was switched off for every codec and preset because of three measured defects, and
stays off after they were fixed on a branch because the fixed term still loses quality at the
slowest rungs (docs/handoff/rate-control.md "Reuse term off"): under a strict-buffer CBR a
refinement burst makes rate control raise the quantizer for the frames after it, a cost the
term's price (lambda at the level) does not see. It returns only as one landing that prices
that and is measured as a whole.
This check makes turning it back on piecemeal impossible: it fails when the engine default
(`PersistParams` in crates/nc-encoder/src/params/analysis.rs), a codec's DEFAULT_PARAMS or any
preset file (crates/nc-encoder/presets/**) sets `persist.reuse`, `persist.reuse_keys` or
`persist.reuse_level_price` to anything but 0, under any profile prefix (`fixed_qp.`). In codec
crates any mention of those names fails unless it is a tuple with a literal 0, and a
`DEFAULT_PARAMS` definition the check cannot read fails too. The script reads files; the values
the encoder resolves (both rate profiles, the backend's DEFAULT_PARAMS and FIXED_QP_PARAMS) are
the Rust test's. A `--param` override stays possible for measurement. The Rust test
`reuse_term_off` (crates/nc-cli/tests) checks the resolved parameters of every backend and
rung. The landing that turns the term back on removes both.

    python3 tools/ci/check_reuse_off.py
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
PARAMS = ("reuse", "reuse_keys", "reuse_level_price")
DEFAULTS = Path("crates/nc-encoder/src/params/analysis.rs")
PRESETS = Path("crates/nc-encoder/presets")
CODEC_DEFAULTS = "crates/nc-*/src/**/*.rs"
ENGINE_CRATE = "nc-encoder"
WHY = ("the reuse term is off until one landing prices what its refinements cost rate control "
       "and measures it as a whole, removing this check: docs/handoff/rate-control.md "
       "\"Reuse term off\"")

#: A preset line setting a reuse parameter, under any profile prefix (`fixed_qp.persist.reuse`).
PRESET_LINE = re.compile(r"^\s*(?:\w+\.)*persist\.(\w+)\s*=\s*([^#\s]+)")
#: A codec's `DEFAULT_PARAMS` table (not the trait's declarations or forwards).
TABLE = re.compile(r"const DEFAULT_PARAMS: &\[\(&str, f32\)\] = &\[.*?\n\];", re.S)
#: Any definition of a `DEFAULT_PARAMS` table, however written: one [`TABLE`] does not read
#: fails the check (fail closed).
DEFINITION = re.compile(r"const DEFAULT_PARAMS\s*:[^=;]*=\s*&\s*\[")
#: Any string naming a reuse parameter (under any prefix) in a codec crate, with what follows
#: it: it passes only as a parameter tuple whose value is a literal 0.
NAMED = re.compile(r'"(?:\w+\.)*persist\.(reuse|reuse_keys|reuse_level_price)"')
LITERAL_ZERO = re.compile(r"^\s*,\s*-?0+(?:\.0*)?\s*\)")


def engine_defaults(text: str) -> dict[str, float]:
    """`PersistParams`' declared defaults (`name: value, [min, max]`)."""
    block = text[text.index('PersistParams ("persist")'):]
    block = block[:block.index("\n    }\n")]
    return {m[1]: float(m[2]) for m in re.finditer(r"^\s*(\w+):\s*([-0-9.]+),\s*\[", block, re.M)}


def misses(repo: Path = REPO) -> list[str]:
    """Every place that sets a reuse-term parameter to anything but 0."""
    found = []
    defaults = engine_defaults((repo / DEFAULTS).read_text())
    for name in PARAMS:
        if defaults.get(name) != 0.0:
            found.append(f"{DEFAULTS}: engine default persist.{name} = {defaults.get(name)}")
    for path in sorted((repo / PRESETS).rglob("*.toml")):
        for number, line in enumerate(path.read_text().splitlines(), 1):
            match = PRESET_LINE.match(line)
            if match and match[1] in PARAMS and float(match[2]) != 0.0:
                found.append(f"{path.relative_to(repo)}:{number}: persist.{match[1]} = {match[2]}")
    for path in sorted(repo.glob(CODEC_DEFAULTS)):
        # The engine's own defaults are `PersistParams` (above); its tests set the term on.
        if path.relative_to(repo).parts[1] == ENGINE_CRATE:
            continue
        text = path.read_text()
        tables = {m.start() for m in TABLE.finditer(text)}
        for definition in DEFINITION.finditer(text):
            if definition.start() not in tables:
                number = text.count("\n", 0, definition.start()) + 1
                found.append(f"{path.relative_to(repo)}:{number}: a DEFAULT_PARAMS table this "
                             "check cannot read (it fails closed)")
        # Every mention of a reuse parameter, in a table or not: only a literal 0 passes.
        for match in NAMED.finditer(text):
            rest = text[match.end():text.find("\n", match.end())]
            if not LITERAL_ZERO.match(rest):
                number = text.count("\n", 0, match.start()) + 1
                found.append(f"{path.relative_to(repo)}:{number}: persist.{match[1]} set to "
                             f"something not provably 0 ({rest.strip()[:40]})")
    return found


def main() -> int:
    found = misses()
    for line in found:
        print(f"check_reuse_off: {line}: {WHY}", file=sys.stderr)
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main())

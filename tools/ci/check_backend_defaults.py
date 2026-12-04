#!/usr/bin/env python3
"""Fail when a `CodecBackend` item has a silently degrading default.

    python3 tools/ci/check_backend_defaults.py          (land.sh and tools/ci/check.sh run it)
    python3 tools/ci/check_backend_defaults.py --list   (every defaulted item and its verdict)

Owner, 2026-12-04: "no more 'missing hooks', no more random things turned off". A trait
default that returns a plausible value (None, false, 0) lets a codec that never
implemented a hook run a shared feature degraded, unseen
(docs/analysis/codec-hook-inventory-2026-12-04.md). So every item of `CodecBackend`
(crates/nc-encoder/src/backend.rs) with a default must be one of:

  - a family backstop: its body only calls `unreachable_hook(...)` (after an optional
    `let _ = ...;`), behind a `Support` constant the engine gates on and refuses at
    construction (crates/nc-encoder/src/capability.rs);
  - listed in ALLOWLIST (tools/ci/backend_defaults_allowlist.txt), one item per line with
    its verdict and reason after `#`. The list only shrinks: a listed item that no longer
    has a default fails the check until its line is deleted.

It also fails when a backend's `set_frame_context` does not destructure `FrameContext`
exhaustively (no `..`), so a new field reaches every codec or is refused with a reason.
"""

from __future__ import annotations

import argparse
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
TRAIT_FILE = ROOT / "crates/nc-encoder/src/backend.rs"
ALLOWLIST = ROOT / "tools/ci/backend_defaults_allowlist.txt"
CODECS = ("h264", "hevc", "av1", "vp9", "vvc", "av2")
BACKSTOP = re.compile(r"^(let _ = [^;]*;\s*)?unreachable_hook\([^;]*\);?$", re.S)
ITEM = re.compile(r"\b(fn|const|type)\s+([A-Za-z_0-9]+)")


def matching_brace(text: str, open_at: int) -> int:
    """Index of the brace closing the one at `open_at`."""
    depth = 0
    for i in range(open_at, len(text)):
        if text[i] == "{":
            depth += 1
        elif text[i] == "}":
            depth -= 1
            if depth == 0:
                return i
    raise ValueError("unbalanced braces")


def strip_comments(text: str) -> str:
    """Remove `//` comments (doc comments included), keeping line structure."""
    return re.sub(r"//[^\n]*", "", text)


def trait_defaults(source: str) -> dict[str, str]:
    """Each defaulted trait item's name -> its default body (or const value)."""
    text = strip_comments(source)
    start = text.index("pub trait CodecBackend {")
    open_at = text.index("{", start)
    body = text[open_at + 1 : matching_brace(text, open_at)]
    defaults: dict[str, str] = {}
    pos = 0
    while match := ITEM.search(body, pos):
        if body[: match.start()].count("{") != body[: match.start()].count("}"):
            pos = match.end()
            continue
        kind, name = match.groups()
        i, depth = match.end(), 0
        while True:
            c = body[i]
            if c in "(<[":
                depth += 1
            elif c in ")]" or (c == ">" and body[i - 1] != "-"):
                depth -= 1
            elif depth <= 0 and c == ";":
                break
            elif depth <= 0 and c == "=" and kind == "const":
                end = body.index(";", i)
                defaults[name] = " ".join(body[i + 1 : end].split())
                i = end
                break
            elif depth <= 0 and c == "{" and kind == "fn":
                end = matching_brace(body, i)
                defaults[name] = " ".join(body[i + 1 : end].split())
                i = end
                break
            i += 1
        pos = i + 1
    return defaults


def read_allowlist() -> tuple[dict[str, str], list[str]]:
    """The allowlisted items (name -> reason) and malformed lines."""
    allowed: dict[str, str] = {}
    bad: list[str] = []
    for line in ALLOWLIST.read_text().splitlines():
        if not line.strip() or line.startswith("#"):
            continue
        name, _, reason = line.partition("#")
        if not reason.strip():
            bad.append(line)
        allowed[name.strip()] = reason.strip()
    return allowed, bad


def frame_context_problems() -> list[str]:
    """Backends whose `set_frame_context` does not destructure exhaustively."""
    problems = []
    for codec in CODECS:
        path = ROOT / f"crates/nc-{codec}/src/backend/codec_backend.rs"
        text = strip_comments(path.read_text())
        at = text.find("fn set_frame_context(")
        body = text[text.index("{", at) : matching_brace(text, text.index("{", at)) + 1]
        if "FrameContext {" not in body or re.search(r"\.\.\s*\}", body):
            problems.append(f"{path.relative_to(ROOT)}: set_frame_context must destructure "
                            "FrameContext with every field named (no `..`)")
    return problems


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--list", action="store_true", help="print every defaulted item")
    args = parser.parse_args()
    defaults = trait_defaults(TRAIT_FILE.read_text())
    allowed, malformed = read_allowlist()
    problems = [f"{ALLOWLIST.relative_to(ROOT)}: no reason after '#': {line}" for line in malformed]
    for name, body in defaults.items():
        backstop = bool(BACKSTOP.match(body))
        if args.list:
            print(f"{name:32} {'backstop' if backstop else allowed.get(name, 'NOT ALLOWED')}")
        if not backstop and name not in allowed:
            problems.append(f"CodecBackend::{name} has a default ({body[:60]}): make it "
                            "required, or a family backstop (unreachable_hook) behind a "
                            "Support constant (capability.rs)")
    for name in allowed:
        if name not in defaults or BACKSTOP.match(defaults[name]):
            problems.append(f"{ALLOWLIST.relative_to(ROOT)}: {name} no longer has a value "
                            "default: delete its line (the list only shrinks)")
    problems += frame_context_problems()
    for problem in problems:
        print(problem, file=sys.stderr)
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())

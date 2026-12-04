#!/usr/bin/env python3
"""Fail when a `CodecBackend` item has a silently degrading default.

    python3 tools/ci/check_backend_defaults.py          (land.sh: before landing, and the
                                                         verifier's local Python group)
    python3 tools/ci/check_backend_defaults.py --current-source   (tools/ci/check.sh)
    python3 tools/ci/check_backend_defaults.py --list   (every defaulted item and its verdict)

Owner, 2026-12-04: "no more 'missing hooks', no more random things turned off". A trait
default that returns a plausible value (None, false, 0) lets a codec that never
implemented a hook run a shared feature degraded, unseen
(docs/analysis/codec-hook-inventory-2026-12-04.md). So every item of `CodecBackend`
(crates/nc-encoder/src/backend.rs) with a default must be one of:

  - a family backstop: its body only calls `unreachable_hook(...)` (after an optional
    `let _ = ...;`), behind a `Support` constant: a required trait constant
    (`const NAME: Support;`, no default) that the engine's code (comments and string
    literals stripped) reads as `B::NAME` somewhere outside the trait file, or a module
    constant of the trait file (`const NAME: Support = ...`: the whole-picture and row
    filters, chosen by `row_filter`). That read is only a token check: it shows the engine
    consults the constant (capability.rs's construction-time refusal reads every one), not
    that each call site of the hook is guarded by it;
  - listed in ALLOWLIST (tools/ci/backend_defaults_allowlist.txt), one item per line with
    its verdict and reason after `#`. The list only shrinks: an item not listed at the
    base (the merge base with the integration branch, or on that branch the parent
    commit) fails, and a listed item that no longer has a default fails until its line is
    deleted.

Shrink-only needs the git history; everything else reads only the current sources. The
build box's job tree has no history, so tools/ci/check.sh (run there by land.sh's
verifier) passes `--current-source`: the current-source checks only. The base comparison
runs where the history is: land.sh's pre-landing checks, and the verifier's Python group
on the PC's verifier tree (base: HEAD^ there). Without `--current-source`, a tree without
history fails rather than passes.

It also fails when a backend's `set_frame_context` does not destructure `FrameContext`
exhaustively (no `..`), so a new field reaches every codec or is refused with a reason.
"""

from __future__ import annotations

import argparse
import os
import re
import subprocess
import sys
from pathlib import Path

# The one Rust-aware masking of comments (nested block comments too) and literals (raw
# strings too), offsets kept: a name only in a comment or a message is no code.
from check_analysis_readers import code_only

ROOT = Path(__file__).resolve().parents[2]
TRAIT_FILE = ROOT / "crates/nc-encoder/src/backend.rs"
ENGINE_SRC = ROOT / "crates/nc-encoder/src"
ALLOWLIST = ROOT / "tools/ci/backend_defaults_allowlist.txt"
INTEGRATION = os.environ.get("NC_LAND_TARGET", "main")
CODECS = ("h264", "hevc", "av1", "vp9", "vvc", "av2")
BACKSTOP = re.compile(r"^(let _ = [^;]*;\s*)?unreachable_hook\([^;]*\);?$", re.S)
ITEM = re.compile(r"\b(fn|const|type)\s+([A-Za-z_0-9]+)")
#: A backstop's call in the original source: its first argument is the hook's name literal.
GUARD = re.compile(r"unreachable_hook\(\s*\"[^\"]*\"\s*,\s*(?P<own>Self::)?(?P<name>\w+)\s*\)")
#: The same call in masked code, where the literal is blanked.
GUARD_CODE = re.compile(r"unreachable_hook\(\s*,\s*(?:Self::)?\w+\s*\)")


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


def trait_body(source: str) -> tuple[str, str]:
    """The body of `pub trait CodecBackend { ... }`: as code (comments and literals masked)
    and as written, at the same offsets."""
    code = code_only(source)
    start = code.index("pub trait CodecBackend {")
    open_at = code.index("{", start)
    end = matching_brace(code, open_at)
    return code[open_at + 1 : end], source[open_at + 1 : end]


def declared_items(source: str) -> set[str]:
    """The names of the trait's own items (fn, const, type), not of anything else in the
    file, in a comment or nested in a default body."""
    body, _ = trait_body(source)
    return {match[2] for match in ITEM.finditer(body)
            if body[: match.start()].count("{") == body[: match.start()].count("}")}


def trait_defaults(source: str) -> dict[str, tuple[str, str]]:
    """Each defaulted trait item's name -> its default body (or const value), as code and
    as written."""
    body, written = trait_body(source)
    defaults: dict[str, tuple[str, str]] = {}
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
                defaults[name] = (body[i + 1 : end], written[i + 1 : end])
                i = end
                break
            elif depth <= 0 and c == "{" and kind == "fn":
                end = matching_brace(body, i)
                defaults[name] = (body[i + 1 : end], written[i + 1 : end])
                i = end
                break
            i += 1
        pos = i + 1
    return defaults


def read_allowlist(text: str) -> tuple[dict[str, str], list[str]]:
    """The allowlisted items (name -> reason) and malformed lines of `text`."""
    allowed: dict[str, str] = {}
    bad: list[str] = []
    for line in text.splitlines():
        if not line.strip() or line.startswith("#"):
            continue
        name, _, reason = line.partition("#")
        if not reason.strip():
            bad.append(line)
        allowed[name.strip()] = reason.strip()
    return allowed, bad


def base_allowlist() -> str | None:
    """The allowlist at the base the list must shrink from: the merge base with the
    integration branch, or the parent commit when HEAD is on that branch; None
    without git history (the build box's job tree), which the caller reports."""
    def git(*args: str) -> str | None:
        done = subprocess.run(["git", "-C", str(ROOT), *args], capture_output=True, text=True)
        return done.stdout.strip() if done.returncode == 0 else None

    head = git("rev-parse", "HEAD")
    base = git("merge-base", "HEAD", INTEGRATION)
    if head is None or base is None:
        return None
    if base == head:
        base = git("rev-parse", "HEAD^")
        if base is None:
            return None
    return git("show", f"{base}:{ALLOWLIST.relative_to(ROOT)}") or ""


def is_backstop(code: str) -> bool:
    """Whether a default body (as code) only calls `unreachable_hook`."""
    return bool(BACKSTOP.match(" ".join(code.split())))


def guard_problems(name: str, body: tuple[str, str], trait_source: str,
                   engine_sources: list[str]) -> list[str]:
    """Why the backstop `name` (its body as code and as written) is not behind a `Support`
    the engine gates on (none if it is)."""
    code, written = body
    call = GUARD_CODE.search(code)
    guard = call and GUARD.fullmatch(written[call.start() : call.end()])
    if not guard:
        return [f"CodecBackend::{name}: its backstop names no Support constant"]
    text = code_only(trait_source)
    constant = guard["name"]
    if guard["own"]:
        if not re.search(rf"\bconst {constant}\s*:\s*(?:crate::)?Support\s*;", text):
            return [f"CodecBackend::{name}: Self::{constant} is not a required "
                    f"`const {constant}: Support;` of the trait"]
        if not any(re.search(rf"\bB::{constant}\b", code_only(source)) for source in engine_sources):
            return [f"CodecBackend::{name}: the engine never reads B::{constant}, so nothing "
                    "gates the hook"]
        return []
    if not re.search(rf"^const {constant}\s*:\s*Support\s*=", text, re.M):
        return [f"CodecBackend::{name}: {constant} is not a Support constant of the trait file"]
    return []


def check(trait_source: str, allowlist: str, base: str | None,
          engine_sources: list[str], listing: bool = False, with_base: bool = True) -> list[str]:
    """Every problem of the trait's defaults against `allowlist` (the allowlist at the
    base: `base`, compared only `with_base`) and the engine's sources (`engine_sources`,
    for the gates)."""
    defaults = trait_defaults(trait_source)
    allowed, malformed = read_allowlist(allowlist)
    problems = [f"{ALLOWLIST.relative_to(ROOT)}: no reason after '#': {line}" for line in malformed]
    for name, body in defaults.items():
        backstop = is_backstop(body[0])
        if listing:
            print(f"{name:32} {'backstop' if backstop else allowed.get(name, 'NOT ALLOWED')}")
        if backstop:
            problems += guard_problems(name, body, trait_source, engine_sources)
        elif name not in allowed:
            shown = " ".join(body[1].split())[:60]
            problems.append(f"CodecBackend::{name} has a default ({shown}): make it "
                            "required, or a family backstop (unreachable_hook) behind a "
                            "Support constant (capability.rs)")
    for name in allowed:
        if name not in defaults or is_backstop(defaults[name][0]):
            problems.append(f"{ALLOWLIST.relative_to(ROOT)}: {name} no longer has a value "
                            "default: delete its line (the list only shrinks)")
    if not with_base:
        return problems
    if base is None:
        problems.append(f"{ALLOWLIST.relative_to(ROOT)}: no git history to find the base "
                        "allowlist, so shrink-only cannot be checked")
    else:
        before, _ = read_allowlist(base)
        problems += [f"{ALLOWLIST.relative_to(ROOT)}: {name} is new (not listed at the base): "
                     "the list only shrinks; implement the hook or make it a backstop"
                     for name in allowed if name not in before]
    return problems


def frame_context_problems() -> list[str]:
    """Backends whose `set_frame_context` does not destructure exhaustively."""
    problems = []
    for codec in CODECS:
        path = ROOT / f"crates/nc-{codec}/src/backend/codec_backend.rs"
        text = code_only(path.read_text())
        at = text.find("fn set_frame_context(")
        body = text[text.index("{", at) : matching_brace(text, text.index("{", at)) + 1]
        if "FrameContext {" not in body or re.search(r"\.\.\s*\}", body):
            problems.append(f"{path.relative_to(ROOT)}: set_frame_context must destructure "
                            "FrameContext with every field named (no `..`)")
    return problems


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--list", action="store_true", help="print every defaulted item")
    parser.add_argument("--current-source", action="store_true",
                        help="only the checks of the current sources, not shrink-only against "
                             "the base (a tree without git history: the build box)")
    args = parser.parse_args()
    engine_sources = [p.read_text() for p in sorted(ENGINE_SRC.rglob("*.rs")) if p != TRAIT_FILE]
    base = None if args.current_source else base_allowlist()
    problems = check(TRAIT_FILE.read_text(), ALLOWLIST.read_text(), base,
                     engine_sources, listing=args.list, with_base=not args.current_source)
    problems += frame_context_problems()
    for problem in problems:
        print(problem, file=sys.stderr)
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())

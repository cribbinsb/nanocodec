#!/usr/bin/env python3
"""Our encoder's rate and condition flags come from nceval.fairness only (owner, 2026-11-24).

CLAUDE.md "Dev conditions match the benchmark's": screens, trains and CPU A/Bs run our encoder
under the benchmark record's conditions (docs/benchmark-fairness.toml: strict 1 s buffer,
peak at the target, first-key lookahead off, held frames coded as skips), from one shared
definition: `nceval.fairness.command`, `own_mode` and `own_conditions` (`python3 -m
nceval.fairness own-mode` for shell). A launcher that writes `--bitrate` itself silently codes
a configuration the benchmark never runs (2026-12-10 audit: the paid CPU A/B tool and the NN
training data did, since 2026-11-21 and 2026-11-22).

This check refuses a rate or condition flag literal (`--bitrate`, `--qp`, `--peak-bitrate`,
`--buffer-ms`, `--strict-buffer`, `hold.enable`, `hold.code_skip`,
`rate.first_key_lookahead_off`) in any Python or shell file under tools/ and eval/, outside
fairness.py itself, tests, docstrings, comments and argparse option names, unless the file is
in RATE_FLAGS_ALLOWLIST with its reason (correctness and identity tools, reference encoders'
own flags, diagnosis, demo). An entry whose file no longer writes a flag is refused too, so
the list only shrinks.

    python3 tools/ci/check_rate_flags.py
"""

from __future__ import annotations

import io
import re
import sys
import tokenize
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
ROOTS = ("tools", "eval")
ALLOWLIST = Path(__file__).resolve().with_name("rate_flags_allowlist.txt")
#: The shared definition itself.
SHARED = ("eval/nceval/fairness.py",)
RATE_FLAG = re.compile(r"(?<![\w-])--(?:bitrate|qp|peak-bitrate|buffer-ms|strict-buffer)(?![\w-])"
                       r"|\b(?:hold\.enable|hold\.code_skip|rate\.first_key_lookahead_off)\b")
#: Calls whose first string names an option, not an argument our encoder is given.
OPTION_DEFINERS = ("add_argument",)
#: Tokens after which a string starts a statement (a docstring or a bare string).
STATEMENT_START = (tokenize.NEWLINE, tokenize.NL, tokenize.INDENT, tokenize.DEDENT,
                   tokenize.ENCODING)


def is_test(rel: str) -> bool:
    parts = rel.split("/")
    return "tests" in parts or "test" in parts or parts[-1].startswith("test_")


def python_hits(source: str) -> list[int]:
    """Lines of string literals holding a rate flag, but docstrings and option names."""
    hits = []
    previous: list[tokenize.TokenInfo] = []
    try:
        tokens = list(tokenize.generate_tokens(io.StringIO(source).readline))
    except (tokenize.TokenError, SyntaxError):
        return [1] if RATE_FLAG.search(source) else []
    for token in tokens:
        if token.type in (tokenize.STRING, getattr(tokenize, "FSTRING_MIDDLE", -1)) \
                and RATE_FLAG.search(token.string):
            last = previous[-1] if previous else None
            docstring = last is None or last.type in STATEMENT_START
            option = (len(previous) >= 2 and previous[-1].string == "("
                      and previous[-2].string in OPTION_DEFINERS)
            if not (docstring or option):
                hits.append(token.start[0])
        if token.type not in (tokenize.COMMENT,):
            previous.append(token)
    return hits


def shell_hits(source: str) -> list[int]:
    """Lines (comments removed) holding a rate flag."""
    hits = []
    for number, line in enumerate(source.splitlines(), 1):
        code = re.sub(r"(^|\s)#.*$", "", line)
        if RATE_FLAG.search(code):
            hits.append(number)
    return hits


def hits(rel: str, source: str) -> list[int]:
    return python_hits(source) if rel.endswith(".py") else shell_hits(source)


def allowlist(text: str) -> tuple[dict[str, str], list[str]]:
    """{path: reason} and the problems of the list itself (an entry without a reason)."""
    entries, problems = {}, []
    for line in text.splitlines():
        if not line.strip() or line.startswith("#"):
            continue
        path, _, reason = line.partition(" ")
        if not reason.strip():
            problems.append(f"{ALLOWLIST.name}: {path} has no reason")
        entries[path] = reason.strip()
    return entries, problems


def problems(files: dict[str, str], allowed: dict[str, str]) -> list[str]:
    """Each launcher writing its own rate flags, and each allowlist entry that does not."""
    out = []
    writers = set()
    for rel, source in sorted(files.items()):
        if rel in SHARED or is_test(rel):
            continue
        lines = hits(rel, source)
        if lines:
            writers.add(rel)
            if rel not in allowed:
                out.append(f"{rel}:{lines[0]}: our encoder's rate/condition flags written "
                           "here; take them from nceval.fairness (own_mode, own_conditions, "
                           f"command) or list the file in {ALLOWLIST.name} with its reason")
    out += [f"{ALLOWLIST.name}: {rel} writes no rate flag now: remove the entry"
            for rel in sorted(set(allowed) - writers)]
    return out


def repository_files() -> dict[str, str]:
    files = {}
    for root in ROOTS:
        for path in (REPO / root).rglob("*"):
            if path.suffix in (".py", ".sh") and path.is_file() \
                    and "node_modules" not in path.parts:
                files[str(path.relative_to(REPO))] = path.read_text(errors="replace")
    return files


def main() -> int:
    allowed, found = allowlist(ALLOWLIST.read_text())
    found += problems(repository_files(), allowed)
    for problem in found:
        print(problem, file=sys.stderr)
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main())

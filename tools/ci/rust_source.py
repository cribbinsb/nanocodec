"""Rust source as code: comments and literals masked, for the tools/ci checkers that look
for names in Rust (check_analysis_readers.py, check_backend_defaults.py), so a name in a
comment or a message is not taken for code. One implementation, shared."""

from __future__ import annotations

import re

RAW_STRING_START = re.compile(r"[bc]?r(?P<hashes>#*)\"")


def is_ident_char(c: str) -> bool:
    """Whether `c` can be part of a Rust identifier."""
    return c.isalnum() or c == "_"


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
        elif (raw := RAW_STRING_START.match(text, i)) and (i == 0 or not is_ident_char(text[i - 1])):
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

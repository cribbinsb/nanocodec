#!/usr/bin/env python3
"""Refuse public files that name the build or measuring machine's local paths.

    python3 tools/web/check_public_paths.py DIR_OR_FILE...
    python3 tools/web/check_public_paths.py --excludes    (the names the copy leaves out)

Everything under web/ is published as it is (tools/web/publish.sh), so a local path that a
generator or the compiler writes into a file goes public: until 2026-12-05 the results data
named each report by its absolute path on the measuring PC, and the demo's WASM modules carried
the cargo registry's absolute source paths and a preset comment naming a work directory. This
is the one check of that, run by land.sh on every landing (the results data), by publish.sh on
the whole site before it is copied, and by the eval suite (eval/tests/test_site.py).

Every file is searched as bytes (binary files included) for an absolute home path, our data
root's name, this machine's host name and `/<user>/`. Text files are also searched for a
`~/` path (in binary files those two bytes occur by chance), and a JSON file for any string
value that is an absolute path. The user and host names are read at run time, never written
here.

Exit 0 when clean, 1 listing each file and what it names.
"""

from __future__ import annotations

import getpass
import json
import socket
import sys
from pathlib import Path

#: Byte patterns no public file may contain, whatever its type.
FIXED_PATTERNS = (b"/home/", b"/Users/", b"/root/", b"nanocodec-data")
#: Searched in text files only: two bytes that random binary data contains by chance.
TEXT_PATTERNS = (b"~/",)
#: Names publish.sh never copies, at any depth: it passes each to rsync as `--exclude` (read
#: from `--excludes`), so the scan reads exactly the files the copy transfers (a worktree's
#: `.git` file, the gh-pages tree's own `.nojekyll`, the page tests, any installed packages).
NOT_PUBLISHED = (".git", ".nojekyll", "tests", "node_modules")
#: Shortest user or host name searched for: a shorter one matches ordinary text.
MIN_NAME = 4


def machine_patterns() -> tuple[bytes, ...]:
    """This machine's user (as a path component) and host names."""
    found = []
    try:
        user = getpass.getuser()
    except (KeyError, OSError):
        user = ""
    if len(user) >= MIN_NAME:
        found.append(f"/{user}/".encode())
    host = socket.gethostname().split(".")[0]
    if len(host) >= MIN_NAME:
        found.append(host.encode())
    return tuple(found)


def is_text(data: bytes) -> bool:
    try:
        data.decode("utf-8")
    except UnicodeDecodeError:
        return False
    return b"\0" not in data


def absolute_strings(node) -> list[str]:
    """Every string value of a JSON document that is an absolute or home-relative path."""
    if isinstance(node, dict):
        return [s for v in node.values() for s in absolute_strings(v)]
    if isinstance(node, list):
        return [s for v in node for s in absolute_strings(v)]
    if isinstance(node, str) and node.startswith(("/", "~/")):
        return [node]
    return []


def findings(path: Path, patterns: tuple[bytes, ...]) -> list[str]:
    """What one file names: the patterns found in it and, for JSON, its absolute paths."""
    data = path.read_bytes()
    text = is_text(data)
    found = [p.decode() for p in patterns + (TEXT_PATTERNS if text else ()) if p in data]
    if text and path.suffix == ".json":
        try:
            found += [f"absolute path {s!r}" for s in absolute_strings(json.loads(data))[:3]]
        except json.JSONDecodeError:
            pass
    return found


def files_under(root: Path):
    if root.is_file():
        yield root
        return
    for path in sorted(root.rglob("*")):
        if path.is_file() and not set(NOT_PUBLISHED) & set(path.relative_to(root).parts):
            yield path


def scan(roots: list[Path]) -> dict[Path, list[str]]:
    patterns = FIXED_PATTERNS + machine_patterns()
    return {path: found for root in roots for path in files_under(root)
            if (found := findings(path, patterns))}


def main(argv: list[str]) -> int:
    if not argv:
        print(__doc__.strip().splitlines()[2].strip(), file=sys.stderr)
        return 2
    if argv == ["--excludes"]:
        print("\n".join(NOT_PUBLISHED))
        return 0
    bad = scan([Path(a) for a in argv])
    for path, found in bad.items():
        print(f"{path}: names {', '.join(found)}", file=sys.stderr)
    if bad:
        print(f"refused: {len(bad)} public file(s) name a local path (above)", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))

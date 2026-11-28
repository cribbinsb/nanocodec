"""nc-remote build box: check the data files the checks need (tools/dev/nc_remote_data.py
sends the expected files as JSON on stdin; run with `python3 -c` over SSH).

Each file must exist with its size; a full check also compares its SHA-256. A run whose
expected set was fully checked before (the marker ncbox/data-verified-DIGEST) only stats
the files; any other run checks in full and writes the marker when all is well. Prints
{"full": bool, "problems": [[path, reason], ...]} as JSON.
"""

import hashlib
import json
import sys
from pathlib import Path

HOME = Path.home()


def problem(entry: dict, full: bool) -> str | None:
    """Why the box's copy of `entry` is not the expected one, or None."""
    path = HOME / entry["path"]
    if entry["own_link_ok"] and path.is_symlink() and path.exists():
        return None
    if not path.is_file():
        return "missing"
    size = path.stat().st_size
    if size != entry["size"]:
        return f"{size} bytes, expected {entry['size']}"
    if full:
        with path.open("rb") as stream:
            if hashlib.file_digest(stream, "sha256").hexdigest() != entry["sha256"]:
                return "SHA-256 differs from the expected one"
    return None


def main() -> None:
    request = json.load(sys.stdin)
    marker = HOME / "ncbox" / f"data-verified-{request['digest']}"
    full = request["full"] or not marker.exists()
    problems = [[e["path"], reason] for e in request["files"]
                if (reason := problem(e, full)) is not None]
    if full and not problems:
        marker.parent.mkdir(parents=True, exist_ok=True)
        marker.touch()
    print(json.dumps({"full": full, "problems": problems}))


main()

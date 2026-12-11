"""Rate-control warnings in our encoder's stderr, found and announced loudly.

`nanocodec encode` prints a line starting `nanocodec: RATE CONTROL` for each frame
coded far from the controller's own prediction and a `MISPREDICTION SUMMARY` line
at the end (crates/nc-cli/src/rate_warning.rs). A stream with them
must not be judged or used as training data unknowingly: the point engine, the
build-box encode records (tools/bench/box.py `rate_warnings`) and the dev-set
runners (tools/dev/pool_ab.py, tools/dev/chunk_eval.py) report them with
`banner`.

Shipped to the benchmark boxes beside box.py (tools/bench/fleet.py BOX_MODULES):
standard library only.
"""
from __future__ import annotations

import re
import sys

# crates/nc-cli/src/rate_warning.rs RATE_WARNING_MARKER, verbatim.
MARKER = "nanocodec: RATE CONTROL"
_SUMMARY = re.compile(r"MISPREDICTION SUMMARY: count=(\d+) worst=x([0-9.]+)")


def scan(stderr: str) -> dict | None:
    """The warnings in one encode's stderr: None when it printed none.

    `mispredicted` is the summary's frame count, `worst` its worst factor and
    `lines` the summary line verbatim."""
    lines = [line for line in stderr.splitlines() if line.startswith(MARKER)]
    if not lines:
        return None
    found = {"mispredicted": 0, "worst": 1.0}
    for line in lines:
        if (m := _SUMMARY.search(line)):
            found["mispredicted"], found["worst"] = int(m.group(1)), float(m.group(2))
    found["lines"] = [line for line in lines if "SUMMARY" in line]
    return found


def banner(label: str, warned: dict[str, dict]) -> str:
    """A loud multi-line report of the encodes in `warned` (name -> `scan`
    result), empty when there are none."""
    if not warned:
        return ""
    worst = max(w["worst"] for w in warned.values())
    bar = "!" * 78
    head = (f"{bar}\n!!! {label}: RATE CONTROL WARNINGS in {len(warned)} encode(s): "
            f"{sum(w['mispredicted'] for w in warned.values())} mispredicted frames, "
            f"worst x{worst:.2f}.\n"
            f"!!! Do not judge or train on these streams before reading why.")
    rows = [f"!!!   {name}: {w['mispredicted']} frames, worst x{w['worst']:.2f}"
            for name, w in sorted(warned.items(), key=lambda kv: -kv[1]["worst"])[:20]]
    more = [f"!!!   ... and {len(warned) - 20} more"] if len(warned) > 20 else []
    return "\n".join([head, *rows, *more, bar])


def announce(label: str, stderr: str) -> dict | None:
    """Scan one encode's stderr and print its banner to stderr when it warned."""
    found = scan(stderr)
    if found:
        print(banner(label, {label: found}), file=sys.stderr, flush=True)
    return found

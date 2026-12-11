"""Our encoder's `--rate-log` by the legacy log's column names, from either log form (the
legacy controller's log, or a plugged controller's trace log). Moved from the retired RC oracle
(nceval.rc_oracle, removed 2026-12-09 with the reconstruction-scoring path); read by
tools/dev/rc_feature_identity.py.
"""

from __future__ import annotations

from pathlib import Path

#: The rate-log columns read per coded frame.
LOG_COLUMNS = ("type", "qp", "level_q", "bytes", "budget_bits", "predicted_bits",
               "cadence_offset", "static_fraction", "buffer_fullness", "codings",
               "spatial_hint", "temporal_hint", "camera_motion", "compensable")
#: The legacy rate-log columns `read_log` gives.
READ_COLUMNS = (*LOG_COLUMNS, "target_bps", "buffer_overflows", "recoded_frames", "encode_us")
#: Where a plugged controller's trace log (`rate.controller` other than legacy) carries
#: each of them: its own column, an encoder column the CLI appends after the trace's
#: (`nc-cli/src/rate_trace_log.rs`), or a key of `state_after`, the controller's state
#: after the input (`RateControl::debug_state`: `DefaultController` reports the legacy
#: controller's plan under the legacy names; another controller may not).
TRACE_COLUMN = {"type": "type", "bytes": "bytes", "codings": "codings",
                "recoded_frames": "recoded_frames", "target_bps": "target_bps",
                "buffer_overflows": "buffer_overflows", "encode_us": "encode_us",
                # The quantizer as --qp-replay takes it (past the codec's largest
                # within the lambda headroom); the trace's own `qp` is the signalled one.
                "qp": "replay_qp"}
TRACE_STATE = ("level_q", "budget_bits", "predicted_bits", "cadence_offset",
               "static_fraction", "buffer_fullness", "spatial_hint", "temporal_hint",
               "camera_motion", "compensable")


def read_log(path: Path) -> list[dict]:
    """The rows of a `--rate-log` by the legacy log's column names, from either log
    form. A trace log whose controller does not report a column (or from a build
    before the encoder columns) is refused, naming what is missing."""
    with path.open() as f:
        header = f.readline().strip().split(",")
        rows = [dict(zip(header, line.strip().split(","))) for line in f if line.strip()]
    if "controller_state" not in header:
        return rows
    views = [legacy_view(row) for row in rows]
    # encode_us is optional (`log_stats` reads it where present).
    coded_views = coded(views)
    missing = [c for c in READ_COLUMNS if c != "encode_us"
               and not all(c in view for view in coded_views)]
    if missing:
        raise RuntimeError(
            f"{path}: this trace rate log lacks {', '.join(missing)}: the encoder columns "
            "(buffer_overflows, qp as replay_qp) come with builds whose CLI appends them, the "
            "plan columns only from a controller that reports them by these names in its "
            "debug_state (state_after), as DefaultController does")
    return views


def legacy_view(row: dict) -> dict:
    """One trace-log row under the legacy column names it has a source for."""
    view = {name: row[source] for name, source in TRACE_COLUMN.items() if row.get(source)}
    state = dict(item.split("=", 1) for item in (row.get("state_after") or "").split(";")
                 if "=" in item)
    view.update({name: integral(state[name]) for name in TRACE_STATE if name in state})
    return view


def integral(value: str) -> str:
    """A state value as the legacy log writes it: a whole number (a level) without
    the state's decimals, so `int()` reads it."""
    number = float(value)
    return str(int(number)) if number.is_integer() else value


def coded(rows: list[dict]) -> list[dict]:
    return [r for r in rows if r["type"] in ("Key", "Inter")]


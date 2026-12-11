"""A score record's per-frame metrics in compact form (owner, 2026-12-10: "only store what is
needed, in a sensible format to sensible precision").

score.py measures each frame's PSNR (Y, U, V), VMAF v1 and MS-SSIM. A record keeps their
pooled means and each window's means (`pooled`, `window_pooled`) at full precision; those are
what the reports' BDs read. The per-frame values are read only for the worst-frame, pulse and
long-window views, so they are kept to the precision those views print:

- PSNR and VMAF to 0.01 (dB, points), as uint16 hundredths (PSNR is capped at 60 dB by
  score.py, VMAF lies in 0..100: both fit);
- MS-SSIM as float32 (its interesting digits are the fourth to sixth: hundredths would lose
  them).

The arrays are packed metric by metric, compressed with zlib (stdlib: score.py runs on bare
scoring boxes) and stored base64-encoded in the record's `per_frame` field, so a record stays
one self-contained line that merges and copies between score files as before (a sidecar's
offsets would break at every merge). 150 frames: about 0.9 KB, against about 13 KB of decimal
text. A record of the older form (`per_frame` an object of float lists) reads the same through
`frames`.

A record may instead name where its per-frame metrics are (`REFERENCE`, owner, 2026-12-10): a
chip's run whose twin run on the other chip scored the byte-identical stream keeps the twin's
record without its `per_frame`, and the twin's `{run}/{series}` in this field (the streams are
bit-exact across ISAs; tools/bench/localscore.py `reference_twin`). Its pooled and window
means are the twin's, so the reports read it as it is; a reader of per-frame values resolves
it (tools/bench/report.py `resolve_per_frame`).
"""

from __future__ import annotations

import base64
import zlib

import numpy as np

#: The packed form's tag (the field's text starts with it): a later layout takes a new tag.
TAG = "pf1:"
#: Hundredths as uint16; MISSING marks a frame without the metric.
HUNDREDTHS = ("psnr_y", "psnr_u", "psnr_v", "vmaf_v1")
SCALE = 100.0
MISSING = np.iinfo(np.uint16).max
#: float32, NaN marking a frame without the metric.
FLOAT32 = ("ms_ssim",)
METRICS = HUNDREDTHS + FLOAT32
ZLIB_LEVEL = 9
#: The field of a record whose per-frame metrics are in its twin run's record of the same id.
REFERENCE = "per_frame_in"


def pack(per_frame: dict[str, list[float | None]]) -> str:
    """The packed text of `per_frame` ({metric: one value per frame}, METRICS only)."""
    unknown = set(per_frame) - set(METRICS)
    if unknown:
        raise ValueError(f"per-frame metrics without a packed form: {sorted(unknown)}")
    count = len(next(iter(per_frame.values()), []))
    if any(len(v) != count for v in per_frame.values()):
        raise ValueError("per-frame metrics of different lengths")
    present = [m for m in METRICS if m in per_frame]
    parts = []
    for m in present:
        values = np.array([np.nan if v is None else v for v in per_frame[m]], dtype=np.float64)
        if m in HUNDREDTHS:
            scaled = np.rint(values * SCALE)
            if np.any((scaled < 0) | (scaled >= MISSING)):
                raise ValueError(f"{m} outside the packed range")
            parts.append(np.where(np.isnan(values), MISSING, scaled).astype("<u2").tobytes())
        else:
            parts.append(values.astype("<f4").tobytes())
    header = f"{count}:{','.join(present)}:".encode()
    return TAG + base64.b64encode(zlib.compress(header + b"".join(parts), ZLIB_LEVEL)).decode()


def unpack(text: str) -> dict[str, list[float | None]]:
    """The per-frame metrics of a packed text (`pack`)."""
    if not text.startswith(TAG):
        raise ValueError("not a packed per-frame field")
    raw = zlib.decompress(base64.b64decode(text[len(TAG):]))
    count_text, names, body = raw.split(b":", 2)
    count, out, at = int(count_text), {}, 0
    for m in names.decode().split(",") if names else []:
        if m in HUNDREDTHS:
            values = np.frombuffer(body, "<u2", count, at)
            at += 2 * count
            out[m] = [None if v == MISSING else round(float(v) / SCALE, 2) for v in values]
        else:
            values = np.frombuffer(body, "<f4", count, at)
            at += 4 * count
            out[m] = [None if np.isnan(v) else float(v) for v in values]
    return out


def frames(record: dict) -> dict[str, list[float | None]]:
    """A record's per-frame metrics, packed or of the older form ({} when it has none)."""
    value = record.get("per_frame")
    if not value:
        return {}
    return unpack(value) if isinstance(value, str) else value


def packed(record: dict) -> dict:
    """`record` with its per-frame metrics packed; as it is when they already are, are absent,
    or hold a metric or value the packed form does not take (the standards lens's metrics,
    an uncapped PSNR): those stay as written."""
    value = record.get("per_frame")
    if not value or isinstance(value, str):
        return record
    try:
        return {**record, "per_frame": pack(value)}
    except ValueError:
        return record


def has_scores(record: dict) -> bool:
    """Whether a score record carries its scores: per-frame metrics, or a reference to the
    twin record holding them (`REFERENCE`). A refusal is checked separately."""
    return "per_frame" in record or REFERENCE in record

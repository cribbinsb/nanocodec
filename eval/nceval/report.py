"""BD-rate reports from the results database (ENCODER_PLAN.md §4.3).

For every encoder in the database (same coding structure and platform), the
BD-rate against the anchor is computed per clip, then averaged per content
class and overall (mean of per-clip values; every clip weighs the same).
A clip whose curves overlap too little is shown but left out of the means.
"""

from __future__ import annotations

from collections import defaultdict
from dataclasses import dataclass
from statistics import mean

from .bdrate import BdResult, bd_rate
from .clips import ClipSet
from .results import ResultsDb


@dataclass(frozen=True)
class ClipBd:
    encoder: str
    clip: str
    content_class: str
    result: BdResult | None  # None: missing curve(s)
    note: str = ""


def compute(db: ResultsDb, clipset: ClipSet, anchor: str, metric: str, structure: str,
            platform: str) -> list[ClipBd]:
    rows: list[ClipBd] = []
    for encoder in db.encoders(structure, platform):
        if encoder == anchor:
            continue
        for clip in clipset.clips:
            a = db.rd_points(anchor, structure, clip.name, platform, metric)
            t = db.rd_points(encoder, structure, clip.name, platform, metric)
            if len(a) < 4 or len(t) < 4:
                rows.append(ClipBd(encoder, clip.name, clip.content_class, None,
                                   f"points: anchor {len(a)}, test {len(t)}"))
                continue
            try:
                result = bd_rate([r for r, _ in a], [q for _, q in a],
                                 [r for r, _ in t], [q for _, q in t])
                rows.append(ClipBd(encoder, clip.name, clip.content_class, result))
            except ValueError as err:
                rows.append(ClipBd(encoder, clip.name, clip.content_class, None, str(err)))
    return rows


def format_report(rows: list[ClipBd], anchor: str, metric: str, per_clip: bool) -> str:
    lines = [f"BD-rate vs {anchor} on {metric} (negative = fewer bits than the anchor)", ""]
    by_encoder: dict[str, list[ClipBd]] = defaultdict(list)
    for row in rows:
        by_encoder[row.encoder].append(row)

    classes = sorted({row.content_class for row in rows})
    header = f"{'encoder':<20}" + "".join(f"{c:>12}" for c in classes) + f"{'overall':>12}"
    lines += [header, "-" * len(header)]
    for encoder, enc_rows in sorted(by_encoder.items()):
        usable = [r for r in enc_rows if r.result and r.result.reliable]
        cells = []
        for c in classes:
            values = [r.result.bd_rate_percent for r in usable if r.content_class == c]
            cells.append(f"{mean(values):>11.1f}%" if values else f"{'-':>12}")
        overall = [r.result.bd_rate_percent for r in usable]
        cells.append(f"{mean(overall):>11.1f}%" if overall else f"{'-':>12}")
        lines.append(f"{encoder:<20}" + "".join(cells))

    if per_clip:
        lines += ["", f"{'encoder':<20}{'clip':<28}{'BD-rate':>10}{'overlap':>9}  note"]
        for row in sorted(rows, key=lambda r: (r.encoder, r.clip)):
            if row.result and row.result.bd_rate_percent is not None:
                flag = "" if row.result.reliable else "UNRELIABLE (small overlap)"
                lines.append(f"{row.encoder:<20}{row.clip:<28}"
                             f"{row.result.bd_rate_percent:>9.1f}%"
                             f"{row.result.overlap_fraction:>9.2f}  {flag or row.note}")
            else:
                lines.append(f"{row.encoder:<20}{row.clip:<28}{'-':>10}{'-':>9}  {row.note}")
    return "\n".join(lines)


def format_failures(db: ResultsDb) -> str:
    failures = db.failures()
    if not failures:
        return "Conformance: all streams passed."
    lines = [f"Conformance FAILURES ({len(failures)}):"]
    lines += [f"  {enc} / {clip} / q{q}: {reason}" for enc, clip, q, reason in failures]
    return "\n".join(lines)

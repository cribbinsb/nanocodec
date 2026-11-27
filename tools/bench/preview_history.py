"""The history page's data for the local benchmark preview (tools/bench/preview.py).

One frame per day's build, from the per-day CBR benchmark reports the history run writes
(tools/bench/history_plan.py and report.py `--mode`; the run's Fixed QP reports are not shown,
BP-4 being CBR only):

    <history>/days.json                              [{day, commit, full, codecs}]
    <history>/reports/<day>/cbr/report.json          the report stage's JSON
    <history>/reports/<day>/conditions.json          the day's conditions, adaptations and note

A day is finished when its report.json exists (it is written in one go); an unfinished day is
listed with the reason, never drawn. Every figure is a report's: our families' common
set BD-J and speed per frame, the reference encoders' from the newest frame that has them (they
are fixed builds), and each day's compliance as the worst over our families.
"""

from __future__ import annotations

import json
from pathlib import Path

DEFAULT_HISTORY = Path.home() / "nanocodec-data" / "bench" / "history-days"
#: The earlier history page's captions (per day: summary, structural landings, per-codec
#: items). Only the structural landings are reused: the per-codec items quote figures of the
#: withdrawn procedure.
DEFAULT_CAPTIONS = Path.home() / "nanocodec-data" / "work" / "history-anim" / "captions-draft.json"
DATA_NAME = "bp3-history.json"
OWN_PREFIX = "nanocodec-"
MODE = "cbr"
#: The BP-4 history reports' name in the main reports directory (`history-<machine>.json`),
#: listed on the page until this preview reads them.
BP4_NAME = "history"
#: How the history run's points are timed: BP-3's one-encode boxes, until the history builds are
#: re-timed under BP-4 (procedure section 14, T31).
BP3_MACHINE_NAME = "one encode at a time on c8i.2xlarge (Intel Granite Rapids)"
BP3_TIMING = ("AWS c8i.2xlarge (Intel Granite Rapids, 8 vCPU), one encode at a time on vCPU 1: "
              "the BP-3 timing; the history builds are re-timed under BP-4 later (procedure "
              "section 14)")
COMMIT_SHOWN = 9
#: Why a day has no CBR frame (the first CBR rate control landed on 2026-11-07, 2c8eb080f; the
#: history run's CBR series starts with the 2026-11-09 build).
NO_CBR = "no CBR series: the history run's CBR series starts with the 2026-11-09 build"
UNFINISHED = "not finished yet (no report)"
#: The history clips' record, written beside the reports from the one clip-list definition
#: (eval/clipset/history-set.json through tools/bench/history_clips.py): the clip counts, how
#: the subset was chosen and its measured error against the full set.
SUBSET_FILE = "subset.json"
REFERENCES_DIR = "references"


def signed_range(values: list[float]) -> str:
    """"-0.1 to +0.2" for a list of signed differences in BD-J points."""
    return f"{min(values):+.1f} to {max(values):+.1f}"


def subset_note(subset: dict) -> str:
    """What the frames are measured on: the subset, how it was chosen, and how far its figures
    sit from the full set's on the benchmark builds (every number is the record's)."""
    text = (f"Clips: the \"ours\" history subset, {subset['clips']} of the {subset['full_clips']} "
            "clips of the \"ours\" held-out set. VC-1K and AOM-CTC clips are not in this round.")
    if not subset.get("validation"):
        return text
    now, before = subset["validation"][str(subset["clips"])], subset["validation"][str(subset["base_clips"])]
    spread = lambda rows, key: signed_range([r[key] for r in rows.values()])  # noqa: E731
    return text + (
        f" The subset is the {subset['base_clips']} clips of the first draw and "
        f"{subset['clips'] - subset['base_clips']} added on {subset['date']}, chosen so that the "
        "reference encoders score on the subset as on the full set, within the full set's mix of "
        "content classes; no result of ours entered the choice. Subset minus full set, in BD-J "
        f"points, over the two benchmark builds ({subset['builds']}) and both rate modes: our "
        f"families' mean {spread(now, 'ours')} (on the first {subset['base_clips']} alone: "
        f"{spread(before, 'ours')}), the references' mean {spread(now, 'refs')} "
        f"({spread(before, 'refs')}), and the gap between our front and the references' front at "
        f"matched speed {spread(now, 'gap')} ({spread(before, 'gap')}; positive: our front looks "
        "closer to the references on the subset than on the full set).")


NOTES = (
    "CBR only. The history run's CBR series starts with the 2026-11-09 build; 2026-11-06 to "
    "2026-11-08 are not shown (2026-11-06 has no CBR rate control at all; it first landed on "
    "2026-11-07).",
    "Conditions, every day: strict buffer (bound 1.0) and the first key frame's lookahead off. "
    "Builds from before --strict-buffer (2026-11-22) set the bound with rate.recode_overflow=1.0; "
    "each frame lists how its commands were adapted.",
    "Compliance is measured per day and shown with each frame. The 2026-11-09 to 2026-11-12 "
    "builds run about 4.5–4.8 % over the target rate, and the 2026-11-11, 2026-11-12 and "
    "2026-11-15 to 2026-11-20 builds have 1–3 points at 1.04–1.085 buffers: those builds have no "
    "hard bound.",
    "AV2 key-frame positions are unchecked.",
    "Each frame's BD-J is over that day's common set: the history clips on which every family "
    "of that day's report has well-formed curves. The set differs between days (each frame "
    "states its count), so small day-to-day moves can be the clips' and not the build's.",
    "References: measured once on the history clips, benchmark of 2026-11-24 (the main \"ours\" "
    "run's stored streams and times, restricted to these clips; no new runs), and drawn as the "
    "same fixed points on every frame, with their own front.",
    "The references' clips are not each day's: each reference is averaged over its own "
    "anchor-valid history clips (its count is in its tooltip and the table below), because "
    "the clips on which every reference has well-formed curves are too few; each day's "
    "frame is over that day's common set. Read gaps between our front and a reference with "
    "that in mind.",
)


def read_json(path: Path):
    return json.loads(path.read_text()) if path.is_file() else None


def series_of(report: dict) -> dict:
    """The report's one timing series."""
    (body,) = report["series"].values()
    return body


def reference_point(row: dict) -> dict:
    """A reference's BD-J over its own anchor-valid history clips (the common set of every
    reference is small on the history clips), with its interval, clip count and speed."""
    j = (row.get("bd_own_set") or {}).get("j") or {}
    return {"j": j.get("mean"), "low": j.get("low"), "high": j.get("high"),
            "speed": row.get("speed_mpix_per_cpu_s"), "clips": row.get("own_clips")}


def references(reports: Path, describe, finite) -> dict | None:
    """The reference encoders as fixed points: reports/references/cbr/report.json, the
    main "ours" benchmark's stored runs restricted to the history clips."""
    report = read_json(reports / REFERENCES_DIR / MODE / "report.json")
    if not report:
        return None
    body = series_of(report)
    shown = {f: row for f, row in body["families"].items()
             if not f.startswith(OWN_PREFIX) and not describe(f)["drop"]
             and not describe(f)["metric_tuned"]}
    return finite({
        "view_clips": body["view_clips"], "common_clips": body["common_clips"],
        "values": {f: reference_point(row) | {k: describe(f)[k] for k in ("label", "owner")}
                   for f, row in shown.items()},
    })


def point(row: dict) -> dict:
    """A family's common-set BD-J with its interval, and its speed."""
    j = (row.get("bd") or {}).get("j") or {}
    return {"j": j.get("mean"), "low": j.get("low"), "high": j.get("high"),
            "speed": row.get("speed_mpix_per_cpu_s"), "clips": row.get("clips")}


def dig(record: dict | None, *keys):
    for key in keys:
        record = record.get(key) if isinstance(record, dict) else None
    return record


def compliance(families: dict) -> list[dict]:
    """The day's compliance: the worst of each figure over our families, as labelled rows."""
    ours = [row["compliance"] for f, row in families.items()
            if f.startswith(OWN_PREFIX) and row.get("compliance")]

    def worst(*keys):
        values = [v for v in (dig(c, *keys) for c in ours) if isinstance(v, (int, float))]
        return max(values) if values else None

    def lowest(*keys):
        values = [v for v in (dig(c, *keys) for c in ours) if isinstance(v, (int, float))]
        return min(values) if values else None

    rows = [
        ("worst buffer peak at its own rate", worst("own_rate", "worst_peak_buffers"), "{:.3f} buffers"),
        ("worst buffer peak at the target rate", worst("target_rate", "worst_peak_buffers"), "{:.3f} buffers"),
        ("largest share of points over 1.0 buffers (own rate)", worst("own_rate", "share_points_over_1"), "{:.2%}"),
        ("largest share of points over 1.0 buffers (target rate)", worst("target_rate", "share_points_over_1"), "{:.2%}"),
        ("achieved / target rate, lowest family mean", lowest("mean_rate_over_target"), "{:.3f}"),
        ("achieved / target rate, highest family mean", worst("mean_rate_over_target"), "{:.3f}"),
    ]
    return [{"label": label, "value": form.format(value)} for label, value, form in rows
            if value is not None]


def measured_compliance(measured: dict) -> list[dict]:
    """The day's compliance as its conditions.json states it (the history run's own summary
    over our CBR points), as labelled rows."""
    points = measured.get("cbr_points")
    rows = [
        ("worst buffer peak at its own rate", "worst_peak_buffers_own_rate", "{:.3f} buffers"),
        ("worst buffer peak at the target rate", "worst_peak_buffers_target", "{:.3f} buffers"),
        (f"points over 1.0 buffers at their own rate, of {points}", "points_over_1_own_rate", "{}"),
        (f"points over 1.0 buffers at the target rate, of {points}", "points_over_1_target", "{}"),
        ("achieved / target rate, median", "median_rate_over_target", "{:.3f}"),
        ("achieved / target rate, worst point", "worst_rate_over_target", "{:.3f}"),
        ("AV2 key positions", "av2_keys", "{}"),
    ]
    return [{"label": label, "value": form.format(measured[key])} for label, key, form in rows
            if measured.get(key) is not None]


def day_view(report: dict) -> dict:
    body = series_of(report)
    families = body["families"]
    return {
        "clips": body["common_clips"], "view_clips": body["view_clips"],
        "values": {f.removeprefix(OWN_PREFIX): point(row) for f, row in families.items()
                   if f.startswith(OWN_PREFIX)},
        "compliance": compliance(families),
        "encoder_failures": len(report.get("encoder_failures") or {}),
        "provenance": dig(report, "provenance", "encoders", "nanocodec"),
        "procedure": dig(report, "provenance", "procedure", "report"),
        "series": next(iter(report["series"])),
    }


def caption(captions: dict, day: str) -> list[str]:
    return list((captions.get(day) or {}).get("structural") or [])


def frame(day: dict, reports: Path, captions: dict, finite, absent: dict) -> dict | None:
    """One day's frame, or None (its reason in `absent`) when it has no CBR report."""
    date = day["day"]
    conditions = read_json(reports / date / "conditions.json") or {}
    if not conditions.get("cbr", True):
        # such a day's CBR report holds the zero line only: there is no CBR series
        absent[date] = NO_CBR
        return None
    report = read_json(reports / date / MODE / "report.json")
    if not report:
        absent[date] = UNFINISHED
        return None
    view = finite(day_view(report))
    if conditions.get("measured"):
        view["compliance"] = measured_compliance(conditions["measured"])
    rungs: dict[str, list[str]] = {}
    for key in view["values"]:
        codec, _, preset = key.partition("@")
        if preset not in rungs.setdefault(codec, []):
            rungs[codec].append(preset)
    return {
        "id": date, "label": day.get("label", date), "tick": day.get("tick", date[5:]),
        "commit": day["commit"][:COMMIT_SHOWN], "commit_date": day.get("commit_date"),
        "codecs": day["codecs"].split(), "rungs": rungs, "view": view,
        "adaptations": conditions.get("adaptations") or {}, "note": conditions.get("note"),
        "checks": conditions.get("checks"), "caption": caption(captions, date),
    }


def history_data(history: Path, captions_path: Path, shared: dict, describe, finite) -> dict:
    """The history page's data from whatever days are finished; `shared` is the preview's
    name and the machines of its selector. The history's own timing machine is its reports'
    series, timed as BP3_TIMING."""
    days = read_json(history / "days.json") or []
    days += read_json(history / "reports" / "extra.json") or []  # labelled builds beside the days
    captions = read_json(captions_path) or {}
    absent: dict[str, str] = {}
    frames = [f for f in (frame(d, history / "reports", captions, finite, absent)
                          for d in days) if f]
    procedures = sorted({f["view"]["procedure"] for f in frames if f["view"]["procedure"]})
    series = sorted({f["view"]["series"] for f in frames})
    subset = read_json(history / "reports" / SUBSET_FILE)
    return shared | {
        # a history without a recorded subset (reports/subset.json) says nothing about it
        "procedure": ", ".join(procedures) or "not recorded",
        "series": series[0] if len(series) == 1 else None, "machine_name": BP3_MACHINE_NAME,
        "machine_about": BP3_TIMING,
        "subset": {"clips": subset["clips"] if subset else None},
        "notes": [*([subset_note(subset)] if subset else []), *NOTES], "frames": frames,
        "references": references(history / "reports", describe, finite), "absent": absent,
        "status": f"{len(frames)} of {len(days)} builds have a finished CBR report; the rest "
                  "are not drawn.",
        "source": str(history / "reports"),
    }

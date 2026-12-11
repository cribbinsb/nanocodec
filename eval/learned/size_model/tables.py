"""Per-picture tables for the size model's fit: a capture's rate logs parsed into the columns of
/mldata/nanocodec-datasets/rc-size-model-20261208/pictures6.csv.gz (README there), plus what a
representative capture adds: the source's set, kind and source group, the forced structure option,
the picture's own `nref`, its frame kind and the served key input `cell_sd`.

    python3 eval/learned/size_model/tables.py CAPTURE_DIR OUT.csv.gz

CAPTURE_DIR holds jobs.json (sources and jobs) and logs/<job id>.csv.gz (one rate log per encode,
`--rate-log` of a build that writes the `zero_sad_bins` column).
"""

from __future__ import annotations

import csv
import gzip
import json
import math
import sys
from pathlib import Path

COLS = ["cond", "clip", "family", "cls", "codec", "preset", "T", "rung", "kbps", "w", "h", "fps",
        "frame", "type", "t", "cadence", "repeat", "ref_step", "var", "zms", "mcs", "scs",
        "lms", "cam", "comp", "first_bits", "first_step", "first_eff", "forecast",
        "kept_bits", "kept_step", "codings", "attempts", "skip", "block_bits", "target_bits",
        "max_bits", "primary", "zh0", "zh1", "zh2", "zh3", "zh4", "zh5", "zh6", "zh7"]
EXTRA = ["cell_sd", "set", "kind", "source", "option", "nref", "pkind", "hold", "learned_margin",
         "start"]
#: The top temporal layer of a stream that signals three: never referenced, whichever pattern a
#: section runs (L1T2 runs on layers 0 and 2 of such a stream, L1T3 on 0, 1 and 2); the rate log
#: names the pattern only on a section's first picture. Every layered preset signals three
#: (`--dump-params` structure.signalled_layers).
TOP_LAYER = 2
#: Frame hold's verdicts that code a refinement of a still picture (rate_control/traced.rs).
REFINEMENT_VERDICTS = {"refine", "refinement"}
CELL = 8
#: The served first-key input: (spatial_hint / cells - 1) / CELL_SD_SCALE (default_controller/layer.rs).
CELL_SD_SCALE = 8.0


def state(text: str) -> dict[str, str]:
    return dict(kv.split("=", 1) for kv in text.split(";") if "=" in kv)


def picture_kind(r: dict, nref: int) -> str:
    """first_key | periodic_key | refinement | leaf | base | inter (the error tables' split)."""
    if r["type"] == "Key":
        return "first_key" if r["frame"] == "0" else "periodic_key"
    if r["hold"].split("@")[0] in REFINEMENT_VERDICTS or r.get("planned_refinement") == "1":
        return "refinement"
    if nref:
        return "leaf"
    if r["cadence"].startswith("b"):
        return "base"
    return "inter"


def rows(capture: Path):
    data = json.loads((capture / "jobs.json").read_text())
    sources, jobs = data["sources"], {j["id"]: j for j in data["jobs"]}
    for log in sorted((capture / "logs").glob("*.csv.gz")):
        job = jobs[log.name.removesuffix(".csv.gz")]
        s = sources[job["source"]]
        cells = math.ceil(s["w"] / CELL) * math.ceil(s["h"] / CELL)
        for r in csv.DictReader(gzip.open(log, "rt")):
            if r["type"] not in ("Key", "Inter") or not r["attempts"] or r["pictures"] != "1":
                continue
            att = [(int(a.split("@")[0]), float(a.split("@")[1])) for a in r["attempts"].split(";")]
            eff = r["attempt_effective_steps"].split(";")
            kf = state(r["kept_facts"])
            zh = r["zero_sad_bins"].split("/") if r.get("zero_sad_bins") else [""] * 8
            ids = r["picture_ids"]
            primary = ids.split("<")[1].split("&")[0] if "<" in ids else ""
            t = int(r["temporal_layer"] or 0)
            nref = int(t == TOP_LAYER)
            after = state(r["state_after"])
            cell_sd = ""
            if r["type"] == "Key" and after.get("spatial_hint"):
                cell_sd = f"{(float(after['spatial_hint']) / cells - 1) / CELL_SD_SCALE:.4f}"
            yield [job["part"], job["source"], s["group"], s.get("cls", ""), job["codec"],
                   job["preset"], 1, job["rung"], job["kbps"], s["w"], s["h"], f"{s['fps']:g}",
                   r["frame"], r["type"], t, r["cadence"], r["repeat"], r["reference_step"],
                   r["intra_variance"], r["zero_motion_sad"], r["mc_sad"], r["source_change_sad"],
                   r["low_motion_share"], r["camera_motion"], r["compensable_share"],
                   att[0][0], att[0][1], eff[0], r["forecast_first_bits"], att[-1][0], r["steps"],
                   r["codings"], r["attempts"], kf.get("skip", ""), kf.get("block_bits", ""),
                   r["target_bits"], r["max_bits"], primary, *zh,
                   cell_sd, s["set"], s["kind"], job["source"], job["option"], nref,
                   picture_kind(r, nref), r["hold"].split("@")[0],
                   state(r["controller_state"]).get("learned_margin", ""), s.get("start", 0)]


def main() -> None:
    capture, out = Path(sys.argv[1]), sys.argv[2]
    n = 0
    with gzip.open(out, "wt", newline="") as f:
        w = csv.writer(f)
        w.writerow(COLS + EXTRA)
        for row in rows(capture):
            w.writerow(row)
            n += 1
    print(n, "pictures")


if __name__ == "__main__":
    main()

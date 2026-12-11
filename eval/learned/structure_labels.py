"""The structure choice's labels from the structure-and-size capture: arms, assets and fold units,
labelled settings and their decision rows (structure_capture_train.py's module doc says what each
step fixes, Astra review 2026-12-11). No xgboost, so tests can import it.
"""

from __future__ import annotations

import csv
import gzip
import json
import re
from collections import defaultdict
from pathlib import Path

import numpy as np
import pandas as pd

from folds import fold_of
from nceval import bdj
from nceval.benchwindows import canonical
from nceval.metrics import weighted_yuv
from structure_table import RUNGS

#: The deployed menu, in the shipped table's order.
OPTIONS = ["F", "Fd2", "L3", "L3b", "T2", "T2b"]
DEFAULT_K = 0.3486
#: Time change per instruction change of an option against F, per codec, on the benchmark chip (the
#: timing calibration of 2026-12-10: 323 cells, 553 option-vs-F pairs; dT = 0.92 dI overall,
#: R^2 0.98; ~/nanocodec-data/work/time-vs-instructions-20261210.md). Exported with the table.
TIME_PER_INSTRUCTION = {"h264": 0.96, "hevc": 0.91, "av1": 0.89, "vp9": 0.90, "av2": 0.90, "vvc": 0.94}
TIME_PER_INSTRUCTION_ANY_CODEC = 0.92
#: The capture forces an option from the first admitted boundary at or after this picture.
FORCED_FROM = 4
#: A single-point label further than this from F (%) is an anchor-curve failure, not a label.
LABEL_SANE = 100.0
#: An arm's record id: ...__r<rung>[x<rate x 100>][n].
ARM = re.compile(r"__r(\d+)(?:x(\d+))?(n)?$")


def arm_key(record: dict) -> tuple:
    """(source, codec, preset, option, rung, rate x 100 or None, null twin) from the record id."""
    m = ARM.search(record["id"])
    if not m or int(m[1]) != record["rung"]:
        raise ValueError(f"record id {record['id']} does not name its rung {record['rung']}")
    return (record["source"], record["codec"], record["preset"], record["option"], int(m[1]),
            int(m[2]) if m[2] else None, bool(m[3]))


def arms(capture: Path) -> dict[tuple, dict]:
    """Every scored arm's record (the last record of an id: a re-score), one per arm."""
    last = {}
    for line in open(capture / "scores.jsonl"):
        r = json.loads(line)
        last[r["id"]] = r
    out = {}
    for r in last.values():
        key = arm_key(r)
        if key in out:
            raise ValueError(f"two records for one arm: {out[key]['id']} and {r['id']}")
        out[key] = r
    return out


def root_source(name: str, sources: dict) -> str:
    """An augmented variant's base source, followed to the root."""
    while "base" in sources[name]["input"]:
        name = sources[name]["input"]["base"]
    return name


def asset_of(name: str, sources: dict) -> str:
    """The underlying asset of a source: its root's file (dev and pool sources: their group is
    their file), canonical name, a `_lite` re-encode the same asset."""
    root = sources[root_source(name, sources)]
    path = root["input"].get("path", root["group"])
    return re.sub(r"_lite$", "", canonical(path))


def fold_units(sources: dict) -> dict[str, str]:
    """Per source its fold unit: the connected set of assets that share a catalogue group (a
    camera campaign or collection directory), named by its least asset."""
    parent: dict[str, str] = {}

    def find(a: str) -> str:
        while parent.setdefault(a, a) != a:
            parent[a] = parent[parent[a]]
            a = parent[a]
        return a

    for name, s in sources.items():
        a, g = find("asset:" + asset_of(name, sources)), find("group:" + str(sources[root_source(name, sources)]["group"]))
        if a != g:
            parent[max(a, g)] = min(a, g)
    members = defaultdict(list)
    for name in sources:
        members[find("asset:" + asset_of(name, sources))].append(asset_of(name, sources))
    unit = {root: min(ms) for root, ms in members.items()}
    return {name: unit[find("asset:" + asset_of(name, sources))] for name in sources}


#: The capture build's commit (README): its presets' slopes weighed the anchors' decisions.
CAPTURE_COMMIT = "d679c8c4e"


def slopes_at(commit: str, root: Path) -> dict:
    """The preset slopes (`crates/nc-encoder/presets/front_slopes.txt`) at `commit`."""
    import subprocess
    text = subprocess.run(["git", "-C", str(root), "show", f"{commit}:crates/nc-encoder/presets/front_slopes.txt"],
                          capture_output=True, text=True, check=True).stdout
    return {(c, p): float(k) for c, p, k in (line.split() for line in text.splitlines()
                                             if line and not line.startswith("#"))}


# ---- labels ------------------------------------------------------------------------------------

def settings(capture: Path, layers: dict) -> tuple[list[dict], dict]:
    """Every labelled setting (a cell's options against F at one rung and rate) and the counts of
    what was left out, with the null twins' deltas."""
    data = json.loads((capture / "jobs.json").read_text())
    sources = data["sources"]
    units = fold_units(sources)
    by_cell = defaultdict(dict)
    for key, r in arms(capture).items():
        by_cell[key[:3]][key[3:]] = r
    out, counts, nulls = [], defaultdict(int), []
    # sorted: the result does not depend on the score file's order
    for (src, codec, preset), cell in sorted(by_cell.items()):
        pts = {k: {"kbps": r["kbps"], "vmaf_v1": r["pooled"]["vmaf_v1"], "ms_ssim": r["pooled"]["ms_ssim"],
                   "psnr_yuv": weighted_yuv(r["pooled"]["psnr_y"], r["pooled"]["psnr_u"], r["pooled"]["psnr_v"]),
                   "instr": r["instructions"], "time": r.get("machine") == "box", "part": r["part"]}
               for k, r in cell.items()}
        anchor = [p for (o, _, x, n), p in pts.items() if o == "shipped" and x is None and not n]
        if len(anchor) < 2:
            counts["cells without a two-rung anchor"] += 1
            continue
        for (o, rung, x, n), f in sorted(pts.items(), key=lambda kv: (kv[0][1], kv[0][2] or 0, kv[0][0])):
            if o != "F" or n:
                continue
            if x is not None:
                counts["rate-perturbed settings (no anchor log at their rate)"] += 1
                continue
            log = capture / "logs" / f"{src}__{codec}__{preset}__shipped__r{rung}.csv.gz"
            q_f = bdj.point_quality(anchor, f)
            if not log.exists() or q_f is None or abs(q_f) > LABEL_SANE:
                counts["settings without an anchor log or a sane F"] += 1
                continue
            twin = pts.get(("F", rung, None, True))
            if twin:
                qn = bdj.point_quality(anchor, twin)
                if qn is not None:
                    nulls.append(qn - q_f)
            dq, dc = {}, {}
            for (o2, r2, x2, n2), p in pts.items():
                if o2 in ("shipped", "F") or n2 or r2 != rung or x2 is not None or p["time"] != f["time"]:
                    continue
                q = bdj.point_quality(anchor, p)
                if q is None or abs(q - q_f) >= LABEL_SANE:
                    counts["options beyond LABEL_SANE of F (anchor-curve failures)"] += 1
                    continue
                dq[o2] = q - q_f
                change = 100.0 * (p["instr"] / f["instr"] - 1.0)
                # a time change in instruction-equivalent units: the time factor is applied once,
                # when scoring
                dc[o2] = change / TIME_PER_INSTRUCTION[codec] if f["time"] else change
            if not dq:
                counts["settings with F alone"] += 1
                continue
            s = sources[src]
            out.append({"source": src, "codec": codec, "preset": preset, "rung": rung,
                        "part": f["part"], "unit": units[src], "asset": asset_of(src, sources),
                        "set": s["set"], "kind": s["kind"], "pixels": s["w"] * s["h"],
                        "layered": layers[f"{codec}@{preset}"] > 1, "time": f["time"],
                        "dq": dq, "dc": dc, "log": log})
    counts["null twins"] = len(nulls)
    return out, {"left_out": dict(counts), "nulls": nulls}


def menu_of(offered: str) -> np.ndarray:
    """The options a boundary's offer (the rate log's `structure_offered`) can code; a blank offer
    (no boundary at that input) codes none."""
    parts = offered.split(";")
    menu = np.zeros(len(OPTIONS), bool)
    if offered:
        menu[[OPTIONS.index("F"), OPTIONS.index("Fd2")]] = any(p.startswith("flat") for p in parts)
        menu[[OPTIONS.index("T2"), OPTIONS.index("T2b")]] = "L1T2" in parts
        menu[[OPTIONS.index("L3"), OPTIONS.index("L3b")]] = "L1T3" in parts
    return menu


def mask_of(bits: float) -> np.ndarray:
    """A logged option mask (a bit per OPTIONS entry) as booleans."""
    return np.array([int(bits) >> j & 1 == 1 for j in range(len(OPTIONS))])


def decisions(log: Path, names: list[str]) -> list[dict]:
    """Each decision the log records once, ordered by picture: its picture, f32 inputs, the menu its
    boundary offered, the options it admitted, the slope it weighed cost at (None where the log
    does not say), its winner, and whether the record is usable.

    A log from 2026-12-11 on latches every decision where the trees scored it (`sf_decision`,
    `sf_offered`, `sf_admitted`, `sf_k`, `sf_choice`): read as logged. An older log reports the
    decision at input t on the row of input t + 1 (the controller's state snapshot at the next
    advance) beside that input's own offer, so the offer is read from the row before the first row
    carrying the decision's picture. A boundary offered again after a coded repeat logged fresh
    inputs beside the earlier winner (Astra re-review 2026-12-11): a decision whose input follows a
    coded repeat, or whose input row offers nothing, is not usable."""
    with gzip.open(log, "rt") if log.suffix == ".gz" else open(log) as f:
        records = list(csv.DictReader(f))
    states = [dict(kv.split("=", 1) for kv in r["controller_state"].split(";") if "=" in kv) for r in records]
    out, seen = [], set()
    latched = any("sf_decision" in s for s in states)
    for i, s in enumerate(states):
        picture = float(s.get("sf_picture", "nan"))
        key = float(s.get("sf_decision", "-1")) if latched else picture
        # a latched decision is kept whatever its winner (-1: none admitted, the encoder's own
        # choice); an older log reports no decision until a winner exists
        no_decision = key < 0 if latched else float(s.get("sf_choice", "-1")) < 0
        if no_decision or not 0 <= picture < 2 ** 32 or key in seen:
            continue
        seen.add(key)
        x = np.array([float(s.get(n, "nan")) for n in names], np.float32)
        if latched:
            out.append({"picture": int(picture), "x": x, "menu": mask_of(float(s["sf_offered"])),
                        "admitted": mask_of(float(s["sf_admitted"])), "k": np.float32(s["sf_k"]),
                        "winner": int(float(s["sf_choice"])), "usable": True})
            continue
        offer = records[i - 1]["structure_offered"] if i else ""
        after_repeat = i >= 2 and records[i - 2].get("repeat", "0") not in ("", "0")
        out.append({"picture": int(picture), "x": x, "menu": menu_of(offer), "admitted": None, "k": None,
                    "winner": int(float(s["sf_choice"])), "usable": bool(offer) and not after_repeat})
    return sorted(out, key=lambda d: d["picture"])


def rows(cs: list[dict], names: list[str], k_of: dict, all_decisions: bool = False,
         capture_k_of: dict | None = None) -> tuple[pd.DataFrame, dict]:
    """One row per setting (its initial decision: the first logged decision at or after
    FORCED_FROM, whatever its winner, never a later one in its place), or with `all_decisions`
    every usable decision from there. A setting whose initial decision is not usable is left out.
    Weights are set after eligibility: each fold unit with rows weighs 1 (asserted).

    Columns: `m:<option>` the boundary's offer (what a candidate policy chooses from, with its own
    rules); `a:<option>` the options the generating decision admitted (its latched mask; an older log
    records none: its offer); `k` the objective's slope, `k_of`, at which labels are scored and
    candidates compared; `k_decision` the slope the generating decision weighed cost at (latched;
    an older log: its capture build's preset slope, `capture_k_of`, else `k_of`)."""
    eligible, counts = [], defaultdict(int)
    for i, c in enumerate(cs):
        ds = [d for d in decisions(c["log"], names) if d["picture"] >= FORCED_FROM]
        counts["decisions_after_forced_start"] += len(ds)
        if not ds:
            counts["settings without a decision"] += 1
            continue
        if not ds[0]["usable"]:
            counts["settings whose initial decision is ambiguous"] += 1
            continue
        ds = [d for d in ds if d["usable"]] if all_decisions else ds[:1]
        counts["rows"] += len(ds)
        eligible.append((i, c, ds))
    per_unit = defaultdict(int)
    for _, c, _ in eligible:
        per_unit[c["unit"]] += 1
    frames = []
    for i, c, ds in eligible:
        f = pd.DataFrame(np.stack([d["x"] for d in ds]), columns=names)
        menu = np.stack([d["menu"] for d in ds])
        admitted = np.stack([d["menu"] if d["admitted"] is None else d["admitted"] for d in ds])
        if not c["layered"]:
            menu[:, 2:] = False
        for j, o in enumerate(OPTIONS):
            f[f"m:{o}"] = menu[:, j]
            f[f"a:{o}"] = admitted[:, j]
        f["picture"] = [d["picture"] for d in ds]
        f["winner"] = [d["winner"] for d in ds]
        f["cell"], f["fold"], f["unit"] = i, fold_of(c["unit"]), c["unit"]
        f["weight"] = 1.0 / per_unit[c["unit"]] / len(ds)
        f["k"] = k_of.get((c["codec"], c["preset"]), DEFAULT_K)
        preset_k = (capture_k_of or k_of).get((c["codec"], c["preset"]), DEFAULT_K)
        f["k_decision"] = [preset_k if d["k"] is None else float(d["k"]) for d in ds]
        f["rung_index"] = RUNGS.index(c["preset"])
        for o in OPTIONS:
            f[f"q:{o}"] = 0.0 if o == "F" else c["dq"].get(o, np.nan)
            f[f"c:{o}"] = 0.0 if o == "F" else c["dc"].get(o, np.nan)
            t = TIME_PER_INSTRUCTION[c["codec"]]
            f[f"s:{o}"] = f[f"q:{o}"] + f["k"] * t * f[f"c:{o}"]
        frames.append(f)
    d = pd.concat(frames, ignore_index=True)
    totals = d.groupby("unit")["weight"].sum()
    assert np.allclose(totals, 1.0), f"fold units not weighing 1: {totals[~np.isclose(totals, 1.0)].head()}"
    return d, dict(counts)


#: The held-out comparison row an export is judged on (structure_capture_train.compare).
EVIDENCE_ROW, EVIDENCE_POLICY = "all | new to the old table, new family", "fresh (held out)"


def export_evidence(compare: dict) -> tuple[dict, bool]:
    """The held-out fit's family-held-out matched evidence on new families, and whether it
    validates an export (finite, 95 % upper bound below always-F). Absent evidence (no new
    families) is no evidence: not validated."""
    absent = {"mean": float("nan"), "lo": float("nan"), "hi": float("nan"), "units": 0}
    evidence = compare.get(EVIDENCE_ROW, {}).get(EVIDENCE_POLICY, {}).get("matched", absent)
    return evidence, bool(np.isfinite(evidence["hi"]) and evidence["hi"] < 0.0)

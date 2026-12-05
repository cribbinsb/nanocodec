"""The representative dev sets: the one definition every dev judgement reads (owner, 2026-12-05:
"the dev clips are not representative of the whole set ... we MUST stop this").

Why: the graded dev pool came from other datasets than the published rating's, so a change could
read -1.15 % on it and +1.7 % on the benchmark's history clips. On 2026-12-05 the L1T2 losses of
the history set (drones +14..+21 %, an orchestra +13..+19 %) came back on non-overlapping windows
of the same source videos (neda_manor +19, rva_jaani +25, orchestra +17 under the dev tool's own
conditions), so the dev sets mirror the rated datasets themselves, never their sealed windows
(docs/PROCEDURES.md "Representative dev sets"):

  - "ours" (97 clips rated): TWINS, a non-overlapping window of each benchmark clip's own source
    file (nceval.benchwindows: never within GUARD_S of a sealed window, PREFERRED_GAP_S where the
    source allows), or a similar clip of the same dataset and category where the source is too
    short;
  - VC-1K (100 rated): clips of the same dataset never used, drawn by the benchmark's own
    stratified procedure (eval/clipset/select_vc1k.py --dev --disjoint-from ...);
  - AOM-CTC (34 rated): CTC sequences the benchmark does not use, by the benchmark's conversion.

Two sets, disjoint: dev-A (ACTIVE: tools judge on it) and dev-B (CONFIRMATION: a result is
confirmed there before it lands, never tuned on). Each set's definition file
(eval/clipset/devrep_<a|b>.json) lists its parts: a built clip set (~/nanocodec-data/clips/
<clipset>.json, written by eval/clipset/build_pool.py) and which of its clips belong. The rated
mix (RATED_MIX) weights the daily draw.

    python3 -m nceval.devsets status            # each set's clips per dataset and what is missing
    python3 -m nceval.devsets draw --n 24       # today's draw of the active set
"""

from __future__ import annotations

import argparse
import hashlib
import json
from pathlib import Path

from . import benchwindows, devclips
from .config import load_paths

CLIPSET_DIR = Path(__file__).resolve().parents[1] / "clipset"
ACTIVE, CONFIRMATION = "a", "b"
DEFINITIONS = {ACTIVE: CLIPSET_DIR / "devrep_a.json", CONFIRMATION: CLIPSET_DIR / "devrep_b.json"}
#: The published rating's datasets and their clip counts: the draw's dataset weights.
RATED_MIX = {"ours": 97, "vc1k": 100, "aomctc": 34}


def definition(which: str = ACTIVE) -> dict:
    return json.loads(DEFINITIONS[which].read_text())


def part_entries(part: dict, clips_root: Path) -> list[dict]:
    """One part's clips as clip entries (devclips.clip_entry's fields plus provenance): the built
    clip set's clips, those `part["names"]` lists, or all of them."""
    built = json.loads((clips_root / f"{part['clipset']}.json").read_text())["clips"]
    wanted = set(part.get("names") or [c["name"] for c in built])
    missing = wanted - {c["name"] for c in built}
    if missing:
        raise SystemExit(f"{part['clipset']}: not built: {sorted(missing)[:5]}")
    out = []
    for c in built:
        if c["name"] not in wanted:
            continue
        out.append({"name": c["name"], "width": c["width"], "height": c["height"],
                    "fps": c["fps"], "source_kbps": c["source_kbps"],
                    "content_class": c["content_class"],
                    "frames_available": min(c["frames"], devclips.LONG)
                    if c["frames"] >= devclips.LONG else min(c["frames"], devclips.SHORT),
                    "family": c.get("family") or c["source"], "grade": c.get("grade"),
                    "dataset": part["dataset"], "clipset": part["clipset"],
                    "source": c["source"], "start": c["start"],
                    "frames": c["frames"], "stratum": c.get("stratum") or c["content_class"],
                    **{k: c["job"][k] for k in ("twin_of", "gap_rule_s") if k in c.get("job", {})}})
    return out


def entries(which: str = ACTIVE) -> list[dict]:
    """Every clip of a dev set, checked against the sealed windows."""
    root = load_paths().clips
    out = [e for part in definition(which)["parts"] for e in part_entries(part, root)]
    names = [e["name"] for e in out]
    if len(names) != len(set(names)):
        raise SystemExit(f"devrep_{which}: a clip is listed twice")
    benchwindows.check(out)
    return out


def check_disjoint() -> None:
    """dev-A and dev-B share no clip and no window of one source file."""
    a, b = entries(ACTIVE), entries(CONFIRMATION)
    shared = {e["name"] for e in a} & {e["name"] for e in b}
    if shared:
        raise SystemExit(f"dev-A and dev-B share {sorted(shared)[:5]}")
    for x in a:
        for y in b:
            if x["source"] == y["source"] and x["start"] < y["start"] + y["frames"] / y["fps"] \
                    and y["start"] < x["start"] + x["frames"] / x["fps"]:
                raise SystemExit(f"{x['name']} and {y['name']} overlap in {x['source']}")


def quotas(available: dict[str, int], n: int) -> dict[str, int]:
    """`n` clips over the datasets present, in RATED_MIX proportion (devclips.class_quotas)."""
    return devclips.class_quotas(available, {d: RATED_MIX[d] for d in available}, n)


def draw(n: int, seed: str | None = None, which: str = ACTIVE,
         pool: list[dict] | None = None) -> list[dict]:
    """The day's (`seed`'s) draw of `n` clips of a dev set: datasets in the rated mix; within a
    dataset, strata (VC-1K's motion/light/environment, ours' content class) taken in turn, each
    in a seeded hash order, so a draw spreads over the strata and rotates daily."""
    seed = seed or devclips.default_seed()
    pool = entries(which) if pool is None else pool
    by_dataset: dict[str, dict[str, list[dict]]] = {}
    for e in pool:
        by_dataset.setdefault(e["dataset"], {}).setdefault(e["stratum"], []).append(e)
    want = quotas({d: sum(map(len, s.values())) for d, s in by_dataset.items()}, n)
    out = []
    for dataset, strata in sorted(by_dataset.items()):
        def key(e: dict) -> str:
            return hashlib.sha256(f"{seed}:{e['name']}".encode()).hexdigest()
        queues = [sorted(v, key=key) for _, v in sorted(strata.items(),
                                                       key=lambda kv: key({"name": kv[0]}))]
        taken: list[dict] = []
        while len(taken) < want[dataset]:
            for q in queues:
                if q and len(taken) < want[dataset]:
                    taken.append(q.pop(0))
        out += taken
    return out


#: |z| of the dev-minus-history difference beyond which they DIVERGE, and beyond which a sign
#: disagreement is a WATCH (the intervals are 95 %: se = width / 3.92).
DIVERGE_Z, WATCH_Z = 1.96, 1.0


def representativeness(dev: tuple[float, float, float], history: tuple[float, float, float],
                       label: str = "") -> str:
    """One line putting the dev-set verdict beside the history one, each (mean, low, high) in %
    with a 95 % interval: DIVERGENT when their difference is beyond DIVERGE_Z standard errors,
    WATCH when the signs disagree beyond WATCH_Z, else consistent. (Disjoint intervals alone are
    too weak: 2026-12-05's -1.13 [-2.12, -0.37] against +1.72 [-0.64, +4.54] overlap, yet differ
    by 2.0 standard errors, and the history was right.)"""
    (dm, dl, dh), (hm, hl, hh) = dev, history
    se = (((dh - dl) / 3.92) ** 2 + ((hh - hl) / 3.92) ** 2) ** 0.5 or 1e-9
    z = (hm - dm) / se
    if abs(z) > DIVERGE_Z:
        flag = "DIVERGENT"
    elif dm * hm < 0 and abs(z) > WATCH_Z:
        flag = "WATCH"
    else:
        flag = "consistent"
    return (f"representativeness{(' ' + label) if label else ''}: dev {dm:+.2f} "
            f"[{dl:+.2f}, {dh:+.2f}] vs history {hm:+.2f} [{hl:+.2f}, {hh:+.2f}]: "
            f"z {z:+.1f} {flag}")


def dev_verdict(result: dict, cell: str | None = None) -> tuple[float, float, float]:
    """(mean, low, high) % of a dev judgement: pool_ab's pooled dJ, or chunk_eval's score
    (dJ + k·dCPU: its interval is the score's) on the OVERALL or the `cell` "codec@rung" line."""
    if "pooled" in result:
        p = result["pooled"]
        return p["dj_pct"], p["dj_low"], p["dj_high"]
    line = next(r for r in result["codec_rungs"] if r["label"] == cell) if cell \
        else result["overall"]
    return line["score"], line["low"], line["high"]


def history_verdict(result: dict, family: str) -> tuple[float, float, float]:
    """(mean, low, high) of a curve check's candidate-minus-main per clip (`paired_mean`) for
    one family (e.g. "nanocodec-h264@medium")."""
    mean, low, high = result["families"][family]["paired_mean"]
    return mean, low, high


def status(which: str) -> str:
    rows = entries(which)
    counts: dict[str, int] = {}
    for e in rows:
        counts[e["dataset"]] = counts.get(e["dataset"], 0) + 1
    d = definition(which)
    return (f"devrep_{which} ({d['role']}): {len(rows)} clips "
            f"{json.dumps(counts)}; target {json.dumps(d.get('target', {}))}")


def main(argv: list[str] | None = None) -> None:
    p = argparse.ArgumentParser(description=__doc__,
                                formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = p.add_subparsers(dest="cmd", required=True)
    sub.add_parser("status")
    d = sub.add_parser("draw")
    d.add_argument("--n", type=int, default=24)
    d.add_argument("--seed")
    d.add_argument("--set", choices=sorted(DEFINITIONS), default=ACTIVE)
    m = sub.add_parser("monitor", help="the representativeness line of a dev result beside "
                                       "a curve check's")
    m.add_argument("--dev", type=Path, required=True, help="chunk_eval judge or pool_ab JSON")
    m.add_argument("--history", type=Path, required=True, help="nceval.curvecheck JSON")
    m.add_argument("--cell", required=True, help="codec@rung, e.g. h264@medium")
    a = p.parse_args(argv)
    if a.cmd == "monitor":
        codec, rung = a.cell.split("@")
        dev = json.loads(a.dev.read_text())
        print(representativeness(dev_verdict(dev, a.cell if "codec_rungs" in dev else None),
                                 history_verdict(json.loads(a.history.read_text()),
                                                 f"nanocodec-{codec}@{rung}"), a.cell))
    elif a.cmd == "status":
        for which in sorted(DEFINITIONS):
            if DEFINITIONS[which].exists():
                print(status(which))
    else:
        for e in draw(a.n, a.seed, a.set):
            print(f"{e['dataset']:7s} {e['stratum']:22s} {e['name']}")


if __name__ == "__main__":
    main()

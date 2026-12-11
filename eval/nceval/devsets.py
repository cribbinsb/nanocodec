"""The representative dev sets: their one definition, for the dev judgements that use them
(owner, 2026-12-05: "the dev clips are not representative of the whole set ... we MUST stop
this").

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

Two sets, disjoint: dev-A (ACTIVE: every dev tool draws, judges, fits and labels on it,
through nceval.devclips) and dev-B (CONFIRMATION: the fresh confirmation draw, never tuned on).
Since 2026-12-10 (owner: "switch the dev clips to the right ones") they are the only dev clips:
the graded pool (nceval.pool's POOL_SETS) is no dev source any more. Each set's definition file
(eval/clipset/devrep_<a|b>.json) lists its parts: a built clip set (~/nanocodec-data/clips/
<clipset>.json, written by eval/clipset/build_pool.py) and which of its clips belong. The
benchmark's clip mix (BENCHMARK_GROUPS, by `group`) weights every draw (nceval.devclips, which
builds on this module; this module never reads it).

    python3 -m nceval.devsets status            # each set's clips per dataset and what is missing
    python3 -m nceval.devclips --n 24           # today's draw of the active set (devclips.draw)
"""

from __future__ import annotations

import argparse
import functools
import json
import math
import re
from pathlib import Path

import numpy as np

from . import benchwindows, sourcetime
from .clips import Clip
from .config import load_paths

CLIPSET_DIR = Path(__file__).resolve().parents[1] / "clipset"
ACTIVE, CONFIRMATION = "a", "b"
DEFINITIONS = {ACTIVE: CLIPSET_DIR / "devrep_a.json",
               CONFIRMATION: CLIPSET_DIR / "devrep_b.json"}
#: Each set's frozen membership: clip name -> the built file's hash (`freeze` writes it; every
#: read checks it, so a rebuilt or added clip cannot change a set silently).
LOCKS = {ACTIVE: CLIPSET_DIR / "devrep_a.lock.json",
         CONFIRMATION: CLIPSET_DIR / "devrep_b.lock.json"}
#: Bootstrap resamples of the monitor's dev interval.
BOOTSTRAP = 4000

#: The published rating's datasets and their clip counts.
RATED_MIX = {"ours": 97, "vc1k": 100, "aomctc": 34}
#: The benchmark's clip mix by draw group (`group`): the "ours" clips per content class (the
#: rated set's `content_class` counts, ~/nanocodec-data/work/pool-representativeness-20261210.md
#: section 2), VC-1K and AOM-CTC each as one group. Every dev draw takes its quotas from it
#: (devclips.draw), never from a set's own mix.
BENCHMARK_GROUPS = {"bodycam": 15, "crowd": 12, "drone": 13, "lowlight": 11, "pan": 1,
                    "static": 15, "texture": 15, "videocall": 15,
                    "vc1k": RATED_MIX["vc1k"], "aomctc": RATED_MIX["aomctc"]}


def group(dataset: str, content_class: str) -> str:
    """A clip's draw group: its content class for an "ours" clip, else its dataset."""
    return content_class if dataset == "ours" else dataset


def definition(which: str = ACTIVE) -> dict:
    return json.loads(DEFINITIONS[which].read_text())


#: The built clip fields that carry source identity and source time through to the seal (each
#: one tested through `entries`, the production path).
PROVENANCE = ("source", "start", "frames", "recipe", "source_first", "source_last",
              "source_end", "asset_id", "origin_asset", "origin_offset", "sha256",
              "decoded_sha256", "source_md5", "source_id")


def part_entries(part: dict, clips_root: Path) -> list[dict]:
    """One part's clips as entries (the built clip's fields and its provenance):
    the built clip set's clips, those `part["names"]` lists, or all of them. Provenance is taken
    from the built entry, else from the job that built it, never dropped."""
    built = json.loads((clips_root / f"{part['clipset']}.json").read_text())["clips"]
    wanted = set(part.get("names") or [c["name"] for c in built])
    missing = wanted - {c["name"] for c in built}
    if missing:
        raise SystemExit(f"{part['clipset']}: not built: {sorted(missing)[:5]}")
    out = []
    for c in built:
        if c["name"] not in wanted:
            continue
        job = c.get("job", {})
        out.append({"name": c["name"], "yuv": c["yuv"], "width": c["width"],
                    "height": c["height"],
                    "fps": c["fps"], "source_kbps": c["source_kbps"],
                    "content_class": c["content_class"],
                    "family": c.get("family") or c["source"], "grade": c.get("grade"),
                    "dataset": part["dataset"], "clipset": part["clipset"],
                    "stratum": c.get("stratum") or c["content_class"],
                    **{k: job[k] for k in ("twin_of", "gap_rule_s") if k in job},
                    **{k: job[k] for k in PROVENANCE if k in job and k not in ("start",)},
                    **{k: c[k] for k in PROVENANCE if k in c},
                    "recipe": c.get("recipe", benchwindows.LEGACY)})
    return out


def digest(entry: dict) -> str:
    """A built clip's identity: its stored file's hash, else its decoded frames' hash."""
    return entry.get("sha256") or entry.get("decoded_sha256") or ""


def built_entries(which: str) -> list[dict]:
    root = load_paths().clips
    return [e for part in definition(which)["parts"] for e in part_entries(part, root)]


def certify(entry: dict) -> tuple[float, float]:
    """A legacy build's source interval from its source's frame times, by the one implementation
    the sealed side uses too (sourcetime.certified_interval): from its start to the latest end
    its builder could have made (its frames one for one, every other one above the halving rate;
    its frames' output time; each to its last frame's display end). Conservative."""
    times = sourcetime.frame_times(entry["source"])
    step = 2 if sourcetime.span(times) and \
        len(times) / sourcetime.span(times) > benchwindows.HALVED_ABOVE_FPS else 1
    first, end = sourcetime.certified_interval(times, float(entry["start"]),
                                               frames=int(entry["frames"]),
                                               fps=float(entry["fps"]), step=step)
    return float(entry["start"]), end


#: What defines a built clip's cut: its provenance and its frame rate (`certify` reads a legacy
#: clip's start, frames and fps; Astra round 6: an fps edit kept the old certificate).
CUT_FIELDS = (*PROVENANCE, "fps")


def cut(entry: dict) -> str:
    """A built clip's cut definition: the digest of its CUT_FIELDS (its built file's hash, its
    source, start, frames, frame rate, recipe, recorded interval, asset IDs and origin), as
    loaded; a lock holds only for the cut it was frozen from (benchwindows.cut_digest)."""
    return benchwindows.cut_digest({k: entry.get(k) for k in CUT_FIELDS})


def lock_check(which: str, name: str, member: dict) -> str:
    """A lock member's check digest (benchwindows.certificate_check: one certificate form for
    both sides): its cut, its source's bytes and its certified interval, bound together, so a
    member edited by hand is refused."""
    return benchwindows.certificate_check(f"devrep_{which}|{name}", {
        "cut": member.get("cut"), "fingerprint": member.get("source_id"),
        "interval": member.get("certified")})


def freeze(which: str) -> Path:
    """Write the set's lock: its members as built now (after a deliberate rebuild only), each
    with its built-file hash, its source's fingerprint now (the bytes it was cut from: a build
    that recorded another refuses), for a legacy build the source interval certified now, and
    their check digest."""
    rows = built_entries(which)
    undigested = [e["name"] for e in rows if not digest(e)]
    if undigested:
        raise SystemExit(f"devrep_{which}: no built-file hash for {undigested[:4]}")
    clips = {}
    for e in sorted(rows, key=lambda e: e["name"]):
        if not Path(e["source"]).is_file():
            raise SystemExit(f"devrep_{which}: {e['name']}: source {e['source']} is not a file")
        source_id = benchwindows.fingerprint(Path(e["source"]))
        if e.get("source_id") and e["source_id"] != source_id:
            raise SystemExit(f"devrep_{which}: {e['name']}: its source is not the file it was "
                             f"built from (rebuild it)")
        member = {"sha256": digest(e), "cut": cut(e), "source_id": source_id}
        if e["recipe"] == benchwindows.LEGACY:
            member["certified"] = list(certify(e))
        clips[e["name"]] = {**member, "check": lock_check(which, e["name"], member)}
    benchwindows.check(with_lock(which, rows, clips))
    LOCKS[which].write_text(json.dumps({"set": f"devrep_{which}", "clips": clips}, indent=1)
                            + "\n")
    return LOCKS[which]


def with_lock(which: str, rows: list[dict], lock: dict) -> list[dict]:
    """Each row with what its lock member binds: its source's fingerprint (`source_id`) and,
    for a legacy build, its certified interval. A member whose check digest does not match
    (edited by hand), or whose source_id contradicts the build's own record, is refused."""
    out = []
    for e in rows:
        member = lock.get(e["name"], {})
        if member.get("check") != lock_check(which, e["name"], member):
            raise SystemExit(f"devrep_{which}: {e['name']}: its lock entry does not match its "
                             f"check digest (edited by hand?): `freeze` after a deliberate "
                             f"change")
        if member.get("cut") != cut(e):
            raise SystemExit(f"devrep_{which}: {e['name']}: its cut (source, times, origin) "
                             f"is not the one its lock was frozen from: `freeze` after a "
                             f"deliberate change")
        if e.get("source_id") and e["source_id"] != member.get("source_id"):
            raise SystemExit(f"devrep_{which}: {e['name']}: built from other bytes than its "
                             f"lock records")
        span = member.get("certified")
        out.append({**e, "source_id": member.get("source_id"),
                    **({"certified_first": span[0], "certified_end": span[1]} if span else {})})
    return out


def entries(which: str = ACTIVE) -> list[dict]:
    """Every clip of a dev set: exactly its lock's members as built then (hash for hash), with
    their certified intervals, each admitted by the seal (nceval.benchwindows)."""
    out = built_entries(which)
    names = [e["name"] for e in out]
    if len(names) != len(set(names)):
        raise SystemExit(f"devrep_{which}: a clip is listed twice")
    lock = json.loads(LOCKS[which].read_text())["clips"]
    now = {e["name"]: digest(e) for e in out}
    locked = {n: v["sha256"] for n, v in lock.items()}
    if now != locked:
        changed = sorted(set(now) ^ set(locked)) + sorted(n for n in now if n in locked and
                                                          now[n] != locked[n])
        raise SystemExit(f"devrep_{which} differs from {LOCKS[which].name} ({len(changed)} clips, "
                         f"e.g. {changed[:4]}): rebuild what the lock lists, or `freeze` after a "
                         f"deliberate change")
    out = with_lock(which, out, lock)
    benchwindows.check(out)
    return out


def check_disjoint(a: list[dict] | None = None, b: list[dict] | None = None) -> None:
    """dev-A and dev-B share no clip and no overlapping source interval of one original asset
    (benchwindows.interval: the seal's own reading). Disjoint windows of one shoot are a repeat
    on new frames, not independent evidence."""
    a = entries(ACTIVE) if a is None else a
    b = entries(CONFIRMATION) if b is None else b
    shared = {e["name"] for e in a} & {e["name"] for e in b}
    if shared:
        raise SystemExit(f"dev-A and dev-B share {sorted(shared)[:5]}")
    spans = {}
    for e in (*a, *b):
        found = benchwindows.interval(e)
        if isinstance(found, str):
            raise SystemExit(found)
        spans[e["name"]] = found
    for x in a:
        for y in b:
            for xa, x0, x1 in spans[x["name"]]:
                for ya, y0, y1 in spans[y["name"]]:
                    if xa & ya and x0 < y1 and y0 < x1:
                        raise SystemExit(f"{x['name']} and {y['name']} overlap in "
                                         f"{sorted(xa & ya)}")


def clips(which: str = ACTIVE) -> list[Clip]:
    """A dev set's clips (`entries`: locked and admitted by the window seal) as the harness's
    clips, each with its dataset and its family (its source file), by name."""
    root = load_paths().data_root
    return sorted((Clip(name=e["name"], yuv=root / e["yuv"], width=int(e["width"]),
                        height=int(e["height"]), fps=float(e["fps"]), frames=int(e["frames"]),
                        source_kbps=float(e["source_kbps"]), content_class=e["content_class"],
                        split="train", family=e["family"], grade=e.get("grade"),
                        dataset=e["dataset"])
                   for e in entries(which)), key=lambda c: c.name)


@functools.cache
def admitted(which: str | None = None) -> frozenset[str]:
    """The names a dev tool may code: a dev set's clips (both when `which` is None), each
    admitted by the window seal on loading (`entries`)."""
    sets = (ACTIVE, CONFIRMATION) if which is None else (which,)
    return frozenset(e["name"] for w in sets for e in entries(w))


#: A derived clip's suffix: structure_arms' held-stream copies (`-dup4`, `-dup4n1p5`), the
#: long-window loop's windows (`-w600`) and structure_fps_clips' half-rate copies (`-h15`) are
#: clips of the dev clip they were made from.
DERIVED = re.compile(r"-(dup\d+(n[0-9p]+)?|w\d+|h\d+)$")


def require_active(names, what: str) -> None:
    """Refuse a fit or label set holding a clip that is not a dev-A clip (owner, 2026-12-10:
    learned models are labelled and trained on the active dev set only; dev-B confirms and is
    never tuned on; the graded pool is no dev source)."""
    bad = sorted({n for n in names if DERIVED.sub("", str(n)) not in admitted(ACTIVE)})
    if bad:
        raise SystemExit(f"{what}: {len(bad)} clips are not dev-A clips (nceval.devsets; "
                         f"owner 2026-12-10: labels and fits come from the active dev set "
                         f"only), e.g. {bad[:4]}")


#: |z| of the dev-minus-history quality difference beyond which the monitor says DIVERGENT,
#: and beyond which a sign disagreement is a WATCH (95 % intervals: se = width / 3.92). An
#: indicator, not a calibrated test: the dev figure pools rates and the history one is a point
#: per clip, and footage of one source is not independent.
DIVERGE_Z, WATCH_Z = 1.96, 1.0


def representativeness(dev: tuple[float, float, float, int],
                       history: tuple[float, float, float, int], label: str = "") -> str:
    """One line putting the dev set's QUALITY change beside the history's, each (mean, low,
    high, clips) in dJ % with a 95 % interval, both quality only (CPU stays in the dev adoption
    decision, never here): DIVERGENT beyond DIVERGE_Z standard errors, WATCH when the signs
    disagree beyond WATCH_Z, else consistent."""
    (dm, dl, dh, dn), (hm, hl, hh, hn) = dev, history
    if not (dn > 0 and hn > 0 and all(math.isfinite(v) for v in (dm, dl, dh, hm, hl, hh))):
        return (f"representativeness{(' ' + label) if label else ''}: INCOMPLETE (dev "
                f"{dn} clips, history {hn} clips, non-finite or missing figures)")
    se = (((dh - dl) / 3.92) ** 2 + ((hh - hl) / 3.92) ** 2) ** 0.5 or 1e-9
    z = (hm - dm) / se
    if abs(z) > DIVERGE_Z:
        flag = "DIVERGENT"
    elif dm * hm < 0 and abs(z) > WATCH_Z:
        flag = "WATCH"
    else:
        flag = "consistent"
    return (f"representativeness{(' ' + label) if label else ''} (dJ, quality only; an "
            f"indicator): dev {dm:+.2f} [{dl:+.2f}, {dh:+.2f}] on {dn} clips vs history "
            f"{hm:+.2f} [{hl:+.2f}, {hh:+.2f}] on {hn} clips: z {z:+.1f} {flag}")


def bootstrap(values: list[float], seed: int = 0) -> tuple[float, float, float, int]:
    v = np.asarray(values, dtype=float)
    if not len(v) or not np.isfinite(v).all():
        return math.nan, math.nan, math.nan, int(np.isfinite(v).sum())
    rng = np.random.default_rng(seed)
    means = rng.choice(v, (BOOTSTRAP, len(v))).mean(1)
    return float(v.mean()), float(np.percentile(means, 2.5)), float(np.percentile(means, 97.5)), \
        len(v)


def dev_verdict(result: dict, cell: str | None = None) -> tuple[float, float, float, int]:
    """The dev judgement's quality change (dJ %, mean, 95 % bootstrap interval over clips,
    clips): pool_ab's per-clip dJ, or chunk_eval's cells of `cell` ("codec@rung"), dJ only."""
    if "pooled" in result:
        # pool_ab's result is one codec at one rung: it must be the cell asked for
        arm = json.loads((Path(result["run"]) / "arm.json").read_text())
        if f"{arm['codec']}@{arm['preset']}" != cell:
            raise SystemExit(f"{result['run']} is {arm['codec']}@{arm['preset']}, not {cell}")
        return bootstrap([c["dj_pct"] for c in result["clips"].values()])
    codec, rung = cell.split("@")
    return bootstrap([r["dj_pct"] for r in result["rows"]
                      if r["codec"] == codec and r["rung"] == rung])


def history_verdict(result: dict, family: str) -> tuple[float, float, float, int]:
    """A curve check's candidate-minus-main quality per clip (`paired`, dJ %) for one family
    (e.g. "nanocodec-h264@medium"): its mean and interval (`paired_mean`), and the clips."""
    fam = result["families"][family]
    mean, low, high = fam["paired_mean"]
    clips = sum(1 for row in fam["clips"].values() if row.get("paired") is not None)
    return mean, low, high, clips


def status(which: str, rows: list[dict]) -> str:
    counts: dict[str, int] = {}
    for e in rows:
        counts[e["dataset"]] = counts.get(e["dataset"], 0) + 1
    d = definition(which)
    legacy = sum(1 for e in rows if e.get("recipe", "legacy") == "legacy")
    return (f"devrep_{which} ({d['role']}): {len(rows)} clips "
            f"{json.dumps(counts)}; target {json.dumps(d.get('target', {}))}; "
            f"{legacy} built before the source-time builder (source interval certified from "
            f"frame times in the lock)")


def main(argv: list[str] | None = None) -> None:
    p = argparse.ArgumentParser(description=__doc__,
                                formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = p.add_subparsers(dest="cmd", required=True)
    sub.add_parser("status")
    f = sub.add_parser("freeze", help="write a set's lock after a deliberate rebuild")
    f.add_argument("--set", choices=sorted(DEFINITIONS), required=True)
    m = sub.add_parser("monitor", help="the representativeness line of a dev result beside "
                                       "a curve check's")
    m.add_argument("--dev", type=Path, required=True, help="chunk_eval judge or pool_ab JSON")
    m.add_argument("--history", type=Path, required=True, help="nceval.curvecheck JSON")
    m.add_argument("--cell", required=True, help="codec@rung, e.g. h264@medium")
    a = p.parse_args(argv)
    if a.cmd == "monitor":
        codec, rung = a.cell.split("@")
        line = representativeness(dev_verdict(json.loads(a.dev.read_text()), a.cell),
                                  history_verdict(json.loads(a.history.read_text()),
                                                  f"nanocodec-{codec}@{rung}"), a.cell)
        print(line)
        if line.endswith("DIVERGENT"):
            raise SystemExit(1)
        if "INCOMPLETE" in line:
            raise SystemExit(2)
    elif a.cmd == "freeze":
        print(f"wrote {freeze(a.set)}")
    elif a.cmd == "status":
        sets = {w: entries(w) for w in sorted(DEFINITIONS)}
        check_disjoint(sets[ACTIVE], sets[CONFIRMATION])
        for which in sorted(DEFINITIONS):
            print(status(which, sets[which]))
        print("dev-A and dev-B: disjoint")


if __name__ == "__main__":
    main()

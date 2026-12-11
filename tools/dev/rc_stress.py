#!/usr/bin/env python3
"""Rate-control stress test: does every temporal structure spend its budget, and does a structure
switch cause a burst? (owner, 2026-12-11: "write some RC stress test where it switches chunk
types and see how it does").

    python3 tools/dev/rc_stress.py run OUT --binary BIN [--sources MANIFEST] [--per-kind 2]
        [--static 2] [--held 2] [--rungs 300,800] [--targets h264:medium,hevc:medium,av1:medium]
        [--workers 6] [--seed 1] [--expect-minutes M]
    python3 tools/dev/rc_stress.py report OUT

Per clip, rate and codec preset, encodes of the same window under the benchmark's CBR flags
(nceval.fairness.own_mode), each with the rate log:
  - `switch`: the structure re-drawn at every section boundary by the seeded sticky random
    policy (`rate.structure_explore_seed`, stay 0.5, flat share 0.5, dwell 1) over the six
    options F, Fd2, T2, T2b, L3, L3b;
  - one fixed baseline per option (`rate.structure_force*` from input 4 to the end).
Each encode is reduced at once to a per-input record (RC target, bits, applied option, code path,
queue, capacity, overflows) and its log deleted: no video and no log is kept.

The report, per structure and over all clips, after the key's section. The logged target_bits is
a debt-adjusted uniform per-picture budget that does not sum to the same bits across structures
(2026-12-11), so no spend is measured against it:
  - nominal spend: summed actual bits / (rate x duration) over each structure's inputs (in the
    switching encode, the inputs it applied; in the fixed ones, every input);
  - relative spend: the switching encode's bits on a structure's inputs / the same inputs' bits
    in that structure's fixed encode (same clip, codec preset and rate), and the whole switching
    encode against the fixed F encode;
  - frames over 2x their logged target, by what coded them (key, re-code, or frame hold's
    verdict as the `hold` column spells it, e.g. held, refine, near_exceeded, changed; none
    untested): a diagnostic only, for the reason above;
  - the buffer, switching and fixed encodes apart: the queue's largest excursion after the key's
    section as a share of its capacity, and overflows;
  - after each switch, the spend over the next K inputs (cut at the next switch) by transition
    type (e.g. F->L3), relative to the same inputs' bits in the destination's fixed encode: a
    switch burst is spend the structure itself does not show there;
  - the same after-switch spend on hold-heavy content alone (static CCTV and noise, below), pooled
    by the structure switched to: a carry that mis-weighs near-free pictures shows there first.
The properties it checks (the coordinator's acceptance, 2026-12-11; printed as PASS / FAIL with
the numbers): every fixed structure's total bits over the whole encode, and the switching
encode's, within TOTAL_TOLERANCE of the fixed F encode's at the same clip, codec preset and rate
(pooled per codec preset); the queue within its capacity (no overflow); no transition's
post-switch bits above BURST_LIMIT times its fixed encode's over the same inputs. On hold-heavy
content, each destination structure's post-switch bits against its fixed encode's are reported
as information, not acceptance (coordinator, 2026-12-11): on still content a refresh after a
switch lasts, so equal spend there is not the quality criterion (a carry that met it lost
quality: docs/handoff/rate-control.md "Sections"); what that spend should be is open.

Each job's switching seed is derived from the run seed and the job (clip, codec, preset, rate), so
transitions do not always fall on the same frames. OUT/run.json pins the run's binary, seed and
draw; a resume with different ones is refused. Encodes take machine-wide CPU slots
(nceval.slots); the run states its plan through nceval.launch's gate (PC only, $0).

Sources come from a manifest with the 12-10 capture's fields (default: the structure capture's
part R, whose files were checked against every sealed and rated window), drawn per source kind
(`ckind`: ours-like, VC-1K-like, AOM-CTC-like) plus static ours-like CCTV (`kind` ucf_crimes),
plus hold-heavy noise: the AOM-CTC noise class of the dev set (`HELD_NAME`, 130 frames each; film
grain over a still or slow scene, whose inputs frame hold mostly holds and whose coded pictures
are mostly near-skip). The coordinator, 2026-12-11: the default draw had one static clip among
moving ones, and the step-(a) carry's +15 % on `ctcdev_Noise_Ocean` and +7 % on static CCTV
passed it unseen; at least two static and two noise clips, beside the moving ones.
"""
from __future__ import annotations

import argparse
import collections
import csv
import hashlib
import json
import os
import random
import subprocess
import sys
import tempfile
import threading
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "eval"))
from nceval import fairness, launch, rate_ladder, slots  # noqa: E402

csv.field_size_limit(1 << 30)
DEFAULT_SOURCES = Path("/mldata/nanocodec-datasets/structure-size-capture-20261210/part-R/jobs.json")
#: The table's options (structure_model_weights.rs OPTIONS order) and their fixed baselines.
OPTIONS = ("F", "Fd2", "L3", "L3b", "T2", "T2b")
FIXED = {
    "F": {"rate.structure_force": 1, "rate.structure_force_base_cadence": 0},
    "Fd2": {"rate.structure_force": 1, "rate.structure_force_base_cadence": 0,
            "rate.structure_force_depth": 2.0},
    "L3": {"rate.structure_force": 3, "rate.structure_force_base_cadence": 0},
    "L3b": {"rate.structure_force": 3, "rate.structure_force_base_cadence": 1},
    "T2": {"rate.structure_force": 2, "rate.structure_force_base_cadence": 0},
    "T2b": {"rate.structure_force": 2, "rate.structure_force_base_cadence": 1},
}
SWITCH = {"rate.structure_explore_stay": 0.5, "rate.structure_explore_flat": 0.5,
          "rate.structure_model_dwell": 1}
FRAMES = 150
#: Hold-heavy content (`kind`): static CCTV from the manifest and the dev set's noise clips.
HELD_KINDS = ("ucf_crimes", "noise")
#: The dev set's AOM-CTC noise class, by its sequences' names (ctc class E `Noise_*`).
HELD_NAME = "Noise_"
#: The key's own section keeps the encoder's choice (structure_force.rs REST_FROM).
FIRST_FORCED = 4
#: Inputs after a switch whose spend is compared.
K_AFTER = 8
#: The coordinator's acceptance (2026-12-11): every fixed structure's total bits, and the
#: switching encode's, within this share of the fixed F encode's at the same clip and rate.
TOTAL_TOLERANCE = 0.03
#: The encoder's refusal of a forced layered pattern on a flat-only preset: that baseline does
#: not exist there (not a failure).
NOT_OFFERED = "name a pattern this stream cannot code"
BURST_LIMIT = 1.5
#: The seed must be a nonzero 24-bit value (structure_explore.rs: zero is off).
SEED_SPACE = (1 << 24) - 1
#: Rate-log columns the report needs; a log without one is an error, not a silent zero.
REQUIRED = ("frame", "type", "bytes", "target_bits", "hold", "codings", "state_after",
            "trace_queue_after_bits", "trace_capacity_bits", "buffer_overflows")
#: Encodes per minute per worker on the PC at 150 frames (measured 2026-12-11: 280 in ~10 min
#: at 6 workers), for the plan.
ENCODES_PER_WORKER_MINUTE = 4.5
LOCK = threading.Lock()


def draw_sources(manifest: Path, per_kind: int, static: int, held: int, seed: int) -> list[dict]:
    sources = json.loads(manifest.read_text())["sources"]
    rng = random.Random(seed)
    by_kind: dict[str, list[dict]] = collections.defaultdict(list)
    cctv = []
    for name, src in sorted(sources.items()):
        if src.get("frames", 0) < FRAMES or "path" not in src.get("input", {}):
            continue
        entry = dict(src, source=name)
        if src.get("ckind") == "ours" and src.get("kind") == "ucf_crimes":
            cctv.append(entry)
        else:
            by_kind[src.get("ckind", "any")].append(entry)
    out = [s for kind in sorted(by_kind) for s in rng.sample(by_kind[kind], min(per_kind, len(by_kind[kind])))]
    return out + rng.sample(cctv, min(static, len(cctv))) + noise_sources(held, rng)


def noise_sources(count: int, rng: random.Random) -> list[dict]:
    """`count` of the dev set's AOM-CTC noise clips (raw 8-bit 4:2:0, zstd), as manifest entries."""
    from nceval import devclips
    clips = sorted((c for c in devclips.load_dev_set()
                    if c.dataset == "aomctc" and HELD_NAME in c.name), key=lambda c: c.name)
    return [{"source": c.name, "ckind": "ctc", "kind": "noise", "w": c.width, "h": c.height,
             "fps": c.fps, "frames": min(FRAMES, c.frames - c.start_frame),
             "start": c.start_frame / c.fps,
             "input": {"path": str(c.yuv), "sw": c.width, "sh": c.height}}
            for c in rng.sample(clips, min(count, len(clips)))]


def frames_of(src: dict) -> int:
    return min(FRAMES, src["frames"])


def source_command(src: dict) -> list[str]:
    inp = src["input"]
    if inp["path"].endswith(".yuv.zst"):
        # A raw clip at its own size from frame 0; the encoder reads its frames and the feed is
        # killed after it.
        if src["start"]:
            raise ValueError(f"{src['source']}: a raw clip is read from its first frame")
        return ["zstd", "-dcq", inp["path"]]
    vf = [] if (src["w"], src["h"]) == (inp["sw"] - inp["sw"] % 2, inp["sh"] - inp["sh"] % 2) \
        else ["-vf", f"scale={src['w']}:{src['h']}:flags=area"]
    if not vf and (inp["sw"] % 2 or inp["sh"] % 2):
        vf = ["-vf", f"crop={src['w']}:{src['h']}:0:0"]
    return ["ffmpeg", "-nostdin", "-v", "error", "-threads", "1", "-filter_threads", "1",
            "-noautorotate", "-ss", str(src["start"]), "-i", inp["path"], "-an", "-frames:v",
            str(frames_of(src)), *vf, "-pix_fmt", "yuv420p", "-f", "rawvideo", "-"]


def path_of(row: dict) -> str:
    """What coded an input: a key, a re-code, else frame hold's verdict on it (`hold` column:
    held, refinement, near_exceeded, changed, ...; on static content a refinement can be coded
    far finer than its target, 2026-12-11), or none where hold did not test it."""
    if row["type"] == "Key":
        return "key"
    if int(row.get("codings") or 1) > 1:
        return "recode"
    return (row.get("hold") or "").split("@")[0] or "none"


def option_of(row: dict, forced: str | None) -> str | None:
    """The option an input was coded under: the forced arm's, or the applied learned option."""
    state = dict(kv.split("=", 1) for kv in (row["state_after"] or "").replace(" ", ";").split(";")
                 if "=" in kv)
    applied = float(state.get("sf_in_force", "nan"))
    if applied == -2 and forced:
        return forced
    return OPTIONS[int(applied)] if applied == applied and applied >= 0 else None


def job_seed(seed: int, source: str, codec: str, preset: str, rung: int) -> int:
    digest = hashlib.sha256(f"{seed}|{source}|{codec}|{preset}|{rung}".encode()).digest()
    return 1 + int.from_bytes(digest[:4], "big") % SEED_SPACE


def encode(binary: Path, src: dict, codec: str, preset: str, kbps: int, arm: str, seed: int,
           work: Path) -> list[dict]:
    log = work / f"{arm}.csv"
    params = FIXED.get(arm) or {**SWITCH, "rate.structure_explore_seed": seed}
    argv = [str(binary), "encode", "--codec", codec, "--input", "-", "--width", str(src["w"]),
            "--height", str(src["h"]), "--fps", f"{src['fps']:g}", "--frames", str(frames_of(src)),
            "--intra-period", str(frames_of(src)), "--output", os.devnull,
            *fairness.own_mode(kbps, None, fairness.conditions()),
            "--preset", preset, "--rate-log", str(log),
            *[x for k, v in params.items() for x in ("--param", f"{k}={v}")]]
    with slots.cpu_slots(1):
        feed = subprocess.Popen(source_command(src), stdout=subprocess.PIPE,
                                stderr=subprocess.DEVNULL)
        try:
            r = subprocess.run(argv, stdin=feed.stdout, capture_output=True, text=True)
        finally:
            feed.stdout.close()
            feed.kill()
            feed.wait()
    if r.returncode != 0:
        raise RuntimeError(r.stderr.strip()[-300:])
    with open(log) as f:
        reader = csv.DictReader(f)
        missing = [c for c in REQUIRED if c not in (reader.fieldnames or ())]
        rows = list(reader)
    log.unlink()
    if missing:
        raise RuntimeError(f"rate log lacks {', '.join(missing)}")
    forced = arm if arm in FIXED else None
    return [{"frame": int(row["frame"]), "target": float(row["target_bits"] or 0),
             "bits": 8 * int(float(row["bytes"] or 0)), "path": path_of(row),
             "option": option_of(row, forced), "queue": float(row["trace_queue_after_bits"] or 0),
             "capacity": float(row["trace_capacity_bits"] or 0),
             "overflows": int(float(row["buffer_overflows"] or 0))} for row in rows]


def read_records(path: Path) -> list[dict]:
    """The run's records; a last line cut short by a kill is skipped (it is re-encoded)."""
    if not path.exists():
        return []
    out = []
    for line in path.read_text().splitlines():
        try:
            out.append(json.loads(line))
        except json.JSONDecodeError:
            continue
    return out


def pin_run(out: Path, header: dict) -> None:
    """Refuse a resume whose binary, seed, draw or targets differ from the run's."""
    path = out / "run.json"
    if path.exists():
        have = json.loads(path.read_text())
        if have != header:
            changed = sorted(k for k in header if have.get(k) != header[k])
            raise SystemExit(f"{out} holds a different run ({', '.join(changed)}); use a new OUT")
    else:
        path.write_text(json.dumps(header, indent=1) + "\n")


def run(out: Path, binary: Path, manifest: Path, per_kind: int, static: int, held: int,
        rungs: list[int], targets: list[tuple[str, str]], workers: int, seed: int,
        minutes: float | None) -> None:
    sources = draw_sources(manifest, per_kind, static, held, seed)
    jobs = []
    for src in sources:
        for rung in rungs:
            kbps = rate_ladder.scaled_kbps(rung, src["w"], src["h"], src["fps"])
            for codec, preset in targets:
                for arm in ("switch", *FIXED):
                    jobs.append((src, codec, preset, rung, kbps, arm))
    launch.gate(f"rc_stress {len(jobs)} encodes", launch.expected_minutes(
        minutes if minutes is not None else len(jobs) / (ENCODES_PER_WORKER_MINUTE * workers)), 0.0)
    out.mkdir(parents=True, exist_ok=True)
    pin_run(out, {"binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
                  "seed": seed, "manifest": str(manifest), "sources": [s["source"] for s in sources],
                  "rungs": rungs, "targets": [f"{c}:{p}" for c, p in targets]})
    results = out / "records.jsonl"
    done = {(r["source"], r["codec"], r["preset"], r["rung"], r["arm"])
            for r in read_records(results)}

    def one(job):
        src, codec, preset, rung, kbps, arm = job
        key = (src["source"], codec, preset, rung, arm)
        if key in done:
            return key, "have"
        rec = {"source": src["source"], "ckind": src.get("ckind"), "kind": src.get("kind"),
               "codec": codec, "preset": preset, "rung": rung, "kbps": kbps, "fps": src["fps"], "arm": arm}
        with tempfile.TemporaryDirectory(prefix="nanocodec-rcstress-", dir=out) as tmp:
            try:
                rec["rows"] = encode(binary, src, codec, preset, kbps, arm,
                                     job_seed(seed, src["source"], codec, preset, rung), Path(tmp))
                status = "ok"
            except Exception as why:  # noqa: BLE001 (recorded per job)
                if NOT_OFFERED not in str(why):
                    return key, f"FAIL {why}"
                rec["rows"], status = None, "n/a (the preset codes no layers)"
        with LOCK, open(results, "a") as f:
            f.write(json.dumps(rec) + "\n")
        return key, status
    failed = 0
    with ThreadPoolExecutor(workers) as pool:
        for key, result in pool.map(one, jobs):
            failed += result.startswith("FAIL")
            print(*key, result, flush=True)
    print(f"{len(jobs)} encodes, {failed} failed, over {len(sources)} sources")


def ratio(acc: list[float]) -> float:
    """acc = [reference, actual] bits; actual / reference."""
    return acc[1] / acc[0] if acc[0] else float("nan")


def switches(rows: list[dict]) -> list[tuple[int, str, str]]:
    """(index, from, to) of every change of applied option, across inputs with none applied."""
    out, last = [], None
    for i, x in enumerate(rows):
        if x["option"]:
            if last and x["option"] != last:
                out.append((i, last, x["option"]))
            last = x["option"]
    return out


def add(acc: list[float], reference: float, actual: float) -> None:
    acc[0] += reference
    acc[1] += actual


#: A window after a switch on hold-heavy content, by its matched bits (fixed, switching):
#: measured (the fixed encode spent), unbounded (the switching encode spent where the fixed one
#: did not: outside any bound), empty (neither spent: no spend evidence).
WINDOW_KINDS = ("measured", "unbounded", "empty")


def window_kind(window: list[float]) -> str:
    if window[0] > 0:
        return "measured"
    return "unbounded" if window[1] > 0 else "empty"


def report(out: Path) -> dict:
    recs = [r for r in read_records(out / "records.jsonl") if r["rows"] is not None]
    nominal = collections.defaultdict(lambda: [0.0, 0.0])       # (target, where, option)
    relative = collections.defaultdict(lambda: [0.0, 0.0])      # (target, option): fixed, switch
    against_f = collections.defaultdict(lambda: [0.0, 0.0])     # target: fixed F, switch
    total_f = collections.defaultdict(lambda: [0.0, 0.0])       # (target, arm): fixed F, arm
    over = collections.defaultdict(collections.Counter)          # where -> path counts of > 2x
    after = collections.defaultdict(lambda: [0.0, 0.0])          # transition: fixed, switch
    held_after = collections.defaultdict(lambda: [0.0, 0.0])     # destination: fixed, switch
    held_windows = collections.defaultdict(collections.Counter)  # destination: window kinds
    excursion = collections.defaultdict(list)                    # where -> max queue / capacity
    overflows = collections.Counter()
    fixed_rows = {(r["source"], r["codec"], r["preset"], r["rung"], r["arm"]):
                  {x["frame"]: x for x in r["rows"]} for r in recs if r["arm"] != "switch"}
    for r in recs:
        rows = [x for x in r["rows"] if x["frame"] >= FIRST_FORCED]
        where = "switch" if r["arm"] == "switch" else "fixed"
        target = f"{r['codec']}:{r['preset']}"
        per_input = 1000 * r["kbps"] / r["fps"]
        twin_of = lambda arm: fixed_rows.get((r["source"], r["codec"], r["preset"], r["rung"], arm))  # noqa: E731
        for x in rows:
            if x["option"]:
                for key in ((target, where, x["option"]), ("all", where, x["option"])):
                    add(nominal[key], per_input, x["bits"])
                twin = twin_of(x["option"]) if where == "switch" else None
                if twin and x["frame"] in twin:
                    for key in ((target, x["option"]), ("all", x["option"])):
                        add(relative[key], twin[x["frame"]]["bits"], x["bits"])
            if x["target"] > 0 and x["bits"] > 2 * x["target"]:
                over[where][x["path"]] += 1
        capacity = max((x["capacity"] for x in rows), default=0)
        if capacity:
            excursion[where].append(max(x["queue"] for x in rows) / capacity)
        overflows[where] += max((x["overflows"] for x in r["rows"]), default=0)
        flat = twin_of("F")
        if flat and r["arm"] != "F":
            for key in ((target, r["arm"]), ("all", r["arm"])):
                add(total_f[key], sum(x["bits"] for x in flat.values()),
                    sum(x["bits"] for x in r["rows"]))
        if where != "switch":
            continue
        if flat:
            for key in (target, "all"):
                add(against_f[key], sum(flat[x["frame"]]["bits"] for x in rows if x["frame"] in flat),
                    sum(x["bits"] for x in rows if x["frame"] in flat))
        changes = switches(rows)
        ends = [i for i, _, _ in changes[1:]] + [len(rows)]
        held = r.get("kind") in HELD_KINDS
        for (i, a, b), end in zip(changes, ends):
            twin = twin_of(b)
            window = [0.0, 0.0]
            for x in rows[i:min(i + K_AFTER, end)]:
                if twin and x["frame"] in twin:
                    add(after[f"{a}->{b}"], twin[x["frame"]]["bits"], x["bits"])
                    add(window, twin[x["frame"]]["bits"], x["bits"])
            if held and twin:
                held_windows[b][window_kind(window)] += 1
                if window[0] > 0:
                    add(held_after[b], *window)
    result = {"encodes": len(recs), "nominal": {}, "relative": {}, "switch_vs_fixed_F": {},
              "total_vs_fixed_F": {},
              "over_2x_logged_target": {k: dict(v) for k, v in over.items()},
              "queue_excursion": {w: {"max": max(v), "median": sorted(v)[len(v) // 2]}
                                  for w, v in excursion.items()},
              "overflows": dict(overflows), "after_switch": {}, "held_after_switch": {},
              "checks": {}}
    fmt = lambda v: f"{v:5.2f}" if v == v else "  -  "  # noqa: E731
    print(f"{len(recs)} encodes (inputs after the key's section)")
    print("\nspend: nominal = bits / (rate x duration), fixed and switching encodes; relative ="
          " switching bits / the same inputs' bits in that structure's fixed encode")
    print("   target        " + "".join(f"{o:>20}" for o in OPTIONS) + "   switch/fixed F")
    bad = []
    targets = sorted({k[0] for k in nominal} - {"all"}) + ["all"]
    for target in targets:
        cells = []
        for o in OPTIONS:
            fixed, switched = ratio(nominal[(target, "fixed", o)]), ratio(nominal[(target, "switch", o)])
            rel = ratio(relative[(target, o)])
            result["nominal"][f"{target}:fixed:{o}"] = fixed
            result["nominal"][f"{target}:switch:{o}"] = switched
            result["relative"][f"{target}:{o}"] = rel
            cells.append(f"{fmt(fixed)} {fmt(switched)} r{fmt(rel)}")
        whole = ratio(against_f[target])
        result["switch_vs_fixed_F"][target] = whole
        print(f"   {target:13} " + "".join(f"{c:>20}" for c in cells) + f"   {fmt(whole)}")
    arms = [o for o in OPTIONS if o != "F"] + ["switch"]
    print("\ntotal bits over the whole encode / the fixed F encode's (same clip, codec preset, rate):")
    print("   target        " + "".join(f"{a:>8}" for a in arms))
    for target in targets:
        cells = []
        for arm in arms:
            v = ratio(total_f[(target, arm)])
            result["total_vs_fixed_F"][f"{target}:{arm}"] = v
            if target != "all" and v == v and abs(v - 1) > TOTAL_TOLERANCE:
                bad.append(f"{target}:{arm} {v:.3f}")
            cells.append(f"{v:8.3f}" if v == v else "      - ")
        print(f"   {target:13} " + "".join(cells))
    print("\nframes over 2x their logged target (diagnostic), by what coded them:",
          result["over_2x_logged_target"])
    for where, q in result["queue_excursion"].items():
        print(f"queue excursion, {where}: max {q['max']:.2f}, median {q['median']:.2f} of "
              f"capacity; overflows {overflows[where]}")
    print(f"\nbits in the {K_AFTER} inputs after a switch (to the next switch) / the same inputs'"
          " bits in the destination's fixed encode:")
    bursts = []
    for tr in sorted(after, key=lambda k: -after[k][0]):
        rel = ratio(after[tr])
        result["after_switch"][tr] = rel
        if rel == rel and rel > BURST_LIMIT:
            bursts.append(f"{tr} {rel:.2f}")
        print(f"   {tr:9} {fmt(rel)}")
    print(f"\non hold-heavy content ({', '.join(HELD_KINDS)}): bits in the {K_AFTER} inputs after a"
          " switch into each structure / the same inputs' bits in its fixed encode (windows by kind):")
    unequal, untested = [], []
    for dest in OPTIONS:
        kinds = held_windows[dest]
        rel = ratio(held_after[dest]) if kinds["measured"] else float("nan")
        result["held_after_switch"][dest] = {"ratio": rel, **{k: kinds[k] for k in WINDOW_KINDS}}
        if kinds["unbounded"] or (rel == rel and not 1 / BURST_LIMIT <= rel <= BURST_LIMIT):
            unequal.append(f"{dest} {rel:.2f}" + (f" (+{kinds['unbounded']} spending where the"
                                                   " fixed encode spent nothing)"
                                                   if kinds["unbounded"] else ""))
        if sum(kinds.values()) and not kinds["measured"]:
            untested.append(dest)
        print(f"   ->{dest:4} {fmt(rel)} (" + ", ".join(f"{kinds[k]} {k}" for k in WINDOW_KINDS) + ")")
    if untested:
        print(f"   untested (switched into, no fixed-encode spend to compare): {', '.join(untested)}")
    total_overflows = sum(overflows.values())
    held_seen = any(held_windows[d]["measured"] for d in OPTIONS)
    result["checks"] = {"totals_within_tolerance": not bad, "total_failures": bad,
                        "no_overflow": total_overflows == 0, "no_switch_burst": not bursts,
                        "bursts": bursts}
    result["information"] = {"held_within_bound": held_seen and not unequal,
                             "held_outside": unequal, "held_untested": untested}
    print("\nchecks:")
    print(f"   total bits within +-{TOTAL_TOLERANCE:.0%} of fixed F: "
          f"{'PASS' if not bad else 'FAIL ' + ', '.join(bad)}")
    print(f"   queue within capacity: "
          f"{'PASS' if total_overflows == 0 else f'FAIL ({total_overflows} overflows)'}")
    print(f"   no burst after a switch (> {BURST_LIMIT}x): "
          f"{'PASS' if not bursts else 'FAIL ' + ', '.join(bursts)}")
    held_note = ("no measured switch" if not held_seen
                 else "outside: " + ", ".join(unequal) if unequal else "all within")
    print(f"information (not a check): spend after a switch on hold-heavy content against "
          f"{1 / BURST_LIMIT:.2f}-{BURST_LIMIT}x: {held_note}")
    (out / "report.json").write_text(json.dumps(result, indent=1) + "\n")
    return result


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    sub = ap.add_subparsers(dest="cmd", required=True)
    r = sub.add_parser("run")
    r.add_argument("out", type=Path)
    r.add_argument("--binary", type=Path, required=True)
    r.add_argument("--sources", type=Path, default=DEFAULT_SOURCES)
    r.add_argument("--per-kind", type=int, default=2)
    r.add_argument("--static", type=int, default=2)
    r.add_argument("--held", type=int, default=2, help="the dev set's AOM-CTC noise clips")
    r.add_argument("--rungs", default="300,800")
    r.add_argument("--targets", default="h264:medium,hevc:medium,av1:medium")
    r.add_argument("--workers", type=int, default=6)
    r.add_argument("--seed", type=int, default=1)
    r.add_argument("--expect-minutes", type=float, default=None,
                   help="the plan's wall time (default: estimated from the job count)")
    launch.add_arguments(r)
    p = sub.add_parser("report")
    p.add_argument("out", type=Path)
    a = ap.parse_args()
    if a.cmd == "run":
        run(a.out, a.binary, a.sources, a.per_kind, a.static, a.held,
            [int(x) for x in a.rungs.split(",")],
            [tuple(t.split(":")) for t in a.targets.split(",")], a.workers, a.seed,
            a.expect_minutes)
    report(a.out)


if __name__ == "__main__":
    main()

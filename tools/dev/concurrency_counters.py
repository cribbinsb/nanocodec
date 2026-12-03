#!/usr/bin/env python3
"""Hardware counters of N concurrent encodes, A/B interleaved: the PC, the Jetson and the Mac.

    python3 tools/dev/concurrency_counters.py --codec h264 --preset veryfast \\
        --arm base=BIN_A --arm cand=BIN_B[,name=value,...] [--param name=value ...] \\
        --clips quick:crowd_mot17_09,quick:pan_jaad_0117,quick:lowlight_pp22_004,quick:bodycam_airport \\
        --frames 60 --concurrency 4 --rounds 3 [--cores 0,1,2,3] [--events cycles,instructions,...] \\
        [--rung 500 | --kbps N] [--clip-root /Volumes/RAM] [--stdin-arm NAME] [--json OUT]

THE way to measure cycles, instructions and cache refills of our encoder under concurrency
(owner, 2026-12-02: no private measurement scripts; this replaces jbound.py, jmem.py,
jframe.py and jframe_mac.py). Use it when a change's CPU effect may be memory-bound (cache
or DRAM traffic shared between encodes), which callgrind (tools/dev/frame_cost.py) and a
lone timed encode cannot show.

Method:
  - **Rounds, interleaved:** each round codes every arm in turn (the order rotates each round:
    A B, B A, ...), and each arm's turn runs `--concurrency` encodes at once, slot i coding
    clip (i + round) mod clips, so every arm meets the same load and clips.
  - **Conditions:** the benchmark's CBR command for the rung's family (nceval.fairness, as
    tools/dev/frame_cost.py), the clip's ladder rate (nceval.rate_ladder), plus `--param` and
    each arm's parameters.
  - **Stream identity:** every encode's stream is hashed; the report says whether the arms'
    streams are IDENTICAL per clip (the difference is pure CPU) or DIFFER; with a clip
    missing on any arm it gives no verdict.
  - **Input path:** every arm reads the clip's file as the benchmark does (the CLI maps it
    and codes the frames in place); an arm named by `--stdin-arm` is fed the same file on its
    standard input (`--input -`: each frame copied into the CLI's buffer). Two arms of one
    binary, one of them `--stdin-arm`, code identical streams and isolate the input path.
  - **No partial runs:** every input (the benchmark's command record, the binaries, the
    clips' raw files and their rates against the 50 % source cap) and the plan's coverage of
    every clip on every arm are checked before the first encode; any encode's error stops
    the run. Each round's slots start together and the report states the peak number of
    encodes that actually ran at once per round; a round below `--concurrency` stops it.
  - **Linux (PC, Jetson, AWS):** user-space counts of the whole encode from the kernel's
    perf_event_open (tools/dev/jperf.py `measure`: no perf binary or root needed, paranoid
    <= 2), each encode pinned to its `--cores` slot. Events per machine:
      * Arm (Jetson Orin A78AE; Graviton): cycles, instructions and the Armv8 common events
        L2D_CACHE_REFILL 0x17 (`l2_refill`), L3D_CACHE_REFILL 0x2A (`l3_refill`), BUS_ACCESS
        0x19 (`bus_access`).
      * AMD Zen 3 (the PC's 5950X): cycles, instructions, L2 demand misses from L1D
        (0x64/0x08, `l2_dc_miss`), L2 prefetches that hit / miss L3 (0x71, 0x72,
        `l2pf_l3hit`, `l2pf_l3miss`), L1D fills from local DRAM (0x44/0x08, `dram_fill`).
      * Anything else (Intel): cycles and instructions only.
    A count the kernel multiplexed (more events than counters) is not partial: it reads n/a;
    give fewer `--events` (the PC counts five at once: its default leaves out `dram_fill`).
    On the PC keep off the timing cores (14, 15, 30, 31) and other agents' heavy jobs; on the
    Jetson hold its timing lock (`jetson-timed.sh`).
  - **macOS (the Mac series):** per the Mac's timing method
    (~/nanocodec-data/bench/bp4-mac/TIMING-METHOD.md): no pinning; each encode's P-core cycles,
    instructions and CPU time from proc_pid_rusage(RUSAGE_INFO_V6) read from the zombie
    before reaping (tools/bench/box.py `darwin_reap`); an encode under the box's P-core share
    (DARWIN_MIN_P_SHARE) is coded again once. Run under `caffeinate -i` with `--clip-root` on
    the RAM disk; 3 concurrent encodes is the method's choice. No cache events on macOS.

Report: per arm and event, the mean over clips of the per-clip median per frame, and the
change against the first arm as the mean over clips of the ratio of medians; wall and CPU
seconds beside them. Per arm under load: the aggregate frames per second (all its rounds'
frames over the sum of its rounds' walls, each round's wall from its first start to its last
end, so every clip counts) and the median over its rounds of the sum of the round's encodes'
peak resident sets (Linux ru_maxrss; a mapped input's pages read count in it). Every figure
is labelled with what it is.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import platform
import statistics
import sys
import threading
import time
from dataclasses import replace
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(HERE.parents[1] / "tools" / "bench"))
import frame_cost  # noqa: E402  (the shared encode command and clip lookup)
import jperf  # noqa: E402  (perf_event_open)
from nceval import tempdirs  # noqa: E402  (frame_cost put eval/ on the path)

DARWIN = sys.platform == "darwin"
HW, RAW = jperf.PERF_TYPE_HARDWARE, jperf.PERF_TYPE_RAW
#: Armv8 PMU common events (Arm ARM D7.10): the same numbers on the A78AE and Neoverse.
ARM_EVENTS = {"cycles": jperf.CYCLES, "instructions": jperf.INSTRUCTIONS,
              "l2_refill": (RAW, 0x17), "l3_refill": (RAW, 0x2A), "bus_access": (RAW, 0x19)}
#: AMD Zen 3 raw events (AMD PPR 19h, umask << 8 | event).
ZEN3_EVENTS = {"cycles": jperf.CYCLES, "instructions": jperf.INSTRUCTIONS,
               "l2_dc_miss": (RAW, 0x0864), "l2pf_l3hit": (RAW, 0xFF71),
               "l2pf_l3miss": (RAW, 0xFF72), "dram_fill": (RAW, 0x0844)}
#: What Zen 3 counts at once by default: it has six counters and the NMI watchdog holds one
#: (2026-12-02, the PC: six events read multiplexed, five do not); `dram_fill` on request.
ZEN3_DEFAULT = ("cycles", "instructions", "l2_dc_miss", "l2pf_l3hit", "l2pf_l3miss")
GENERIC_EVENTS = {"cycles": jperf.CYCLES, "instructions": jperf.INSTRUCTIONS}
#: macOS: what proc_pid_rusage gives (box.darwin_reap).
DARWIN_EVENTS = ("cycles", "instructions")
#: The CLI's name for standard input (nc-cli `stdio::STDIO_PATH`).
STDIN_INPUT = "-"
#: How long a round's slots wait for each other to start together.
BARRIER_TIMEOUT_S = 60
#: The PC's timing cores and their SMT siblings (docs/PROCEDURES.md "Measure speed").
PC_TIMING_CPUS = {14, 15, 30, 31}
LABEL_LINUX = ("hardware counters, user space, whole encode (perf_event_open), each encode "
               "pinned; cycles and refills move with load and memory contention")
LABEL_DARWIN = ("macOS proc_pid_rusage: P-core cycles and instructions of the whole encode, "
                "unpinned (TIMING-METHOD.md); no cache events")


def machine_events() -> dict[str, tuple[int, int]]:
    """The event table of this machine."""
    if platform.machine() == "aarch64":
        return ARM_EVENTS
    vendor = ""
    try:
        vendor = next((line for line in Path("/proc/cpuinfo").read_text().splitlines()
                       if line.startswith("vendor_id")), "")
    except OSError:
        pass
    return ZEN3_EVENTS if "AuthenticAMD" in vendor else GENERIC_EVENTS


def chosen_events(names: str | None) -> dict[str, tuple[int, int]]:
    table = machine_events()
    if not names:
        return {n: table[n] for n in ZEN3_DEFAULT} if table is ZEN3_EVENTS else table
    unknown = [n for n in names.split(",") if n not in table]
    if unknown:
        raise SystemExit(f"events {unknown} not offered here; this machine has {sorted(table)}")
    return {n: table[n] for n in names.split(",")}


def measure_linux(argv: list[str], core: int, events: dict, stdin: Path | None = None) -> dict:
    run = jperf.measure(argv, core, events, stdin)
    return {**run.counts, "cpu_s": run.user_s + run.system_s, "wall_s": run.wall_s,
            "max_rss_kib": run.max_rss_kib}


def measure_darwin(argv: list[str]) -> dict:
    """One unpinned encode on macOS, counted from its zombie; coded again once when it ran
    too little on the P-cores (the Mac method's V7)."""
    import box  # noqa: E402  (tools/bench: darwin_reap)
    for attempt in range(2):
        started = time.perf_counter()
        pid = os.fork()
        if pid == 0:
            try:
                null = os.open(os.devnull, os.O_WRONLY)
                os.dup2(null, 1)
                os.dup2(null, 2)
                os.execv(argv[0], argv)
            finally:
                os._exit(127)
        status, got = box.darwin_reap(pid)
        wall = time.perf_counter() - started
        if os.waitstatus_to_exitcode(status) != 0:
            raise RuntimeError(f"encode failed: {' '.join(argv)}")
        if got["p_share"] >= box.DARWIN_MIN_P_SHARE or attempt == 1:
            return {"cycles": got["cycles"], "instructions": got["instructions"],
                    "cpu_s": got["cpu_time_s"], "wall_s": wall, "p_share": got["p_share"]}
    raise AssertionError("unreachable")


def plan_rounds(arms: list[str], clips: list[str], rounds: int, concurrency: int) -> list:
    """[(round, arm, [(slot, clip), ...])]: arms in rotating order each round, slot i coding
    clip (i + round) mod clips."""
    out = []
    for r in range(rounds):
        order = arms[r % len(arms):] + arms[:r % len(arms)]
        for arm in order:
            out.append((r, arm, [(i, clips[(i + r) % len(clips)]) for i in range(concurrency)]))
    return out


def uncovered_clips(clips: list[str], rounds: int, concurrency: int) -> list[str]:
    """Clips the round plan never codes (too few rounds x slots for the clips given)."""
    coded = {clips[(i + r) % len(clips)] for r in range(rounds) for i in range(concurrency)}
    return [c for c in clips if c not in coded]


def preflight(arms: list, clips: dict, a) -> dict[str, int]:
    """{clip: kbps}, after checking everything an encode needs; stops naming every problem
    (a clip over the source cap or a missing file would otherwise fail inside a worker)."""
    problems = frame_cost.input_problems(arms, list(clips.values()))
    rates = {}
    for clip in clips.values():
        if a.frames > clip.frames:
            problems.append(f"{clip.name} has {clip.frames} frames, not {a.frames}")
        rates[clip.name] = frame_cost.planned_kbps(clip, a.rung, a.kbps)
        cap = frame_cost.cap_problem(clip, rates[clip.name])
        if cap:
            problems.append(cap)
    missed = uncovered_clips(list(clips), a.rounds, a.concurrency)
    if missed:
        problems.append(f"{a.rounds} rounds of {a.concurrency} slots never code {missed}: "
                        "give more --rounds or --concurrency, or fewer --clips")
    frame_cost.refuse(problems)
    return rates


def peak_overlap(intervals: list[tuple[float, float]]) -> int:
    """The most (start, end) intervals open at one instant (an end before a start at a tie)."""
    edges = sorted([(start, 1) for start, _ in intervals] + [(end, -1) for _, end in intervals])
    peak = running = 0
    for _, step in edges:
        running += step
        peak = max(peak, running)
    return peak


def run_round(jobs: list[tuple[int, str, list[str], Path]],
              measure) -> tuple[list[dict], int, float]:
    """Run one round's encodes at once: [(slot, clip, argv, stream)] -> (records in slot
    order, peak encodes running at once, the round's wall seconds from its first encode's
    start to its last one's end). `measure(slot, argv)` gives one encode's counts.
    Any slot's error stops the run, never a round with a slot missing."""
    start = threading.Barrier(len(jobs))
    got: dict[int, dict] = {}
    errors: list[str] = []

    def one(slot: int, clip: str, argv: list[str], stream: Path) -> None:
        try:
            start.wait(timeout=BARRIER_TIMEOUT_S)
            began = time.perf_counter()
            counts = measure(slot, argv)
            ended = time.perf_counter()
            got[slot] = {"slot": slot, "clip": clip, **counts, "span": (began, ended),
                         "stream_sha256": hashlib.sha256(stream.read_bytes()).hexdigest()}
        except BaseException as error:  # reported below, after every slot ends
            start.abort()
            errors.append(f"slot {slot} ({clip}): {type(error).__name__}: {error}")

    threads = [threading.Thread(target=one, args=job) for job in jobs]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    if errors or len(got) != len(jobs):
        raise SystemExit("encode failed, run stopped:\n  " + "\n  ".join(
            errors or [f"{len(jobs) - len(got)} slots gave no result"]))
    spans = [got[s].pop("span") for s in sorted(got)]
    wall = max(end for _, end in spans) - min(start for start, _ in spans)
    return [got[s] for s in sorted(got)], peak_overlap(spans), wall


def load_summary(round_log: list[dict]) -> dict:
    """{arm: {"aggregate_fps": its rounds' frames over the sum of their walls (rounds code
    different clips: a median would pick one clip's rate), "rss_sum_kib": median over its
    rounds of the summed peak resident sets (None where a machine gives none)}}."""
    out = {}
    for arm in dict.fromkeys(r["arm"] for r in round_log):
        mine = [r for r in round_log if r["arm"] == arm]
        rss = [r["rss_sum_kib"] for r in mine if r.get("rss_sum_kib")]
        out[arm] = {"aggregate_fps": sum(r["frames"] for r in mine)
                    / sum(r["wall_s"] for r in mine),
                    "rss_sum_kib": statistics.median(rss) if rss else None}
    return out


def summarise(records: list[dict], base: str, events: list[str], frames: int) -> dict:
    """{arm: {event: {"per_frame": mean over clips of the clip's median / frames,
    "change_pct": mean over clips of median ratio to the base, - 1}}}."""
    arms = list(dict.fromkeys(r["arm"] for r in records))
    clips = sorted({r["clip"] for r in records})
    out = {}
    for arm in arms:
        row = {}
        for event in [*events, "cpu_s", "wall_s"]:
            per, ratio = [], []
            for clip in clips:
                mine = [r[event] for r in records
                        if r["arm"] == arm and r["clip"] == clip and r.get(event) is not None]
                ref = [r[event] for r in records
                       if r["arm"] == base and r["clip"] == clip and r.get(event) is not None]
                if mine:
                    per.append(statistics.median(mine) / frames)
                if mine and ref and statistics.median(ref):
                    ratio.append(statistics.median(mine) / statistics.median(ref))
            row[event] = {"per_frame": statistics.mean(per) if per else None,
                          "change_pct": 100 * (statistics.mean(ratio) - 1) if ratio else None}
        out[arm] = row
    return out


def identity(records: list[dict], arms: list[str], clips: list[str]) -> dict[str, bool | None]:
    """{clip: whether every arm coded it to the same stream}; None when some arm has no
    stream of the clip (no verdict)."""
    out: dict[str, bool | None] = {}
    for clip in clips:
        mine = [r for r in records if r["clip"] == clip]
        if {r["arm"] for r in mine} != set(arms):
            out[clip] = None
        else:
            out[clip] = len({r["stream_sha256"] for r in mine}) == 1
    return out


def identity_line(same: dict[str, bool | None]) -> str:
    """IDENTICAL only when every clip has a result on every arm and all agree."""
    missing = sorted(c for c, s in same.items() if s is None)
    if missing or not same:
        return f"streams: NO VERDICT (no result on every arm for {missing or 'any clip'})"
    differ = sorted(c for c, s in same.items() if not s)
    if differ:
        return f"streams: DIFFER on {differ}"
    return "streams: IDENTICAL on every clip (the difference is pure CPU)"


def short_rounds(rounds: list[dict], concurrency: int) -> list[dict]:
    """The rounds whose encodes ran fewer than `concurrency` at once."""
    return [r for r in rounds if r["peak_concurrent"] < concurrency]


def format_report(result: dict) -> str:
    events = result["events"]
    lines = [f"measured: {result['label']}",
             f"machine: {result['machine']}; {result['concurrency']} concurrent encodes"
             + (f" on cores {result['cores']}" if result["cores"] else "")
             + f", {result['rounds']} rounds, arms interleaved",
             f"encode: {result['codec']}@{result['preset']} {result['frames']} frames, the "
             "benchmark's CBR command (nceval.fairness)"]
    peaks = [r["peak_concurrent"] for r in result["round_log"]]
    lines.append(f"achieved: peak concurrent encodes per round {peaks} (requested "
                 f"{result['concurrency']})"
                 + ("" if not short_rounds(result["round_log"], result["concurrency"])
                    else ": BELOW the request"))
    if len(result["arms"]) > 1:
        lines.append(identity_line(result["identical"]))
    lines.append("per frame: mean over clips of each clip's median; change: mean over clips "
                 f"of the median ratio to {result['base']}")
    for arm, row in result["summary"].items():
        cells = []
        for event in [*events, "cpu_s", "wall_s"]:
            v = row[event]
            if v["per_frame"] is None:
                cells.append(f"{event}=n/a")
                continue
            value = (f"{v['per_frame'] * 1e3:.2f}ms" if event.endswith("_s")
                     else f"{v['per_frame'] / 1e6:.3f}M")
            change = (f"({v['change_pct']:+.2f}%)" if arm != result["base"]
                      and v["change_pct"] is not None else "")
            cells.append(f"{event}={value}{change}")
        lines.append(f"  {arm:10s} " + " ".join(cells))
    lines.append("under load: aggregate frames/s (all rounds' frames over their walls, first "
                 "start to last end) and the median round's summed peak RSS")
    for arm, row in result["load"].items():
        rss = f"{row['rss_sum_kib'] / 1024:.0f}MiB" if row["rss_sum_kib"] else "n/a"
        lines.append(f"  {arm:10s} aggregate_fps={row['aggregate_fps']:.1f} "
                     f"rss_sum={rss}" + (" (stdin input)" if arm in result["stdin_arms"]
                                          else ""))
    if any(v["per_frame"] is None for row in result["summary"].values() for v in row.values()):
        lines.append("n/a: the kernel multiplexed the event (too many at once: give fewer "
                     "--events) or does not offer it here")
    return "\n".join(lines)


def main(argv: list[str] | None = None) -> None:
    p = argparse.ArgumentParser(prog="concurrency_counters.py", description=__doc__,
                                formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--codec", required=True)
    p.add_argument("--preset", required=True)
    p.add_argument("--arm", type=frame_cost.Arm.parse, action="append", required=True,
                   help="NAME=BINARY[,name=value,...]; the first is the base")
    p.add_argument("--param", action="append", default=[], help="name=value for every arm")
    p.add_argument("--clips", required=True, help="comma-separated SET:NAME")
    p.add_argument("--clip-root", type=Path, help="read each clip as DIR/NAME.yuv (RAM disk)")
    p.add_argument("--frames", type=int, default=60)
    p.add_argument("--concurrency", type=int, required=True)
    p.add_argument("--rounds", type=int, default=3)
    p.add_argument("--cores", help="Linux: comma-separated core per slot (default 0..N-1)")
    p.add_argument("--events", help="comma-separated subset of this machine's events")
    p.add_argument("--rung", type=int)
    p.add_argument("--kbps", type=int)
    p.add_argument("--stdin-arm", action="append", default=[], metavar="NAME",
                   help="this arm reads the clip on stdin (copied) instead of the file in place")
    p.add_argument("--json", type=Path, help="also write every record and the summary here")
    a = p.parse_args(argv)
    arms = {arm.name: arm for arm in a.arm}
    if len(arms) != len(a.arm):
        p.error("arm names must differ")
    if set(a.stdin_arm) - set(arms):
        p.error(f"--stdin-arm {sorted(set(a.stdin_arm) - set(arms))}: no such --arm")
    if a.stdin_arm and DARWIN:
        p.error("--stdin-arm: Linux only")
    clips = {c.name: c for c in (frame_cost.find_clip(s, a.clip_root)
                                 for s in a.clips.split(","))}
    cores: list[int] = []
    if DARWIN:
        events = list(DARWIN_EVENTS)
        table: dict = {}
    else:
        table = chosen_events(a.events)
        events = list(table)
        cores = ([int(c) for c in a.cores.split(",")] if a.cores
                 else list(range(a.concurrency)))
        if len(cores) < a.concurrency:
            p.error(f"--cores lists {len(cores)} cores for {a.concurrency} slots")
        if machine_events() is ZEN3_EVENTS and PC_TIMING_CPUS & set(cores):
            p.error(f"cores {sorted(PC_TIMING_CPUS & set(cores))} are the PC's timing cores")
    rates = preflight(a.arm, clips, a)

    records: list[dict] = []
    round_log: list[dict] = []
    with tempdirs.temp_dir("concurrency") as scratch:
        for r, arm_name, slots in plan_rounds(list(arms), list(clips), a.rounds,
                                              a.concurrency):
            arm = arms[arm_name]
            jobs = []
            stdin_of: dict[int, Path] = {}
            for slot, clip_name in slots:
                stream = Path(scratch) / f"{arm_name}.{slot}.bin"
                clip = clips[clip_name]
                if arm_name in a.stdin_arm:
                    stdin_of[slot] = clip.yuv
                    clip = replace(clip, yuv=Path(STDIN_INPUT))
                jobs.append((slot, clip_name, frame_cost.encode_argv(
                    arm, a.codec, a.preset, clip, a.frames, rates[clip_name], a.param,
                    stream), stream))

            def measure(slot: int, argv: list[str], stdin_of=stdin_of) -> dict:
                if DARWIN:
                    return measure_darwin(argv)
                return measure_linux(argv, cores[slot], table, stdin_of.get(slot))

            got, peak, wall = run_round(jobs, measure)
            records += [{"round": r, "arm": arm_name, **g} for g in got]
            round_log.append({"round": r, "arm": arm_name, "encodes": len(got),
                              "peak_concurrent": peak, "wall_s": wall,
                              "frames": len(got) * a.frames,
                              "rss_sum_kib": sum(g.get("max_rss_kib") or 0 for g in got)})
            print(f"round {r} {arm_name}: {len(got)} encodes, {peak} at once at peak",
                  flush=True)
            if peak < a.concurrency:
                raise SystemExit(f"round {r} {arm_name}: only {peak} of {a.concurrency} "
                                 "encodes ran at once: the run does not measure the load "
                                 "asked for (encodes too short, or the machine too busy)")
    base = a.arm[0].name
    result = {"tool": "tools/dev/concurrency_counters.py",
              "label": LABEL_DARWIN if DARWIN else LABEL_LINUX,
              "machine": f"{platform.node()} {platform.machine()}", "codec": a.codec,
              "preset": a.preset, "frames": a.frames, "params": a.param,
              "concurrency": a.concurrency, "cores": cores, "rounds": a.rounds,
              "stdin_arms": a.stdin_arm, "load": load_summary(round_log),
              "events": events, "base": base, "arms": list(arms),
              "round_log": round_log,
              "identical": identity(records, list(arms), list(clips)),
              "summary": summarise(records, base, events, a.frames), "records": records}
    print(format_report(result))
    if a.json:
        a.json.write_text(json.dumps(result, indent=1) + "\n")
    if None in result["identical"].values():
        raise SystemExit("no stream verdict: a clip has no result on some arm")


if __name__ == "__main__":
    main()

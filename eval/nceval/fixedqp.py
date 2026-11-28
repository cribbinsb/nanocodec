"""Fixed-QP coding efficiency on the graded pool: the gap map and paired ablations.

    python3 -m nceval.fixedqp gap --binary BIN [--families nanocodec-av1,svtav1-m12,...] \\
        [--pairs nanocodec-av1:svtav1-m12,...] [--rotation KEY] [--level quick] [--clips N]
    python3 -m nceval.fixedqp ab --codec av1 --binary BIN [--preset fast] \\
        --param a.b=1 [--anchor-param ...] [--rotation KEY] [--level quick] [--clips N]
    python3 -m nceval.fixedqp gap ... --clipset CHART_CLIPSET.json --clips 12
    python3 -m nceval.fixedqp site --gap A.json [--gap B.json] [--build COMMIT]
        [--keep-references OLD.json] --json OUT

Rate control costs our encoders 10-22 % BD-J against their own fixed QP
(nceval.rc_cost); this module measures the other half, each codec's pure coding
efficiency, with rate control out of the picture.

Clips come from the pool draw (nceval.pool) of a rotation key, by default
`fixedqp-<UTC date>`: stratified and family-disjoint like the screens' levels,
but a different draw from the day's adoption levels, so ranking ideas here does
not spend the clips that later judge them. Nothing here picks clips by name.
For the results site, `gap --clipset` instead takes --clips clips of a chart
clip set (the CBR chart's held-out set) by a fixed rule (held_out_clips), and
`site` turns such runs into the site's held-out Fixed QP data
(nceval.site.SAMPLE_QP_VIEWS; its speed: tools/dev/fixedqp_timing.py plan-pool).

Every family is coded at fixed QP (our `--qp`, one key frame; anchors in their
fixed-quantiser modes, AQ off) at CURVE_POINTS quantizers per clip spanning the
real-use ladder's rates (nceval.realuse.LADDER_KBPS, scaled by pixel rate, the
top capped at half the source bitrate). The quantizers are found by a walk from
the coarsest quantizer on cached rate probes (no scoring), so the finest, slowest
encodes are made only when a goal rate needs them.

- `gap`: BD-J (nceval.jreal: the mean of the full and lower-half BD-rates over
  PSNR-YUV, VMAF v1 and MS-SSIM) and each metric's BD-rate of every requested
  pair, class-balanced, with a bootstrap interval over clips (nceval.interval).
- `ab`: candidates (our encoder with --param, or each line of --sets) against
  one anchor (the same binary or --anchor-binary, the preset's values) at the
  ANCHOR's quantizers: matched QP, paired per clip; all in one worker pool. This ranks tools quickly and without rate-control
  noise; it is not adoption evidence (nceval.screen --clips adopt is).
"""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import sys
from concurrent.futures import ThreadPoolExecutor
from contextlib import nullcontext
from dataclasses import replace
from datetime import datetime, timezone
from pathlib import Path

from . import bdj, buildinfo, cloud, heartbeat, interval, jreal, levers, plotted, pool
from .ctc.conditions import ours_points
from .cbr import CQP_SPAN_MARGIN, Bench, Family, clip_targets, curve_points, preset_anchor
from .clips import Clip
from .codecs import Codec
from .config import Paths, find_tool, load_paths
from .gatepolicy import EVALUATION_GATE
from .levels import usable
from .rc_cost import clip_terms
from .encoders.nanocodec import preset_values
from .realuse import LADDER_KBPS, PRESETS_DIR, Runner, own_family, param_args

#: Rotation keys of this program's draws: never the day's adoption key.
ROTATION_PREFIX = "fixedqp-"
#: Quantizers per curve (the BD-rate minimum is three; four as the chart).
CURVE_POINTS = 4
FRAMES = 150
#: `--clips` unset with `ab --clipset`: every clip of the set.
ALL_CLIPS = 10_000
WORKERS = 8
#: Progress lines per measuring stage (measure).
PROGRESS_STEPS = 100
OWN_PREFIX = "nanocodec-"
OPENH264 = "openh264-baseline"
#: The J terms and the per-metric BD-rates reported for each pair (XPSNR beside J,
#: never in it; measured only by `gap --clipset`, the site's runs).
#: `--key-share` runs: our key at the quantizer the walk chose, not the codec's finer
#: fixed-QP key offset (which would put the keys outside the goals).
KEY_ARGS = ("--key-qp-offset", "0")
#: `--key-share` runs: the reference encoders whose streams open with an information
#: SEI (x264, x265), dropped from their one-frame streams (nceval.infosei).
INFO_SEI_CODECS = (Codec.H264, Codec.HEVC)
TERMS = ("full", "low", "psnr_yuv", "vmaf_v1", "ms_ssim", "xpsnr_yuv", "psnr_y")
#: PSNR-Y, reported beside J (never in it): the frame average of a point's per-frame
#: luma PSNR (cached with every real-use point, each frame under the PSNR cap).
LUMA, FRAME_LUMA = "psnr_y", "frame_psnr_y"


def default_rotation() -> str:
    return ROTATION_PREFIX + datetime.now(timezone.utc).strftime("%Y-%m-%d")


def draw_clips(paths: Paths, rotation: str, level: str, count: int | None,
               frames: int = FRAMES) -> list[Clip]:
    """The first `count` clips of one level of the rotation's pool draw (strata interleaved)."""
    draw = pool.draw(pool.load_pool(paths, usable), rotation, frames)
    clips = draw.levels[level]
    return clips[:count] if count else clips


def held_out_clips(spec: str, count: int, frames: int = FRAMES) -> list[Clip]:
    """`count` clips of a chart clip set (nceval.chart.chart_clips, e.g. the CBR chart's
    held-out set) by a fixed rule, not by hand: classes taken in turn, largest class
    first, and within a class in the order of a hash of the clip's name."""
    from .chart import chart_clips
    by_class: dict[str, list[Clip]] = {}
    for clip in chart_clips(spec):
        by_class.setdefault(clip.content_class, []).append(clip)
    queues = [sorted(c, key=lambda clip: hashlib.sha256(clip.name.encode()).hexdigest())
              for _, c in sorted(by_class.items(), key=lambda kv: (-len(kv[1]), kv[0]))]
    chosen = []
    while len(chosen) < count and any(queues):
        for queue in queues:
            if queue and len(chosen) < count:
                chosen.append(queue.pop(0))
    return [replace(c, frames=min(c.frames, frames)) for c in chosen]


def family_of(name: str, binary: Path, paths: Paths, presets: Path = PRESETS_DIR) -> Family:
    """`nanocodec-<codec>[@preset]` (ours), openh264 (the lens's settings at fixed QP) or
    an anchor family name (cbr.preset_anchor). Ours take their preset values from
    `presets`: a frozen build (a release's) must be given its own commit's directory, or
    it is run with the tree's newer presets (2026-11-18: AV2 Fast's later layers)."""
    if name.startswith(OWN_PREFIX):
        return own_family(name, binary, presets)
    if name == OPENH264:
        return Family(name, Codec.H264, find_tool("openh264-harness", paths), cqp=True,
                      kind="openh264")
    return preset_anchor(name, paths, cqp=True)


class Benches:
    """The bench for each clip: a clip shorter than the run is measured whole,
    as the screens do (realuse.Runner.points)."""

    def __init__(self, paths: Paths, frames: int, xpsnr: bool = False):
        """`xpsnr`: also score XPSNR (cbr.Bench.xpsnr)."""
        self.runner = Runner(paths, EVALUATION_GATE, WORKERS, over_budget=True, xpsnr=xpsnr)
        self.frames = frames

    def of(self, clip: Clip) -> Bench:
        return self.runner.bench(min(self.frames, clip.frames))


class Quantizers:
    """Per (family, clip): CURVE_POINTS quantizers spanning the ladder's rates.

    Rate is monotonic in the quantizer, so each goal rate is bracketed by
    walking the family's grid from its coarsest end on cached rate probes
    (Bench.price), and the nearer grid neighbour in log rate is taken.
    """

    def __init__(self, benches: Benches, key_share: float | None = None):
        """`key_share` (a one-frame run, `ab --key-share`): the goals are key frames of
        this share of a one-second buffer at each ladder rate, so a one-frame stream's
        rate is the ladder rate times key_share times the frame rate. The rate cap
        scales with it: it bounds the stream the key belongs to."""
        self.benches = benches
        self.key_share = key_share

    def goals(self, clip: Clip) -> list[float]:
        scale = self.key_share * clip.fps if self.key_share else 1.0
        targets = [t * scale for t in clip_targets(clip, LADDER_KBPS)]
        low = min(targets) / CQP_SPAN_MARGIN
        high = min(max(targets) * CQP_SPAN_MARGIN, clip.max_test_kbps * scale)
        return [low * (high / low) ** (i / (CURVE_POINTS - 1)) for i in range(CURVE_POINTS)]

    def choose(self, family: Family, clip: Clip) -> list[int]:
        grid = list(family.quantizer_grid)
        rates: dict[int, float] = {}

        def rate(index: int) -> float:
            q = grid[index]
            if q not in rates:
                rates[q] = self.benches.of(clip).price(family, clip, q)
            return rates[q]
        chosen = set()
        # Goals from the lowest rate up, each walk starting where the last
        # ended: the finest quantizers (the slowest encodes, and rates far
        # above the ladder) are probed only if a goal needs them.
        index = len(grid) - 1  # rate falls as the index rises
        for goal in self.goals(clip):
            while index > 0 and rate(index) < goal:
                index -= 1
            if rate(index) < goal:  # even the finest quantizer stays below the goal
                chosen.add(grid[index])
                continue
            # rate(index) >= goal; rate(index + 1) < goal when it exists
            candidates = [i for i in (index, index + 1) if i < len(grid)]
            near = min(candidates, key=lambda i: abs(math.log(rate(i) / goal)))
            # never above the clip's rate cap (encode at <= half the source rate)
            cap = clip.max_test_kbps * (self.key_share * clip.fps if self.key_share else 1.0)
            if rate(near) > cap and near + 1 < len(grid):
                near += 1
            chosen.add(grid[near])
        return sorted(chosen)


def measure(benches: Benches, families: list[Family], clips: list[Clip],
            quantizers: dict[tuple[str, str], list[int]] | None = None,
            workers: int = WORKERS,
            key_share: float | None = None) -> dict[tuple[str, str], list[dict]]:
    """{(family, clip): fixed-QP points sorted by rate}. `quantizers` fixes the
    grid per (family name, clip name); otherwise each family's own (Quantizers).

    A curve that fails (the encoder refuses a setting, or a pool clip cannot
    serve its frames) is reported and left out, never silently: pair_rows
    then drops that clip from the pairs it is missing from.
    """
    chooser = Quantizers(benches, key_share)
    failed: dict[tuple[str, str], str] = {}

    def collect(jobs: dict) -> dict:
        """Each job's result; a line per hundredth done, so a long run (600-frame
        points) shows progress to the rented box's stall watchdog."""
        done, step = {}, max(1, len(jobs) // PROGRESS_STEPS)
        for count, (key, job) in enumerate(jobs.items(), 1):
            try:
                done[key] = job.result()
            except RuntimeError as error:
                failed.setdefault(key[:2], str(error).splitlines()[0][:200])
            if count % step == 0:
                print(f"  {count}/{len(jobs)} done", flush=True)
        return done
    with ThreadPoolExecutor(max_workers=workers) as executor:
        grids = collect({(f.name, c.name): executor.submit(chooser.choose, f, c)
                         for f in families for c in clips
                         if not quantizers or (f.name, c.name) not in quantizers})
        grids |= quantizers or {}
        points = [(benches.of(c), p) for f in families for c in clips
                  if (f.name, c.name) in grids and (f.name, c.name) not in failed
                  for p in curve_points(benches.of(c), f, c, EVALUATION_GATE,
                                        quantizers=grids[(f.name, c.name)])]
        rounds = benches.runner.rounds
        if rounds is not None:  # GPU-scored: the streams this PC lacks, from a box
            rounds.ensure(points, lambda jobs: [(b, p) for b, p in jobs
                                                if not b.cached(p) and not b.has_prebuilt(p)])
        with rounds.scoring() if rounds is not None else nullcontext():
            results = collect({(p.family.name, p.clip.name, p.qp):
                               executor.submit(bench.measure, p) for bench, p in points})
    for (family, clip), reason in sorted(failed.items()):
        print(f"failed: {family} {clip}: {reason}", flush=True)
    curves: dict[tuple[str, str], list[dict]] = {}
    for (family, clip, _), point in results.items():
        if (family, clip) not in failed:
            curves.setdefault((family, clip), []).append(point)
    return {k: sorted(v, key=lambda p: p["kbps"]) for k, v in curves.items()}


def pair_rows(curves: dict, clips: list[Clip], anchor: str, test: str) -> dict[str, dict]:
    """Per-clip terms of `test` against `anchor`, in the shape nceval.interval reads
    (clips missing either curve are left out)."""
    rows = {}
    for clip in clips:
        if (anchor, clip.name) not in curves or (test, clip.name) not in curves:
            continue
        a, t = curves[(anchor, clip.name)], curves[(test, clip.name)]
        terms = {**clip_terms(a, t), LUMA: luma_bd(a, t)}
        rows[clip.name] = {"class": clip.content_class, "quality": terms["full"],
                           "quality_low": terms["low"],
                           "bd_j": bdj.bd_j(jreal.bdj_curve(t), jreal.bdj_curve(a)),
                           **{m: terms[m] for m in TERMS[2:]}}
    return rows


def luma_bd(anchor: list[dict], test: list[dict]) -> float | None:
    """BD-rate on PSNR-Y (LUMA), or None unless every point carries its frames."""
    points = anchor + test
    if not all(p.get(FRAME_LUMA) for p in points):
        return None
    luma = lambda curve: [{**p, LUMA: sum(p[FRAME_LUMA]) / len(p[FRAME_LUMA])} for p in curve]
    return jreal.curve_bd(luma(anchor), luma(test), LUMA)


def summary(rows: dict[str, dict]) -> dict:
    """BD-J with its interval, and each metric's class-balanced BD-rate."""
    stats = interval.interval(rows, None, 0.0)
    out = {"j": stats["mean"], "lo": stats["lo"], "hi": stats["hi"], "n": stats["n"]}
    for metric in TERMS[2:]:
        values = [(r["class"], r[metric]) for r in rows.values() if r.get(metric) is not None]
        out[metric] = interval.balanced_mean(values) if values else None
    return out


def describe(label: str, result: dict) -> str:
    def pct(value):
        return "   n/a" if value is None else f"{value:+6.1f}"
    return (f"{label:52s} J {pct(result['j'])} [{pct(result['lo'])},{pct(result['hi'])}] "
            f"PSNR {pct(result['psnr_yuv'])} VMAF {pct(result['vmaf_v1'])} "
            f"MS-SSIM {pct(result['ms_ssim'])} XPSNR {pct(result.get('xpsnr_yuv'))}  "
            f"n={result['n']}")


def probe_cpu(benches: Benches, families: list[Family], clips: list[Clip],
              curves: dict, workers: int = WORKERS) -> dict[str, list[float]]:
    """Per curve, the encoder's CPU seconds at each of its quantizers, from the rate
    probes that chose them (cached; a probe older than the timing is coded again)."""
    def times(job: tuple[Family, Clip]) -> list[float]:
        family, clip = job
        return [benches.of(clip).probe(family, clip, int(p["label"].removeprefix("qp")),
                                       timed=True)["cpu_s"]
                for p in curves[(family.name, clip.name)]]
    jobs = [(f, c) for c in clips for f in families if curves.get((f.name, c.name))]
    with ThreadPoolExecutor(max_workers=workers) as executor:
        return {f"{f.name}|{c.name}": t for (f, c), t in zip(jobs, executor.map(times, jobs))}


def gap_families(names: list[str], binary: Path, paths: Paths, presets: Path,
                 key_share: float | None) -> list[Family]:
    """The families of a gap run as it codes them (also tools/dev/fixedqp_timing.py's,
    which times a run's own encodes): with `key_share`, ours code the key at the walk's
    quantizer (as `ab --key-share`)."""
    families = [family_of(n, binary, paths, presets) for n in names]
    if not key_share:
        return families
    return [replace(f, extra=f.extra + KEY_ARGS) if f.name.startswith(OWN_PREFIX)
            else replace(f, info_sei=f.codec not in INFO_SEI_CODECS) for f in families]


def gap(args: argparse.Namespace) -> dict:
    paths, binary = load_paths(), Path(args.binary)
    names = args.families.split(",") if args.families else plotted.plotted_names()
    if args.key_share and args.frames != 1:
        raise SystemExit("--key-share sizes one-frame runs: give --frames 1")
    families = gap_families(names, binary, paths, Path(args.presets_dir), args.key_share)
    if args.clipset:
        clips = held_out_clips(args.clipset, args.clips, args.frames)
        print(f"clip set {args.clipset}: {len(clips)} clips; {len(families)} families",
              flush=True)
    else:
        clips = draw_clips(paths, args.rotation, args.level, args.clips, args.frames)
        print(f"draw {args.rotation} {args.level}: {len(clips)} clips; "
              f"{len(families)} families", flush=True)
    # the site's runs (--clipset) record XPSNR; pool-draw gaps only rank ideas
    benches = Benches(paths, args.frames, xpsnr=bool(args.clipset))
    curves = measure(benches, families, clips, workers=args.workers, key_share=args.key_share)
    pairs = [tuple(p.split(":")) for p in args.pairs.split(",")] if args.pairs else []
    results = {}
    for anchor, test in pairs:
        rows = pair_rows(curves, clips, anchor, test)
        results[f"{test} vs {anchor}"] = {"summary": summary(rows), "per_clip": rows}
        print(describe(f"{test} vs {anchor}", results[f"{test} vs {anchor}"]["summary"]),
              flush=True)
    return {"rotation": None if args.clipset else args.rotation, "clipset": args.clipset,
            "level": None if args.clipset else args.level, "frames": args.frames,
            "key_share": args.key_share,
            "clips": [{"clip": c.name, "start_frame": c.start_frame, "class": c.content_class}
                      for c in clips],
            "binary_commit": buildinfo.info_of(binary).get("commit"),
            "pairs": results,
            "rates": {f"{f}|{c}": [round(p["kbps"], 1) for p in pts]
                      for (f, c), pts in curves.items()},
            "cpu_s": probe_cpu(benches, families, clips, curves, args.workers),
            "quantizers": {f"{f}|{c}": [int(p["label"].removeprefix("qp")) for p in pts]
                           for (f, c), pts in curves.items()}}


def candidate_sets(args: argparse.Namespace) -> list[tuple[str, list[str]]]:
    """(label, [name=value, ...]) per candidate: `--param` pairs form one candidate,
    each line `label: a=1 b=2` of `--sets` another (# comments)."""
    sets = [(" ".join(args.param), args.param)] if args.param else []
    if args.sets:
        for line in Path(args.sets).read_text().splitlines():
            line = line.split("#")[0].strip()
            if line:
                label, _, pairs = line.partition(":")
                sets.append((label.strip(), pairs.split()))
    if not sets:
        raise SystemExit("no candidate: give --param or --sets")
    return sets


def ab(args: argparse.Namespace) -> dict:
    """Every candidate against one anchor at the anchor's quantizers (matched QP)."""
    paths = load_paths()
    codec = Codec(args.codec)
    name = OWN_PREFIX + codec.value + (f"@{args.preset}" if args.preset else "")
    anchor = own_family(name, Path(args.anchor_binary or args.binary))
    key_args = KEY_ARGS if args.key_share else ()
    anchor = replace(anchor, extra=anchor.extra + key_args + param_args(args.anchor_param))
    base = own_family(name, Path(args.binary))
    sets = candidate_sets(args)
    tests = [replace(base, name=f"{name}+{index}", extra=anchor.extra + param_args(pairs))
             for index, (_, pairs) in enumerate(sets)]
    if args.clipset:  # ranks ideas on a chosen content class: never adoption evidence
        clips = held_out_clips(args.clipset, args.clips or ALL_CLIPS, args.frames)
        print(f"clip set {args.clipset}: {len(clips)} clips; {len(sets)} candidates", flush=True)
    else:
        clips = draw_clips(paths, args.rotation, args.level, args.clips, args.frames)
        print(f"draw {args.rotation} {args.level}: {len(clips)} clips; "
              f"{len(sets)} candidates", flush=True)
    benches = Benches(paths, args.frames)
    if args.key_share and args.frames != 1:
        raise SystemExit("--key-share sizes one-frame runs: give --frames 1")
    if benches.runner.rounds is not None:
        # GPU-scored (nceval.gpuscore): the box codes the rate probes that choose the
        # quantizers, and the points, before any of them is coded here
        benches.runner.rounds.prefetch()
    if args.key_share:  # one-frame key studies: quantizers walked to the key's rates
        chooser = Quantizers(benches, args.key_share)
        with ThreadPoolExecutor(max_workers=args.workers) as executor:
            jobs = {(anchor.name, c.name): executor.submit(chooser.choose, anchor, c)
                    for c in clips}
            grids = {}
            for count, (key, job) in enumerate(jobs.items(), 1):
                grids[key] = job.result()
                print(f"  quantizers {count}/{len(jobs)}", flush=True)
    else:  # the benchmark's six base quantizers (dev matches the benchmark, 2026-11-24)
        grids = {(anchor.name, c.name): list(ours_points(codec)) for c in clips}
    grids |= {(test.name, clip): q for test in tests for (_, clip), q in grids.items()}
    curves = measure(benches, [anchor, *tests], clips, grids, args.workers)
    results = []
    for (label, pairs), test in zip(sets, tests):
        if not any(family == test.name for family, _ in curves):  # refused everywhere
            results.append({"label": label, "param": pairs, "refused": True})
            continue
        rows = pair_rows(curves, clips, anchor.name, test.name)
        results.append({"label": label, "param": pairs, "summary": summary(rows),
                        "per_clip": rows})
        print(describe(f"{codec.value}{'@' + args.preset if args.preset else ''} {label}",
                       results[-1]["summary"]), flush=True)
    # one-frame runs: each curve's encoder CPU (a second one-frame encode per point)
    cpu_s = (probe_cpu(benches, [anchor, *tests], clips, curves, args.workers)
             if args.key_share else {})
    return {"codec": codec.value, "preset": args.preset, "anchor_param": args.anchor_param,
            "frames": args.frames, "key_share": args.key_share, "cpu_s": cpu_s,
            "rotation": None if args.clipset else args.rotation, "clipset": args.clipset,
            "level": None if args.clipset else args.level, "candidates": results,
            "binary_commit": buildinfo.info_of(Path(args.binary)).get("commit")}


#: Concurrent callgrind runs of `cost` (each is one core for minutes).
COST_WORKERS = 6


def cost(args: argparse.Namespace) -> dict:
    """x86 P-frame instructions of each candidate relative to the anchor settings
    (tune.instruction_cost: callgrind, key + COST_P_FRAMES P frames on
    tune.COST_CLIPS, geometric mean): the CPU column of the ablation table."""
    import tempfile
    from . import tune
    codec, binary = Codec(args.codec), Path(args.binary)
    preset = preset_values(PRESETS_DIR, codec, args.preset)
    sets = [("anchor", [])] + candidate_sets(args)
    if args.only:
        sets = [s for s in sets if s[0] == "anchor" or s[0] in args.only.split(",")]

    def one(item: tuple[str, list[str]]) -> tuple[str, float]:
        label, pairs = item
        overrides = preset | {k: float(v) for k, v in (pair.split("=") for pair in pairs)}
        with tempfile.TemporaryDirectory(dir=load_paths().work) as work:
            return label, tune.instruction_cost(binary, codec, overrides, Path(work)).p
    with ThreadPoolExecutor(max_workers=COST_WORKERS) as executor:
        costs = dict(executor.map(one, sets))
    base = costs["anchor"]
    result = {label: {"p_minstr": value, "dcpu_pct": 100 * (value / base - 1)}
              for label, value in costs.items()}
    for label, row in result.items():
        print(f"{codec.value} {label:24s} {row['p_minstr']:9.1f} M instr/P  "
              f"{row['dcpu_pct']:+6.1f}%", flush=True)
    return {"codec": codec.value, "preset": args.preset, "costs": result}


def record_levers(args: argparse.Namespace, result: dict) -> None:
    """ab and cost results into the lever ledger (gap compares encoders, not levers)."""
    source = args.json or f"nceval.fixedqp {args.command}"
    if args.command == "ab":
        levers.record(levers.fixedqp_ab_rows({**result, "frames": args.frames}, source),
                      "nceval.fixedqp ab")
    elif args.command == "cost":
        labels = dict(candidate_sets(args))
        commit = buildinfo.info_of(Path(args.binary)).get("commit")
        levers.record(levers.fixedqp_cost_rows(result, labels, source, commit=commit),
                      "nceval.fixedqp cost")


def common_clips(pairs: dict[str, dict], clips: list[str]) -> tuple[list[str], dict]:
    """The clips on which every pair has a BD-J (one clip set for the whole view, as the
    CBR charts: nceval.chart.common_clips), and for each other clip the tests without one."""
    def scored(value: dict, clip: str) -> bool:
        row = value["per_clip"].get(clip)
        return row is not None and interval.clip_j(row, None, 0.0) is not None
    unscored = {clip: sorted(pair.partition(" vs ")[0] for pair, value in pairs.items()
                             if not scored(value, clip)) for clip in clips}
    return [c for c in clips if not unscored[c]], {c: t for c, t in unscored.items() if t}


def site_record(args: argparse.Namespace) -> dict:
    """A results site Fixed QP view on a clip-set sample (nceval.site SAMPLE_QP_VIEWS) from `gap
    --clipset` results sharing one clip set and anchor: each family's BD-rates against
    the anchor, its interval and clip count, and the clips. Every family is scored on
    the same clips (common_clips); the clips left out for all are listed with the
    tests that had no BD-J there."""
    from .chart import chart_clips
    results = [json.loads(Path(f).read_text()) for f in args.gap]
    clipset = results[0]["clipset"]
    if not clipset or any(r["clipset"] != clipset for r in results):
        raise SystemExit("the gap results must share one --clipset")
    sizes = {c.name: (c.width, c.height) for c in chart_clips(clipset)}
    pairs = {pair: value for result in results for pair, value in result["pairs"].items()}
    used, excluded = common_clips(pairs, [c["clip"] for c in results[0]["clips"]])
    if not used:
        raise SystemExit("no clip on which every family has a BD-J")
    families, anchors = {}, set()
    for pair, value in pairs.items():
        test, _, anchor = pair.partition(" vs ")
        anchors.add(anchor)
        row = summary({c: value["per_clip"][c] for c in used})
        families[test] = {"j": round(row["j"], 2), "lo": round(row["lo"], 2),
                          "hi": round(row["hi"], 2), "n": row["n"],
                          **{m: None if row.get(m) is None else round(row[m], 2)
                             for m in TERMS[2:]}}
    if len(anchors) != 1:
        raise SystemExit(f"one anchor expected, got {sorted(anchors)}")
    commits = {r["binary_commit"] for r in results} - {None}
    record = {"clipset": Path(clipset).name, "anchor": anchors.pop(),
              "frames": results[0]["frames"], "points": CURVE_POINTS,
              "build_commit": args.build or ",".join(sorted(commits)),
              "clips": [{**c, "width": sizes[c["clip"]][0], "height": sizes[c["clip"]][1]}
                        for c in results[0]["clips"] if c["clip"] in used],
              "excluded": [{"clip": c, "unscored": tests} for c, tests in excluded.items()],
              "families": families}
    if args.keep_references:
        keep_references(record, json.loads(Path(args.keep_references).read_text()))
    record["families"] = dict(sorted(record["families"].items()))
    return record


def keep_references(record: dict, old: dict) -> None:
    """The reference encoders' rows of an earlier record of the same view, where `record`
    re-measured only ours (a release: the references' code did not change, and their
    points are the same cached ones); our rows are never carried over, so none stays on
    an older build."""
    for key in ("clipset", "anchor", "frames", "points"):
        if old[key] != record[key]:
            raise SystemExit(f"--keep-references: the records differ in {key}")
    if [c["clip"] for c in old["clips"]] != [c["clip"] for c in record["clips"]]:
        raise SystemExit("--keep-references: the records' clips differ")
    for family, row in old["families"].items():
        if not family.startswith(OWN_PREFIX):
            record["families"].setdefault(family, row)


def main(argv: list[str] | None = None) -> None:
    parser = argparse.ArgumentParser(prog="python3 -m nceval.fixedqp",
                                     description=__doc__.splitlines()[0])
    sub = parser.add_subparsers(dest="command", required=True)
    for name in ("gap", "ab", "cost"):
        p = sub.add_parser(name)
        p.add_argument("--binary", required=True)
        p.add_argument("--json", help="write the result here")
    for name in ("gap", "ab"):
        p = sub.choices[name]
        p.add_argument("--rotation", default=default_rotation())
        p.add_argument("--level", default=pool.QUICK, choices=pool.LEVELS)
        p.add_argument("--clips", type=int, help="the first N clips of the level")
        p.add_argument("--workers", type=int, default=WORKERS)
        p.add_argument("--frames", type=int, default=FRAMES,
                       help="frames per clip (fewer only to pipe-clean a run)")
    g = sub.choices["gap"]
    g.add_argument("--families",
                   help="nanocodec-<codec>[@preset] and anchor family names (cbr); default: "
                        "every plotted family (nceval.plotted: each shipped preset and reference)")
    g.add_argument("--pairs", help="anchor:test,... to report")
    g.add_argument("--presets-dir", default=str(PRESETS_DIR),
                   help="our presets for --binary (a frozen build: its own commit's presets/)")
    for name in ("gap", "ab"):
        sub.choices[name].add_argument("--key-share", type=float,
                                       help="with --frames 1: quantizers for key frames of "
                                       "this share of a one-second buffer at the ladder rates")
        sub.choices[name].add_argument(
            "--clipset", help="a chart clip set (JSON spec) instead of the pool draw: --clips "
            "of its clips, by held_out_clips' rule (ab: ranks ideas on that content only)")
    for name in ("ab", "cost"):
        a = sub.choices[name]
        a.add_argument("--codec", required=True, choices=[c.value for c in Codec])
        a.add_argument("--preset", help="the ladder preset both sides start from (default: medium)")
        a.add_argument("--param", action="append", default=[], help="one candidate's name=value")
        a.add_argument("--sets", help="file of candidates, one per line: `label: a=1 b=2`")
    sub.choices["ab"].add_argument("--anchor-binary")

    sub.choices["ab"].add_argument("--anchor-param", action="append", default=[])
    sub.choices["ab"].add_argument("--local", action="store_true",
                                   help="measure here (default: a warm rented box, nceval.cloud)")
    sub.choices["cost"].add_argument("--only", help="comma-separated candidate labels")
    r = sub.add_parser("site", help="the site's held-out Fixed QP data from gap --clipset runs")
    r.add_argument("--gap", action="append", required=True)
    r.add_argument("--build", help="the commit our binary's code is (default: its stamp)")
    r.add_argument("--keep-references", help="an earlier record of the view: its reference "
                   "encoders' rows are kept where the gap runs measured only ours")
    r.add_argument("--json", required=True)
    args = parser.parse_args(argv)
    if args.command == "ab" and not args.clipset and not cloud.runs_here(args.local):
        cloud.offload("nceval.fixedqp", list(argv if argv is not None else sys.argv[1:]),
                      args.json, cloud.default_json("fixedqp-ab"))
    result = {"gap": gap, "ab": ab, "cost": cost, "site": site_record}[args.command](args)
    if args.command != "site":
        record_levers(args, result)
    if args.json:
        Path(args.json).write_text(json.dumps(result, indent=1) + "\n")


if __name__ == "__main__":
    with heartbeat.current():
        main()

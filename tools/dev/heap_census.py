#!/usr/bin/env python3
"""Every large heap allocation of an encode, where it is made and how long it lives (dhat).

    python3 tools/dev/heap_census.py run --clip quick:crowd_mot17_09 --frames 8 --rung 800 \\
        --config h264@veryfast --config av1@medium,spatial.layers=2 --config vp9@fast:nv12 \\
        (--bin BINARY | --remote --expect-minutes M) --out DIR
    python3 tools/dev/heap_census.py report DIR [--min-kb 64] [--depth 3] [--config NAME]

THE way to list what our encoder holds on the heap (owner, 2026-12-03: the proof that no
full-resolution input is kept names every plane-sized allocation with a standard tool, not
with test code): valgrind's dhat on the benchmark's CBR encode of a clip, one run per
`--config CODEC@PRESET[:nv12][,name=value...]`.

What it reports (every figure is dhat's, of our encoder's whole process):
  - **Per allocation site** (dhat's program point: one call stack) whose blocks are at least
    `--min-kb` each when the site holds the most: the bytes and blocks live at that moment
    (`max live`), the bytes of each (`each`), the blocks the site allocated in all (`blocks`:
    1 for a buffer made once, about one per frame for a per-frame buffer), their mean
    lifetime as a share of the run (`life`: near 100 % lives from start-up to the end, a few
    per cent is freed within a frame), the bytes still live at exit (`at exit`; the CLI frees
    its encoder, so this is normally 0), and the first `--depth` frames of the stack that are
    our code (file:line when the binary has line tables).
  - **`FULL-RES`**: the site's blocks have the size of a plane of the clip's own size: the
    luma or a chroma plane as `nc_common::Plane` allocates it at the borders the encoder uses
    (0, 8, 32, 64), or packed (width x height, a quarter of it, or half for NV12 chroma).
    The mark is a size match only: a reconstruction at the coded size has it too, so the
    stack says what the buffer is. A full-resolution copy of the input would be one of these.
  - Per run: the process's peak live heap and the bytes live at exit.
  - dhat keeps totals per call stack, not per block: `each` is the mean size of the site's
    live blocks. A stack that allocates blocks of several sizes (one loop making the
    pictures of two spatial layers) shows their mean and loses the mark; a buffer grown by
    reallocation (a `Vec` pushed to) is one site whose `max live` is its largest capacity.

Conditions: as tools/dev/frame_cost.py (the benchmark's CBR command, nceval.fairness, at the
clip's ladder rate; clips from ~/nanocodec-data/clips). `:nv12` codes the same frames from an
NV12 file (converted into a temporary file, removed after the run) with `--input-format nv12`.

Where: dhat slows an encode about 20-50x, so runs go to the build box. `--remote` builds this
worktree's encoder there with line tables (the `gate` profile with
`CARGO_PROFILE_GATE_DEBUG=line-tables-only`: the same code as a release build, linked in
seconds), runs this command on it through nc-remote (the clip goes up with --clip and is
deleted there) and fetches DIR. Without `--remote`, `--bin` names the binary to run here. Run
it from the worktree with DIR inside it, best under the git-ignored `remote-out/`.
"""

from __future__ import annotations

import argparse
import json
import re
import shutil
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, replace
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "eval"))
sys.path.insert(0, str(Path(__file__).resolve().parent))
import frame_cost  # noqa: E402  (the clip, the benchmark command and the box plumbing)

#: The label every report starts with.
MEASURE_LABEL = "valgrind dhat (heap blocks by allocating call stack; bytes as requested)"
RESULT = "heap_census.json"
#: The box build `--remote` measures: the worktree's encoder with line tables.
BOX_BINARY = "target/gate/nanocodec"
BOX_BUILD = "CARGO_PROFILE_GATE_DEBUG=line-tables-only cargo build --profile gate -p nanocodec-cli"
#: dhat runs at once (each is one thread; the box has the cores).
PARALLEL_RUNS = 4
#: Allocations at least this large each are listed by default: well under the smallest
#: plane of a 720p encode (a quarter level, 124 kB), well over per-block scratch.
DEFAULT_MIN_KB = 64
#: nc_common::Plane (plane.rs): rows start on this alignment, the stride is an odd number
#: of these, and the buffer has one less than it of slack.
ROW_ALIGNMENT = 64
#: Borders the encoder's full-size planes have (none; the analysis' chroma; chroma and
#: luma of a reconstruction).
PLANE_BORDERS = (0, 8, 32, 64)
#: Where a stack frame that is not our code says it is (dhat prints `function (file:line)`
#: with line tables, inlined frames included): the standard library and the runtime (their
#: paths start `library/`; the runtime's entry frames carry a bare file name), or no source
#: at all (`in BINARY`, `below main`).
FOREIGN_FRAME = re.compile(
    r"\((library/[^)]*|in [^)]*|below main|(function|panicking|panic|rt)\.rs:\d+)\)$")
#: Source files of ours whose functions only allocate for their caller (the plane and
#: picture constructors and clones): the caller says what the buffer is.
OWN_ALLOCATOR = re.compile(r"\((aligned|plane|picture)\.rs:\d+\)$")
#: Stack frames dhat records per allocation (inlined frames count; its default is 12).
STACK_FRAMES = 24
#: The address dhat puts before each frame.
FRAME_ADDRESS = re.compile(r"^0x[0-9A-Fa-f]+: ")


@dataclass(frozen=True)
class Config:
    """One run: `CODEC@PRESET[:nv12][,name=value...]`."""
    codec: str
    preset: str
    nv12: bool
    params: tuple[str, ...]

    @staticmethod
    def parse(spec: str) -> "Config":
        head, *params = spec.split(",")
        target, _, layout = head.partition(":")
        codec, _, preset = target.partition("@")
        if not codec or not preset or layout not in ("", "nv12"):
            raise argparse.ArgumentTypeError(
                f"--config {spec!r}: give CODEC@PRESET[:nv12][,name=value...]")
        return Config(codec, preset, layout == "nv12", tuple(p for p in params if p))

    @property
    def name(self) -> str:
        """The run's directory under DIR."""
        parts = [self.codec, self.preset, *(["nv12"] if self.nv12 else []), *self.params]
        return re.sub(r"[^A-Za-z0-9_.=-]+", "-", "-".join(parts))

    @property
    def spec(self) -> str:
        return ",".join([f"{self.codec}@{self.preset}" + (":nv12" if self.nv12 else ""),
                         *self.params])


# --- plane sizes -----------------------------------------------------------------------------

def plane_bytes(width: int, height: int, border: int) -> int:
    """Heap bytes of an `nc_common::Plane` (plane.rs `Plane::new`, aligned.rs): the border
    rounded up to the alignment each side, a stride that is an odd number of alignment
    units, and the alignment slack."""
    pad_x = -(-border // ROW_ALIGNMENT) * ROW_ALIGNMENT
    units = -(-(width + 2 * pad_x) // ROW_ALIGNMENT)
    stride = (units + (units + 1) % 2) * ROW_ALIGNMENT
    return stride * (height + 2 * border) + ROW_ALIGNMENT - 1


def full_resolution_sizes(width: int, height: int) -> dict[int, str]:
    """The sizes a plane of a `width` x `height` picture can have, each with its name."""
    chroma = ((width + 1) // 2, (height + 1) // 2)
    sizes = {width * height: "packed luma", chroma[0] * chroma[1]: "packed chroma",
             2 * chroma[0] * chroma[1]: "packed NV12 chroma",
             width * height + 2 * chroma[0] * chroma[1]: "packed frame"}
    for border in PLANE_BORDERS:
        sizes.setdefault(plane_bytes(width, height, border), f"luma plane, border {border}")
        sizes.setdefault(plane_bytes(*chroma, border), f"chroma plane, border {border}")
    return sizes


# --- dhat's output ---------------------------------------------------------------------------

def parse_dhat(text: str) -> dict:
    """The sites of a dhat output file (`--dhat-out-file`, format version 2, heap mode):
    per program point its totals and its stack (outermost frame last), and the run's end
    time. Raises on another version or mode."""
    data = json.loads(text)
    if data.get("dhatFileVersion") != 2 or data.get("mode") != "heap":
        raise ValueError(f"not a dhat heap profile of file version 2: version "
                         f"{data.get('dhatFileVersion')}, mode {data.get('mode')}")
    frames = [FRAME_ADDRESS.sub("", frame) for frame in data["ftbl"]]
    sites = []
    for point in data["pps"]:
        sites.append({
            "total_bytes": point["tb"], "total_blocks": point["tbk"],
            # Lifetimes are absent from a profile taken without them.
            "lifetimes": point.get("tl", 0),
            "max_bytes": point["mb"], "max_blocks": point["mbk"],
            "peak_bytes": point["gb"], "exit_bytes": point["eb"],
            "stack": [frames[index] for index in point["fs"]],
        })
    return {"end_time": data["te"], "time_unit": data.get("tu", ""), "sites": sites}


def own_frames(stack: list[str], depth: int) -> list[str]:
    """The first `depth` frames of `stack` (innermost first) that are our code, past the
    plane and picture constructors; all of it when none is (a binary without symbols)."""
    ours = [frame for frame in stack if not FOREIGN_FRAME.search(frame)]
    callers = [frame for frame in ours if not OWN_ALLOCATOR.search(frame)]
    return (callers or ours or stack)[:depth]


def large_sites(profile: dict, min_bytes: int, depth: int) -> list[dict]:
    """The sites whose blocks are at least `min_bytes` each when the site holds the most,
    largest holding first, each with its block size and mean lifetime share. Stacks that
    show the same `depth` frames of our code for blocks of one size are one row (dhat
    splits a loop's allocations by the inlined library path each took)."""
    rows: dict[tuple[int, str], dict] = {}
    for site in profile["sites"]:
        if not site["max_blocks"]:
            continue
        each = site["max_bytes"] // site["max_blocks"]
        if each < min_bytes:
            continue
        shown = " <- ".join(own_frames(site["stack"], depth))
        row = rows.setdefault((each, shown), {
            "each": each, "site": shown, "max_bytes": 0, "max_blocks": 0, "total_blocks": 0,
            "lifetimes": 0, "exit_bytes": 0})
        for key in ("max_bytes", "max_blocks", "total_blocks", "lifetimes", "exit_bytes"):
            row[key] += site[key]
    for row in rows.values():
        row["life"] = row["lifetimes"] / row["total_blocks"] / max(profile["end_time"], 1)
    return sorted(rows.values(), key=lambda row: -row["max_bytes"])


# --- the runs --------------------------------------------------------------------------------

def nv12_copy(clip, frames: int, scratch: Path) -> Path:
    """The first `frames` frames of the raw I420 `clip` as an NV12 file in `scratch`."""
    width, height = clip.width, clip.height
    chroma = ((width + 1) // 2) * ((height + 1) // 2)
    path = scratch / f"{clip.name}.nv12.yuv"
    with open(clip.yuv, "rb") as source, open(path, "wb") as out:
        for _ in range(frames):
            luma, cb, cr = (source.read(n) for n in (width * height, chroma, chroma))
            if len(cr) != chroma:
                raise SystemExit(f"{clip.name}: fewer than {frames} frames")
            interleaved = bytearray(2 * chroma)
            interleaved[0::2], interleaved[1::2] = cb, cr
            out.write(luma + interleaved)
    return path


def run_config(config: Config, binary: Path, clip, frames: int, kbps: int, out: Path) -> dict:
    """One encode under dhat; its profile's sites and totals."""
    work = out / config.name
    work.mkdir(parents=True, exist_ok=True)
    arm = frame_cost.Arm(config.name, binary, list(config.params))
    argv = frame_cost.encode_argv(arm, config.codec, config.preset, clip, frames, kbps, [],
                                  work / "stream.bin")
    if config.nv12:
        argv += ["--input-format", "nv12"]
    profile_path = work / "dhat.json"
    tool = ["valgrind", "--tool=dhat", f"--dhat-out-file={profile_path}",
            "--read-inline-info=yes", f"--num-callers={STACK_FRAMES}"]
    done = subprocess.run([*tool, *argv], stdout=subprocess.DEVNULL, stderr=subprocess.PIPE,
                          text=True)
    if done.returncode:
        raise SystemExit(f"{config.name}: dhat run failed:\n{done.stderr[-1500:]}")
    profile = parse_dhat(profile_path.read_text())
    (work / "stream.bin").unlink()
    return {"config": config.spec, "name": config.name, **profile}


def remote_command(a, clip) -> tuple[list[str], Path]:
    """This run on the build box (nc-remote, from the worktree) after building the worktree's
    encoder there, and the staging directory to remove after it: the clip goes up with
    --clip, its entry with --data under DIR/box, and DIR comes back."""
    out = Path(a.out).resolve()
    stage = out / "box"
    stage.mkdir(parents=True, exist_ok=True)
    entry = stage / "clip.json"
    entry.write_text(json.dumps(clip.to_json()) + "\n")
    inner = ["python3", "tools/dev/heap_census.py", "run", "--bin", BOX_BINARY,
             "--clip", frame_cost.box_path(entry), "--frames", str(a.frames),
             "--out", frame_cost.box_path(out)]
    for config in a.config:
        inner += ["--config", config.spec]
    for flag, value in (("--rung", a.rung), ("--kbps", a.kbps)):
        if value is not None:
            inner += [flag, str(value)]
    command = [str(frame_cost.NC_REMOTE), "run", "--expect-minutes", str(a.expect_minutes),
               "--clip", str(clip.yuv), "--data", frame_cost.box_path(stage),
               "--fetch", frame_cost.box_path(out)]
    script = f"{BOX_BUILD} && " + " ".join(inner)
    return [*command, "--", script], stage


def run(a) -> None:
    clip = frame_cost.find_clip(a.clip)
    if a.remote:
        if a.expect_minutes is None:
            raise SystemExit("--remote needs --expect-minutes (plan before launch)")
        command, stage = remote_command(a, clip)
        try:
            done = subprocess.run(command)
        finally:
            shutil.rmtree(stage, ignore_errors=True)  # the fetched copy of the staging too
        if done.returncode:
            raise SystemExit(done.returncode)
        return  # the box printed the report; `report DIR` prints it again here
    if a.bin is None:
        raise SystemExit("give --bin BINARY, or --remote to build and run on the build box")
    if clip.encoded or clip.start_frame:
        raise SystemExit(f"{clip.name}: needs a raw clip read from its first frame")
    if a.frames > clip.frames:
        raise SystemExit(f"{clip.name} has {clip.frames} frames, not {a.frames}")
    binary = Path(a.bin).expanduser().resolve()
    kbps = frame_cost.planned_kbps(clip, a.rung, a.kbps)
    arms = [frame_cost.Arm("bin", binary, [])]
    frame_cost.refuse([p for p in [frame_cost.cap_problem(clip, kbps),
                                   *frame_cost.input_problems(arms, [clip])] if p])
    out = Path(a.out)
    out.mkdir(parents=True, exist_ok=True)
    from nceval import tempdirs
    with tempdirs.temp_dir("heap-census") as scratch:
        nv12 = (replace(clip, yuv=nv12_copy(clip, a.frames, Path(scratch)))
                if any(config.nv12 for config in a.config) else None)
        with ThreadPoolExecutor(PARALLEL_RUNS) as pool:
            # map re-raises a run's error here (after the others end): never a partial result.
            runs = list(pool.map(
                lambda config: run_config(config, binary, nv12 if config.nv12 else clip,
                                          a.frames, kbps, out), a.config))
    data = {"tool": "tools/dev/heap_census.py", "measured": MEASURE_LABEL, "clip": clip.name,
            "width": clip.width, "height": clip.height, "frames": a.frames, "kbps": kbps,
            "runs": runs}
    (out / RESULT).write_text(json.dumps(data) + "\n")
    print(report(data, DEFAULT_MIN_KB, 3, None))


# --- the report ------------------------------------------------------------------------------

def report(data: dict, min_kb: int, depth: int, only: str | None) -> str:
    """The large allocation sites of each run (or of the run named `only`)."""
    marks = full_resolution_sizes(data["width"], data["height"])
    lines = [f"measured: {data['measured']}",
             f"{data['clip']} {data['width']}x{data['height']}, {data['frames']} frames, "
             f"CBR {data['kbps']} kbps; sites of blocks of at least {min_kb} kB each",
             f"FULL-RES: the block has the size of a plane of a {data['width']}x"
             f"{data['height']} picture (a size match: the stack says what it holds)"]
    for run_data in data["runs"]:
        if only not in (None, run_data["name"], run_data["config"]):
            continue
        sites = run_data["sites"]
        rows = large_sites(run_data, min_kb * 1024, depth)
        lines += ["", f"== {run_data['config']}: peak live heap "
                      f"{sum(site['peak_bytes'] for site in sites):,} B, at exit "
                      f"{sum(site['exit_bytes'] for site in sites):,} B, "
                      f"{len(rows)} sites of large blocks holding "
                      f"{sum(row['max_bytes'] for row in rows):,} B at their most",
                  f"{'max live':>12} {'each':>11} {'live':>4} {'blocks':>7} {'life':>5} "
                  f"{'at exit':>10}  site"]
        for row in rows:
            mark = marks.get(row["each"])
            lines.append(
                f"{row['max_bytes']:>12,} {row['each']:>11,} {row['max_blocks']:>4} "
                f"{row['total_blocks']:>7} {row['life']:>5.0%} {row['exit_bytes']:>10,}  "
                + (f"[FULL-RES {mark}] " if mark else "") + row["site"])
    return "\n".join(lines)


def main(argv: list[str] | None = None) -> None:
    p = argparse.ArgumentParser(prog="heap_census.py", description=__doc__,
                                formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = p.add_subparsers(dest="command", required=True)
    r = sub.add_parser("run", help="dhat each configuration's encode")
    r.add_argument("--config", type=Config.parse, action="append", required=True,
                   help="CODEC@PRESET[:nv12][,name=value...] (repeatable)")
    r.add_argument("--clip", required=True, help="SET:NAME of ~/nanocodec-data/clips/SET.json")
    r.add_argument("--frames", type=int, default=8)
    r.add_argument("--rung", type=int,
                   help=f"720p30 ladder rung (default {frame_cost.DEFAULT_RUNG})")
    r.add_argument("--kbps", type=int, help="explicit rate in place of --rung")
    r.add_argument("--bin", help="the encoder to run here (not with --remote)")
    r.add_argument("--remote", action="store_true",
                   help="build this worktree's encoder on the build box and run there")
    r.add_argument("--expect-minutes", type=float, help="the box run's expected wall")
    r.add_argument("--out", required=True)
    s = sub.add_parser("report", help="print a run's large allocation sites")
    s.add_argument("dir")
    s.add_argument("--min-kb", type=int, default=DEFAULT_MIN_KB)
    s.add_argument("--depth", type=int, default=3, help="stack frames of our code per site")
    s.add_argument("--config", help="only this run (its name or CODEC@PRESET... spec)")
    a = p.parse_args(argv)
    if a.command == "run":
        run(a)
    else:
        data = json.loads((Path(a.dir) / RESULT).read_text())
        print(report(data, a.min_kb, a.depth, a.config))


if __name__ == "__main__":
    main()

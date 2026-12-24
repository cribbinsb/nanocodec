#!/usr/bin/env python3
"""Per-frame and per-layer instruction counts of an encode, and where they go (callgrind).

    python3 tools/dev/frame_cost.py run --codec h264 --preset veryfast --clip quick:crowd_mot17_09 \\
        --frames 30 --arm base=BIN_A --arm cand=BIN_B[,name=value,...] [--param name=value ...] \\
        [--rung 500 | --kbps N] [--cache-sim] [--decode] [--input-format nv12]
        [--remote --expect-minutes M] --out DIR
    python3 tools/dev/frame_cost.py report DIR [--class T1] [--by fn|file|line|call] [--top 40]
        [--match REGEX] [--frames]

THE way to get per-frame, per-layer or per-function instruction counts of our encoder (owner,
2026-12-02: no private measurement scripts). It replaces the agents' N-frame-minus-(N-1)-frame
callgrind runs, their `callgrind_annotate` scrapers and the frame-sync patch.

What it measures (every figure is labelled with it):
  - **Instructions (Ir)** of our encoder's user-space code under callgrind: exact and
    deterministic, machine-independent for one binary; not time, and blind to cache and
    memory stalls (use tools/dev/concurrency_counters.py for those). With `--cache-sim` also
    callgrind's SIMULATED cache misses (its cache model, not the hardware's).
  - **Per frame**: the encoder calls `frame_boundary::frame_done` after each input frame
    (crates/nc-cli/src/frame_boundary.rs) and callgrind dumps there (`--dump-after`), so dump k
    is exactly input frame k's work; frame 0's dump also holds start-up and is reported as the
    key. The frame's type and temporal layer come from the encoder's own `--rate-log`.
  - **Classes**: `key`, `T0`, `T1`, ... (inter frames by temporal layer), `T-between` (a B
    pattern's picture between two anchors, whatever its layer), `held`, `dropped`;
    per class the mean per frame, and with `--skip N` the first N inter frames left out
    (warm-up).
  - **Decode** (`--decode`): our own decoder (`nanocodec decode`) on each arm's stream, under
    callgrind the same way: the CLI marks each shown picture (`frame_done` again), so dump k is
    the decode of the k-th coded frame (frames that coded no access unit, dropped ones, are
    left out), classed as its encode was. The report then adds each class's decode cost and
    the encode/decode ratio.
  - **Decisions and error** (`--labels`): a second, native run of each arm with the
    encoder's own `--label-dump` and `--sse-log` (the stream is the arm's own): per class the
    share of the coded area in each decision, and per frame (`report --frames`) the
    quantizer, bytes, luma mean squared error against the source, and the area coded as a
    skip, left a copy of the reference, and intra. The error is the encoder's reconstruction's, a diagnostic for reading
    a structure (which frames get the bits and what they buy), never a quality score.
  - **Attribution** (`report --by`): exclusive (self) cost per function (`fn`, inlined code
    counted in the function it was inlined into), per source file (`file`, inlined code
    counted in its own file) or per source line (`line`), as a mean per frame of a class;
    or who calls what (`call`: the inclusive cost of each caller's calls of each callee, so
    `--by call --match memset` lists a library routine's callers).

Conditions: the benchmark's CBR command for the rung's family (nceval.fairness.command, the
one definition the benchmark and the dev screens use) at the clip's ladder rate
(nceval.rate_ladder, refused above the 50 % source cap), plus `--param` (both arms) and each
arm's own parameters. Clips come from the clip sets under ~/nanocodec-data/clips (`SET:NAME`,
nceval.clips); a clip the pool stores encoded (or measures from a rotated start frame) is
served to the encoder through a FIFO by nceval.clipframes, one decode shared by both arms
(no YUV file is written).

A diagnostic, never evidence (owner, 2026-12-03): it profiles the one clip it is given, so its
report says "DIAGNOSTIC: hand-picked clips, not evidence" and its result carries
`evidence: false`; a speed change is ranked by the fast loop's instruction counts over its
sample (`nceval.quick --fast-loop`) and adopted on the screen.

A/B: each arm's stream is hashed. The report says whether the arms' streams are IDENTICAL
(the difference is pure CPU) or DIFFER (the arms coded different frames: their per-class
costs compare different work, so read them with the bytes and quality change beside them).

Where: callgrind slows an encode about 40x; anything over about 2 core-minutes goes to the
build box (CLAUDE.md): `--remote` runs this same command there through nc-remote (the clip
goes up with `--clip` and is deleted there; copies of the binaries with `--data`) and fetches
DIR. Each run has its own job directory on the box (named from the worktree and DIR), so
several runs from one worktree may run at once. Run it from the worktree with DIR inside it, best under the git-ignored `remote-out/`.
"""

from __future__ import annotations

import argparse
import contextlib
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
from collections import defaultdict
from collections.abc import Callable, Sequence
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field, replace
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "eval"))
sys.path.insert(0, str(REPO / "tools" / "bench"))
from nceval import fairness, rate_ladder  # noqa: E402
from nceval.devclips import DIAGNOSTIC_BANNER  # noqa: E402
from nceval.framestats import picture_index, picture_references  # noqa: E402
from plan import KEY_INTERVAL  # noqa: E402  (the benchmark's: one key in 150 frames)

#: The dump boundary (crates/nc-cli/src/frame_boundary.rs).
BOUNDARY = "*frame_boundary*frame_done*"
#: The label every report starts with.
MEASURE_LABEL = ("callgrind instructions (Ir, user space, exact; not time, no memory stalls)")
CACHE_LABEL = "callgrind SIMULATED cache misses (its cache model, not the hardware)"
#: The 720p30 rung used when neither --rung nor --kbps is given: the ladder's middle.
DEFAULT_RUNG = rate_ladder.LADDER_720P30_KBPS[len(rate_ladder.LADDER_720P30_KBPS) // 2]
NC_REMOTE = Path.home() / "nanocodec-data" / "bin" / "nc-remote"
CLIP_SETS = Path.home() / "nanocodec-data" / "clips"
RESULT = "frame_cost.json"
#: Above this share of cost without a source position, `--by file|line` says to use a build
#: with debug info (release builds have symbols but no line tables).
UNKNOWN_SOURCE_SHARE = 0.5


# --- callgrind's output format ---------------------------------------------------------------

#: Which name-compression table each specification line uses (callgrind format manual,
#: "Name compression"): files, functions and objects each have one table.
FILE_KEYS = ("fl", "fi", "fe", "cfi", "cfl")
FUNCTION_KEYS = ("fn", "cfn")
OBJECT_KEYS = ("ob", "cob")
SPEC = re.compile(r"^(fl|fi|fe|fn|ob|cfi|cfl|cfn|cob)=(.*)$")
COMPRESSED = re.compile(r"^\((\d+)\)(?: (.*))?$")


@dataclass
class Profile:
    """One callgrind dump: its events, totals, and self cost per (file, line, function)."""
    events: list[str]
    totals: list[int]
    self_cost: dict[tuple[str, int, str], list[int]] = field(default_factory=dict)
    #: Inclusive cost of the calls of each (caller, callee) pair of functions.
    call_cost: dict[tuple[str, str], list[int]] = field(default_factory=dict)

    def by(self, key: str) -> dict[str, list[int]]:
        """Self cost per function (`fn`), source file (`file`) or `file:line` (`line`), or
        the inclusive cost of each caller's calls of each callee (`call`)."""
        if key == "call":
            return {f"{caller} -> {callee}": cost
                    for (caller, callee), cost in self.call_cost.items()}
        out: dict[str, list[int]] = {}
        for (path, line, function), cost in self.self_cost.items():
            name = {"fn": function, "file": path, "line": f"{path}:{line}"}[key]
            acc = out.setdefault(name, [0] * len(self.events))
            for i, value in enumerate(cost):
                acc[i] += value
        return out


def binary_arg(text: str) -> Path:
    """A binary argument resolved at launch: a path, or a commit (built when missing);
    build_cache.binary_arg. Imported here only: the box runs this tool on paths."""
    import build_cache  # beside this file
    return build_cache.binary_arg(text)

def parse_callgrind(text: str) -> Profile:
    """Parse a callgrind output file (positions: line) into self costs.

    Call costs (the line after `calls=`) are inclusive costs of the callee and are not
    self cost (they are kept per caller and callee, `Profile.call_cost`); they still move
    the position for subposition compression. The parsed self
    costs must add up to the file's own `totals:`/`summary:` line, else it raises."""
    names: dict[str, dict[str, str]] = {"file": {}, "fn": {}, "ob": {}}
    events: list[str] = []
    totals: list[int] | None = None
    cost: dict[tuple[str, int, str], list[int]] = {}
    calls: dict[tuple[str, str], list[int]] = {}
    current_file = source = function = callee = "???"
    last_line = 0
    call_cost_next = False
    for raw in text.splitlines():
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        if line.startswith("events:"):
            events = line.split()[1:]
            continue
        if line.startswith("positions:") and line.split()[1:] != ["line"]:
            raise ValueError(f"unsupported positions {line!r} (run without --dump-instr)")
        if line.startswith(("totals:", "summary:")):
            totals = [int(v) for v in line.split()[1:]]
            continue
        spec = SPEC.match(line)
        if spec:
            key, value = spec.groups()
            table = names["file" if key in FILE_KEYS else "fn" if key in FUNCTION_KEYS else "ob"]
            compressed = COMPRESSED.match(value)
            if compressed:
                ident, name = compressed.groups()
                if name is not None:
                    table[ident] = name
                value = table.get(ident, "???")
            if key == "fl":
                current_file = source = value
            elif key in ("fi", "fe"):
                source = value
            elif key == "fn":
                function, source = value, current_file
            elif key == "cfn":
                callee = value
            continue
        if line.startswith("calls="):
            call_cost_next = True
            continue
        if not (line[0].isdigit() or line[0] in "+-*"):
            continue  # other header lines (version, creator, cmd, desc, ...)
        fields = line.split()
        position = fields[0]
        if position == "*":
            number = last_line
        elif position[0] in "+-":
            number = last_line + int(position)
        else:
            number = int(position)
        last_line = number
        values = [int(v) for v in fields[1:]]
        if call_cost_next:
            call_cost_next = False
            acc = calls.setdefault((function, callee), [0] * len(events))
            for i, value in enumerate(values):
                acc[i] += value
            continue
        acc = cost.setdefault((source, number, function), [0] * len(events))
        for i, value in enumerate(values):
            acc[i] += value
    profile = Profile(events, totals or [], cost, calls)
    summed = [sum(c[i] for c in cost.values()) for i in range(len(events))]
    if totals is not None and summed[:len(totals)] != totals[:len(summed)]:
        raise ValueError(f"self costs add up to {summed}, the file says {totals}")
    if totals is None:
        profile.totals = summed
    return profile


# --- the encode ------------------------------------------------------------------------------

@dataclass
class Arm:
    name: str
    binary: Path
    params: list[str]

    @staticmethod
    def parse(spec: str) -> "Arm":
        """`NAME=BINARY[,name=value,...]`."""
        name, _, rest = spec.partition("=")
        binary, *params = rest.split(",")
        if not name or not binary:
            raise argparse.ArgumentTypeError(f"--arm {spec!r}: give NAME=BINARY[,param=value]")
        return Arm(name, binary_arg(binary).resolve(), [p for p in params if p])


@dataclass(frozen=True)
class ClipInfo:
    """What an encode needs of a clip: its stored file (raw I420, or an encoded file the
    pool keeps, decoded on the fly: `encoded`) and the fields of its clip-set entry."""
    name: str
    yuv: Path
    width: int
    height: int
    fps: float
    frames: int
    source_kbps: float
    #: First frame a measurement reads (the pool rotates it, nceval.pool).
    start_frame: int = 0

    @property
    def encoded(self) -> bool:
        """Stored as an encoded file: its frames are served by a decode (nceval.clipframes)."""
        from nceval.clips import RAW_SUFFIX
        return self.yuv.suffix != RAW_SUFFIX

    def as_clip(self):
        """The nceval clip of this entry, for nceval.clipframes (which serves its frames)."""
        from nceval.clips import Clip
        return Clip(self.name, self.yuv, self.width, self.height, self.fps, self.frames,
                    self.source_kbps, content_class="", split="", start_frame=self.start_frame)

    def to_json(self) -> dict:
        """The entry with its file named from the home directory (`~/...`), so the same entry
        serves on the build box, whose home differs."""
        return {**self.__dict__, "yuv": "~/" + str(self.yuv.relative_to(Path.home()))}


def find_clip(spec: str, clip_root: Path | None = None) -> ClipInfo:
    """`SET:NAME` (default set `quick`) from the clip sets under ~/nanocodec-data/clips, or a
    clip entry file (`*.json`, what `--remote` sends to the box); with `clip_root`, its raw
    file is read from there instead (`clip_root/NAME.yuv`: a RAM disk)."""
    if spec.endswith(".json"):
        entry = json.loads(Path(spec).read_text())
        clip = ClipInfo(**{**entry, "yuv": Path(entry["yuv"]).expanduser()})
    else:
        from nceval.clips import load_clipset
        set_name, _, name = spec.rpartition(":")
        path = CLIP_SETS / f"{set_name or 'quick'}.json"
        clips = {c.name: c for c in load_clipset(path, CLIP_SETS.parent).clips}
        if name not in clips:
            raise SystemExit(f"{spec}: no clip {name!r} in {path}")
        c = clips[name]
        clip = ClipInfo(c.name, Path(c.yuv), c.width, c.height, c.fps, c.frames,
                        c.source_kbps, c.start_frame)
    if clip_root is not None:
        clip = replace(clip, yuv=Path(clip_root) / f"{clip.name}.yuv")
    return clip


def planned_kbps(clip, rung: int | None, kbps: int | None) -> int:
    """The clip's rate at a 720p30 ladder rung, or an explicit rate (not yet checked)."""
    return kbps or rate_ladder.scaled_kbps(rung or DEFAULT_RUNG, clip.width, clip.height,
                                           clip.fps)


def cap_problem(clip, rate: int) -> str | None:
    """Why `rate` may not be coded from `clip` (over the 50 % source cap), or None."""
    if rate_ladder.allowed(rate, clip.source_kbps):
        return None
    return (f"{clip.name}: {rate} kbps is above half its source rate "
            f"({clip.source_kbps:.0f} kbps)")


def input_problems(arms: list["Arm"], clips: list) -> list[str]:
    """Every missing input an encode needs, found before any encode starts: the benchmark's
    command record, each arm's binary and each clip's raw file (a repo copy without the
    record otherwise fails every encode)."""
    problems = []
    if not fairness.RECORD.is_file():
        problems.append(f"no benchmark command record {fairness.RECORD} (nceval.fairness)")
    for arm in arms:
        if not (arm.binary.is_file() and os.access(arm.binary, os.X_OK)):
            problems.append(f"arm {arm.name}: {arm.binary} is not an executable file")
    for clip in clips:
        if not Path(clip.yuv).is_file():
            problems.append(f"{clip.name}: no raw file {clip.yuv}")
    return problems


def refuse(problems: list[str]) -> None:
    """Stop before launch, naming every problem at once."""
    if problems:
        raise SystemExit("refused before launch:\n  - " + "\n  - ".join(problems))


def encode_argv(arm: Arm, codec: str, preset: str, clip, frames: int, kbps: int,
                params: list[str], output: Path, rate_log: Path | None = None,
                input_format: str = "i420") -> list[str]:
    """The benchmark's CBR command for `nanocodec-CODEC@PRESET` (nceval.fairness), then the
    shared and the arm's parameters, writing `output` (and `--rate-log` when given), reading
    `input_format` (the benchmark's I420 unless asked)."""
    num, den = rate_ladder.frame_rate(clip.fps)
    argv = fairness.command(f"nanocodec-{codec}@{preset}", "cbr", {
        "BIN": str(arm.binary.parent), "INPUT": str(clip.yuv), "OUTPUT": str(output),
        "W": clip.width, "H": clip.height, "FPS_NUM": num, "FPS_DEN": den, "N": frames,
        "KEYINT": KEY_INTERVAL, "KBPS": kbps, "CFG": ""})
    argv[0] = str(arm.binary)
    for p in [*params, *arm.params]:
        argv += ["--param", p]
    if input_format != "i420":
        argv += ["--input-format", input_format]
    return argv + (["--rate-log", str(rate_log)] if rate_log else [])


#: A feeder's health while an encode reads from it: None while it runs or has ended having
#: written all its frames, else its own error (what the run then fails with).
FeederCheck = Callable[[], "str | None"]


@contextlib.contextmanager
def nv12_frames(encode_input, frames: int, feeders: list[FeederCheck] | None = None):
    """`encode_input` (a function returning one encode's I420 input clip) converted to NV12:
    each call starts an ffmpeg (the pinned clip decoder, a lossless rearrangement of the
    chroma) writing the clip's `frames` frames into a fresh FIFO the encoder reads (no YUV
    file is written). For measuring the encoder's NV12 input path (`--input-format nv12`).
    Each converter's health goes into `feeders` (`supervise` watches it)."""
    from nceval import clipframes, tempdirs
    converters = []
    with tempdirs.temp_dir("frame-cost-nv12") as scratch:
        def reader() -> ClipInfo:
            clip = encode_input()
            fifo = Path(scratch) / f"nv12-{len(converters)}.yuv"
            errors = fifo.with_suffix(".err")
            os.mkfifo(fifo)
            with errors.open("w") as stderr:
                converters.append(subprocess.Popen(
                    [str(clipframes.clip_decoder()), "-nostdin", "-v", "error", "-f",
                     "rawvideo", "-pix_fmt", "yuv420p", "-s", f"{clip.width}x{clip.height}",
                     "-i", str(clip.yuv), "-frames:v", str(frames), "-f", "rawvideo",
                     "-pix_fmt", "nv12", "-y", str(fifo)],
                    stderr=stderr, env=clipframes.decoder_environment()))
            if feeders is not None:
                feeders.append(lambda c=converters[-1]: process_failure(c, "NV12 conversion",
                                                                        errors))
            return replace(clip, yuv=fifo)
        try:
            yield reader
            for index, converter in enumerate(converters):
                # bounded: a converter whose encoder ended without opening its FIFO (or
                # without reading it to the end) would wait there forever, with no watchdog
                # left (external review 2026-12-04)
                try:
                    converter.wait(timeout=FEEDER_END_TIMEOUT_S)
                except subprocess.TimeoutExpired:
                    raise SystemExit(f"NV12 conversion {index} had not ended "
                                     f"{FEEDER_END_TIMEOUT_S} s after its encode ended (the "
                                     "encoder never read its whole input): stopped") from None
                failure = process_failure(converter, "NV12 conversion",
                                          Path(scratch) / f"nv12-{index}.err")
                if failure:
                    raise SystemExit(failure)
        finally:
            # every converter started is stopped and reaped, however this ends: the encode
            # failed (one may be blocked opening its FIFO, never to return), or one
            # converter's failure or timeout ended the collection before the rest were
            # reached (external review 2026-12-04, twice)
            for converter in converters:
                stop(converter)


#: The tail of a feeder's stderr quoted in its error.
STDERR_TAIL = 1500


def process_failure(process: subprocess.Popen, what: str, stderr: Path) -> str | None:
    """A feeder process's error once it has exited non-zero (its own stderr quoted), else
    None (still running, or done)."""
    if process.poll() in (None, 0):
        return None
    try:
        said = stderr.read_text(errors="replace").strip()[-STDERR_TAIL:]
    except OSError:
        said = "(its stderr is gone)"
    return f"{what} failed (exit {process.returncode}): {said or '(no stderr)'}"


#: Seconds an NV12 converter may take to end after its encode ended (it has written every
#: frame the encoder read by then; it only has to close).
FEEDER_END_TIMEOUT_S = 30
#: Seconds a converter has to end on SIGTERM before it is killed: ffmpeg blocked opening a
#: FIFO restarts the open after a handled signal, so only SIGKILL is sure to end it.
STOP_TIMEOUT_S = 5


def stop(process: subprocess.Popen) -> None:
    """`process` ended and reaped: terminated, then killed if it has not ended in time."""
    if process.poll() is not None:
        return
    process.terminate()
    try:
        process.wait(timeout=STOP_TIMEOUT_S)
    except subprocess.TimeoutExpired:
        process.kill()
        process.wait()


@contextlib.contextmanager
def served_frames(clip: ClipInfo, frames: int, feeders: list[FeederCheck] | None = None):
    """The clip with its `yuv` replaced by what the encoder reads: its own file when that
    holds the measured frames from byte 0 (raw, from frame 0), else a fresh FIFO per
    `reader()` fed by nceval.clipframes (one shared ffmpeg decode of a stored clip; no YUV
    file is written; its health goes into `feeders`). Yields a function returning one
    encode's input clip."""
    if not clip.encoded and clip.start_frame == 0:
        yield lambda: clip
        return
    from nceval import clipframes, tempdirs
    with tempdirs.temp_dir("frame-cost") as scratch, \
            clipframes.ClipFrames(clip.as_clip(), frames, Path(scratch)) as served:
        if feeders is not None:
            feeders.append(served.failure)
        yield lambda: replace(clip, yuv=served.reader())


#: Seconds an encode may go without using any CPU before the watchdog stops it. An encode
#: under callgrind computes all the time; one idle this long is blocked on its input
#: (2026-12-04: twice 32 min asleep opening a FIFO nothing would ever write again).
STALL_TIMEOUT_S = 180
#: How often a supervised run is checked for its exit, its feeders' health and its CPU.
WATCH_POLL_S = 1.0


def cpu_ticks(pid: int) -> int | None:
    """User plus system CPU `pid` has used (clock ticks; None once it is gone)."""
    try:
        # the command name may hold spaces and parentheses: fields count from the last ")"
        fields = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
    except OSError:
        return None
    return int(fields[11]) + int(fields[12])  # proc(5) fields 14 utime, 15 stime


def kernel_wait(pid: int) -> str:
    """The kernel function `pid` sleeps in ("" when unknown)."""
    try:
        return Path(f"/proc/{pid}/wchan").read_text().strip()
    except OSError:
        return ""


def stalled_side(wait: str) -> str:
    """Which side of a feeder-to-encoder FIFO a stalled encoder's kernel wait points at."""
    if wait == "wait_for_partner":
        return ("the feeder: the encoder is opening its input FIFO and nothing will write it "
                "(a feeder that ended or never opened it)")
    if "pipe" in wait:
        return "the feeder: the encoder's input is open but no frames arrive"
    return "the encoder itself (not waiting on its input)"


def first_failure(feeders: Sequence[FeederCheck]) -> str | None:
    return next((failure for check in feeders if (failure := check())), None)


def supervise(argv: list[str], what: str, feeders: Sequence[FeederCheck] = (),
              stall_timeout_s: float | None = None) -> tuple[int, str]:
    """Run `argv` to its end, (exit status, stderr): stopped, and the run failed, as soon as
    one of its `feeders` fails (with the feeder's own error, which is also preferred to the
    encoder's when both fail) or it uses no CPU for `stall_timeout_s` (STALL_TIMEOUT_S),
    naming the side that stalled. Never waits forever on a feeder that died."""
    timeout = STALL_TIMEOUT_S if stall_timeout_s is None else stall_timeout_s
    # stderr to a file: a pipe left unread while polling could fill and stall the run itself
    with tempfile.TemporaryFile("w+", errors="replace") as stderr:
        process = subprocess.Popen(argv, stdout=subprocess.DEVNULL, stderr=stderr)
        try:
            watch(process, what, feeders, timeout)
        finally:
            stop(process)
        # whatever the run's own status: a run that "succeeded" on a failed feeder's input
        # (a short or empty FIFO read to its end) is no result (external review 2026-12-04:
        # a successful child won the exit race over a feeder that had already failed)
        failure = first_failure(feeders)
        if failure:
            raise SystemExit(f"{what}: its input feeder failed: {failure}")
        stderr.seek(0)
        return process.returncode, stderr.read()


def watch(process: subprocess.Popen, what: str, feeders: Sequence[FeederCheck],
          timeout: float) -> None:
    """Wait for `process` to end; raise if a feeder fails or the process stops progressing."""
    used, progressed = cpu_ticks(process.pid), time.monotonic()
    while True:
        try:
            process.wait(timeout=WATCH_POLL_S)
            return
        except subprocess.TimeoutExpired:
            pass
        failure = first_failure(feeders)
        if failure:
            raise SystemExit(f"{what}: its input feeder failed: {failure}")
        now = cpu_ticks(process.pid)
        if now != used:
            used, progressed = now, time.monotonic()
        elif time.monotonic() - progressed > timeout:
            wait = kernel_wait(process.pid)
            raise SystemExit(f"{what}: no CPU used for {timeout:.0f} s (asleep in "
                             f"{wait or 'an unknown kernel wait'}); stalled: "
                             f"{stalled_side(wait)}; encoder and feeders stopped")


def callgrind_dumps(argv: list[str], work: Path, name: str, cache_sim: bool,
                    feeders: Sequence[FeederCheck] = ()) -> list[Path]:
    """Run `argv` under callgrind with a dump after every frame boundary, supervised with
    its input's `feeders`; the dumps in order (`work/name.N`; the final one, after the last
    boundary, holds the tail)."""
    tool = ["valgrind", "--tool=callgrind", f"--dump-after={BOUNDARY}", "--dump-instr=no",
            f"--callgrind-out-file={work}/{name}"]
    if cache_sim:
        tool.append("--cache-sim=yes")
    status, stderr = supervise([*tool, *argv], f"{work.name}: callgrind run", feeders)
    if status:
        raise SystemExit(f"{work.name}: callgrind run failed:\n{stderr[-STDERR_TAIL:]}")
    return sorted(work.glob(f"{name}.*"), key=lambda p: int(p.suffix[1:]))


def per_frame(arm: Arm, rows: list[dict], dumps: list[Path], what: str) -> dict:
    """The summary of one dump per row (refusing a binary without the frame boundary)."""
    if len(dumps) < len(rows):
        raise SystemExit(f"{arm.name}: {len(dumps)} per-frame {what} dumps for {len(rows)} "
                         "frames: the binary predates the frame boundary (frame_boundary.rs); "
                         "use a build of a commit after it")
    return summarise(arm, rows, [parse_callgrind(p.read_text()) for p in dumps[:len(rows)]])


def decoded_rows(rows: list[dict]) -> list[dict]:
    """The encode's frames in the order the decoder shows them: those that coded an access
    unit (a dropped frame codes none; a held frame is coded, as a repeat)."""
    return [row for row in rows if int(row["bytes"]) > 0]


def decode_argv(binary: Path, codec: str, stream: Path) -> list[str]:
    """Our decoder on `stream`, the shown pictures written nowhere."""
    return [str(binary), "decode", "--codec", codec, "--input", str(stream),
            "--output", "/dev/null"]


#: `--labels`: the analysis search path of a leaf's superblock (labels.rs `LeafLabel::search`,
#: `nc_analysis::motion::SbSearch` as u8).
SEARCH_NAMES = ("static", "one-position", "window-at-zero", "hierarchical")
#: labels.rs `MODE_INTRA` and `MODE_STATIC_SKIP`.
MODE_INTRA, MODE_STATIC_SKIP = 0, 4


def label_shares(leaves: dict, rows: list[dict]) -> dict[str, dict[str, float]]:
    """Per frame class of `rows` (frame 0 left out), the share of the coded leaf area in each
    decision the label dump's leaf table records: offered to the static skip (pre-analysis
    marks every cell static), coded by the static skip, left an exact copy of the reference,
    coded with no residual, intra, and each analysis search path."""
    area: dict[str, float] = defaultdict(float)
    sums: dict[str, dict[str, float]] = defaultdict(lambda: defaultdict(float))
    columns = zip(leaves["frame"], leaves["log2"], leaves["mode"], leaves["skip"],
                  leaves["static_block"], leaves["search"], leaves["copied"])
    for frame, log2, mode, skip, static, search, copied in columns:
        frame = int(frame)
        if frame == 0 or frame >= len(rows):
            continue
        cls, size = frame_class(rows[frame]), float(1 << (int(log2[0]) + int(log2[1])))
        area[cls] += size
        marks = {"static-offered": static, "static-skip": mode == MODE_STATIC_SKIP,
                 "copied": copied, "no-residual": skip, "intra": mode == MODE_INTRA,
                 f"leaf {1 << int(log2[0])}x{1 << int(log2[1])}": True}
        if int(search) < len(SEARCH_NAMES):
            marks["search " + SEARCH_NAMES[int(search)]] = True
        for name, on in marks.items():
            if on:
                sums[cls][name] += size
    return {cls: {name: total / area[cls] for name, total in sorted(sums[cls].items())}
            for cls in area}


def frame_shares(leaves: dict, frames: int) -> list[dict[str, float]]:
    """Per frame, the share of its coded leaf area coded as a skip (the backend's skip CU
    or the engine's static skip; H.264 reports only the latter: its `P_Skip` macroblocks
    outside static skips are not marked in the label dump), left an exact copy of the
    reference, and intra."""
    area = [0.0] * frames
    sums = [{"no-residual": 0.0, "copied": 0.0, "intra": 0.0} for _ in range(frames)]
    for frame, log2, mode, skip, copied in zip(leaves["frame"], leaves["log2"],
                                               leaves["mode"], leaves["skip"],
                                               leaves["copied"]):
        frame = int(frame)
        if frame >= frames:
            continue
        size = float(1 << (int(log2[0]) + int(log2[1])))
        area[frame] += size
        sums[frame]["no-residual"] += size * (bool(skip) or mode == MODE_STATIC_SKIP)
        sums[frame]["copied"] += size * bool(copied)
        sums[frame]["intra"] += size * (mode == MODE_INTRA)
    return [{name: total / area[f] if area[f] else 0.0 for name, total in sums[f].items()}
            for f in range(frames)]


def luma_mse(sse_log: Path, rows: list[dict]) -> dict[int, float]:
    """{frame: luma mean squared error} of the pictures `--sse-log` logged (a dropped frame
    shows the picture before it), over the coded size the rate log gives each frame."""
    import csv
    with sse_log.open(newline="") as log:
        return {int(r["frame"]): int(r["sse_y"]) / (int(rows[int(r["frame"])]["width"])
                                                    * int(rows[int(r["frame"])]["height"]))
                for r in csv.DictReader(log) if int(r["frame"]) < len(rows)}


def arm_labels(argv: list[str], reference: Path, work: Path, rows: list[dict],
               feeders: Sequence[FeederCheck] = ()) -> dict:
    """`--labels`: `argv` (the arm's encode, with an input of its own: a served clip's FIFO
    feeds one encode) run natively with `--label-dump` (the labelled stream is the preset's
    own, labels.rs) and `--sse-log` against `reference` (the source again, a reader of its
    own): the leaf table summarised per class and per frame, and each frame's luma error."""
    import numpy as np
    shard, sse = work / "labels", work / "sse.csv"
    status, stderr = supervise([*argv, "--label-dump", str(shard), "--sse-log", str(sse),
                                "--sse-reference", str(reference)],
                               f"{work.name}: label dump", feeders)
    if status:
        raise SystemExit(f"{work.name}: label dump failed:\n{stderr[-STDERR_TAIL:]}")
    names = ("frame", "log2", "mode", "skip", "static_block", "search", "copied")
    leaves = {name: np.load(shard / "leaf" / f"{name}.npy") for name in names}
    shutil.rmtree(shard)
    (work / "labels.bin").unlink(missing_ok=True)
    mse = luma_mse(sse, rows)
    sse.unlink()
    per_frame = [{**shares, "luma_mse": mse.get(index)}
                 for index, shares in enumerate(frame_shares(leaves, len(rows)))]
    return {"classes": label_shares(leaves, rows), "frames": per_frame}


def run_arm(arm: Arm, argv: list[str], out: Path, cache_sim: bool, frames: int,
            decode: str | None = None,
            labels_argv: tuple[list[str], Path] | None = None,
            feeders: Sequence[FeederCheck] = ()) -> dict:
    """Run one arm under callgrind, cutting a dump after every frame; summarise it, and with
    `decode` (the codec) our decoder's cost on its stream the same way; with `labels_argv`
    (the same encode reading its own input, and the source again for its error) its
    decisions and luma error (`arm_labels`); each encode is supervised with its input's
    `feeders` (`supervise`). An arm that logged other than `frames` frames is an
    error, never a partial result."""
    work = out / arm.name
    work.mkdir(parents=True, exist_ok=True)
    dumps = callgrind_dumps(argv, work, "cg.out", cache_sim, feeders)
    rows = read_rate_log(work / "rate.csv")
    if len(rows) != frames:
        raise SystemExit(f"{arm.name}: the encoder logged {len(rows)} frames, not {frames}")
    stream = Path(argv[argv.index("--output") + 1])
    result = per_frame(arm, rows, dumps, "encode")
    if decode:
        shown = decoded_rows(rows)
        decode_dumps = callgrind_dumps(decode_argv(arm.binary, decode, stream), work,
                                       "dec.out", cache_sim)
        result["decode"] = per_frame(arm, shown, decode_dumps, "decode")
        dumps += decode_dumps
    if labels_argv:
        result["labels"] = arm_labels(*labels_argv, work, rows, feeders)
    result["stream_sha256"] = hashlib.sha256(stream.read_bytes()).hexdigest()
    result["stream_bytes"] = stream.stat().st_size
    result["argv"] = argv
    for path in [*dumps, stream, work / "cg.out", work / "dec.out"]:
        path.unlink(missing_ok=True)
    return result


def read_rate_log(path: Path) -> list[dict]:
    import csv
    with path.open(newline="") as log:
        rows = list(csv.DictReader(log))
    if rows and "temporal_layer" not in rows[0]:
        raise SystemExit(f"{path}: no temporal_layer column: the binary predates it")
    return rows


def frame_class(row: dict) -> str:
    kind = row["type"]
    if kind in ("Held", "Dropped"):
        return kind.lower()
    if kind == "Key":
        return "key"
    return "T-between" if reads_ahead(row) else f"T{row['temporal_layer']}"


def reads_ahead(row: dict) -> bool:
    """Whether the picture predicts from one shown after it (`picture_ids`: "17<16&18"), the
    disposable picture between two anchors of a stream with a frame of delay."""
    if not row.get("picture_ids"):
        return False
    return any(r > picture_index(row) for r in picture_references(row))


def summarise(arm: Arm, rows: list[dict], profiles: list[Profile]) -> dict:
    """Per frame: class and event totals; per class: summed self cost by function, file and
    line (`report` divides by the frames it keeps)."""
    events = profiles[0].events
    frames, by_class = [], {}
    for index, (row, profile) in enumerate(zip(rows, profiles)):
        cls = frame_class(row)
        frames.append({"index": index, "class": cls, "bytes": int(row["bytes"]),
                       "qp": int(row.get("qp") or 0),
                       "totals": dict(zip(events, profile.totals))})
        if index == 0:
            continue  # start-up is in frame 0's dump: its totals only, no attribution
        acc = by_class.setdefault(cls, {"fn": {}, "file": {}, "line": {}, "call": {}})
        for key in acc:
            for name, cost in profile.by(key).items():
                slot = acc[key].setdefault(name, [0] * len(events))
                for i, value in enumerate(cost):
                    slot[i] += value
    attributed = {cls: {"frames": [f["index"] for f in frames[1:] if f["class"] == cls], **acc}
                  for cls, acc in by_class.items()}
    return {"arm": arm.name, "binary": str(arm.binary), "params": arm.params,
            "events": events, "frames": frames, "attribution": attributed}


# --- the report ------------------------------------------------------------------------------

def class_means(result: dict, skip: int) -> dict[str, dict[str, float]]:
    """{class: {"frames": n, event: mean per frame}}, inter frames before `skip` left out."""
    groups: dict[str, list[dict]] = defaultdict(list)
    for f in result["frames"]:
        if f["class"].startswith("T") and f["index"] < skip:
            continue
        groups[f["class"]].append(f["totals"])
    return {cls: {"frames": len(ts), **{e: sum(t[e] for t in ts) / len(ts)
                                        for e in result["events"]}}
            for cls, ts in groups.items()}


def attribution(result: dict, cls: str, by: str) -> dict[str, float]:
    """Mean Ir per frame of `cls` per name (frame 0 never counted: it holds start-up)."""
    entry = result["attribution"].get(cls)
    if not entry or not entry["frames"]:
        return {}
    n = len(entry["frames"])
    return {name: cost[0] / n for name, cost in entry[by].items()}


def report(data: dict, cls: str | None, by: str, top: int, match: str | None,
           skip: int, frames: bool = False) -> str:
    arms = data["arms"]
    lines = [f"measured: {MEASURE_LABEL}" + (f"; {CACHE_LABEL}" if data["cache_sim"] else ""),
             f"{DIAGNOSTIC_BANNER} (one named clip: where the work goes, not a ranking)",
             f"encode: {data['codec']}@{data['preset']} {data['clip']} {data['frames']} frames "
             f"at {data['kbps']} kbps, the benchmark's CBR command (nceval.fairness)"
             + (f" + {' '.join(data['params'])}" if data["params"] else "")]
    if len(arms) > 1:
        lines.append(identity_line(arms, data["frames"]))
    means = {a["arm"]: class_means(a, skip) for a in arms}
    base = arms[0]["arm"]
    lines.append(f"\nper frame, mean Ir (frame 0 = key + start-up; inter frames before {skip} "
                 "left out):")
    classes = sorted({c for m in means.values() for c in m}, key=class_order)
    for c in classes:
        for a in arms:
            m = means[a["arm"]].get(c)
            if not m:
                continue
            delta = ""
            ref = means[base].get(c)
            if a["arm"] != base and ref:
                delta = f"  {100 * (m['Ir'] / ref['Ir'] - 1):+.2f} % vs {base}"
            extra = " ".join(f"{e}={m[e]:,.0f}" for e in a["events"][1:])
            lines.append(f"  {c:7s} {a['arm']:10s} n={m['frames']:3d}  Ir {m['Ir']:15,.0f}"
                         f"{delta}" + (f"  [{extra}]" if extra else ""))
    lines += decode_lines(arms, classes, skip)
    lines += label_lines(arms, classes)
    lines += class_frame_lines(arms, classes, skip)
    if frames:
        lines += frame_lines(arms)
    total = {a["arm"]: sum(f["totals"]["Ir"] for f in a["frames"]) for a in arms}
    for a in arms:
        lines.append(f"  whole    {a['arm']:10s} Ir {total[a['arm']]:15,} bytes "
                     f"{a['stream_bytes']:,}")
    cls = cls or next((c for c in classes if c.startswith("T")), None)
    if cls is None:
        return "\n".join(lines)
    pattern = re.compile(match) if match else None
    tables = {a["arm"]: attribution(a, cls, by) for a in arms}
    unknown = sum(v for n, v in tables[base].items() if n.startswith("???"))
    if by != "fn" and unknown > UNKNOWN_SOURCE_SHARE * max(sum(tables[base].values()), 1):
        lines.append("\nnote: most cost has no source line: the binary has no debug info; "
                     "build `--profile profiling` for --by file or line")
    names = {n for t in tables.values() for n in t if not pattern or pattern.search(n)}
    what = "inclusive Ir per frame of each caller's calls" if by == "call" else \
        f"self Ir per frame by {by}"
    lines.append(f"\n{cls} frames: {what}"
                 + (f" matching {match!r}" if match else ""))
    if len(arms) == 1:
        rows = sorted(names, key=lambda n: -tables[base][n])[:top]
        lines += [f"  {tables[base][n]:14,.0f}  {n[:150]}" for n in rows]
    else:
        other = arms[1]["arm"]
        diff = {n: tables[other].get(n, 0.0) - tables[base].get(n, 0.0) for n in names}
        lines.append(f"  {other + ' - ' + base:>14s} {base:>14s} {other:>14s}")
        for n in sorted(names, key=lambda n: -abs(diff[n]))[:top]:
            lines.append(f"  {diff[n]:+14,.0f} {tables[base].get(n, 0):14,.0f} "
                         f"{tables[other].get(n, 0):14,.0f}  {n[:130]}")
    return "\n".join(lines)


def identity_line(arms: list[dict], frames: int) -> str:
    """The stream verdict: IDENTICAL only when every arm has a stream and all its frames."""
    missing = [a["arm"] for a in arms
               if not a.get("stream_sha256") or len(a.get("frames", [])) != frames]
    if missing:
        return f"streams: NO VERDICT (no complete result for {missing})"
    if len({a["stream_sha256"] for a in arms}) == 1:
        return "streams: IDENTICAL (the difference is pure CPU)"
    return ("streams: DIFFER (different frames coded: read costs with the bytes and quality "
            "change)")


def decode_lines(arms: list[dict], classes: list[str], skip: int) -> list[str]:
    """Per class and arm, our decoder's mean Ir per frame and the encode/decode ratio
    (arms run with `--decode`; none without)."""
    decoded = [a for a in arms if "decode" in a]
    if not decoded:
        return []
    lines = ["\nour decoder on the same streams, mean Ir per frame (frame 0 = key + start-up):"]
    for c in classes:
        for a in decoded:
            enc = class_means(a, skip).get(c)
            dec = class_means(a["decode"], skip).get(c)
            if not enc or not dec:
                continue
            lines.append(f"  {c:7s} {a['arm']:10s} n={dec['frames']:3d}  Ir {dec['Ir']:15,.0f}"
                         f"  encode/decode {enc['Ir'] / dec['Ir']:.2f}x")
    return lines


def label_lines(arms: list[dict], classes: list[str]) -> list[str]:
    """Per class, each arm's decision shares of the coded leaf area (arms run with
    `--labels`; none without)."""
    labelled = [a for a in arms if "labels" in a]
    if not labelled:
        return []
    lines = ["\ndecisions, share of the coded leaf area (label dump; frame 0 left out):"]
    for c in classes:
        names = sorted({n for a in labelled for n in a["labels"]["classes"].get(c, {})})
        if not names:
            continue
        lines.append(f"  {c:7s} {'':24s}" + "".join(f"{a['arm']:>10s}" for a in labelled))
        for name in names:
            lines.append(f"  {'':7s} {name:24s}" + "".join(
                f"{100 * a['labels']['classes'].get(c, {}).get(name, 0.0):9.1f}%"
                for a in labelled))
    return lines


def class_frame_lines(arms: list[dict], classes: list[str], skip: int) -> list[str]:
    """Per class and arm, the means of what `frame_lines` lists per frame (inter frames
    before `skip` left out), the class's share of the stream's bytes, and the mean luma
    error as PSNR."""
    import math
    labelled = [a for a in arms if "labels" in a]
    if not labelled:
        return []
    lines = ["\nper class, mean per frame (qp: the codec's own units; mse: luma, the encoder's "
             "reconstruction against the source, a diagnostic; shares of the coded area):",
             f"  {'':7s} {'':10s} {'n':>3s} {'qp':>5s} {'bytes':>8s} {'of stream':>9s} "
             f"{'mse':>7s} {'psnr-y':>6s} {'skip':>5s} {'copy':>5s} {'intra':>5s}"]
    for c in classes:
        for a in labelled:
            rows = [(f, a["labels"]["frames"][f["index"]]) for f in a["frames"]
                    if f["class"] == c and not (c.startswith("T") and f["index"] < skip)]
            rows = [(f, e) for f, e in rows if e["luma_mse"] is not None]
            if not rows:
                continue
            n = len(rows)
            mean = lambda values: sum(values) / n  # noqa: E731
            mse = mean([e["luma_mse"] for _, e in rows])
            total = sum(f["bytes"] for f in a["frames"])
            lines.append(
                f"  {c:7s} {a['arm'][:10]:10s} {n:3d} {mean([f.get('qp', 0) for f, _ in rows]):5.1f}"
                f" {mean([f['bytes'] for f, _ in rows]):8.0f}"
                f" {100 * sum(f['bytes'] for f, _ in rows) / max(total, 1):8.1f}%"
                f" {mse:7.2f} {10 * math.log10(255 * 255 / mse) if mse else 99:6.2f}"
                f" {100 * mean([e['no-residual'] for _, e in rows]):4.0f}%"
                f" {100 * mean([e.get('copied', 0.0) for _, e in rows]):4.0f}%"
                f" {100 * mean([e['intra'] for _, e in rows]):4.0f}%")
    return lines


def frame_lines(arms: list[dict]) -> list[str]:
    """`report --frames`: per frame its class and, per arm, quantizer, bytes and (arms run
    with `--labels`) luma mean squared error and the area coded as a skip, left a copy of
    the reference, and intra (`frame_shares`)."""
    lines = ["\nper frame (qp: the codec's own quantizer units; mse: luma, the encoder's "
             "reconstruction against the source, a diagnostic; skip / copy / intra: share of "
             "the coded area coded as a skip CU or static skip (H.264: static skips only) / "
             "left an exact copy of the reference / intra):",
             f"  {'frame':>5s} " + " | ".join(
                 f"{a['arm'][:10]:<10s} {'qp':>3s} {'bytes':>7s} {'mse':>7s} {'skip':>5s} "
                 f"{'copy':>5s} {'intra':>5s}" for a in arms)]
    for index in range(len(arms[0]["frames"])):
        cells = []
        for a in arms:
            f = a["frames"][index]
            extra = a["labels"]["frames"][index] if "labels" in a else None
            mse = extra and extra["luma_mse"]
            cells.append(f"{f['class']:<10s} {f.get('qp', 0):3d} {f['bytes']:7d} "
                         + (f"{mse:7.2f}" if mse is not None else f"{'-':>7s}")
                         + (f" {100 * extra['no-residual']:4.0f}% "
                            f"{100 * extra.get('copied', 0.0):4.0f}% "
                            f"{100 * extra['intra']:4.0f}%"
                            if extra else f" {'-':>5s} {'-':>5s} {'-':>5s}"))
        lines.append(f"  {index:5d} " + " | ".join(cells))
    return lines


def class_order(cls: str) -> tuple[int, str]:
    return (0 if cls == "key" else 1 if cls.startswith("T") else 2, cls)


# --- the command line ------------------------------------------------------------------------

def box_path(path: Path) -> str:
    """A worktree path as the build box's job sees it (its tree mirrors the worktree)."""
    path = path.resolve()
    if not path.is_relative_to(Path.cwd()):
        raise SystemExit(f"--remote: {path} must be inside the worktree (run from it)")
    return str(path.relative_to(Path.cwd()))


def remote_job_name(out: Path) -> str:
    """The box job directory of the run writing `out`: the worktree's name and the run's
    output directory, so runs from one worktree in parallel each sync their own copy (one
    shared job directory had their syncs collide: rsync exit 23). nc-remote removes the
    directory from the box once the worktree is gone."""
    relative = box_path(out)
    tag = re.sub(r"[^A-Za-z0-9_.-]+", "-", relative).strip("-")[-40:]
    digest = hashlib.sha256(relative.encode()).hexdigest()[:8]
    return f"{Path.cwd().name}-fc-{tag}-{digest}"


def remote_command(a, clip: ClipInfo) -> tuple[list[str], Path]:
    """This run on the build box (nc-remote, from the worktree), and the staging directory
    to remove after it: the clip goes up with --clip (deleted there when the box stops); the
    clip's entry and a copy of each binary go up with --data under DIR/box (the box's target
    directory is its own, and DIR may be git-ignored, e.g. remote-out/); DIR comes back."""
    out = Path(a.out).resolve()
    stage = out / "box"
    stage.mkdir(parents=True, exist_ok=True)
    entry = stage / "clip.json"
    entry.write_text(json.dumps(clip.to_json()) + "\n")
    inner = ["python3", "tools/dev/frame_cost.py", "run", "--codec", a.codec,
             "--preset", a.preset, "--clip", box_path(entry), "--frames", str(a.frames),
             "--skip", str(a.skip), "--out", box_path(out)]
    for arm in a.arm:
        staged = stage / arm.name / "nanocodec"
        staged.parent.mkdir(exist_ok=True)
        shutil.copy2(arm.binary, staged)
        inner += ["--arm", ",".join([f"{arm.name}={box_path(staged)}", *arm.params])]
    for param in a.param:
        inner += ["--param", param]
    for flag, value in (("--rung", a.rung), ("--kbps", a.kbps)):
        if value is not None:
            inner += [flag, str(value)]
    if a.cache_sim:
        inner.append("--cache-sim")
    if a.decode:
        inner.append("--decode")
    if a.labels:
        inner.append("--labels")
    if a.input_format != "i420":
        inner += ["--input-format", a.input_format]
    command = [str(NC_REMOTE), "run", "--expect-minutes", str(a.expect_minutes),
               "--name", remote_job_name(out), "--clip", str(clip.yuv),
               "--data", box_path(stage), "--fetch", box_path(out)]
    return [*command, "--", *inner], stage


def run(a) -> None:
    clip = find_clip(a.clip)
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
    if a.frames > clip.frames:
        raise SystemExit(f"{clip.name} has {clip.frames} frames, not {a.frames}")
    kbps = planned_kbps(clip, a.rung, a.kbps)
    refuse([p for p in [cap_problem(clip, kbps), *input_problems(a.arm, [clip])] if p])
    out = Path(a.out)
    out.mkdir(parents=True, exist_ok=True)
    if a.input_format != "i420" and a.labels:
        raise SystemExit("--labels reads the source as I420: not with --input-format")
    feeders: list[FeederCheck] = []  # every arm's input feeders: one failing fails the run
    with contextlib.ExitStack() as stack:
        encode_input = stack.enter_context(served_frames(clip, a.frames, feeders))
        if a.input_format == "nv12":
            encode_input = stack.enter_context(nv12_frames(encode_input, a.frames, feeders))
        jobs = []
        for arm in a.arm:
            (out / arm.name).mkdir(parents=True, exist_ok=True)
            argv_arm = encode_argv(arm, a.codec, a.preset, encode_input(), a.frames, kbps,
                                   a.param, out / arm.name / "stream.bin",
                                   out / arm.name / "rate.csv", a.input_format)
            labels_argv = (encode_argv(arm, a.codec, a.preset, encode_input(), a.frames, kbps,
                                       a.param, out / arm.name / "labels.bin"),
                           encode_input().yuv) if a.labels else None
            jobs.append((arm, argv_arm, labels_argv))
        with ThreadPoolExecutor(len(jobs)) as pool:
            # map re-raises an arm's error here (after the other arm ends): never a partial run.
            decode = a.codec if a.decode else None
            results = list(pool.map(
                lambda j: run_arm(j[0], j[1], out, a.cache_sim, a.frames, decode, j[2],
                                  feeders), jobs))
    data = {"tool": "tools/dev/frame_cost.py", "measured": MEASURE_LABEL, "evidence": False,
            "codec": a.codec, "preset": a.preset, "clip": clip.name, "frames": a.frames,
            "kbps": kbps, "params": a.param, "input_format": a.input_format,
            "cache_sim": a.cache_sim, "arms": results}
    (out / RESULT).write_text(json.dumps(data) + "\n")
    print(report(data, None, "fn", 25, None, a.skip))


def main(argv: list[str] | None = None) -> None:
    p = argparse.ArgumentParser(prog="frame_cost.py", description=__doc__,
                                formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = p.add_subparsers(dest="command", required=True)
    r = sub.add_parser("run", help="callgrind each arm, one dump per frame")
    r.add_argument("--codec", required=True)
    r.add_argument("--preset", required=True)
    r.add_argument("--clip", required=True, help="SET:NAME of ~/nanocodec-data/clips/SET.json")
    r.add_argument("--frames", type=int, default=30)
    r.add_argument("--arm", type=Arm.parse, action="append", required=True,
                   help="NAME=BINARY[,name=value,...]; the first is the base; at most two")
    r.add_argument("--param", action="append", default=[], help="name=value for every arm")
    r.add_argument("--rung", type=int, help=f"720p30 ladder rung (default {DEFAULT_RUNG})")
    r.add_argument("--kbps", type=int, help="explicit rate in place of --rung")
    r.add_argument("--cache-sim", action="store_true", help="add callgrind's simulated cache")
    r.add_argument("--input-format", choices=("i420", "nv12"), default="i420",
                   help="the encoder's input layout (nv12: the clip converted on the fly)")
    r.add_argument("--decode", action="store_true",
                   help="also our decoder's per-frame cost on each arm's stream")
    r.add_argument("--labels", action="store_true",
                   help="also each arm's decision shares from a label dump (static offers, "
                        "static skips, copies, analysis search paths)")
    r.add_argument("--skip", type=int, default=0, help="leave out inter frames before this")
    r.add_argument("--remote", action="store_true", help="run on the build box (nc-remote)")
    r.add_argument("--expect-minutes", type=float, help="the box run's expected wall")
    r.add_argument("--out", required=True)
    s = sub.add_parser("report", help="the per-class table and attribution of a run")
    s.add_argument("dir")
    s.add_argument("--class", dest="cls", help="frame class to attribute (default: T0)")
    s.add_argument("--by", choices=("fn", "file", "line", "call"), default="fn")
    s.add_argument("--top", type=int, default=40)
    s.add_argument("--match", help="only names matching this regex")
    s.add_argument("--skip", type=int, default=0, help="leave out inter frames before this")
    s.add_argument("--frames", action="store_true",
                   help="list every frame: class, quantizer, bytes; with a --labels run its "
                        "luma error and no-residual and intra shares")
    a = p.parse_args(argv)
    if a.command == "run":
        if len(a.arm) > 2:
            p.error("at most two arms (base and candidate)")
        if len({arm.name for arm in a.arm}) != len(a.arm):
            p.error("arm names must differ")
        run(a)
    else:
        data = json.loads((Path(a.dir) / RESULT).read_text())
        print(report(data, a.cls, a.by, a.top, a.match, a.skip, a.frames))


if __name__ == "__main__":
    main()

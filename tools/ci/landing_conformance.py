#!/usr/bin/env python3
"""Landing conformance check: our streams decode bit-exactly everywhere.

Correctness and evaluation are separate tasks (CLAUDE.md "Testing").
Evaluation (screens, boards, sweeps, charts, tune) only encodes and scores
the encoder's reconstruction; this check is where conformance is proved, on
every change that can alter a stream (tools/dev/land.sh runs it when the
candidate reaches nc-cli, i.e. any encoder, codec, DSP or embedded-preset
change) and on demand:

    tools/ci/landing_conformance.py [--codecs h264,av1] [--workers 8]

For every shipped preset of every codec (`default` plus the codec's
presets/<codec>-*.toml) it encodes a few short streams of real content that
exercise the risky tools, then requires each to decode bit-exactly, frame
by frame, against the encoder's reconstruction of the pictures shown, with
both standard decoders and our own (nceval.conformance.gate_stream):

    H.264 JM + ffmpeg    HEVC HM + ffmpeg    VVC VVdeC + ffmpeg
    AV1 aomdec + dav1d (ffmpeg)    VP9 vpxdec + ffmpeg    AV2 avmdec + dav2d

    main     CBR at a comfortable rate, one key: the preset's coding tools
    starved  CBR far below the content's rate with a key every KEY_PERIOD
             frames (keys under a starved budget) over a source that
             freezes for FREEZE_FRAMES frames (frame holds)
    layers   three temporal layers in CBR, keys interrupting the mini-GOPs
    refresh  intra refresh instead of periodic keys, in CBR (not VP9/AV2)
    large    `main` on a few 720-line frames (largest blocks, long vectors)

No picture width is a multiple of 8 (cropping in every codec). A stream
whose bytes already passed both standard decoders (the verified-stream
cache, nceval.gatepolicy) is only decoded by ours, so an unchanged encoder
costs little. Each run codes into its own directory under the work
directory, deleted when every stream passes; a failure keeps it and prints
the command that reproduces each failing stream. The encoder binary comes
from NC_NANOCODEC_BIN (default target/release).
"""

from __future__ import annotations

import argparse
import csv
import shutil
import sys
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from pathlib import Path

import numpy as np

REPO_ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO_ROOT / "eval"))

from nceval.codecs import Codec  # noqa: E402
from nceval.config import Paths, find_tool, load_paths  # noqa: E402
from nceval.framepipe import ProcessFailed  # noqa: E402
from nceval.framestats import UNCODED_FRAME_TYPES  # noqa: E402
from nceval.metrics import StreamSpec  # noqa: E402
from nceval.point import run_point  # noqa: E402
from nceval.yuv import YuvFormat  # noqa: E402

CODECS = (Codec.H264, Codec.HEVC, Codec.VVC, Codec.AV1, Codec.VP9, Codec.AV2)
PRESETS_DIR = REPO_ROOT / "presets"
MAX_WORKERS = 8
DEFAULT_WORKERS = 4
FPS = 30
SOURCE_STEP = 2  # every second source frame: more motion per coded frame


@dataclass(frozen=True)
class Shape:
    """A crop of a crowd scene (real motion and texture), frozen on one frame
    from `freeze_start` for `freeze_frames` frames: nothing changes there, so
    the encoder holds frames."""
    width: int
    height: int
    frames: int
    source: str
    source_size: tuple[int, int]
    origin: tuple[int, int]
    freeze_start: int = 0
    freeze_frames: int = 0

    @property
    def fmt(self) -> YuvFormat:
        return YuvFormat(self.width, self.height)


# Not a multiple of 8 in either dimension.
SMALL = Shape(330, 186, 30, "clips/main/crowd_mot17_09.yuv", (1280, 720), (400, 260), 12, 8)
# 720 lines of a 1884-wide clip, 1282 wide.
LARGE = Shape(1282, 720, 6, "clips/main/crowd_mot20_06.yuv", (1884, 720), (300, 0))
KEY_PERIOD = 8  # starved case: three keys inside the freeze-and-motion clip
LAYER_KEY_PERIOD = 10  # not a multiple of the 4-frame mini-GOP
REFRESH_PERIOD = 5
# CBR rates in bits per pixel per frame: comfortable, starved, and between.
MAIN_BPP, STARVED_BPP, MID_BPP = 0.3, 0.02, 0.12
# Codecs without intra refresh (docs/handoff/vp9-av2.md).
NO_INTRA_REFRESH = (Codec.VP9, Codec.AV2)


@dataclass(frozen=True)
class Case:
    codec: Codec
    preset: str
    kind: str

    @property
    def shape(self) -> Shape:
        return LARGE if self.kind == "large" else SMALL

    @property
    def name(self) -> str:
        return f"{self.codec.value}-{self.preset}-{self.kind}"

    def flags(self) -> list[str]:
        shape = self.shape

        def kbps(bits_per_pixel: float) -> str:
            return str(max(1, round(bits_per_pixel * shape.width * shape.height * FPS / 1000)))
        one_key = ["--intra-period", str(shape.frames * 10)]
        flags = {
            "main": ["--bitrate", kbps(MAIN_BPP), *one_key],
            "large": ["--bitrate", kbps(MAIN_BPP), *one_key],
            "starved": ["--bitrate", kbps(STARVED_BPP), "--intra-period", str(KEY_PERIOD)],
            "layers": ["--bitrate", kbps(MID_BPP), "--intra-period", str(LAYER_KEY_PERIOD),
                       "--temporal-layers", "3"],
            "refresh": ["--bitrate", kbps(MID_BPP), "--intra-refresh", str(REFRESH_PERIOD)],
        }[self.kind]
        return ["--preset", self.preset, *flags]


def shipped_presets(codec: Codec) -> list[str]:
    """`default` and the codec's own presets (presets/<codec>-*.toml)."""
    return ["default", *sorted(p.stem for p in PRESETS_DIR.glob(f"{codec.value}-*.toml"))]


def cases(codecs: list[Codec]) -> list[Case]:
    kinds = ("main", "starved", "layers", "refresh", "large")
    return [Case(codec, preset, kind) for codec in codecs for preset in shipped_presets(codec)
            for kind in kinds if not (kind == "refresh" and codec in NO_INTRA_REFRESH)]


def source_clip(shape: Shape, paths: Paths, directory: Path) -> Path:
    """The shape's crop as a small YUV file (cached; a few MB)."""
    path = directory / f"landing_{shape.width}x{shape.height}_{shape.frames}f.yuv"
    if path.is_file():
        return path
    sw, sh = shape.source_size
    frame_bytes = sw * sh * 3 // 2
    x0, y0 = shape.origin
    out = bytearray()
    with (paths.data_root / shape.source).open("rb") as source:
        for i in range(shape.frames):
            moving = (i if i < shape.freeze_start else
                      max(shape.freeze_start - 1, i - shape.freeze_frames))
            source.seek(moving * SOURCE_STEP * frame_bytes)
            data = np.frombuffer(source.read(frame_bytes), dtype=np.uint8)
            luma = data[:sw * sh].reshape(sh, sw)
            chroma = data[sw * sh:].reshape(2, sh // 2, sw // 2)
            out += luma[y0:y0 + shape.height, x0:x0 + shape.width].tobytes()
            for plane in chroma:
                out += plane[y0 // 2:(y0 + shape.height) // 2,
                             x0 // 2:(x0 + shape.width) // 2].tobytes()
    temporary = path.with_suffix(".partial")
    temporary.write_bytes(bytes(out))
    temporary.replace(path)
    return path


@dataclass
class Outcome:
    case: Case
    passed: bool
    reason: str = ""
    repro: str = ""
    uncoded: int = 0  # input frames held or dropped (rate log)


def run_case(case: Case, clips: dict[Shape, Path], binary: Path, paths: Paths,
             work: Path) -> Outcome:
    shape, clip = case.shape, clips[case.shape]
    stream = work / f"{case.name}{case.codec.bitstream_suffix}"
    rate_log = work / f"{case.name}.rate.csv"

    def command(recon: str) -> list[str]:
        return [str(binary), "encode", "--codec", case.codec.value, "--input", str(clip),
                "--width", str(shape.width), "--height", str(shape.height), "--fps", str(FPS),
                "--frames", str(shape.frames), *case.flags(), "--rate-log", str(rate_log),
                "--output", str(stream), "--display-recon", recon]
    repro = " ".join(command("recon.yuv"))
    spec = StreamSpec(reference=clip, fmt=shape.fmt, frames=shape.frames, fps=FPS, paths=None)
    try:
        result = run_point(command, stream, case.codec, spec, paths, own_decoder=binary,
                           rate_log=rate_log)
    except ProcessFailed as err:
        return Outcome(case, False, f"encode: {err}", repro)
    with rate_log.open(newline="") as log:
        uncoded = sum(row["type"] in UNCODED_FRAME_TYPES for row in csv.DictReader(log))
    if not result.gate.passed:
        return Outcome(case, False, result.gate.reason, repro)
    return Outcome(case, True, uncoded=uncoded)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--codecs", default=",".join(c.value for c in CODECS))
    parser.add_argument("--workers", type=int, default=DEFAULT_WORKERS)
    args = parser.parse_args(argv)
    if not 1 <= args.workers <= MAX_WORKERS:
        parser.error(f"--workers must be 1..{MAX_WORKERS}")
    started = time.monotonic()
    paths = load_paths()
    binary = find_tool("nanocodec", paths)
    shared = paths.work / "landing-conformance"  # the source crops, shared by runs
    shared.mkdir(parents=True, exist_ok=True)
    clips = {shape: source_clip(shape, paths, shared) for shape in (SMALL, LARGE)}
    work = Path(tempfile.mkdtemp(prefix="run-", dir=shared))
    todo = cases([Codec(c) for c in args.codecs.split(",")])
    # The large cases first: the longest jobs, so the pool ends together.
    todo.sort(key=lambda case: case.kind != "large")
    with ThreadPoolExecutor(max_workers=args.workers) as pool:
        outcomes = list(pool.map(lambda case: run_case(case, clips, binary, paths, work), todo))
    failures = [o for o in outcomes if not o.passed]
    for failure in failures:
        print(f"FAIL {failure.case.name}: {failure.reason}\n  repro: {failure.repro}")
    if failures:
        print(f"failing streams kept in {work}")
    else:
        shutil.rmtree(work)
    for codec in dict.fromkeys(o.case.codec for o in outcomes):
        mine = [o for o in outcomes if o.case.codec is codec]
        presets = sorted({o.case.preset for o in mine})
        print(f"  {codec.value:<5} {sum(o.passed for o in mine)}/{len(mine)} streams, "
              f"presets {', '.join(presets)}; {sum(o.uncoded for o in mine)} held/dropped frames")
    print(f"landing conformance: {len(outcomes) - len(failures)}/{len(outcomes)} streams "
          f"bit-exact in every decoder ({binary}, {time.monotonic() - started:.0f} s)")
    return 1 if failures else 0


if __name__ == "__main__":
    raise SystemExit(main())

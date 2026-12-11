"""Turn the conditions into a job list for `ctc/worker.py`, and stage a run directory.

A job is one encode at one quantiser point (or, for our CBR extra, one target
rate), with the command lines the worker runs, all relative to the run
directory: tools in `bin/`, JVET configuration files in `cfg/`, sources in
`SOURCE_DIR`, outputs under `out/`. Command lines come from the same adapters
the rest of the harness uses (`nceval.encoders`) and the conformance gate's
decoder table (`nceval.conformance.DECODERS`), so no flag is restated here.

Every encoder's timed command is its plain encode (owner, 2026-12-09: one scoring path): the
worker scores the pictures a standard decoder shows (never ffmpeg's: `lens_decoders`), for our
encoders as for the references.
Our jobs also carry `conformance`, the same encode re-run untimed with `--recon`, whose coded
pictures every decoder must reproduce.

Placeholders the worker fills: `{BITSTREAM}` / `{OUT}` (a decoder's input and output pipe),
`{KBPS}` (a CBR job's target), `{TIMES}` (our CBR encode's coded-frame times, the delivery
metadata that places a held frame), `{RECON}` / `{CHECK}` (the conformance re-run's coded
pictures, into a pipe, and its bitstream).
"""

from __future__ import annotations

import json
from dataclasses import replace
from pathlib import Path

from ..clips import Clip
from ..codecs import Codec
from ..config import QUALITY_MACHINE, Paths, reference_bin
from ..conformance import DECODERS
from ..dav2d_crop import CODED_MULTIPLE, dav2d_command
from ..encoders.base import CodingStructure, EncodeJob
from .conditions import CONDITIONS, POINTS, Condition, CtcEncoder, Group
from .reference_encoders import HM_B_CONFIG, HM_CONFIG, VTM_B_CONFIG, VTM_CONFIG, VVENC_CONFIG
from .sequences import Sequence, by_name

#: Raw sources on the worker (a tmpfs the worker mounts).
SOURCE_DIR = Path("/mnt/ctc")
#: Bitstreams live outside out/ (what checkpoints copy home): the worker deletes
#: each one when its job ends, which would race with a checkpoint's file list.
STREAMS = Path("streams")
DAV2D_CROP_SCRIPT = "dav2d_crop.py"
JVET_CONFIG_FILES = (HM_CONFIG, VTM_CONFIG, HM_B_CONFIG, VTM_B_CONFIG, VVENC_CONFIG)
#: Relative CPU per pixel-frame of a job (encode + scoring), a fast encoder = 1:
#: measured at 270p on our PC (2026-11-14: VMAF ~17 s per 130 frames, HM ~180 s,
#: VTM and libaom speed 0 ~4 s per frame). Used to start the slowest jobs first
#: and to balance shards.
COST = {"vtm-ldp": 41.0, "vtm-ldb": 41.0, "aom-good-s0-ld": 39.0, "hm-ldp": 10.0, "hm-ldb": 10.0, "hm-ldb-r1": 4.0, "hm-ldb-r2": 6.0, "hm-ldp-r1": 4.0, "hm-ldp-r2": 6.0, "vvenc-faster-ld": 2.0,
        "x265-medium": 1.3, "kvazaar-medium": 1.2}
DEFAULT_COST = 1.0


def clip_for(sequence: Sequence, frames: int, source_dir: Path) -> Clip:
    """The harness's clip record for a sequence's raw source on the worker."""
    return Clip(name=sequence.name, yuv=source_dir / f"{sequence.name}.yuv",
                width=sequence.width, height=sequence.height, fps=sequence.fps, frames=frames,
                source_kbps=0.0, content_class=sequence.sequence_class, split="ctc")


def job_id(condition: Condition, sequence: Sequence, encoder: CtcEncoder, point: str) -> str:
    return f"{condition.name}/{sequence.name}/{encoder.name}/{point}"


def remote_tool(argv: list[str]) -> list[str]:
    """`argv` with its executable taken from the run directory's `bin/`."""
    return [f"bin/{Path(argv[0]).name}", *argv[1:]]


def decoder_argv(decoder, codec: Codec, sequence: Sequence, paths: Paths) -> list[str]:
    """A standard decoder's command with `{BITSTREAM}` / `{OUT}` placeholders.

    The gate's commands for JM and dav2d look into the bitstream to choose a
    form; ours have one picture size, so the choice is made from the size."""
    if decoder.tool == "ldecod":
        return ["bin/ldecod", "-i", "{BITSTREAM}", "-o", "{OUT}"]
    if decoder.tool == "dav2d":
        if sequence.width % CODED_MULTIPLE or sequence.height % CODED_MULTIPLE:
            return ["python3", "-I", DAV2D_CROP_SCRIPT, "bin/dav2d", "{BITSTREAM}", "{OUT}"]
        return dav2d_command("bin/dav2d", "{BITSTREAM}", "{OUT}")
    return remote_tool(decoder.command("{BITSTREAM}", "{OUT}", codec, paths))


#: The conformance table's ffmpeg build: never the lens's scored decoder.
FFMPEG_TOOL = "ffmpeg-decode"


def lens_decoders(codec: Codec, own: bool) -> list:
    """The job's decoders; the worker scores the first. It is the codec's standard decoder
    that is not ffmpeg (owner, 2026-12-10: never ffmpeg for a scoring decode); 2442905b2's
    choice, a standard decoder's pictures scored for every encoder, is kept. Our jobs add the
    conformance table's other decoders, whose pictures must equal the coded ones."""
    table = DECODERS[codec]
    scored = next(d for d in table if d.tool != FFMPEG_TOOL)
    return [scored, *(d for d in table if d is not scored)] if own else [scored]


def encode_argv(condition: Condition, sequence: Sequence, encoder: CtcEncoder, quantizer: int,
                bitstream: Path, paths: Paths, source_dir: Path,
                cbr: bool = False) -> list[str]:
    """The timed encode: the adapter's plain command, no reconstruction for any encoder.
    With `cbr` (our CBR extra), CBR at `{KBPS}` under the benchmark's conditions (the
    adapter's nceval.fairness.own_mode) and the coded frames' times to `{TIMES}`: a frame
    the rate control held is shown as the previous picture, as a player shows it."""
    job = EncodeJob(clip=clip_for(sequence, condition.frames, source_dir), quantizer=quantizer,
                    structure=CodingStructure(intra_period_frames=condition.frames),
                    frames=condition.frames, bitstream=bitstream,
                    coded_times=Path("{TIMES}") if cbr else None,
                    kbps="{KBPS}" if cbr else None)
    return remote_tool(encoder.adapter.command(job, paths))


def conformance_argv(encode: list[str]) -> list[str]:
    """Our timed encode re-run untimed for conformance: the bitstream to `{CHECK}` (it must
    equal the timed one) and the coded pictures to `{RECON}`."""
    at = encode.index("--output")
    return [*encode[:at + 1], "{CHECK}", *encode[at + 2:], "--recon", "{RECON}"]


def jobs_for(condition: Condition, paths: Paths, source_dir: Path) -> list[dict]:
    jobs = []
    for sequence in condition.sequences:
        for encoder in condition.encoders:
            if not condition.runs(encoder, sequence):
                continue
            decoders = lens_decoders(encoder.codec, encoder.own)
            common = {"condition": condition.name, "sequence": sequence.name,
                      "encoder": encoder.name, "own": encoder.own,
                      "source": str(source_dir / f"{sequence.name}.yuv"),
                      "frames": condition.frames, "width": sequence.width,
                      "height": sequence.height,
                      "frame_bytes": sequence.frame_bytes,
                      "fps": [sequence.fps_num, sequence.fps_den],
                      "container": "ivf" if encoder.codec.bitstream_suffix == ".ivf" else "annexb",
                      "decoders": [decoder_argv(d, encoder.codec, sequence, paths)
                                   for d in decoders],
                      "cost": COST.get(encoder.name, DEFAULT_COST) * sequence.width
                      * sequence.height * condition.frames}
            for quantizer in POINTS[encoder.scale]:
                key = job_id(condition, sequence, encoder, f"q{quantizer}")
                bitstream = STREAMS / f"{key}{encoder.codec.bitstream_suffix}"
                argv = encode_argv(condition, sequence, encoder, quantizer, bitstream, paths,
                                   source_dir)
                jobs.append(with_conformance(
                    {**common, "id": key, "kind": "qp", "point": quantizer,
                     "bitstream": str(bitstream), "encode": argv}))
                if condition.cbr_extra and encoder.own:
                    cbr_key = job_id(condition, sequence, encoder, f"cbr{quantizer}")
                    cbr_stream = STREAMS / f"{cbr_key}{encoder.codec.bitstream_suffix}"
                    cbr = encode_argv(condition, sequence, encoder, quantizer, cbr_stream,
                                      paths, source_dir, cbr=True)
                    jobs.append(with_conformance(
                        {**common, "id": cbr_key, "kind": "cbr", "point": quantizer,
                         "rate_of": key, "bitstream": str(cbr_stream), "encode": cbr}))
    return jobs


def with_conformance(job: dict) -> dict:
    """`job`, for our encoders with its untimed conformance re-run."""
    return {**job, "conformance": conformance_argv(job["encode"])} if job["own"] else job


def plan(condition_names: list[str], paths: Paths, source_dir: Path = SOURCE_DIR,
         sequences: list[str] | None = None, encoders: list[str] | None = None,
         points: int | None = None) -> list[dict]:
    """Every job of the named conditions, optionally narrowed (the pipe-clean's subset:
    some sequences, some encoders, the first `points` quantiser points of each)."""
    jobs = []
    for name in condition_names:
        condition = CONDITIONS[name]
        if sequences:
            condition = replace(condition, sequences=tuple(
                s for s in condition.sequences if s.name in sequences))
        if encoders:
            condition = replace(condition, encoders=tuple(
                e for e in condition.encoders if e.name in encoders))
        else:  # ceiling variants run only when named
            condition = replace(condition, encoders=tuple(
                e for e in condition.encoders if e.group != Group.CEILING))
        jobs += jobs_for(condition, paths, source_dir)
    if points is not None:
        jobs = [j for j in jobs if _point_rank(j) < points]
    return sorted(jobs, key=lambda j: (j["kind"] == "cbr", -j["cost"]))


def shard(jobs: list[dict], index: int, count: int) -> list[dict]:
    """Shard `index` (1-based) of `count`, balanced on cost: whole (condition,
    sequence, encoder) groups, so a CBR job stays with its fixed-QP twin, each
    group given in turn (costliest first) to the least-loaded shard."""
    groups: dict[tuple, list[dict]] = {}
    for job in jobs:
        groups.setdefault((job["condition"], job["sequence"], job["encoder"]), []).append(job)
    loads = [0.0] * count
    chosen = []
    for key in sorted(groups, key=lambda k: (-sum(j["cost"] for j in groups[k]), k)):
        target = loads.index(min(loads))
        loads[target] += sum(j["cost"] for j in groups[key])
        if target == index - 1:
            chosen += groups[key]
    return sorted(chosen, key=lambda j: (j["kind"] == "cbr", -j["cost"]))


def _point_rank(job: dict) -> int:
    condition = CONDITIONS[job["condition"]]
    return POINTS[condition.encoder(job["encoder"]).scale].index(job["point"])


def tools_of(jobs: list[dict]) -> set[str]:
    """The executables the jobs name in `bin/`."""
    names = set()
    for job in jobs:
        for argv in [job["encode"], *job["decoders"]]:
            names |= {Path(a).name for a in argv if a.startswith("bin/")}
    return names


def stage_xpsnr_tool(run_dir: Path, tool: Path) -> None:
    """The scorer as XPSNR_TOOL with its libraries beside it (symlinks; an upload
    follows them, keeping the layout its RUNPATH needs)."""
    real = tool.resolve()
    (run_dir / XPSNR_TOOL).parent.mkdir(parents=True)
    (run_dir / XPSNR_TOOL).symlink_to(real)
    libraries = run_dir / XPSNR_TOOL.parent.parent / "src"
    libraries.mkdir()
    for name in XPSNR_LIBRARIES:
        (libraries / name).symlink_to((real.parent.parent / "src" / name).resolve())


def source_manifest(jobs: list[dict]) -> list[dict]:
    """What the worker downloads: each sequence once, with the most frames any job reads."""
    frames: dict[str, int] = {}
    for job in jobs:
        frames[job["sequence"]] = max(frames.get(job["sequence"], 0), job["frames"])
    return [{"name": s.name, "url": s.url, "md5": s.md5, "frames": frames[s.name],
             "frame_bytes": s.frame_bytes,
             "raw": next(j["source"] for j in jobs if j["sequence"] == s.name)}
            for s in (by_name(name) for name in sorted(frames))]


#: The XPSNR scorer's files in a run directory: our VMAFx build's tool and the two
#: libraries its RUNPATH ($ORIGIN/../src) finds (worker.XPSNR_SCORER).
XPSNR_TOOL = Path("vmafx/tools/vmaf")
XPSNR_LIBRARIES = ("libvmaf.so.3", "libvmafx.so.1")


def anchor_tools(paths: Paths) -> dict[str, Path]:
    """The anchors' programs by file name, each from the timed reference build
    (config.REFERENCE_BUILDS[QUALITY_MACHINE]) where that build has it, else the
    anchors prefix: a reference's lens quality and its timing are one
    binary (owner rule 2026-11-23, as cbr.anchor_tool for the charts)."""
    tools = {p.name: p for p in (paths.anchors / "bin").iterdir()}
    timed = reference_bin(QUALITY_MACHINE, paths.data_root)
    if timed.is_dir():
        tools.update({p.name: p for p in timed.iterdir() if p.is_file()})
    return tools


#: The repository, whose shared scorer a run directory carries.
REPO = Path(__file__).resolve().parents[3]
#: The shared scorer (tools/bench/score.py) and what it imports, staged so the worker scores
#: through it: its scripts beside the worker, its nceval modules under nceval/ (the same set
#: the benchmark's boxes get, tools/bench/fleet.py BOX_MODULES; numpy and xxhash on the box).
SCORER_SCRIPTS = ("score.py", "streamcheck.py")
SCORER_MODULES = ("__init__.py", "codecs.py", "display.py", "yuv.py", "scoringspeed.py",
                  "perframe.py")


def stage_scorer(run_dir: Path) -> None:
    for name in SCORER_SCRIPTS:
        (run_dir / name).symlink_to(REPO / "tools" / "bench" / name)
    (run_dir / "nceval").mkdir()
    for name in SCORER_MODULES:
        (run_dir / "nceval" / name).symlink_to(REPO / "eval" / "nceval" / name)


def stage(run_dir: Path, jobs: list[dict], tool_paths: dict[str, Path],
          files: list[Path], xpsnr_tool: Path | None = None) -> None:
    """Write a run directory: jobs.json, sources.json, bin/ (symlinks), cfg/ and
    `files` (the worker, the dav2d crop wrapper, the VMAF v1 model). With
    `xpsnr_tool` (a VMAFx build's tools/vmaf) every job also scores XPSNR."""
    (run_dir / "bin").mkdir(parents=True)
    if xpsnr_tool is not None:
        jobs = [{**job, "xpsnr": True} for job in jobs]
        stage_xpsnr_tool(run_dir, xpsnr_tool)
    (run_dir / "cfg").mkdir()
    for name in sorted(tools_of(jobs)) + ["vmaf"]:
        (run_dir / "bin" / name).symlink_to(tool_paths[name].resolve())
    for config in JVET_CONFIG_FILES:
        if config.name in {Path(a).name for job in jobs for a in job["encode"]}:
            (run_dir / "cfg" / config.name).symlink_to(tool_paths[config.name].resolve())
    for extra in files:
        (run_dir / extra.name).symlink_to(extra.resolve())
    stage_scorer(run_dir)
    (run_dir / "jobs.json").write_text(json.dumps(jobs, indent=1) + "\n")
    (run_dir / "sources.json").write_text(json.dumps(source_manifest(jobs), indent=1) + "\n")

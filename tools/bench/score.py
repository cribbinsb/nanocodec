#!/usr/bin/env python3
"""The box side of a BP-3 score stage: decode each stored stream, check it, and measure it.

    python3 -I score.py --encodes encodes.jsonl --jobs jobs.json --clips DIR --out out/ \
        --workers N [--cross-sample 0.02] [--bin DIR] [--metrics-backend libvmaf|vmafx]

Runs on a scoring box (docs/benchmark-procedure.md sections 7 and 10) beside `bin/` (the
decoders, `vmaf` and its v1 model) and a copy of `nceval/` (display, yuv, codecs). It reads
the encode stage's records and streams; nothing is re-encoded. Per stream:

  - V23 the score record carries the stream's SHA-256, recomputed from the file, and the
        encode record's machine series, so the report can refuse a borrowed score;
  - V9  the decoded frame count equals the job's (a '+drop' row's dropped frames show the
        previous picture, placed by their IVF timestamps, and are counted); a stream whose frame sizes change is
        decoded at each frame's size and upscaled by the pinned player model
        (`nceval.display.scale_frame`);
  - the decode (`decode`): our own decoder for every stream it decodes, the codec's standard
        decoder (the anchors' builds, never ffmpeg) for one it refuses, listed as a gap;
  - V10, only when asked (`--cross-sample`, default 0; D18): a seeded share of streams is
        decoded by the codec's standard decoder and ours, and the per-frame MD5s must
        agree. The benchmark does not prove conformance: the landing check does;
  - the metrics of `nceval.bdj.METRICS`: libvmaf's PSNR per plane, VMAF v1 and
        MS-SSIM, per frame and pooled (the report weights PSNR-YUV 6:1:1);
  - the frame sizes in bytes, for the report's bucket replay (section 7);
  - each shorter window's pooled metrics (`window_pooled`, BP-4.0 windows, D7), so that the
        report never reads the per-frame arrays;
  - V29/V30 the stream's own structure (`streamcheck`), read from its bytes with no extra
        decode: AV1/VP9 reordering (hidden frames) and key frames, every codec's first-frame key.

Two metric backends give the same numbers (procedure section 7, V27); every score record names
the one it used:
  - `libvmaf` (a scoring box, or the PC with NC_SCORE_BACKEND=libvmaf): libvmaf 3.2.1 on the
    CPU, PSNR per plane, VMAF v1 and MS-SSIM;
  - `vmafx` (the PC, `fleet.py score`, the default): the existing GPU scoring service of the dev
    tools (`nceval.metrics`: VMAF v1 and MS-SSIM in one VMAFx CUDA run on a shared server,
    VMAF v1 rounded to libvmaf's printed precision; PSNR per plane from exact squared-error
    sums with libvmaf's 60 dB cap). It imports `nceval` from the repository.

A failed check refuses the stream: its record says why, and the box exits non-zero after
the queue, so no point is ever scored silently wrong.
"""

from __future__ import annotations

import argparse
import collections
import concurrent.futures
import hashlib
import json
import os
import random
import subprocess
import sys
import threading
import time
from collections.abc import Callable
from pathlib import Path

import numpy as np

HERE = Path(__file__).absolute().parent
sys.path.insert(0, str(HERE))
from nceval import perframe  # noqa: E402  (shipped beside this file)
from nceval.codecs import Codec  # noqa: E402  (shipped beside this file)
from nceval.display import scale_frame  # noqa: E402
from nceval.scoringspeed import (REFERENCE_FRAMES_PER_S, REPORT_EVERY_S,  # noqa: E402
                                 CompletionLedger, RateWatch, scoring_workers, warning_line)
from nceval.yuv import YuvFormat  # noqa: E402
import streamcheck  # noqa: E402  (shipped beside this file)

BIN = HERE / "bin"
VMAF_MODEL_NAME = "vmaf_v1.0.16_3d0h.json"
#: The metric backends (module docstring); each score record names its own.
LIBVMAF_BACKEND, VMAFX_BACKEND = "libvmaf", "vmafx"
#: The record keys of the headline metrics, as both backends report them.
METRIC_KEYS = ("psnr_y", "psnr_u", "psnr_v", "vmaf_v1", "ms_ssim")
IVF_HEADER, IVF_FRAME_HEADER = 32, 12
#: Each codec's standard decoder, the pinned anchor builds in BIN (owner, 2026-12-10: never
#: ffmpeg for a scoring decode): the decode of a stream ours refuses, and the first decoder of
#: V10's cross-decode. Each writes one I420 picture per shown frame, at its coded size; JM and
#: HM write their logs in the working directory (`decode` runs them in the stream's work dir).
STANDARD_DECODERS = {
    Codec.H264: ["{BIN}/ldecod", "-i", "{IN}", "-o", "{OUT}"],
    Codec.HEVC: ["{BIN}/TAppDecoder", "-b", "{IN}", "-o", "{OUT}", "-d", "8"],
    Codec.VVC: ["{BIN}/vvdecapp", "-v", "0", "-t", "1", "-b", "{IN}", "-o", "{OUT}"],
    Codec.AV1: ["{BIN}/dav1d", "-q", "--threads", "1", "--muxer", "yuv", "-i", "{IN}",
                "-o", "{OUT}"],
    Codec.VP9: ["{BIN}/vpxdec", "--codec=vp9", "--rawvideo", "--i420", "--threads=1",
                "-o", "{OUT}", "{IN}"],
    Codec.AV2: ["{BIN}/avmdec", "--rawvideo", "--i420", "--threads=1", "-o", "{OUT}", "{IN}"],
}
#: Our decoder's command ({OURS}: `scoring_decoder`'s build).
OURS_DECODER = ["{OURS}", "decode", "--codec", "{CODEC}", "--input", "{IN}", "--output", "{OUT}"]
#: Per-frame decoders for AV1/VP9 streams whose frame size changes (a reference's resized
#: frames): one file per picture, its size in its name, rescaled to the shown size by the
#: pinned player model (`scale_frame`).
SIZED_DECODERS = {
    Codec.AV1: ["{BIN}/aomdec", "--rawvideo", "--i420", "-o", "{OUT}", "{IN}"],
    Codec.VP9: ["{BIN}/vpxdec", "--codec=vp9", "--rawvideo", "--i420", "--threads=1",
                "-o", "{OUT}", "{IN}"],
}
#: The per-picture file name pattern of SIZED_DECODERS (libaom/libvpx: %w %h, %<n> frame
#: number zero-padded to n places).
SIZED_PATTERN = "pic-%9-%wx%h.yuv"
PROGRESS_EVERY = 10
#: Streams ours refused, listed one per line in a pass's summary (the rest counted).
REFUSALS_SHOWN = 20
#: "1": decode into memory (memfd) instead of a file under the clips directory (the PC).
DECODE_IN_MEMORY_ENV = "NC_SCORE_DECODE_IN_MEMORY"
#: Bytes the pass's decodes may hold at once (workers are capped to fit it).
MEMORY_BUDGET_ENV = "NC_SCORE_MEMORY_BUDGET"
DROP_SUFFIX = "+drop"


def memory_file(name: str) -> int:
    """An anonymous in-memory file (memfd_create; this Python's os module may lack it)."""
    if hasattr(os, "memfd_create"):
        return os.memfd_create(name)
    import ctypes
    libc = ctypes.CDLL(None, use_errno=True)
    fd = libc.memfd_create(name.encode(), 0)
    if fd < 0:
        raise OSError(ctypes.get_errno(), "memfd_create failed")
    return fd


class StreamRefusal(RuntimeError):
    """A check failed for one stream (section 10)."""


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def decode_argv(template: list[str], stream: Path, raw: Path, codec: Codec | None = None,
                ours: Path | None = None) -> list[str]:
    """`template` (STANDARD_DECODERS, SIZED_DECODERS, OURS_DECODER) for `stream` into `raw`."""
    values = {"{BIN}": str(BIN), "{IN}": str(stream), "{OUT}": str(raw),
              "{CODEC}": codec.value if codec else "", "{OURS}": str(ours or BIN / "nanocodec")}
    argv = []
    for arg in template:
        for key, value in values.items():
            arg = arg.replace(key, value)
        argv.append(arg)
    return argv


def run(argv: list[str], cwd: Path | None = None) -> None:
    proc = subprocess.run(argv, capture_output=True, cwd=cwd)
    if proc.returncode:
        raise StreamRefusal(f"{Path(argv[0]).name} exit {proc.returncode}: "
                            f"{proc.stderr[-300:].decode(errors='replace')}")


def frame_bytes(stream: Path, codec: Codec, data: bytes) -> list[int]:
    """Bytes per coded frame: IVF frame headers, or ffprobe's access-unit packets."""
    if codec.bitstream_suffix == ".ivf":
        sizes, pos = [], IVF_HEADER
        while pos + IVF_FRAME_HEADER <= len(data):
            size = int.from_bytes(data[pos:pos + 4], "little")
            sizes.append(size)
            pos += IVF_FRAME_HEADER + size
        return sizes
    out = subprocess.run(["ffprobe", "-v", "error", "-show_entries", "packet=size", "-of",
                          "csv=p=0", str(stream)], capture_output=True, text=True, check=True)
    return [int(x.split(",")[0]) for x in out.stdout.split()]


def sized_decode(stream: Path, codec: Codec, shown: YuvFormat, raw: Path,
                 work: Path) -> list[tuple[int, int]]:
    """An AV1/VP9 stream whose pictures change size, decoded one file per picture
    (SIZED_DECODERS) and rescaled to the shown size into `raw`; returns the coded sizes."""
    pictures = work / "sized"
    pictures.mkdir(exist_ok=True)
    run(decode_argv(SIZED_DECODERS[codec], stream, pictures / SIZED_PATTERN))
    sizes, frames = [], []
    for path in sorted(pictures.iterdir()):
        width, height = (int(v) for v in path.stem.rsplit("-", 1)[1].split("x"))
        sizes.append((width, height))
        frames.append(scale_frame(path.read_bytes(), YuvFormat(width, height), shown))
        path.unlink()
    pictures.rmdir()
    raw.write_bytes(b"".join(frames))
    return sizes


def decode(stream: Path, codec: Codec, shown: YuvFormat, raw: Path, pictures: int, work: Path,
           ours: Path | None) -> tuple[list[tuple[int, int]], dict]:
    """The scoring decode into `raw` at the shown size: the one place a scoring decoder is
    chosen. Ours (`scoring_decoder`) for every stream it decodes; the codec's standard
    decoder (STANDARD_DECODERS) for one it refuses, the refusal recorded as a decoder gap;
    an AV1/VP9 stream whose pictures change size goes to SIZED_DECODERS. (NVDEC inside the
    VMAFx scorer, which needs no decode process, plugs in here as a third choice once its
    identity and speed are measured.) `pictures`: the pictures the stream shows (its coded
    frames for a '+drop' row). Returns the coded sizes ([] when every picture is at the
    shown size) and the record's decoder fields."""
    frame = shown.luma_size * 3 // 2
    fields = {"decoder": "standard"}
    if ours is not None:
        try:
            run(decode_argv(OURS_DECODER, stream, raw, codec, ours))
            fields = {"decoder": "ours"}
        except StreamRefusal as why:
            # a stream ours refuses is a decoder gap: listed, and decoded by the standard one
            record_decoder_bug(stream, codec, str(why))
            fields = {"decoder": "standard", "ours_refused": str(why)[-200:]}
    if fields["decoder"] == "standard":
        run(decode_argv(STANDARD_DECODERS[codec], stream, raw), cwd=work)
    if raw.stat().st_size == pictures * frame:
        # Every decoder here writes each picture at its own coded size, and no encoder codes
        # a picture larger than the clip, so exactly `pictures` shown-size pictures' bytes
        # prove every picture was at the shown size (no size probe, a second decode)
        return [], fields
    if codec not in SIZED_DECODERS:
        raise StreamRefusal(f"V9: {fields['decoder']} decoded {raw.stat().st_size} bytes, "
                            f"not {pictures} pictures of {shown.width}x{shown.height}")
    sizes = sized_decode(stream, codec, shown, raw, work)
    return sizes, {**fields, "decoder": f"{Path(SIZED_DECODERS[codec][0]).name} (frame size "
                                        f"changes)"}


#: Where decoder bugs found while scoring are listed (owner, 2026-11-26).
#: Default: DATA_ROOT/run/decoder-bugs.md where that directory exists (the PC; audit
#: 2026-11-27: only hand-launched runs set the env, so other passes listed no gap).
DECODER_BUGS_ENV = "NC_SCORE_DECODER_BUGS"


def record_decoder_bug(stream: Path, codec: Codec, error: str) -> None:
    default = DATA_ROOT / "run" / "decoder-bugs.md"
    path = os.environ.get(DECODER_BUGS_ENV) or (default if default.parent.is_dir() else None)
    if path:
        with open(path, "a") as f:
            f.write(f"| {stream.name} | {codec.value} | {stream.name.split('_')[0]} | "
                    f"ours failed: {error[-200:].replace('|', '/')} |\n")


#: The scoring decoder (`decode`). History: on 2026-11-26 our decoder was made the scoring
#: decoder (cedeec0a2), but as an env switch (OURS_DECODER_ENV) that only devscreen.py set
#: automatically and benchmark runs set by hand (audit 2026-11-27); every other launcher
#: silently decoded with multi-threaded ffmpeg (~3 cores a stream). On 2026-12-10 ours became
#: the scorer's own default and ffmpeg was removed from scoring decodes (owner).
#: Identity with the standard decoders: bench/decode-identity-2026-11-26.md (every sampled
#: stream identical, ours 1.4-3.2x less CPU). The standards lens (nceval.ctc.worker) is apart:
#: by design it scores the pictures a standard decoder shows, for every encoder (2442905b2).
#: Which build of ours (`scoring_decoder`, coordinator 2026-12-10): the newest verified head's
#: (landing conformance proves its decoder bit-exact against the standard decoders at every
#: landing; the frozen 11-26 build refuses more streams as the encoder gains features), from
#: the landed-commit cache; OURS_DECODER_ENV names another build (devscreen: the commit's own;
#: the published benchmark: FROZEN_DECODER, docs/benchmark-procedure.md section 7).
OURS_DECODER_ENV = "NC_SCORE_OURS_DECODER"
#: "1": the standard decoders for every stream, never ours (a check of ours).
STANDARD_DECODER_ENV = "NC_SCORE_STANDARD_DECODER"
DATA_ROOT = Path(os.environ.get("NC_DATA_ROOT", Path.home() / "nanocodec-data"))
#: The frozen build the 2026-11-26 decision names (the published benchmark's procedure, and the
#: fallback when no verified head's build is cached), kept under anchors/ (NANOCODEC-KEEP.md).
FROZEN_DECODER = DATA_ROOT / "anchors" / "x86_64-opt-bp4r-23c962d8b" / "nanocodec"
#: The newest head whose landing conformance passed (tools/dev/land.sh --verify).
VERIFIED_HEAD = DATA_ROOT / "run" / "verified-streams-head"


def verified_build() -> Path | None:
    """Our decoder of the newest verified head, when the landed-commit cache holds it (the
    PC; a scoring box has no repository and no cache)."""
    cache = HERE.parents[1] / "tools" / "dev" / "build_cache.py"
    if not VERIFIED_HEAD.exists() or not cache.exists():
        return None
    sys.path.insert(0, str(cache.parent))
    import build_cache  # noqa: PLC0415  (the PC only)
    directory = build_cache.cached_build(VERIFIED_HEAD.read_text().strip())
    return directory / build_cache.SCORING_BINARY if directory else None


def scoring_decoder(env: dict[str, str] | None = None,
                    verified: Callable[[], Path | None] = verified_build,
                    frozen: Path = FROZEN_DECODER,
                    box_build: Path | None = None) -> tuple[Path | None, str]:
    """Our decoder for this pass (None: the standard decoders) and a one-line reason:
    STANDARD_DECODER_ENV forces the standard ones, OURS_DECODER_ENV names a build, else the
    newest verified head's, else the frozen build, else BIN's `nanocodec` (a scoring box)."""
    env = os.environ if env is None else env
    if env.get(STANDARD_DECODER_ENV) == "1":
        return None, f"scoring decoder: standard (forced by {STANDARD_DECODER_ENV}=1)"
    if env.get(OURS_DECODER_ENV):
        named = env[OURS_DECODER_ENV]
        return Path(named), f"scoring decoder: ours, {named} ({OURS_DECODER_ENV})"
    for build, what in ((verified(), "the newest verified head's build"),
                        (frozen, "the frozen 2026-11-26 build (no verified build cached)"),
                        (box_build or BIN / "nanocodec", "this box's build")):
        if build is not None and build.exists():
            return build, (f"scoring decoder: ours, {what}: {build}; the standard decoder only "
                           f"for a stream ours refuses ({STANDARD_DECODER_ENV}=1 forces it)")
    return None, "scoring decoder: standard (no build of ours here)"


def ivf_slots(data: bytes, fps: float) -> list[int]:
    """Each coded frame's display slot, from its IVF timestamp and the header's timebase."""
    rate, scale = (int.from_bytes(data[16 + 4 * i:20 + 4 * i], "little") for i in range(2))
    slots, pos = [], IVF_HEADER
    while pos + IVF_FRAME_HEADER <= len(data):
        size = int.from_bytes(data[pos:pos + 4], "little")
        pts = int.from_bytes(data[pos + 4:pos + 12], "little")
        slots.append(round(pts * scale / rate * fps))
        pos += IVF_FRAME_HEADER + size
    return slots


def drop_slots(encode: dict, job: dict, codec: Codec, data: bytes) -> list[int]:
    """A '+drop' row's display slot per coded picture: from IVF timestamps, or, for a stream
    without timestamps (openh264's Annex B), from the input frame list its encoder recorded
    (`coded_frames`, box.py; task T16)."""
    if codec.bitstream_suffix == ".ivf":
        num, den = (int(x) for x in job["fps"].split("/"))
        return ivf_slots(data, num / den)
    if "coded_frames" not in encode:
        raise StreamRefusal("a '+drop' row needs frame timestamps (IVF) or the encoder's "
                            "coded-frame list")
    return encode["coded_frames"]


def bytes_per_slot(coded_bytes: list[int], slots: list[int], frames: int) -> list[int]:
    """Bytes per display slot, 0 for a dropped frame, so the rate and the buffer replay
    (report.py) count a '+drop' stream over its whole duration, not over its coded pictures."""
    if len(coded_bytes) != len(slots):
        raise StreamRefusal(f"V9: {len(coded_bytes)} coded pictures, {len(slots)} slots")
    out = [0] * frames
    for size, slot in zip(coded_bytes, slots):
        out[slot] = size
    return out


def fill_dropped(raw: Path, slots: list[int], frame: int, frames: int) -> int:
    """A '+drop' row: every dropped frame shows the previous picture (review 3 C1). Returns how
    many frames were dropped."""
    data = raw.read_bytes()
    coded = [data[i * frame:(i + 1) * frame] for i in range(len(slots))]
    shown, k = [], 0
    for slot in range(frames):
        while k + 1 < len(slots) and slots[k + 1] <= slot:
            k += 1
        shown.append(coded[k])
    raw.write_bytes(b"".join(shown))
    return frames - len(slots)


def frame_md5s(raw: Path, frame: int) -> list[str]:
    data = raw.read_bytes()
    return [hashlib.md5(data[i:i + frame]).hexdigest() for i in range(0, len(data), frame)]


def cross_decode(stream: Path, codec: Codec, shown: YuvFormat, work: Path,
                 ours: Path | None) -> None:
    """V10: the standard decoder and ours give the same frames."""
    frame, first = shown.luma_size * 3 // 2, None
    for template in (STANDARD_DECODERS[codec], OURS_DECODER):
        raw = work / "cross.yuv"
        run(decode_argv(template, stream, raw, codec, ours), cwd=work)
        md5s = frame_md5s(raw, frame)
        raw.unlink()
        if first is None:
            first = md5s
        elif md5s != first:
            raise StreamRefusal(f"V10: {Path(template[0]).name} decodes other frames")


#: Where an anchors install keeps the model, relative to its bin/ (the PC's tools directory,
#: anchors/x86_64/bin, has no copy of the model beside `vmaf`, unlike a scoring box's).
INSTALLED_MODEL_DIR = Path("share") / "vmaf" / "model" / "vmaf_v1.0.16"


def vmaf_model() -> Path:
    """The VMAF v1 model: beside `vmaf` in BIN (a scoring box's tools), else BIN's install."""
    beside = BIN / VMAF_MODEL_NAME
    return beside if beside.exists() else BIN.parent / INSTALLED_MODEL_DIR / VMAF_MODEL_NAME


def vmaf(source: Path, raw: Path, shown: YuvFormat, work: Path) -> dict:
    """libvmaf on one thread: PSNR per plane, VMAF v1, MS-SSIM, per frame and pooled."""
    out = work / "vmaf.json"
    run([str(BIN / "vmaf"), "-r", str(source), "-d", str(raw), "-w", str(shown.width),
         "-h", str(shown.height), "-p", "420", "-b", "8", "-m",
         f"path={vmaf_model()}:name=vmaf_v1", "--feature", "psnr", "--feature", "float_ms_ssim",
         "--threads", "1", "-q", "--json", "-o", str(out)])
    result = json.loads(out.read_text())
    keys = {"psnr_y": "psnr_y", "psnr_u": "psnr_cb", "psnr_v": "psnr_cr", "vmaf_v1": "vmaf_v1",
            "ms_ssim": "float_ms_ssim"}
    pooled = {k: result["pooled_metrics"][v]["mean"] for k, v in keys.items()}
    per_frame = {k: [f["metrics"][v] for f in result["frames"]] for k, v in keys.items()}
    return {"pooled": pooled, "per_frame": per_frame, "metrics_backend": LIBVMAF_BACKEND}


def gpu_metrics(source: Path, raw: Path, shown: YuvFormat, frames: int, fps: float) -> dict:
    """The `vmafx` backend through the frame pipe (DIRECT_ENV "0"), in the libvmaf backend's
    record layout: `raw`'s `frames` pictures against `source`'s first `frames`. The pipe
    (`metrics.score_files`) holds its own GPU slot."""
    from nceval import config, metrics  # the repository's nceval: the PC only
    measured = metrics.score_files(
        source, raw, shown, fps, config.load_paths(),
        lambda spec: [metrics.PsnrMetric(spec), *metrics.vmaf_v1_and_ms_ssim(spec, ms_ssim=True)],
        frames=frames)
    pooled = {k: measured.summary[k] for k in METRIC_KEYS}
    per_frame = {k: [row[k] for row in measured.per_frame] for k in METRIC_KEYS}
    return {"pooled": pooled, "per_frame": per_frame, "metrics_backend": VMAFX_BACKEND}


#: The vmafx backend runs VMAFx once per stream on the decoded file itself, PSNR included
#: (libvmaf's psnr: per-plane SSE, capped at 60 dB for 8 bits, the same values as ours to the
#: last digit), so no frame passes through Python (2026-11-26: the frame pumping and the Python
#: PSNR held local scoring to ~260 frames/s on 16 cores). The default since 2026-12-03 (only
#: the dev screens set it before; pool_ab, the history and standalone `fleet.py score` pumped
#: frames); "0" selects the frame pipe (`gpu_metrics`).
DIRECT_ENV = "NC_SCORE_DIRECT"


def direct_metrics() -> bool:
    """Whether the vmafx backend scores the decoded file directly (DIRECT_ENV)."""
    return os.environ.get(DIRECT_ENV, "1") != "0"
#: libvmaf's psnr feature names, as the records name the planes.
VMAFX_PSNR_FEATURES = {"psnr_y": "psnr_y", "psnr_cb": "psnr_u", "psnr_cr": "psnr_v"}


class NvdecRefused(Exception):
    """NVDEC inside the scorer cannot take this stream (nceval.gpudecode.UNSUPPORTED_STATUS:
    not 8-bit 4:2:0, a size that changes, a decode error) or showed another number of
    pictures: it is decoded on the CPU instead."""


def gpu_metrics_direct(source: Path, raw: Path, shown: YuvFormat, frames: int,
                       work: Path) -> dict:
    """The `vmafx` backend without the frame pipe: one VMAFx run reads the clip's first
    `frames` frames and the decoded stream, and scores VMAF v1, MS-SSIM and PSNR on CUDA."""
    return vmafx_direct(source, ["-d", str(raw)], shown, frames, work)


def nvdec_metrics(source: Path, stream: Path, codec: Codec, shown: YuvFormat, frames: int,
                  slots: list[int] | None, work: Path) -> dict:
    """`gpu_metrics_direct` of the stream itself, decoded by NVDEC inside the scorer into
    device memory (nceval.gpudecode): no decode process, no decoded file. `slots`: a '+drop'
    row's display slot per coded picture (the scorer repeats the previous picture in the
    others, as `fill_dropped` does). NvdecRefused when the stream needs the CPU decode."""
    from nceval import gpudecode  # the repository's nceval: the PC only
    slots_path = gpudecode.write_slots(work / "slots.txt", slots) if slots else None
    return vmafx_direct(source, gpudecode.distorted_arguments(stream, codec, slots_path), shown,
                        frames, work, nvdec=True)


#: Why NVDEC was turned off for the rest of this pass (`disable_nvdec`), or None.
NVDEC_DISABLED: str | None = None


def disable_nvdec(why: str) -> None:
    """Score the rest of the pass with the CPU decode: the scorer's NVDEC path failed in a
    way that is not the stream's (any exit but UNSUPPORTED_STATUS). Its server is left
    running: other passes' runs may be on it; it exits when idle (gpuserve)."""
    global NVDEC_DISABLED
    if NVDEC_DISABLED is None:
        NVDEC_DISABLED = why
        print(f"WARNING: NVDEC scoring failed ({why}): the rest of this pass decodes on the "
              f"CPU", flush=True)


def nvdec_eligible(codec: Codec, backend: str, cross: bool) -> bool:
    """Whether this stream is scored by `nvdec_metrics`: the vmafx backend, scoring directly,
    a codec NVDEC decodes, no V10 cross-decode asked for (it compares decoded files), the
    switch on (nceval.gpudecode.DISABLE_ENV) and a VMAFx build that decodes bitstreams."""
    if backend != VMAFX_BACKEND or cross or not direct_metrics() or NVDEC_DISABLED:
        return False
    from nceval import config, gpudecode, metrics  # the repository's nceval: the PC only
    if not gpudecode.enabled() or gpudecode.nvdec_codec(codec) is None:
        return False
    return gpudecode.tool_decodes_bitstreams(metrics.vmafx_tool(config.load_paths()).resolve())


def vmafx_direct(source: Path, distorted: list[str], shown: YuvFormat, frames: int,
                 work: Path, nvdec: bool = False) -> dict:
    """One VMAFx run of `source`'s first `frames` frames against the `distorted` input
    arguments: VMAF v1, MS-SSIM and PSNR on CUDA, in the record layout."""
    from nceval import config, gpudecode, metrics  # the repository's nceval: the PC only
    paths = config.load_paths()
    report_path = work / "vmafx.json"
    argv = [*metrics.vmafx_command(paths), "-r", str(source), *distorted,
            "-w", str(shown.width), "-h", str(shown.height), "-p", "420", "-b", "8",
            "--frame_cnt", str(frames), "--model", metrics.vmaf_v1_model_argument(paths, shown),
            "--feature", "float_ms_ssim", "--feature", "psnr", "--backend", "cuda",
            "--precision", "max", "--json", "-o", str(report_path), "-q"]
    proc = subprocess.run(argv, capture_output=True)
    if nvdec and proc.returncode == gpudecode.UNSUPPORTED_STATUS:
        lines = proc.stderr.decode(errors="replace").strip().splitlines()
        raise NvdecRefused(lines[-1] if lines else "unsupported")
    if nvdec and proc.returncode:
        # Not the stream: the scorer's NVDEC path failed (2026-12-10: a fence leak in the
        # server refused 2,832 streams of a history pass). This stream and the rest of the
        # pass decode on the CPU; the summary names the failure.
        lines = proc.stderr.decode(errors="replace").strip().splitlines()
        disable_nvdec(f"exit {proc.returncode}: {lines[-1] if lines else 'no message'}")
        raise NvdecRefused(f"NVDEC path failed (exit {proc.returncode}); CPU decode")
    if proc.returncode:
        raise StreamRefusal(f"{Path(argv[0]).name} exit {proc.returncode}: "
                            f"{proc.stderr[-300:].decode(errors='replace')}")
    report = json.loads(report_path.read_text())
    if nvdec and len(report.get("frames", [])) != frames:
        # the CPU decode's V9 check decides what such a stream is
        raise NvdecRefused(f"NVDEC showed {len(report.get('frames', []))} of {frames} pictures")
    metrics.check_vmafx_report(report, frames, ms_ssim=True)
    rows = [f["metrics"] for f in sorted(report["frames"], key=lambda f: f["frameNum"])]
    per_frame = {"vmaf_v1": [metrics._libvmaf_printed(r["vmaf_v1"]) for r in rows],
                 "ms_ssim": [float(r["float_ms_ssim"]) for r in rows]}
    for theirs, ours in VMAFX_PSNR_FEATURES.items():
        per_frame[ours] = [min(metrics.PSNR_CAP_DB, float(r[theirs])) for r in rows]
    pooled = {k: sum(v) / len(v) for k, v in per_frame.items()}
    pooled["vmaf_v1"] = metrics._libvmaf_printed(report["pooled_metrics"]["vmaf_v1"]["mean"])
    return {"pooled": {k: pooled[k] for k in METRIC_KEYS},
            "per_frame": {k: per_frame[k] for k in METRIC_KEYS}, "metrics_backend": VMAFX_BACKEND}


def picture_metrics(source: Path, raw: Path, shown: YuvFormat, frames: int, fps: float,
                    work: Path, backend: str = LIBVMAF_BACKEND) -> dict:
    """The headline metrics (METRIC_KEYS, per frame and pooled) of the decoded pictures `raw`
    (`frames` of them, at the shown size) against `source`'s first `frames` frames: the one
    place quality is computed from a decode, for the benchmark (`score`) and for every other
    tool that scores a stream (owner, 2026-12-09: one scoring path; nceval.svc_chart scores
    each SVC operating point's decode here). `work` holds the backend's report."""
    if backend == VMAFX_BACKEND:
        if direct_metrics():
            return gpu_metrics_direct(source, raw, shown, frames, work)
        return gpu_metrics(source, raw, shown, frames, fps)
    return vmaf(source, raw, shown, work)


def picture_psnr(source: Path, raw: Path, shown: YuvFormat, frames: int):
    """PSNR per plane and PSNR-YUV (an nceval Measurement) of the decoded pictures `raw`
    (`frames` of them) against `source`'s first `frames`, on the CPU with no GPU slot: the
    PSNR-only score (nceval.losssim's start-up grid), the same per-plane PSNR as the full
    score's frame pipe."""
    from nceval import metrics  # the repository's nceval: the PC only
    return metrics.score_files(source, raw, shown, 0.0, None,
                               lambda spec: [metrics.PsnrMetric(spec)], frames=frames)


# --- the standards lens's metric profiles (nceval.ctc) ------------------------------------
# The lens reports the AOM CTC's own figures, so it keeps their tools and units: libvmaf's
# `--aom_ctc v6.0` set (PSNR with its min_sse, MS-SSIM in dB, PSNR-HVS, CIEDE2000, CAMBI, VMAF
# and VMAF NEG) or the lean set (what Weighted and J read), plus VMAF v1, and XPSNR from our
# VMAFx build on the CPU. Their invocation and reading live here, with the other scores; the
# lens's worker (eval/nceval/ctc/worker.py, which imports this file staged beside it) owns
# only the decoders, the shown timeline, conformance and timing.

#: The lens's metric profiles: "ctc" the published set, "lean" a quarter of its CPU.
LENS_PROFILES = ("ctc", "lean")
#: The lean set's features: `--aom_ctc v6.0`'s own PSNR and MS-SSIM settings (libvmaf v3.2.1
#: tools/cli_parse.c, aom_ctc_v6_0).
LENS_LEAN_PSNR = "psnr=reduced_hbd_peak=true:enable_apsnr=true:min_sse=0.5"
LENS_LEAN_MS_SSIM = "float_ms_ssim=enable_db=true:clip_db=true"
#: Sequence means kept per stream; per-frame values are kept for PSNR only.
LENS_MEAN_METRICS = ("psnr_y", "psnr_cb", "psnr_cr", "float_ssim", "float_ms_ssim", "ciede2000",
                     "psnr_hvs", "cambi", "vmaf", "vmaf_neg", "vmaf_v1")
LENS_PER_FRAME = ("psnr_y", "psnr_cb", "psnr_cr")
LENS_XPSNR_FEATURES = ("xpsnr_y", "xpsnr_cb", "xpsnr_cr")


class LensScorer:
    """The lens's scores of one stream of shown pictures, written frame by frame (`write`):
    libvmaf with `profile`'s features and the VMAF v1 model at `model`, and, given `xpsnr`
    (a VMAFx build's tools/vmaf), XPSNR per frame and plane. `close` ends the input;
    `result` waits and returns the record (`means`, `overall_psnr`, `per_frame`,
    `scored_frames`, and `xpsnr_per_frame` when scored). Reports go to `stem`.vmaf.json /
    .xpsnr.json and are removed once read."""

    def __init__(self, profile: str, source: str, width: int, height: int, fps: float,
                 stem: Path, vmaf: str, model: str, xpsnr: str | None = None):
        if profile not in LENS_PROFILES:
            raise ValueError(f"unknown lens profile {profile!r} ({', '.join(LENS_PROFILES)})")
        stem.parent.mkdir(parents=True, exist_ok=True)
        self.report = Path(f"{stem}.vmaf.json")
        self.xpsnr_report = Path(f"{stem}.xpsnr.json") if xpsnr else None
        geometry = ["-w", str(width), "-h", str(height), "-p", "420", "-b", "8"]
        named = f"path={model}:name=vmaf_v1"
        if profile == "lean":
            features = ["--feature", LENS_LEAN_PSNR, "--feature", LENS_LEAN_MS_SSIM]
        else:
            features = ["--aom_ctc", "v6.0"]
            named += f":cambi.enc_width={width}:cambi.enc_height={height}:cambi.enc_bitdepth=8"
        self.processes = [self._spawn([vmaf, "-r", source, "-d", "/dev/stdin", *geometry,
                                       *features, "--model", named, "--threads", "1",
                                       "--json", "-o", str(self.report), "-q"])]
        if xpsnr:
            self.processes.append(self._spawn(
                [xpsnr, "-r", source, "-d", "/dev/stdin", *geometry, "--no_prediction",
                 "--feature", f"xpsnr=fps={fps:g}", "--backend", "cpu", "--precision", "max",
                 "--json", "-o", str(self.xpsnr_report), "-q"]))

    @staticmethod
    def _spawn(argv: list[str]) -> subprocess.Popen:
        return subprocess.Popen(argv, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL,
                                stderr=subprocess.DEVNULL)

    def write(self, frame: bytes) -> None:
        for process in self.processes:
            process.stdin.write(frame)

    def close(self) -> None:
        for process in self.processes:
            process.stdin.close()

    def result(self) -> dict:
        for process in self.processes:
            if process.wait() != 0:
                raise RuntimeError(f"{Path(process.args[0]).name} exit {process.returncode}")
        data = json.loads(self.report.read_text())
        frames = sorted(data["frames"], key=lambda f: f["frameNum"])
        pooled = data["pooled_metrics"]
        record = {"means": {m: pooled[m]["mean"] for m in LENS_MEAN_METRICS if m in pooled},
                  "overall_psnr": data["aggregate_metrics"],
                  "per_frame": {m: [f["metrics"][m] for f in frames] for m in LENS_PER_FRAME},
                  "scored_frames": len(frames)}
        self.report.unlink()
        if self.xpsnr_report is not None:
            rows = sorted(json.loads(self.xpsnr_report.read_text())["frames"],
                          key=lambda f: f["frameNum"])
            record["xpsnr_per_frame"] = {m: [f["metrics"][m] for f in rows]
                                         for m in LENS_XPSNR_FEATURES}
            self.xpsnr_report.unlink()
        return record


def window_pooled(rec: dict, job: dict) -> dict[str, dict[str, float]]:
    """{frames: pooled metrics} for each window of the job shorter than its encode (the job's
    `windows`, BP-4.0 D7; JSON keys, so the frames are text): libvmaf's pooled value is the
    per-frame mean, so a window's is the mean of its first frames' scores. The one definition:
    the report computes it the same way for a record scored before it was stored."""
    per_frame, frames = perframe.frames(rec), job["frames"]
    return {str(n): {k: float(np.mean(per_frame[k][:n])) for k in METRIC_KEYS if per_frame.get(k)}
            for n in job.get("windows") or [frames]
            if n != frames and per_frame and len(rec["frame_bytes"]) >= n}


def score(encode: dict, job: dict, clips: Path, out: Path, cross: bool,
          backend: str = LIBVMAF_BACKEND, ours: Path | None = None) -> dict:
    stream = out / encode["stream"]
    data = stream.read_bytes()
    codec = Codec(job["codec"])
    shown = YuvFormat(job["w"], job["h"])
    rec = {"id": encode["id"], "family": encode["family"], "series": encode["series"],
           "start_unix": round(time.time(), 1),
           "stream_sha256": sha256(data), "frame_bytes": frame_bytes(stream, codec, data)}
    if rec["stream_sha256"] != encode["stream_sha256"]:
        raise StreamRefusal("V23: the stream is not the one the encode stage recorded")
    try:  # a probe failure is recorded, and the report refuses the point on it (V29)
        rec["structure"] = streamcheck.structure(stream, job["codec"])
    except (ValueError, IndexError) as why:
        rec["structure"] = {"probe": "failed", "error": str(why)[-200:]}
    # the decoded files live on the clips' tmpfs, in memory (2026-11-24: written to a 40 GB
    # root disk, 90 workers' 1080p decodes filled it and the scoring boxes stalled)
    work = clips / "work" / encode["id"].replace("/", "_").replace("|", "_")
    work.mkdir(parents=True, exist_ok=True)
    try:
        dropping = job["family"].endswith(DROP_SUFFIX)
        slots = drop_slots(encode, job, codec, data) if dropping else []
        num, den = (int(x) for x in job["fps"].split("/"))
        source = clips / f"{job['input']}.yuv"
        measured = None
        if nvdec_eligible(codec, backend, cross):
            try:
                measured = nvdec_metrics(source, stream, codec, shown, job["frames"],
                                         slots if dropping else None, work)
                rec.update({"decoder": "nvdec", "coded_small_frames": 0})
            except NvdecRefused as why:
                rec["nvdec_refused"] = str(why)[-200:]
        if measured is None:
            measured = decoded_metrics(rec, stream, codec, shown, job, slots, source, num / den,
                                       work, cross, backend, ours)
        if dropping:
            rec["dropped_frames"] = job["frames"] - len(slots)
            rec["frame_bytes"] = bytes_per_slot(rec["frame_bytes"], slots, job["frames"])
        rec.update(measured)
        rec["window_pooled"] = window_pooled(rec, job)
        rec["end_unix"] = round(time.time(), 1)  # for the driver's measured rates
    finally:
        for f in work.iterdir():
            f.unlink()
        work.rmdir()
    return rec


def decoded_metrics(rec: dict, stream: Path, codec: Codec, shown: YuvFormat, job: dict,
                    slots: list[int], source: Path, fps: float, work: Path, cross: bool,
                    backend: str, ours: Path | None) -> dict:
    """The metrics of the stream decoded on the CPU (`decode`) into memory, the decode held
    in DECODE_BUDGET while it lives; `rec` gains the decoder's fields."""
    raw, memfd, held = work / "dec.yuv", None, 0
    if DECODE_BUDGET is not None:
        held = shown.luma_size * 3 // 2 * job["frames"] + PC_WORKER_OVERHEAD_BYTES
        DECODE_BUDGET.acquire(held)
    if os.environ.get(DECODE_IN_MEMORY_ENV) == "1":
        # the PC has no tmpfs for this, and its disk measured 38 MB/s at 91 % busy under 16
        # decodes (2026-11-26): the decode goes to an anonymous memory file instead, freed
        # when its stream is scored (bounded by the workers and the scope's MemoryMax)
        memfd = memory_file("nanocodec-dec")
        raw = Path(f"/proc/{os.getpid()}/fd/{memfd}")
    try:
        sizes, fields = decode(stream, codec, shown, raw, len(slots) if slots else job["frames"],
                               work, ours)
        rec.update(fields)
        frame = shown.luma_size * 3 // 2
        if slots:
            fill_dropped(raw, slots, frame, job["frames"])
        decoded = raw.stat().st_size // frame
        if decoded != job["frames"]:
            raise StreamRefusal(f"V9: decoded {decoded} frames of {job['frames']}")
        rec["coded_small_frames"] = sum(size != (shown.width, shown.height) for size in sizes)
        if cross and not rec["coded_small_frames"]:
            cross_decode(stream, codec, shown, work, ours)
            rec["cross_decoded"] = True
        return picture_metrics(source, raw, shown, job["frames"], fps, work, backend)
    finally:
        if memfd is not None:
            os.close(memfd)
        if held:
            DECODE_BUDGET.release(held)


#: Seconds between heartbeat lines: the driver's stall watch stops a box silent for 5 min, and
#: on 2026-11-24 five c7a.24xlarge boxes scoring 1080p AOM-CTC streams at 90 workers went
#: over 5 min between completions. Each line carries the box's load, so a slow box shows why.
HEARTBEAT_S = 60


def box_load(out: Path) -> str:
    """Free memory, free space under `out` (the work files' disk), the load average, and the
    MB written to disks since boot."""
    mem = dict(line.split(":", 1) for line in Path("/proc/meminfo").read_text().splitlines())
    free_gb = int(mem["MemAvailable"].split()[0]) / 2**20
    disk = os.statvfs(out)
    written = sum(int((dev / "stat").read_text().split()[6])  # sectors written, whole disks
                  for dev in Path("/sys/block").iterdir()
                  if not dev.name.startswith(("loop", "ram"))) * 512 / 1e6
    return (f"mem {free_gb:.0f} GB free, disk {disk.f_bavail * disk.f_frsize / 1e9:.1f} GB free, "
            f"load {Path('/proc/loadavg').read_text().split()[0]}, written {written:.0f} MB")


def heartbeat(out: Path) -> None:
    """Print a line with the box's load every HEARTBEAT_S seconds while scoring runs."""
    def beat() -> None:
        while True:
            time.sleep(HEARTBEAT_S)
            print(f"alive: {box_load(out)}", flush=True)
    threading.Thread(target=beat, daemon=True).start()


#: Memory per scoring worker beyond its decoded files (libvmaf's frame buffers and features,
#: the decoder): a generous bound, so the cap errs towards fewer workers.
WORKER_OVERHEAD_BYTES = 1 << 30
#: A PC worker beside its decode: the thread, its decoder and the VMAFx client.
PC_WORKER_OVERHEAD_BYTES = 256 << 20
#: Memory kept free for the system and the clips still to be read.
MEMORY_MARGIN_BYTES = 8 << 30


def worker_cap(requested: int, jobs: list[dict], meminfo: str | None = None,
               cpus: int | None = None) -> int:
    """The workers that fit in memory: each holds up to two decodes of its stream (the decode
    and a cross-decode) on tmpfs, plus WORKER_OVERHEAD_BYTES."""
    if not jobs:
        return 1
    decoded = max(j["w"] * j["h"] * 3 // 2 * j["frames"] for j in jobs)
    text = meminfo if meminfo is not None else Path("/proc/meminfo").read_text()
    mem = dict(line.split(":", 1) for line in text.splitlines())
    available = int(mem["MemAvailable"].split()[0]) * 1024 - MEMORY_MARGIN_BYTES
    if os.environ.get(MEMORY_BUDGET_ENV):
        # a pass running inside a memory-capped unit (the PC): its decodes fit that cap, not
        # the machine's free memory (2026-11-26: an uncapped pass took the terminal to an OOM)
        available = min(available, int(os.environ[MEMORY_BUDGET_ENV]))
    cpus = cpus or os.cpu_count() or 1
    requested = min(requested, cpus) if requested else cpus  # 0: one worker per CPU
    if os.environ.get(MEMORY_BUDGET_ENV) and os.environ.get(DECODE_IN_MEMORY_ENV) == "1":
        # the PC: each stream takes its own decode's bytes from DECODE_BUDGET while it scores,
        # so the workers are not all sized for the pass's largest stream (2026-11-26: four
        # 600-frame clips held a whole VC-1K pass to one worker per process)
        return max(1, requested)
    per_worker = 2 * decoded + WORKER_OVERHEAD_BYTES
    return max(1, min(requested, available // per_worker))


class ByteBudget:
    """Bytes of in-memory decodes held at once (MEMORY_BUDGET_ENV); a stream larger than the
    whole budget still runs, alone."""

    def __init__(self, total: int) -> None:
        self.total, self.used, self.holders, self.waiting = total, 0, 0, 0
        self.cond = threading.Condition()

    def acquire(self, n: int) -> None:
        with self.cond:
            self.waiting += 1
            while self.used and self.used + n > self.total:
                self.cond.wait()
            self.waiting -= 1
            self.used += n
            self.holders += 1

    def release(self, n: int) -> None:
        with self.cond:
            self.used -= n
            self.holders -= 1
            self.cond.notify_all()


DECODE_BUDGET: ByteBudget | None = None


class PassRate:
    """The pass's rate (nceval.scoringspeed): a line every REPORT_EVERY_S and at the end, and
    a WARNING when the GPU's scoring stays far under the PC's reference rate (vmafx backend
    only: the reference is the GPU's, judged on every pass's completions in the interval,
    from the machine-wide CompletionLedger each stream is recorded in)."""

    def __init__(self, workers: int, backend: str) -> None:
        gpu = backend == VMAFX_BACKEND
        self.ledger = CompletionLedger.machine() if gpu else None
        self.watch = RateWatch(REFERENCE_FRAMES_PER_S if gpu else None, self.ledger)
        self.workers, self.streams, self.frames, self.busy = workers, 0, 0, 0
        self.lock = threading.Lock()
        self.started = time.monotonic()
        if gpu:
            from nceval.scoringspeed import server_cpu_probe
            self.server_cpu = server_cpu_probe()
        else:
            self.server_cpu = lambda: "n/a (libvmaf)"

    def score(self, *args) -> dict:
        """`score(*args)`, counted as a worker in use while it runs."""
        with self.lock:
            self.busy += 1
        try:
            rec = score(*args)
        finally:
            with self.lock:
                self.busy -= 1
        frames = len(perframe.frames(rec).get("vmaf_v1", []))
        with self.lock:
            self.streams += 1
            self.frames += frames
        if self.ledger is not None:
            self.ledger.record(frames)
        return rec

    def report(self) -> None:
        with self.lock:
            streams, frames, busy = self.streams, self.frames, self.busy
        line, warn = self.watch.report(streams, frames, time.monotonic() - self.started)
        server_cpu = self.server_cpu()  # sampled every report: its share is per interval
        # a worker waiting for the decode budget is not scoring
        waiting = DECODE_BUDGET.waiting if DECODE_BUDGET else 0
        in_use = busy - waiting
        print(f"{line}; workers: {in_use} scoring, {waiting} waiting for memory, of "
              f"{self.workers}", flush=True)
        if warn:
            print(warning_line(in_use, self.workers, server_cpu, self.watch.reference),
                  flush=True)

    def start(self) -> None:
        def beat() -> None:
            while True:
                time.sleep(REPORT_EVERY_S)
                self.report()
        threading.Thread(target=beat, daemon=True).start()


def main() -> int:
    global BIN  # --bin: the scoring tools' directory, read by decode_argv and vmaf
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--encodes", type=Path, required=True)
    ap.add_argument("--jobs", type=Path, required=True)
    ap.add_argument("--clips", type=Path, required=True)
    ap.add_argument("--out", type=Path, required=True, help="the encode stage's output dir")
    ap.add_argument("--workers", type=int, default=None,
                    help="streams scored at once; 0: one per CPU (a scoring box); default: "
                         "as many as the machine can take now (nceval.scoringspeed)")
    ap.add_argument("--cross-sample", type=float, default=0.0,
                    help="share of streams cross-decoded (V10); 0 in benchmark runs (D18: "
                         "conformance is proved by the landing check, not the benchmark)")
    ap.add_argument("--bin", type=Path, default=BIN,
                    help="the decoders, `vmaf` and its model (default: bin/ beside this file)")
    ap.add_argument("--metrics-backend", choices=(LIBVMAF_BACKEND, VMAFX_BACKEND),
                    default=LIBVMAF_BACKEND)
    a = ap.parse_args()
    BIN = a.bin
    if a.metrics_backend == VMAFX_BACKEND:
        os.environ["NC_METRICS_BACKEND"] = "vmafx-cuda"  # nceval.metrics: never the CPU
        # the PC decodes into memory, bounded by MEMORY_BUDGET_ENV (DECODE_IN_MEMORY_ENV); only
        # the dev screens set it until 2026-12-03, and pool_ab's passes, sized for decode files
        # on disk, ran 3 workers instead of the count asked for
        os.environ.setdefault(DECODE_IN_MEMORY_ENV, "1")
    heartbeat(a.out)
    jobs = {j["id"]: j for j in json.loads(a.jobs.read_text())}
    # one per id (a re-coded job's two records name the same stream; scoring both at once would
    # share a work dir)
    encodes = list({r["id"]: r for r in map(json.loads, a.encodes.read_text().splitlines())
                    if "stream" in r and "canary" not in r and "reference" not in r
                    and "check" not in r}.values())  # BP-4 check sets: timing checks only
    rng = random.Random("cross-sample")
    cross = {r["id"]: rng.random() < a.cross_sample
             for r in encodes}
    requested = a.workers
    if requested is None:
        requested, why = scoring_workers()
        print(why, flush=True)
    workers = worker_cap(requested, [jobs[r["id"]] for r in encodes])
    global DECODE_BUDGET
    if os.environ.get(MEMORY_BUDGET_ENV) and os.environ.get(DECODE_IN_MEMORY_ENV) == "1":
        DECODE_BUDGET = ByteBudget(int(os.environ[MEMORY_BUDGET_ENV]))
    ours, why = scoring_decoder()
    print(why, flush=True)
    print(f"scoring {len(encodes)} streams with {workers} workers", flush=True)
    rate = PassRate(workers, a.metrics_backend)
    rate.start()
    refused = scored = 0
    decoders: dict[str, collections.Counter] = collections.defaultdict(collections.Counter)
    refusals: list[tuple[str, str]] = []
    nvdec_refusals: list[tuple[str, str]] = []
    with open(a.out / "scores.jsonl", "a") as log, \
            concurrent.futures.ThreadPoolExecutor(workers) as pool:
        futures = {pool.submit(rate.score, r, jobs[r["id"]], a.clips, a.out, cross[r["id"]],
                               a.metrics_backend, ours): r
                   for r in encodes}
        for done in concurrent.futures.as_completed(futures):
            try:
                rec = done.result()
            except (StreamRefusal, subprocess.CalledProcessError) as why:
                refused += 1
                rec = {"id": futures[done]["id"], "refused": str(why)}
            except Exception:
                # a scorer failure (2026-11-26: the MPS daemon gone, every VMAFx job failing)
                # stops the pass at once; leaving the pool to drain hid it for many minutes
                pool.shutdown(wait=False, cancel_futures=True)
                raise
            log.write(json.dumps(perframe.packed(rec)) + "\n")
            log.flush()
            if "decoder" in rec:
                decoders[rec["family"]][rec["decoder"]] += 1
            if "ours_refused" in rec:
                refusals.append((rec["id"], rec["ours_refused"]))
            if "nvdec_refused" in rec:
                nvdec_refusals.append((rec["id"], rec["nvdec_refused"]))
            scored += 1
            if scored % PROGRESS_EVERY == 0 or scored == len(encodes):
                print(f"scored {scored}/{len(encodes)}", flush=True)  # the driver's stall watch
    rate.report()
    print(f"decoders by family (ours = {ours or 'none'}):", flush=True)
    for family, used in sorted(decoders.items()):
        print(f"  {family}: " + ", ".join(f"{n} {d}" for d, n in used.most_common()),
              flush=True)
    for stream_id, why in refusals[:REFUSALS_SHOWN]:
        print(f"  ours refused: {stream_id}: {why}", flush=True)  # a decoder gap to fix
    if len(refusals) > REFUSALS_SHOWN:
        print(f"  ours refused {len(refusals)} streams in all (scores.jsonl: ours_refused)",
              flush=True)
    if NVDEC_DISABLED:
        print(f"  NVDEC turned off mid-pass: {NVDEC_DISABLED}", flush=True)
    for stream_id, why in nvdec_refusals[:REFUSALS_SHOWN]:
        print(f"  nvdec refused: {stream_id}: {why}", flush=True)  # decoded on the CPU
    if len(nvdec_refusals) > REFUSALS_SHOWN:
        print(f"  nvdec refused {len(nvdec_refusals)} streams in all (scores.jsonl: "
              f"nvdec_refused)", flush=True)
    if refused:
        print(f"refused: {refused} streams (scores.jsonl says why)", file=sys.stderr)
    return 1 if refused else 0


if __name__ == "__main__":
    sys.exit(main())

"""The GPU decode of stored streams (nceval.gpudecode): its arguments, and, on a PC with the
GPU and a VMAFx build that decodes bitstreams, identity with the CPU decode: the same scores
for every frame of every feature, held frames included."""

from __future__ import annotations

import json
import subprocess

import numpy as np
import pytest

from nceval import config, gpudecode, metrics
from nceval.codecs import Codec
from nceval.yuv import YuvFormat


def test_nvdec_takes_the_four_codecs_it_decodes():
    assert {c for c in Codec if gpudecode.nvdec_codec(c)} == {Codec.H264, Codec.HEVC,
                                                              Codec.AV1, Codec.VP9}


def test_the_distorted_input_becomes_the_bitstream(tmp_path):
    stream, slots = tmp_path / "s.ivf", tmp_path / "s.slots"
    assert gpudecode.distorted_arguments(stream, Codec.AV1) == [
        "-d", str(stream), "--distorted-codec", "av1"]
    assert gpudecode.distorted_arguments(stream, Codec.VP9, slots)[-2:] == [
        "--distorted-slots", str(slots)]
    with pytest.raises(ValueError):
        gpudecode.distorted_arguments(stream, Codec.VVC)


def test_slots_are_written_one_per_line_and_checked(tmp_path):
    path = gpudecode.write_slots(tmp_path / "s", [0, 1, 3, 3, 7])
    assert path.read_text() == "0\n1\n3\n3\n7\n"
    for bad in ([], [1, 2], [0, 2, 1]):
        with pytest.raises(ValueError):
            gpudecode.write_slots(tmp_path / "bad", bad)


def test_the_switch_turns_the_gpu_decode_off(monkeypatch):
    monkeypatch.delenv(gpudecode.DISABLE_ENV, raising=False)
    assert gpudecode.enabled()
    monkeypatch.setenv(gpudecode.DISABLE_ENV, "0")
    assert not gpudecode.enabled()


# --- identity on the GPU ------------------------------------------------------------------

FMT = YuvFormat(320, 240)
FRAMES = 36
CODED = 30  # the held-frame case codes this many and shows them over FRAMES slots
HELD_SLOTS = list(range(10)) + [13 + i for i in range(CODED - 10)]


def _gpu_tools():
    """The VMAFx build that decodes bitstreams and our CLI, or a reason to skip."""
    paths = config.load_paths()
    try:
        tool = metrics.vmafx_tool(paths)
    except FileNotFoundError as missing:
        pytest.skip(str(missing))
    if not gpudecode.tool_decodes_bitstreams(tool):
        pytest.skip(f"{tool} does not decode bitstreams (set NC_VMAFX to a serve8+ build)")
    nanocodec = paths.nanocodec_bin / "nanocodec"
    if not nanocodec.is_file():
        pytest.skip(f"no nanocodec CLI at {nanocodec} (NC_NANOCODEC_BIN)")
    return paths, tool, nanocodec


def _clip(path):
    """A moving gradient with noise: every VMAF v1 feature scores something."""
    rng = np.random.default_rng(7)
    y, x = np.mgrid[0:FMT.height, 0:FMT.width]
    frames = []
    for t in range(FRAMES):
        luma = (x * 0.6 + y * 0.3 + 4 * t) % 220 + rng.integers(0, 24, (FMT.height, FMT.width))
        chroma = np.full((FMT.height // 2, FMT.width // 2), 128 + t % 16)
        frames += [luma.astype(np.uint8).tobytes(), chroma.astype(np.uint8).tobytes(),
                   (255 - chroma).astype(np.uint8).tobytes()]
    path.write_bytes(b"".join(frames))


def _score(tool, paths, reference, distorted_args, report):
    subprocess.run([str(tool), "-r", str(reference), *distorted_args, "-w", str(FMT.width),
                    "-h", str(FMT.height), "-p", "420", "-b", "8", "--frame_cnt", str(FRAMES),
                    "--model", metrics.vmaf_v1_model_argument(paths, FMT),
                    "--feature", "float_ms_ssim", "--feature", "psnr", "--backend", "cuda",
                    "--precision", "max", "-q", "--json", "-o", str(report)], check=True,
                   capture_output=True)
    data = json.loads(report.read_text())
    return sorted(data["frames"], key=lambda f: f["frameNum"]), data["pooled_metrics"]


@pytest.mark.parametrize("codec,held", [(Codec.H264, False), (Codec.HEVC, False),
                                        (Codec.AV1, False), (Codec.VP9, False),
                                        (Codec.H264, True), (Codec.AV1, True)])
def test_gpu_decode_scores_as_the_cpu_decode(tmp_path, codec, held):
    paths, tool, nanocodec = _gpu_tools()
    reference, stream = tmp_path / "ref.yuv", tmp_path / f"s{codec.bitstream_suffix}"
    _clip(reference)
    coded = CODED if held else FRAMES
    subprocess.run([str(nanocodec), "encode", "--codec", codec.value, "--input", str(reference),
                    "--width", str(FMT.width), "--height", str(FMT.height), "--fps", "30",
                    "--frames", str(coded), "--qp", "30", "--output", str(stream)],
                   check=True, capture_output=True)
    decoded = tmp_path / "dec.yuv"
    subprocess.run([str(nanocodec), "decode", "--codec", codec.value, "--input", str(stream),
                    "--output", str(decoded)], check=True, capture_output=True)
    slots = gpudecode.write_slots(tmp_path / "slots", HELD_SLOTS) if held else None
    if held:  # the host's timeline, as score.py's fill_dropped shows it
        size = FMT.luma_size * 3 // 2
        pictures = decoded.read_bytes()
        shown, k = [], 0
        for slot in range(FRAMES):
            while k + 1 < CODED and HELD_SLOTS[k + 1] <= slot:
                k += 1
            shown.append(pictures[k * size:(k + 1) * size])
        decoded.write_bytes(b"".join(shown))
    cpu = _score(tool, paths, reference, ["-d", str(decoded)], tmp_path / "cpu.json")
    gpu = _score(tool, paths, reference, gpudecode.distorted_arguments(stream, codec, slots),
                 tmp_path / "gpu.json")
    assert [f["metrics"] for f in gpu[0]] == [f["metrics"] for f in cpu[0]]
    assert gpu[1] == cpu[1]
    assert len(gpu[0]) == FRAMES

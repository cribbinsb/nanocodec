#!/usr/bin/env python3
"""Verify fully native VP9 keyframes against FFmpeg-native and libvpx.

Build `cargo build -p nc-vp9 --example intra_frame`, then pass --encoder.
Checks source equality for lossless, and encoder/own/external reconstruction
agreement at every quantizer. No quality DB writes or retained raw scratch.
"""
import argparse
from pathlib import Path
import struct
import subprocess
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "eval"))
from nceval.codecs import Codec
from nceval.config import load_paths
from nceval.conformance import check_stream
from nceval.yuv import YuvFormat


def content(width, height, kind):
    size = width * height * 3 // 2
    if kind in ("black", "white", "gray"):
        return bytes([{"black": 0, "white": 255, "gray": 128}[kind]]) * size
    if kind == "noise":
        state, output = 17, bytearray()
        for _ in range(size):
            state ^= (state << 13) & 0xffffffff
            state ^= state >> 17
            state ^= (state << 5) & 0xffffffff
            output.append(state & 255)
        return bytes(output)
    return (bytes((5*x + 3*y) % 256 for y in range(height) for x in range(width))
            + bytes([100]) * (width * height // 4) + bytes([155]) * (width * height // 4))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--encoder", type=Path, required=True)
    args = parser.parse_args()
    cases = [(8, 8), (16, 16), (72, 40), (128, 72)]
    passed = 0
    with tempfile.TemporaryDirectory(prefix="nc-vp9-intra-") as directory:
        root = Path(directory)
        for width, height in cases:
            for kind in ("black", "white", "gray", "ramp", "noise"):
                source = content(width, height, kind)
                (root / "source.yuv").write_bytes(source)
                for qindex in (0, 1, 100, 255):
                    result = subprocess.run([str(args.encoder.resolve()), str(width), str(height),
                        str(root / "source.yuv"), str(root / "out"), str(qindex)],
                        capture_output=True, text=True)
                    if result.returncode:
                        raise RuntimeError(f"{width}x{height} {kind} q{qindex}: {result.stderr}")
                    reconstruction = (root / "out.recon.yuv").read_bytes()
                    assert reconstruction == (root / "out.decoded.yuv").read_bytes()
                    if qindex == 0:
                        assert reconstruction == source, "lossless reconstruction differs from input"
                    packet = (root / "out.vp9").read_bytes()
                    ivf = struct.pack("<4sHH4sHHIIII", b"DKIF", 0, 32, b"VP90", width, height, 30, 1, 1, 0)
                    (root / "out.ivf").write_bytes(ivf + struct.pack("<IQ", len(packet), 0) + packet)
                    gate = check_stream(root / "out.ivf", Codec.VP9, YuvFormat(width, height), 1,
                        root / "gate", load_paths(), root / "out.recon.yuv")
                    if not gate.passed:
                        raise RuntimeError(f"{width}x{height} {kind} q{qindex}: {gate.reason}")
                    passed += 1
            print(f"PASS {width}x{height}: five contents, four quantizers")
    print(f"{passed} fully native packets: encoder, own decoder, libvpx and FFmpeg agree")


if __name__ == "__main__":
    main()

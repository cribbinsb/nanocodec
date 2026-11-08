#!/usr/bin/env python3
"""Check native VP9 header re-emission against libvpx and FFmpeg-native decoding.

Build `cargo build -p nc-vp9 --example rewrite_keyframe` first and supply its
path with --rewriter. No results are added to the quality DB. All raw scratch
and bitstreams are deleted on exit. This is correctness, not a speed benchmark.
"""
from pathlib import Path
import argparse
import struct
import subprocess
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "eval"))
from nceval.clips import Clip
from nceval.codecs import Codec
from nceval.config import load_paths
from nceval.conformance import check_stream
from nceval.encoders.anchors import LibvpxRealtime
from nceval.encoders.base import CodingStructure, EncodeJob
from nceval.yuv import YuvFormat


def run(rewriter: Path, width: int, height: int, quantizer: int):
    with tempfile.TemporaryDirectory(prefix="nc-vp9-header-") as directory:
        root = Path(directory)
        source = bytearray()
        for frame in range(5):
            source.extend((x * 5 + y * 3 + frame * 11) % 256
                          for y in range(height) for x in range(width))
            source.extend(bytes([100 + frame]) * (width * height // 4))
            source.extend(bytes([155 - frame]) * (width * height // 4))
        (root / "input.yuv").write_bytes(source)
        clip = Clip("synthetic", root / "input.yuv", width, height, 30, 5,
                    0, "synthetic", "train")
        job = EncodeJob(clip, quantizer, CodingStructure(3), 5, root / "original.ivf")
        paths = load_paths()
        proc = subprocess.run(LibvpxRealtime(8).command(job, paths), capture_output=True, text=True)
        if proc.returncode:
            raise RuntimeError(proc.stderr)
        fmt = YuvFormat(width, height)
        original = check_stream(job.bitstream, Codec.VP9, fmt, 5, root / "original", paths)
        if not original.passed:
            raise RuntimeError(original.reason)
        data = job.bitstream.read_bytes()
        assert data[:4] == b"DKIF" and data[8:12] == b"VP90"
        rewritten, cursor, count = bytearray(data[:32]), 32, 0
        while cursor < len(data):
            size, timestamp = struct.unpack_from("<IQ", data, cursor)
            packet = data[cursor + 12:cursor + 12 + size]
            assert len(packet) == size
            if not packet[0] & 4:  # Profile 0, no show-existing: keyframe bit
                (root / "in.vp9").write_bytes(packet)
                proc = subprocess.run([str(rewriter), str(root / "in.vp9"), str(root / "out.vp9")],
                                      capture_output=True, text=True)
                if proc.returncode:
                    raise RuntimeError(proc.stderr)
                packet = (root / "out.vp9").read_bytes()
                count += 1
            rewritten.extend(struct.pack("<IQ", len(packet), timestamp))
            rewritten.extend(packet)
            cursor += 12 + size
        assert count == 2, f"expected keyframes at 0 and 3, got {count}"
        output = root / "rewritten.ivf"
        output.write_bytes(rewritten)
        gate = check_stream(output, Codec.VP9, fmt, 5, root / "rewritten", paths,
                            recon_yuv=original.decoded_yuv)
        if not gate.passed:
            raise RuntimeError(gate.reason)
        print(f"PASS {width}x{height} q={quantizer}: {count} native headers, five frames exact")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--rewriter", type=Path, required=True)
    args = parser.parse_args()
    for width, height, quantizer in [(64, 48, 0), (64, 48, 40), (510, 34, 40), (514, 34, 63)]:
        run(args.rewriter.resolve(), width, height, quantizer)


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
"""Verify fully native VP9 keyframes against FFmpeg-native and libvpx.

Build `cargo build -p nc-vp9 --example intra_frame`, then pass --encoder.
Checks source equality for lossless, and encoder/own/external reconstruction
agreement at every quantizer. Uses nceval.point and shared CPU slots. No raw video files or quality DB writes.
"""
import argparse
import hashlib
from pathlib import Path
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "eval"))
from nceval.codecs import Codec
from nceval.config import load_paths
from nceval.metrics import StreamSpec
from nceval.point import run_point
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


def matrix(encoder, root, paths, width, height):
    """Batch syntax cases into one independently gated stream, avoiding 20
    process/slot cycles per size. Keyframes reset every quantizer/content case."""
    bitstream = root / "matrix.ivf"
    spec = StreamSpec(root / "unused-reference", YuvFormat(width, height), 160, 30, paths)
    point = run_point(lambda recon: [str(encoder), str(width), str(height), "synthetic:gray",
                                    str(bitstream), "0", recon, "matrix"],
                      bitstream, Codec.VP9, spec, paths, own_decoder=encoder, serial_gate=True)
    if not point.gate.passed:
        raise RuntimeError(f"{width}x{height} matrix: {point.gate.reason}")
    for kind_index, kind in enumerate(("black", "white", "gray", "ramp", "noise")):
        source = content(width, height, kind)
        for frame in range(8):
            visible = bytes((v + frame * 3) % 256 for v in source[:width*height]) + source[width*height:]
            assert point.gate.frame_md5s[kind_index * 32 + frame] == hashlib.md5(visible).hexdigest()
    print(f"PASS {width}x{height}: 160 frames, five contents, four quantizers, resets", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--encoder", type=Path, required=True)
    parser.add_argument("--quick", action="store_true", help="eight representative streaming integration cases")
    parser.add_argument("--inter", action="store_true", help="eight-frame forward sequences with a keyframe reset")
    args = parser.parse_args()
    frames = 8 if args.inter else 1
    cases = [(8, 8), (16, 16), (72, 40), (128, 72)]
    if args.quick:
        cases = [(8, 8), (72, 40)]
    kinds = ("ramp", "noise") if args.quick else ("black", "white", "gray", "ramp", "noise")
    quantizers = (0, 100) if args.quick else (0, 1, 100, 255)
    passed = 0
    paths = load_paths()
    encoder = args.encoder.resolve()
    with tempfile.TemporaryDirectory(prefix="nc-vp9-intra-") as directory:
        root = Path(directory)
        for width, height in cases:
            if args.inter and not args.quick:
                matrix(encoder, root, paths, width, height)
                passed += 1
                continue
            for kind in kinds:
                source = content(width, height, kind)
                for qindex in quantizers:
                    bitstream = root / "frame.ivf"
                    # No metrics requested: reference is never opened. The
                    # synthetic source is independently generated inside Rust.
                    spec = StreamSpec(root / "unused-reference", YuvFormat(width, height), frames, 30, paths)
                    def command(recon):
                        return [str(encoder), str(width), str(height), f"synthetic:{kind}",
                                str(bitstream), str(qindex), recon, str(frames)]
                    point = run_point(command, bitstream, Codec.VP9, spec, paths,
                                      own_decoder=encoder, serial_gate=True)
                    if not point.gate.passed:
                        raise RuntimeError(f"{width}x{height} {kind} q{qindex}: {point.gate.reason}")
                    if qindex == 0:
                        expected = hashlib.sha256()
                        for frame in range(frames):
                            expected.update(bytes((v + frame * 3) % 256 for v in source[:width*height]))
                            expected.update(source[width*height:])
                        assert point.recon_sha256 == expected.hexdigest()
                    passed += 1
            print(f"PASS {width}x{height}: {len(kinds)} contents, {len(quantizers)} quantizers", flush=True)
    print(f"{passed} streamed points: encoder, own decoder, libvpx and FFmpeg hashes agree")


if __name__ == "__main__":
    main()

"""Adapter for our own encoder: the `nanocodec` CLI from crates/nc-cli.

Unlike the anchors, nanocodec's reconstruction is always checked by the
conformance gate: it must be bit-exact with both standard decoders.
"""

from __future__ import annotations

from ..codecs import Codec
from ..config import Paths, find_tool
from .base import EncodeJob, EncoderAdapter, fps_fraction


class Nanocodec(EncoderAdapter):
    """nanocodec. Key frames every intra period; inter frames in between for
    codecs whose backend supports them (AV1 so far; H.264 and HEVC still code
    every frame intra)."""

    def __init__(self, codec: Codec, quantizer_range: tuple[int, int]):
        self.codec = codec
        self.quantizer_range = quantizer_range
        self.name = f"nanocodec-{codec.value}"

    def supports_recon(self) -> bool:
        return True

    def verify_recon(self) -> bool:
        return True

    def command(self, job: EncodeJob, paths: Paths) -> list[str]:
        clip, (num, den) = job.clip, fps_fraction(job.clip.fps)
        cmd = [str(find_tool("nanocodec", paths)), "encode", "--codec", self.codec.value,
               "--input", str(clip.yuv), "--width", str(clip.width), "--height", str(clip.height),
               "--fps", f"{num}/{den}", "--qp", str(job.quantizer), "--frames", str(job.frames),
               "--intra-period", str(job.structure.intra_period_frames),
               "--output", str(job.bitstream)]
        if job.recon:
            cmd += ["--recon", str(job.recon)]
        return cmd


def nanocodec_encoders() -> list[Nanocodec]:
    # AV1 base_q_idx: below ~40 is far above our bitrate range.
    # H.264 and HEVC QP: below 10 likewise.
    return [
        Nanocodec(Codec.AV1, (40, 255)),
        Nanocodec(Codec.H264, (10, 51)),
        Nanocodec(Codec.HEVC, (10, 51)),
    ]

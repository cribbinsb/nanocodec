"""The levels a stream's conformance gate reached, and the verified-stream cache.

Correctness and evaluation are separate tasks (CLAUDE.md "Testing"): conformance of our
streams is checked when a change lands, by tools/ci/landing_conformance.py (standard decoders
and ours, bit-exact per frame against the encoder's reconstruction, nceval.point). Quality is
scored from a decode of the stream by tools/bench/score.py, never from the reconstruction.

A stream whose exact bytes already passed both standard decoders is not decoded by them again:
`VerifiedStreams` keeps the per-frame hashes (yuv.FRAME_HASH) of every fully verified stream,
keyed by the SHA-256 of the bitstream, its codec and geometry, and the identity of the standard
decoder binaries. A cache hit is compared with the reconstruction like a decode.

Every GateResult records its `level` (GateLevel): `full`, `cached-verified`, `own-decoder`
(standard decoders not run) or `unchecked` (not decoded).
"""

from __future__ import annotations

import hashlib
import json
import os
import tempfile
from enum import Enum
from functools import lru_cache
from pathlib import Path


class GateLevel(str, Enum):
    FULL = "full"
    CACHED = "cached-verified"
    OWN_DECODER = "own-decoder"
    UNCHECKED = "unchecked"


def verified_root() -> Path:
    default = Path(os.environ.get("NC_DATA_ROOT", Path.home() / "nanocodec-data")) / "run" / "verified"
    return Path(os.environ.get("NC_VERIFIED_DIR", default))


@lru_cache(maxsize=None)
def _file_sha256(path: Path, size: int, mtime_ns: int) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as source:
        for block in iter(lambda: source.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def file_sha256(path: Path) -> str:
    """SHA-256 of a file, memoised per (path, size, mtime) for large binaries."""
    stat = path.stat()
    return _file_sha256(path.resolve(), stat.st_size, stat.st_mtime_ns)


class VerifiedStreams:
    """Per-frame hashes of streams that passed both standard decoders."""

    def __init__(self, decoder_identity: str, root: Path | None = None):
        self._identity = decoder_identity
        self._root = root or verified_root()

    def _path(self, stream_sha256: str, codec: str, width: int, height: int,
              frames: int) -> Path:
        key = hashlib.sha256(json.dumps(
            [stream_sha256, codec, width, height, frames, self._identity]).encode()).hexdigest()
        return self._root / codec / key[:2] / f"{key}.json"

    def lookup(self, stream_sha256: str, codec: str, width: int, height: int,
               frames: int, held: bool = False) -> list[str] | None:
        """The verified hashes of a stream of `frames` input frames; `held`:
        frames may have been held, so fewer were decoded (nceval.conformance)."""
        try:
            record = json.loads(self._path(stream_sha256, codec, width, height, frames).read_text())
        except (OSError, ValueError):
            return None
        digests = record.get("frame_hashes")
        if not isinstance(digests, list):
            return None
        return digests if len(digests) == frames or (held and len(digests) < frames) else None

    def store(self, stream_sha256: str, codec: str, width: int, height: int,
              frame_hashes: list[str], frames: int | None = None) -> None:
        """Record `frame_hashes` for a stream of `frames` input frames
        (default: one per decoded frame)."""
        frames = len(frame_hashes) if frames is None else frames
        path = self._path(stream_sha256, codec, width, height, frames)
        path.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.NamedTemporaryFile("w", dir=path.parent, delete=False,
                                         prefix=".pending-") as output:
            json.dump({"stream_sha256": stream_sha256, "codec": codec,
                       "width": width, "height": height,
                       "decoders": self._identity, "frame_hashes": frame_hashes}, output)
        Path(output.name).replace(path)

"""Content-keyed cache of preset_identity's stream hashes (tools/dev/preset_identity.py).

An encode is a pure function of the binary's bytes (presets are built in), its
arguments, the clip bytes it reads, the environment the encoder reads and the CPU
that picks its DSP tier; the stripped hash also depends on nceval.streamstrip. The
key is the SHA-256 of exactly these, never of a path or a timestamp, so a hit is the
stream the same encode would write again: the BASE side of a check (a landed
commit's cached build, the same file every time) is encoded once. FAILED results
are never stored, so a failure is always re-run and reported.

One JSON file per binary, `CACHE_DIR/<binary sha256>.json` ({key: [hash, bytes
stripped]}), merged under a lock on save and written atomically. The directory
keeps the KEEP_FILES most recently written files (`prune`; tools/dev/retention.toml).
"""

from __future__ import annotations

import fcntl
import hashlib
import json
import os
import platform
import sys
import threading
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "eval"))
from nceval import retention, streamstrip  # noqa: E402

CACHE_DIR = Path.home() / "nanocodec-data/cache/preset-identity"
#: Binaries' files kept (~45 KB each for a full run): weeks of landings.
KEEP_FILES = 300
#: retention.guard owner name (tools/dev/retention.toml evicted_by).
OWNER = "preset_identity"
#: Bumped when the key's contents change meaning, so old entries never match.
KEY_VERSION = 1
#: The only environment the CLI's encode path reads (nc-dsp dispatch.rs); a side's
#: own `--old-env` / `--new-env` are keyed in full.
ENCODER_ENV = ("NC_DSP_ISA",)
FAILED = "FAILED"
#: The bytes the CLI reads from an I420 clip per frame (preset_identity WIDTH x HEIGHT).
BYTES_PER_FRAME = 1280 * 720 * 3 // 2
CHUNK = 1 << 20


def file_sha(path: Path, limit: int | None = None) -> str:
    """SHA-256 of `path`'s bytes (its first `limit` bytes when given)."""
    digest, left = hashlib.sha256(), limit
    with open(path, "rb") as f:
        while left is None or left > 0:
            block = f.read(CHUNK if left is None else min(CHUNK, left))
            if not block:
                break
            digest.update(block)
            left = None if left is None else left - len(block)
    return digest.hexdigest()


def cpu_identity() -> str:
    """The architecture and CPU feature flags: the DSP tier dispatch picks follows them,
    so a box with another tier never reuses this one's streams (tools/ci/isa_identity.sh
    is the check that they agree)."""
    flags = ""
    try:
        for line in Path("/proc/cpuinfo").read_text().splitlines():
            if line.split(":")[0].strip() in ("flags", "Features"):
                flags = " ".join(sorted(line.split(":", 1)[1].split()))
                break
    except OSError:
        pass
    return f"{platform.machine()} {hashlib.sha256(flags.encode()).hexdigest()}"


class ClipHashes:
    """SHA-256 of the bytes an encode reads from each clip, computed once per (clip, size)."""

    def __init__(self):
        self._done: dict[tuple[str, int], str] = {}
        self._lock = threading.Lock()

    def of(self, clip: str, frames: int) -> str:
        size = frames * BYTES_PER_FRAME
        with self._lock:
            if (clip, size) not in self._done:
                self._done[(clip, size)] = file_sha(Path(clip), size)
            return self._done[(clip, size)]


def encode_key(args: list[str], env: dict[str, str], strip: bool, clips: ClipHashes,
               cpu: str) -> str:
    """The key of one encode: `args` with the input path replaced by the hash of the
    bytes it reads, the encoder's environment (ENCODER_ENV from ours, `env` over it),
    the CPU and the strip flag (with streamstrip's source when stripping)."""
    args = list(args)
    if "--input" in args:
        at = args.index("--input") + 1
        frames = int(args[args.index("--frames") + 1])
        args[at] = "sha256:" + clips.of(args[at], frames)
    seen = {k: os.environ[k] for k in ENCODER_ENV if k in os.environ}
    seen.update(env)
    strip_source = file_sha(Path(streamstrip.__file__)) if strip else None
    blob = json.dumps([KEY_VERSION, args, sorted(seen.items()), cpu, strip, strip_source])
    return hashlib.sha256(blob.encode()).hexdigest()


class StreamCache:
    """The stored stream hashes of one binary (see the module doc)."""

    def __init__(self, binary: Path, directory: Path = CACHE_DIR):
        self.directory = directory
        self.path = directory / f"{file_sha(binary)}.json"
        self._stored = self._read()
        self._added: dict[str, list] = {}
        self._lock = threading.Lock()

    def _read(self) -> dict:
        try:
            return json.loads(self.path.read_text())
        except (OSError, ValueError):
            return {}

    def get(self, key: str) -> tuple[str, int] | None:
        with self._lock:
            hit = self._added.get(key) or self._stored.get(key)
        return (hit[0], hit[1]) if hit else None

    def put(self, key: str, result: tuple[str, int]) -> None:
        if result[0].startswith(FAILED):
            return
        with self._lock:
            self._added[key] = list(result)

    def save(self) -> None:
        """Merge the new entries into the file (another run may have added its own)."""
        if not self._added:
            return
        self.directory.mkdir(parents=True, exist_ok=True)
        with open(self.directory / ".lock", "w") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            merged = {**self._read(), **self._added}
            tmp = self.path.with_suffix(f".tmp{os.getpid()}")
            tmp.write_text(json.dumps(merged, sort_keys=True))
            os.replace(tmp, self.path)
        self._stored, self._added = merged, {}


def prune(directory: Path = CACHE_DIR, keep: int = KEEP_FILES) -> int:
    """Remove all but the `keep` most recently written binaries' files; their count."""
    if not directory.is_dir():
        return 0
    files = sorted(directory.glob("*.json"), key=lambda p: p.stat().st_mtime, reverse=True)
    removed = 0
    for path in files[keep:]:
        if retention.guard(path, OWNER) is None:
            path.unlink(missing_ok=True)
            removed += 1
    return removed

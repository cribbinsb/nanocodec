"""A clip's measured frames, decoded once and served to every reader through FIFOs.

A point reads its clip several times at once: the encoder's input, and the
metric references (PSNR, VMAF v1 and MS-SSIM each read the reference prefix;
nceval.metrics). A raw clip measured from frame 0 is read straight from its
file, as before. Anything else -- a pool clip stored as a high-bitrate encode
(nceval.pool), or a raw clip measured from a rotated start frame -- is
produced ONCE per point and fanned out:

  - one producer: ffmpeg decoding the stored file from the nearest key frame
    before the start (input seeking; the pool stores 1 s key intervals), or
    a plain read of the raw file at the start frame's offset;
  - one FIFO per `reader()` call, fed by its own writer thread, so a reader
    that falls behind never blocks the others (no deadlock between the
    encoder's input and the metric reference it is paced by);
  - no YUV file is ever written. The frames are held in memory for the
    point's lifetime (one 720p 150-frame prefix is ~210 MB): readers open
    their FIFOs at different times, and none may miss a frame.

Decoding a 720p 8 Mbps H.264 clip costs ~1 CPU-s per 150 frames (measured
2026-11-11), so one decode per point instead of one per reader saves ~3 CPU-s
of a ~14 CPU-s real-use point.
"""

from __future__ import annotations

import errno
import os
import shutil
import subprocess
import tempfile
import threading
import time
from pathlib import Path

from .clips import Clip
from .config import find_tool
from .slots import low_priority

#: Back-off while a FIFO's reader has not opened it yet.
OPEN_POLL_SECONDS = 0.01
#: How long close() waits for a writer thread (a reader that died unblocks it).
JOIN_SECONDS = 5.0
#: Input-seek this far before the start frame's timestamp (in frames), so
#: rounding never drops the start frame; ffmpeg's accurate seek discards
#: every decoded frame before the seek point.
SEEK_BACKOFF_FRAMES = 0.5


class ClipFrames:
    """Frames [clip.start_frame, clip.start_frame + frames) of `clip`.

    Use as a context manager; `reader()` returns a path that yields exactly
    those frames once (the clip's own file when it can be read directly).
    """

    def __init__(self, clip: Clip, frames: int, scratch: Path):
        self.clip, self.frames = clip, frames
        self.frame_size = clip.width * clip.height * 3 // 2
        self._scratch = scratch
        self._directory: Path | None = None
        self._frames: list[bytes] = []
        self._done = False
        self._error: BaseException | None = None
        self._closed = False
        self._changed = threading.Condition()
        self._threads: list[threading.Thread] = []
        self._producer: threading.Thread | None = None
        self._process: subprocess.Popen | None = None

    def __enter__(self) -> ClipFrames:
        return self

    def __exit__(self, *exc) -> None:
        self.close()

    def reader(self) -> Path:
        """A path that yields the frames once (a fresh FIFO per call)."""
        if self.clip.direct:
            return self.clip.yuv
        with self._changed:
            if self._directory is None:
                self._scratch.mkdir(parents=True, exist_ok=True)
                self._directory = Path(tempfile.mkdtemp(prefix="nc-frames-", dir=self._scratch))
                self._producer = threading.Thread(target=self._produce, daemon=True)
                self._producer.start()
            fifo = self._directory / f"reader{len(self._threads)}.yuv"
            os.mkfifo(fifo)
            thread = threading.Thread(target=self._write, args=(fifo,), daemon=True)
            self._threads.append(thread)
        thread.start()
        return fifo

    def close(self) -> None:
        with self._changed:
            self._closed = True
            self._changed.notify_all()
        if self._process is not None and self._process.poll() is None:
            self._process.kill()
        for thread in [*self._threads, *([self._producer] if self._producer else [])]:
            thread.join(JOIN_SECONDS)
        if self._process is not None:
            self._process.wait()
        if self._directory is not None:
            shutil.rmtree(self._directory, ignore_errors=True)
        if self._error is not None:
            raise RuntimeError(f"{self.clip.name}: reading its frames failed") from self._error

    # --- producer -----------------------------------------------------------------

    def _produce(self) -> None:
        try:
            if self.clip.encoded:
                self._decode()
            else:
                self._read_raw()
            if len(self._frames) != self.frames and not self._closed:  # closed: cut short
                raise RuntimeError(f"{self.clip.name}: got {len(self._frames)} frames from "
                                   f"{self.clip.start_frame}, wanted {self.frames}")
        except BaseException as error:  # reported by close(); readers see EOF
            self._error = error
        finally:
            with self._changed:
                self._done = True
                self._changed.notify_all()

    def _append(self, frame: bytes) -> bool:
        with self._changed:
            if self._closed:
                return False
            self._frames.append(frame)
            self._changed.notify_all()
            return True

    def _read_raw(self) -> None:
        with self.clip.yuv.open("rb") as source:
            source.seek(self.clip.start_frame * self.frame_size)
            for _ in range(self.frames):
                frame = source.read(self.frame_size)
                if len(frame) != self.frame_size or not self._append(frame):
                    return

    def _decode(self) -> None:
        self._process = subprocess.Popen(low_priority(decode_command(self.clip, self.frames)),
                                         stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                         stderr=subprocess.PIPE)
        assert self._process.stdout is not None
        for _ in range(self.frames):
            frame = self._process.stdout.read(self.frame_size)
            if len(frame) != self.frame_size or not self._append(frame):
                break
        self._process.stdout.close()
        stderr = self._process.stderr.read().decode(errors="replace") if self._process.stderr \
            else ""
        if self._process.wait() != 0 and not self._closed and len(self._frames) < self.frames:
            raise RuntimeError(f"ffmpeg failed decoding {self.clip.yuv}: {stderr.strip()[-300:]}")

    # --- one writer per reader ----------------------------------------------------------

    def _open_for_writing(self, fifo: Path) -> int | None:
        """Wait (without blocking close) until the reader opens the FIFO."""
        while True:
            try:
                return os.open(fifo, os.O_WRONLY | os.O_NONBLOCK)
            except OSError as error:
                if error.errno != errno.ENXIO:
                    raise
            with self._changed:
                if self._closed:
                    return None
            time.sleep(OPEN_POLL_SECONDS)

    def _write(self, fifo: Path) -> None:
        descriptor = self._open_for_writing(fifo)
        if descriptor is None:
            return
        os.set_blocking(descriptor, True)
        try:
            with os.fdopen(descriptor, "wb", buffering=0) as out:
                sent = 0
                while True:
                    with self._changed:
                        while sent == len(self._frames) and not self._done and not self._closed:
                            self._changed.wait()
                        if self._closed or sent == len(self._frames):
                            return  # closed, or every frame sent (EOF for the reader)
                        frame = self._frames[sent]
                    out.write(frame)
                    sent += 1
        except BrokenPipeError:
            pass  # the reader stopped early; it reports its own error


def decode_command(clip: Clip, frames: int) -> list[str]:
    """ffmpeg decoding `frames` frames of an encoded clip from its start frame."""
    seek = []
    if clip.start_frame:
        seek = ["-ss", f"{(clip.start_frame - SEEK_BACKOFF_FRAMES) / clip.fps:.6f}"]
    return [str(find_tool("ffmpeg")), "-nostdin", "-v", "error", "-threads", "1", *seek,
            "-i", str(clip.yuv), "-frames:v", str(frames), "-f", "rawvideo",
            "-pix_fmt", "yuv420p", "pipe:1"]

"""A clip's measured frames, served to every reader of a point through its own FIFO.

A point reads its clip several times at once: the encoder's input, and the
metric references (PSNR, VMAF v1 and MS-SSIM each read the reference prefix;
nceval.metrics). A raw clip measured from frame 0 is read straight from its
file, as before. Anything else -- a pool clip stored as a high-bitrate encode
(nceval.pool), or a raw clip measured from a rotated start frame -- is served
through FIFOs, one per `reader()` call, so no YUV file is ever written:

  - encoded clips: each reader gets its own ffmpeg decode, from the nearest
    key frame before the start (input seeking; the pool stores 1 s key
    intervals), started only once the reader opens its FIFO (a path that is
    built but never opened costs nothing);
  - raw clips from a rotated start: a copy of the file's bytes from the
    start frame's offset.

Why a decode per reader, not one decode fanned out: fanning out has to hold
frames until the slowest reader takes them, and readers open their FIFOs at
different times (and one command line is built only to inspect it, so its
reader never opens). Holding the whole 150-frame prefix (~210 MB at 720p)
per point took an 8-worker screen past its 8 GB memory cap (2026-11-11). A
720p 8 Mbps decode costs ~1 CPU-s per 150 frames, ~3 extra CPU-s on a
~20 CPU-s real-use point of an encoded clip; memory stays one frame per
reader.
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
        self._lock = threading.Lock()
        self._closed = threading.Event()
        self._threads: list[threading.Thread] = []
        self._processes: list[subprocess.Popen] = []
        self._errors: list[BaseException] = []

    def __enter__(self) -> ClipFrames:
        return self

    def __exit__(self, exc_type, exc, traceback) -> None:
        # A consumer that failed (an encoder refusing the clip) breaks the
        # pipe its frames were served on: its own error is the one to report,
        # not the broken pipe that follows from it.
        self.close(raise_errors=exc_type is None)

    def reader(self) -> Path:
        """A path that yields the frames once (a fresh FIFO per call)."""
        if self.clip.direct:
            return self.clip.yuv
        with self._lock:
            if self._directory is None:
                self._scratch.mkdir(parents=True, exist_ok=True)
                self._directory = Path(tempfile.mkdtemp(prefix="nc-frames-", dir=self._scratch))
            fifo = self._directory / f"reader{len(self._threads)}.yuv"
            os.mkfifo(fifo)
            thread = threading.Thread(target=self._serve, args=(fifo,), daemon=True)
            self._threads.append(thread)
        thread.start()
        return fifo

    def close(self, raise_errors: bool = True) -> None:
        self._closed.set()
        with self._lock:
            processes = list(self._processes)
        for process in processes:
            if process.poll() is None:
                process.kill()
        for thread in self._threads:
            thread.join(JOIN_SECONDS)
        for process in processes:
            process.wait()
        if self._directory is not None:
            shutil.rmtree(self._directory, ignore_errors=True)
        if self._errors and raise_errors:
            raise RuntimeError(f"{self.clip.name}: serving its frames failed") from self._errors[0]

    def _serve(self, fifo: Path) -> None:
        descriptor = self._open_for_writing(fifo)
        if descriptor is None:
            return  # never opened (e.g. a command line built only to inspect it)
        os.set_blocking(descriptor, True)
        try:
            if self.clip.encoded:
                self._decode_into(descriptor)
            else:
                self._copy_into(descriptor)
        except BrokenPipeError:
            pass  # the reader stopped early; it reports its own error
        except BaseException as error:  # reported by close(); the reader sees EOF
            if not self._closed.is_set():
                self._errors.append(error)
        finally:
            os.close(descriptor)

    def _open_for_writing(self, fifo: Path) -> int | None:
        """Wait (without blocking close) until the reader opens the FIFO."""
        while not self._closed.is_set():
            try:
                return os.open(fifo, os.O_WRONLY | os.O_NONBLOCK)
            except OSError as error:
                if error.errno != errno.ENXIO:
                    raise
            time.sleep(OPEN_POLL_SECONDS)
        return None

    def _copy_into(self, descriptor: int) -> None:
        with self.clip.yuv.open("rb") as source:
            source.seek(self.clip.start_frame * self.frame_size)
            for index in range(self.frames):
                frame = source.read(self.frame_size)
                if len(frame) != self.frame_size:
                    raise RuntimeError(f"{self.clip.name}: frame {self.clip.start_frame + index} "
                                       "is past the end of the clip")
                _write_all(descriptor, frame)

    def _decode_into(self, descriptor: int) -> None:
        with self._lock:
            if self._closed.is_set():
                return
            process = subprocess.Popen(low_priority(decode_command(self.clip, self.frames)),
                                       stdin=subprocess.DEVNULL, stdout=descriptor,
                                       stderr=subprocess.PIPE)
            self._processes.append(process)
        _, stderr = process.communicate()
        if process.returncode != 0 and not self._closed.is_set():
            raise RuntimeError(f"ffmpeg failed decoding {self.clip.yuv}: "
                               f"{stderr.decode(errors='replace').strip()[-300:]}")


def _write_all(descriptor: int, data: bytes) -> None:
    view = memoryview(data)
    while view:
        view = view[os.write(descriptor, view):]


def decode_command(clip: Clip, frames: int) -> list[str]:
    """ffmpeg decoding `frames` frames of an encoded clip from its start frame."""
    seek = []
    if clip.start_frame:
        seek = ["-ss", f"{(clip.start_frame - SEEK_BACKOFF_FRAMES) / clip.fps:.6f}"]
    return [str(find_tool("ffmpeg")), "-nostdin", "-v", "error", "-threads", "1", *seek,
            "-i", str(clip.yuv), "-frames:v", str(frames), "-f", "rawvideo",
            "-pix_fmt", "yuv420p", "pipe:1"]

"""Raw-video clips: the frames a tool takes of a clip are the bytes a local measure reads
(nceval.clipframes.frames_command)."""
import subprocess
from dataclasses import replace
from pathlib import Path

import pytest

from nceval.clipframes import frames_command
from nceval.clips import Clip


def raw_clip(tmp_path: Path, frames: int = 4) -> Clip:
    yuv = tmp_path / "c.yuv"
    yuv.write_bytes(bytes(range(256)) * (16 * 8 * 3 // 2 * frames // 256 + 1))
    return Clip("c", yuv, 16, 8, 30.0, frames, 1000.0, "static", "val")


def test_a_raw_clips_frames_are_its_first_bytes_as_stored(tmp_path):
    clip = raw_clip(tmp_path)
    out = subprocess.run(frames_command(clip, 3), capture_output=True, check=True).stdout
    assert out == clip.yuv.read_bytes()[:3 * clip.frame_bytes]


def test_an_encoded_clip_is_decoded(tmp_path):
    clip = replace(raw_clip(tmp_path), yuv=tmp_path / "c.mp4")
    command = frames_command(clip, 3)
    assert command[0].endswith("ffmpeg") and "-frames:v" in command and str(clip.yuv) in command


def test_frames_are_read_from_frame_zero(tmp_path):
    with pytest.raises(ValueError):
        frames_command(replace(raw_clip(tmp_path), start_frame=2), 3)



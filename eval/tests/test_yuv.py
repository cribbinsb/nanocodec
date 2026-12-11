"""The YUV per-frame MD5 helpers (nceval.yuv)."""
import tempfile
from pathlib import Path

import numpy as np

from nceval.yuv import YuvFormat, first_mismatch, frame_hashes


def test_frame_hashes_and_first_mismatch():
    fmt = YuvFormat(16, 8)
    frames = np.zeros((3, fmt.frame_size), dtype=np.uint8)
    frames[2, 5] = 1
    with tempfile.TemporaryDirectory() as tmp:
        a, b = Path(tmp) / "a.yuv", Path(tmp) / "b.yuv"
        frames.tofile(a)
        frames[:2].tofile(b)
        md5_a, md5_b = frame_hashes(a, fmt), frame_hashes(b, fmt)
    assert len(md5_a) == 3 and md5_a[0] == md5_a[1] != md5_a[2]
    assert first_mismatch(md5_a, md5_a) is None
    assert first_mismatch(md5_a, md5_b) == 2  # lengths differ
    assert first_mismatch(md5_a, [md5_a[0], md5_a[2], md5_a[2]]) == 1

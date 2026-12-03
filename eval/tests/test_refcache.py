"""tools/bench/refcache.py: prepared reference clips shared by the PC's scoring passes."""

import os
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "bench"))
import refcache  # noqa: E402


def clip(path: Path, data: bytes) -> Path:
    raw = path.with_suffix("")
    raw.write_bytes(data)
    subprocess.run(["zstd", "-q", "-f", "--rm", str(raw), "-o", str(path)], check=True)
    return path


def test_a_clip_is_cut_once_and_shared(tmp_path):
    source = clip(tmp_path / "a.yuv.zst", bytes(range(256)) * 4)
    cache = tmp_path / "cache"
    first = refcache.prepared(source, 300, cache)
    assert first.read_bytes() == (bytes(range(256)) * 4)[:300]
    os.utime(first, (1, 1))
    assert refcache.prepared(source, 300, cache) == first and first.stat().st_mtime > 1
    assert refcache.prepared(source, 200, cache) != first  # another window, another file


def test_a_rebuilt_clip_of_the_same_name_is_never_served_its_old_cut(tmp_path):
    cache = tmp_path / "cache"
    old = refcache.prepared(clip(tmp_path / "a.yuv.zst", b"x" * 100), 50, cache)
    new = refcache.prepared(clip(tmp_path / "a.yuv.zst", b"y" * 100), 50, cache)
    assert old != new and new.read_bytes() == b"y" * 50


def test_the_least_recently_used_go_first(tmp_path):
    cache = tmp_path / "cache"
    cache.mkdir()
    for age, name in enumerate(("old", "mid", "new")):
        (cache / f"{name}.yuv").write_bytes(b"z" * 10)
        os.utime(cache / f"{name}.yuv", (age + 1, age + 1))
    assert refcache.prune(cache, 20) == 10
    assert sorted(p.stem for p in cache.glob("*.yuv")) == ["mid", "new"]

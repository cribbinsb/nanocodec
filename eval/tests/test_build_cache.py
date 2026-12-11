"""tools/dev/build_cache.py: the canonical commit and the stable choice of a cached build."""

import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "dev"))
import build_cache  # noqa: E402


def commit(repo: Path, path: str, text: str) -> str:
    (repo / path).parent.mkdir(parents=True, exist_ok=True)
    (repo / path).write_text(text)
    git = lambda *a: subprocess.run(["git", "-C", str(repo), *a], check=True,
                                    capture_output=True, text=True).stdout.strip()
    git("add", "-A")
    git("-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", path)
    return git("rev-parse", "HEAD")


def cached(cache: Path, full: str) -> None:
    directory = cache / full[:build_cache.SHORT]
    directory.mkdir(parents=True)
    (directory / build_cache.SCORING_BINARY).write_text("elf")
    (directory / build_cache.COMPLETE_MARKER).write_text(full + "\n")


def test_docs_only_heads_share_the_oldest_cached_build(tmp_path, monkeypatch):
    repo, cache = tmp_path / "repo", tmp_path / "cache"
    repo.mkdir()
    subprocess.run(["git", "init", "-q", "-b", "main", str(repo)], check=True)
    source = commit(repo, "crates/a.rs", "1")
    docs = commit(repo, "docs/x.md", "1")
    later = commit(repo, "docs/x.md", "2")
    monkeypatch.setattr(build_cache, "REPO", repo)
    monkeypatch.setattr(build_cache, "CACHE", cache)
    monkeypatch.setattr(build_cache, "INTEGRATION", "main")
    cache.mkdir()
    assert build_cache.canonical(later) == source
    assert build_cache.resolve(later) == (None, source)  # built as the canonical commit
    cached(cache, later)
    assert build_cache.resolve(later) == (cache / later[:8], later)
    cached(cache, docs)  # an older build of the same sources wins, whatever is cached later
    assert build_cache.resolve(later) == (cache / docs[:8], docs)
    assert build_cache.resolve(later, exact=True) == (cache / later[:8], later)
    changed = commit(repo, "crates/a.rs", "2")
    assert build_cache.canonical(changed) == changed
    assert build_cache.resolve(changed) == (None, changed)


def made(cache: Path, name: str, used: float, size: int = 10) -> Path:
    """A cache-made build of `size` bytes, last used at `used` (epoch)."""
    import os
    directory = cache / name
    directory.mkdir(parents=True)
    (directory / build_cache.SCORING_BINARY).write_bytes(b"x" * size)
    for marker in (build_cache.COMPLETE_MARKER, build_cache.CACHE_MARKER,
                   build_cache.USED_MARKER):
        (directory / marker).write_text(name + "\n")
        os.utime(directory / marker, (used, used))
    return directory


def test_prune_keeps_by_last_use_and_the_larger_of_count_and_bytes(tmp_path, monkeypatch):
    """2026-12-04: KEEP_NEWEST by store time pruned builds jobs had resolved minutes before."""
    monkeypatch.setattr(build_cache, "KEEP_NEWEST", 2)
    monkeypatch.setattr(build_cache, "KEEP_BYTES", 25)
    monkeypatch.setattr(build_cache, "KEEP_USED_S", 3600)
    monkeypatch.setattr(build_cache, "directory_bytes", lambda d: 10)
    now, day = 1e9, 86400
    stored_long_ago_used_now = made(tmp_path, "aaaaaaaa", now)
    old = [made(tmp_path, f"b000000{i}", now - day * (i + 2)) for i in range(4)]
    # kept: the used one, the next most recent (count 2) ... bytes 10+10+10 > 25: no more
    doomed = build_cache.to_prune([stored_long_ago_used_now, *old], now)
    assert doomed == old[1:]
    monkeypatch.setattr(build_cache, "KEEP_BYTES", 45)  # bytes keep more than the count
    assert build_cache.to_prune([stored_long_ago_used_now, *old], now) == old[3:]
    monkeypatch.setattr(build_cache, "KEEP_USED_S", 10 * day)  # all used recently: none go
    assert build_cache.to_prune([stored_long_ago_used_now, *old], now) == []


def test_a_build_a_live_process_names_is_in_use(tmp_path, monkeypatch):
    monkeypatch.setattr(build_cache, "CACHE", tmp_path)
    binary = tmp_path / "cccccccc" / "nanocodec"
    holder = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(30)",
                               str(binary)])
    try:
        assert "cccccccc" in build_cache.in_use()
    finally:
        holder.kill()
        holder.wait()


def test_a_binary_argument_resolves_paths_commits_and_gone_cache_paths(tmp_path, monkeypatch):
    import pytest
    cache = tmp_path / "cache"
    cache.mkdir()
    monkeypatch.setattr(build_cache, "CACHE", cache)
    present = made(cache, "dddddddd", 0) / build_cache.SCORING_BINARY
    assert build_cache.binary_arg(str(present)) == present
    assert (present.parent / build_cache.USED_MARKER).stat().st_mtime > 1  # marked used
    rebuilt = []

    def fake_for(commit, exact=False):
        rebuilt.append((commit, exact))
        directory = cache / commit[:8]
        directory.mkdir(exist_ok=True)
        (directory / build_cache.SCORING_BINARY).write_text("elf")
        return directory
    monkeypatch.setattr(build_cache, "binary_for", fake_for)
    monkeypatch.setattr(build_cache, "git", lambda *a: "e" * 40)  # every name is a commit
    gone = cache / "eeeeeeee" / build_cache.SCORING_BINARY
    assert build_cache.binary_arg(str(gone)) == gone and rebuilt == [("e" * 40, True)]
    assert build_cache.binary_arg("main") == cache / "main"[:8] / build_cache.SCORING_BINARY
    with pytest.raises(SystemExit, match="pass a commit"):
        build_cache.binary_arg(str(tmp_path / "elsewhere" / "nanocodec"))

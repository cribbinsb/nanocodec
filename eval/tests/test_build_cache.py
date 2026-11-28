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

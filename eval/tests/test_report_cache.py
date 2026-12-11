"""The report's per-family cache (tools/bench/report_cache.py): a result comes back under the
digest of its inputs, other inputs miss, and the least recently used go past the cap."""
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "bench"))
import report_cache  # noqa: E402


def test_a_result_is_found_by_its_inputs_only(tmp_path, monkeypatch):
    monkeypatch.setattr(report_cache, "CACHE_DIR", tmp_path)
    key = report_cache.digest("family", [(1.0, None)])
    assert report_cache.digest("family", [(1.0, None)]) == key
    assert report_cache.digest("family", [(1.5, None)]) != key
    assert report_cache.get("rows", key) is None
    report_cache.put("rows", key, {"logs": [1, 2]})
    assert report_cache.get("rows", key) == {"logs": [1, 2]}


def test_the_least_recently_used_go_past_the_cap(tmp_path, monkeypatch):
    monkeypatch.setattr(report_cache, "CACHE_DIR", tmp_path)
    monkeypatch.setattr(report_cache, "CAP_BYTES", 1)
    report_cache.put("rows", "a", "x" * 100)
    report_cache.evict()
    assert report_cache.get("rows", "a") is None

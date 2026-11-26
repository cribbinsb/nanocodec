"""Cross-series score dedupe (owner, 2026-11-26): a stream scored in one BP-4 series (same
SHA-256) is copied, marked, into another series instead of being scored again."""

import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "bench"))
import localscore  # noqa: E402


def test_a_known_stream_is_copied_and_an_unknown_one_left_to_score(tmp_path, monkeypatch):
    bench = tmp_path / "bench"
    src = bench / "bp4-x-ours-c8i" / "series" / "c8i"
    dst = bench / "bp4-x-ours-c8g" / "series" / "c8g"
    src.mkdir(parents=True)
    dst.mkdir(parents=True)
    rec = {"id": "fam|clip|cbr500", "family": "fam", "series": "c8i", "stream_sha256": "aa",
           "per_frame": {"vmaf_v1": [90.0]}, "pooled": {"vmaf_v1": 90.0}}
    (src / "scores.jsonl").write_text(json.dumps(rec) + "\n" + '{"id": "cut sh')  # a cut line
    monkeypatch.setenv(localscore.SCORE_INDEX_ENV, str(tmp_path / "index"))
    todo = [{"id": "fam|clip|cbr500", "family": "fam", "stream_sha256": "aa"},
            {"id": "fam|clip|cbr800", "family": "fam", "stream_sha256": "bb"}]
    left = localscore.copy_known(dst, "c8g", todo)
    assert [r["stream_sha256"] for r in left] == ["bb"]
    copied = [json.loads(line) for line in (dst / "scores.jsonl").read_text().splitlines()]
    assert len(copied) == 1 and copied[0]["series"] == "c8g"
    assert copied[0]["copied_from"] == "bp4-x-ours-c8i/c8i"
    assert copied[0]["per_frame"] == rec["per_frame"]


def test_a_missing_stream_is_found_on_the_twin_chip_by_sha(tmp_path):
    bench = tmp_path / "bench"
    run = bench / "bp4-x-ours-c8i"
    twin = bench / "bp4-x-ours-c8g" / "series" / "c8g"
    (run / "series" / "c8i").mkdir(parents=True)
    (twin / "streams").mkdir(parents=True)
    (twin / "streams" / "a.ivf").write_bytes(b"same bytes")
    (twin / "encodes.jsonl").write_text(json.dumps(
        {"id": "f|c|cbr500", "stream": "streams/a.ivf", "stream_sha256": "aa"}) + "\n")
    found = localscore.twin_streams(run, run / "series" / "c8i")
    assert found == {"aa": twin / "streams" / "a.ivf"}

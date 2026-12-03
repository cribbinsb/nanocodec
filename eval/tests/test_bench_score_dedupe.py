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


def test_a_reused_pass_directory_never_leaves_a_stale_entry(tmp_path):
    """A series' scores.jsonl entry is preferred; a rewritten pass file drops its entries."""
    bench = tmp_path / "bench"
    series = bench / "bp4-x-ours-c8i" / "series" / "c8i"
    pass_out = series / "scorelocal-0" / "out"
    pass_out.mkdir(parents=True)
    rec = {"id": "f|c|cbr500", "stream_sha256": "aa", "per_frame": {"vmaf_v1": [1.0]}}
    (pass_out / "scores.jsonl").write_text(json.dumps(rec) + "\n" + json.dumps(
        {**rec, "id": "f|c|cbr800", "stream_sha256": "bb"}) + "\n")
    index = tmp_path / "index"
    assert localscore.refresh_index(index, bench)["aa"][0].endswith("out/scores.jsonl")
    (series / "scores.jsonl").write_text(json.dumps(rec) + "\n")
    (pass_out / "scores.jsonl").write_text("")  # the directory reused by a later pass
    known = localscore.refresh_index(index, bench)
    assert known["aa"][0] == str(series / "scores.jsonl") and "bb" not in known


def test_a_c8g_stream_with_a_c8i_twin_is_left_for_the_c8i_pass(tmp_path, monkeypatch):
    bench = tmp_path / "bench"
    run = bench / "bp4-x-ours-c8g"
    (run / "series" / "c8g").mkdir(parents=True)
    twin = bench / "bp4-x-ours-c8i" / "series" / "c8i"
    twin.mkdir(parents=True)
    (twin / "encodes.jsonl").write_text(json.dumps({"id": "a", "stream_sha256": "aa"}) + "\n")
    monkeypatch.setenv(localscore.SCORE_INDEX_ENV, str(tmp_path / "index"))
    todo = [{"id": "a", "stream_sha256": "aa"}, {"id": "b", "stream_sha256": "x264-differs"}]
    assert [r["id"] for r in localscore.defer_to_twin(run, "c8g", todo)] == ["b"]


def test_a_failed_attempts_empty_file_is_not_the_streams_file(tmp_path, monkeypatch):
    """A zero-byte file left by an ENOSPC attempt under the same name is not the successful
    record's stream: the twin chip's identical file (same SHA and size) is used instead."""
    bench = tmp_path / "bench"
    run = bench / "bp4-x-ours-c8i"
    base = run / "series" / "c8i"
    (base / "streams").mkdir(parents=True)
    (base / "streams" / "a.hevc").write_bytes(b"")
    twin = bench / "bp4-x-ours-c8g" / "series" / "c8g"
    (twin / "streams").mkdir(parents=True)
    (twin / "streams" / "a.hevc").write_bytes(b"12345")
    (twin / "encodes.jsonl").write_text(json.dumps(
        {"id": "f|c|cbr500", "stream": "streams/a.hevc", "stream_sha256": "aa", "bytes": 5}) + "\n")
    (run / "jobs.json").write_text(json.dumps([{"id": "f|c|cbr500", "frames": 1, "w": 1, "h": 1}]))
    work = base / "scorelocal-0"
    monkeypatch.setattr(localscore, "gpu_refusal", lambda: None)

    class Queue:  # the scoring service's places and the passes' memory places
        def __init__(self, *_args, **_kwargs): pass
        def acquire(self, **_kwargs): return None
        def release(self): pass
    monkeypatch.setattr(localscore.gpuscore, "GpuQueue", Queue)
    monkeypatch.setattr(localscore.gpuscore, "ensure_slice", lambda: None)
    monkeypatch.setattr(localscore, "stage_clips", lambda *a: None)
    monkeypatch.setattr(localscore, "run_shards", lambda *a: [0])
    monkeypatch.setattr(localscore, "PINNED_FFMPEG_DIR", tmp_path)
    (tmp_path / "ffmpeg").write_text("")
    enc = {"id": "f|c|cbr500", "stream": "streams/a.hevc", "stream_sha256": "aa", "bytes": 5}
    localscore.run_pass(run, base, [enc], work, 1, tmp_path / "vmaf")
    linked = work / "out" / "streams" / "a.hevc"
    assert linked.samefile(twin / "streams" / "a.hevc")


def test_an_out_of_space_failure_is_not_an_encoder_failure():
    import report
    assert report.infrastructure_failure("V9: x exit 256: nanocodec: No space left on device (os error 28)")
    assert not report.infrastructure_failure("V9: x: decoded 149 frames of 150")


def test_a_pass_scores_each_stream_once_and_copies_the_rest():
    todo = [{"id": "a|c1|cbr500", "stream_sha256": "aa"}, {"id": "b|c1|cbr500", "stream_sha256": "aa"},
            {"id": "a|c2|cbr500", "stream_sha256": "bb"}]
    assert [r["id"] for r in localscore.one_per_stream(todo)] == ["a|c1|cbr500", "a|c2|cbr500"]


def test_a_pass_takes_at_most_its_share_whole_clips_first(monkeypatch):
    todo = [{"id": f"f|{clip}|cbr{n}"} for n in (300, 500) for clip in ("c2", "c1")]
    assert localscore.pass_share(todo) == todo  # unset: every stream
    monkeypatch.setenv(localscore.PASS_STREAMS_ENV, "2")
    assert [r["id"] for r in localscore.pass_share(todo)] == ["f|c1|cbr300", "f|c1|cbr500"]


def test_a_stream_link_survives_its_file_moving(tmp_path):
    box = tmp_path / "box0" / "streams"
    box.mkdir(parents=True)
    (box / "a.ivf").write_bytes(b"stream")
    localscore.link_stream(box / "a.ivf", tmp_path / "a.ivf")
    (box / "a.ivf").rename(tmp_path / "moved.ivf")  # the series' merge at the run's end
    assert (tmp_path / "a.ivf").read_bytes() == b"stream"


def test_the_json_index_is_imported_once_and_its_entries_kept(tmp_path):
    """2026-12-03: the JSON index became SQLite; its entries are imported, not re-read."""
    bench = tmp_path / "bench"
    series = bench / "bp4-x-ours-c8i" / "series" / "c8i"
    series.mkdir(parents=True)
    rec = {"id": "f|c|cbr500", "stream_sha256": "aa", "per_frame": {"vmaf_v1": [1.0]}}
    line = json.dumps(rec) + "\n"
    (series / "scores.jsonl").write_text(line)
    index = tmp_path / "index"
    index.mkdir()
    (index / "index.json").write_text(json.dumps(
        {"seen": {str(series / "scores.jsonl"): len(line)},
         "sha": {"aa": [str(series / "scores.jsonl"), 0, len(line)]}}))
    known = localscore.refresh_index(index, bench)
    assert known["aa"] == [str(series / "scores.jsonl"), 0, len(line)]
    assert not (index / "index.json").exists()


def test_a_pool_ab_base_arm_scored_by_one_run_is_copied_into_the_next(tmp_path, monkeypatch):
    """pool_ab names its runs' root (SCORE_ROOT_ENV): the base arm, coded again bit-exactly by
    the same build, is scored once (2026-12-03)."""
    root = tmp_path / "pool-ab"
    first = root / "run-a" / "series" / "pc"
    second = root / "run-b" / "series" / "pc"
    first.mkdir(parents=True)
    second.mkdir(parents=True)
    rec = {"id": "base|clip|cbr500", "stream_sha256": "aa", "per_frame": {"vmaf_v1": [2.0]}}
    (first / "scores.jsonl").write_text(json.dumps(rec) + "\n")
    monkeypatch.setenv(localscore.SCORE_INDEX_ENV, str(tmp_path / "index"))
    monkeypatch.setenv(localscore.SCORE_ROOT_ENV, str(root))
    todo = [{"id": "base|clip|cbr500", "stream_sha256": "aa"},
            {"id": "cand|clip|cbr500", "stream_sha256": "bb"}]
    assert [r["id"] for r in localscore.copy_known(second, "pc", todo)] == ["cand|clip|cbr500"]
    copied = json.loads((second / "scores.jsonl").read_text())
    assert copied["per_frame"] == rec["per_frame"] and copied["copied_from"] == "run-a/pc"

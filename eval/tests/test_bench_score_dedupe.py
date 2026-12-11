"""Cross-series score dedupe (owner, 2026-11-26): a stream scored in one BP-4 series (same
SHA-256) is copied, marked, into another series instead of being scored again."""

import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "bench"))
import localscore  # noqa: E402


def make_run(run: Path, series: str, clips: dict[str, bytes], ids: list[str]) -> Path:
    """A run with its jobs (one per id, `fam|clip|rung`) and each clip's staged reference."""
    (run / "series" / series).mkdir(parents=True)
    (run / "stage" / "clips").mkdir(parents=True)
    for clip, content in clips.items():
        (run / "stage" / "clips" / f"{clip}.yuv.zst").write_bytes(content)
    (run / "jobs.json").write_text(json.dumps([
        {"id": i, "input": i.split("|")[1], "family": i.split("|")[0], "frames": 1, "w": 2,
         "h": 2, "fps": "25/1"} for i in ids]))
    return run / "series" / series


def scored_record(run: Path, rec: dict) -> str:
    """`rec` as a pass's merge writes it: stamped with its score key."""
    keys = localscore.score_keys(run, [rec], "build", {})
    return localscore.stamp_key(json.dumps(rec), keys) + "\n"


def test_a_known_stream_is_copied_and_an_unknown_one_left_to_score(tmp_path, monkeypatch):
    bench = tmp_path / "bench"
    ids = ["fam|clip|cbr500", "fam|clip|cbr800"]
    src = make_run(bench / "bp4-x-ours-c8i", "c8i", {"clip": b"ref"}, ids)
    dst = make_run(bench / "bp4-x-ours-c8g", "c8g", {"clip": b"ref"}, ids)
    rec = {"id": "fam|clip|cbr500", "family": "fam", "series": "c8i", "stream_sha256": "aa",
           "per_frame": {"vmaf_v1": [90.0]}, "pooled": {"vmaf_v1": 90.0}}
    (src / "scores.jsonl").write_text(scored_record(src.parent.parent, rec) + '{"id": "cut sh')
    monkeypatch.setenv(localscore.SCORE_INDEX_ENV, str(tmp_path / "index"))
    todo = [{"id": "fam|clip|cbr500", "family": "fam", "stream_sha256": "aa"},
            {"id": "fam|clip|cbr800", "family": "fam", "stream_sha256": "bb"}]
    keys = localscore.score_keys(dst.parent.parent, todo, "build", {})
    left = localscore.copy_known(dst, "c8g", todo, keys)
    assert [r["stream_sha256"] for r in left] == ["bb"]
    copied = [json.loads(line) for line in (dst / "scores.jsonl").read_text().splitlines()]
    assert len(copied) == 1 and copied[0]["series"] == "c8g"
    assert copied[0]["copied_from"] == "bp4-x-ours-c8i/c8i"
    assert copied[0]["per_frame"] == rec["per_frame"]


def test_one_stream_of_two_clips_is_never_copied_across_their_references(tmp_path, monkeypatch):
    """External review 2026-12-04: two clips can code to identical bytes; each scores against
    its own reference, so clip A's score is never copied to clip B (keyed by stream only, the
    index copied A's VMAF row to B and reported nothing left to score)."""
    root = tmp_path / "pool-ab"
    first = make_run(root / "run-a", "pc", {"flat_a": b"A" * 8}, ["base|flat_a|cbr300"])
    second = make_run(root / "run-b", "pc", {"flat_b": b"B" * 8}, ["base|flat_b|cbr300"])
    rec = {"id": "base|flat_a|cbr300", "stream_sha256": "same", "per_frame": {"vmaf_v1": [99.0]}}
    (first / "scores.jsonl").write_text(scored_record(first.parent.parent, rec))
    monkeypatch.setenv(localscore.SCORE_INDEX_ENV, str(tmp_path / "index"))
    monkeypatch.setenv(localscore.SCORE_ROOT_ENV, str(root))
    todo = [{"id": "base|flat_b|cbr300", "stream_sha256": "same"}]
    keys = localscore.score_keys(second.parent.parent, todo, "build", {})
    assert localscore.copy_known(second, "pc", todo, keys) == todo
    assert not (second / "scores.jsonl").exists()


def test_a_score_is_not_reused_for_another_window_or_scorer_build(tmp_path):
    run = make_run(tmp_path / "run", "pc", {"clip": b"ref"}, ["f|clip|cbr300"])
    job = json.loads((run.parent.parent / "jobs.json").read_text())[0]
    key = localscore.score_key(job, "aa", "zst:k", "build")
    assert key != localscore.score_key({**job, "frames": 2}, "aa", "zst:k", "build")
    assert key != localscore.score_key(job, "aa", "zst:k", "another build")
    assert key != localscore.score_key(job, "aa", "zst:other", "build")
    assert key != localscore.score_key({**job, "fps": "30/1"}, "aa", "zst:k", "build")


def test_a_record_without_a_score_key_never_matches(tmp_path, monkeypatch):
    """Rows scored before the key (stream SHA-256 alone) are misses: scored again."""
    root = tmp_path / "pool-ab"
    first = make_run(root / "run-a", "pc", {"clip": b"ref"}, ["base|clip|cbr300"])
    second = make_run(root / "run-b", "pc", {"clip": b"ref"}, ["base|clip|cbr300"])
    rec = {"id": "base|clip|cbr300", "stream_sha256": "aa", "per_frame": {"vmaf_v1": [1.0]}}
    (first / "scores.jsonl").write_text(json.dumps(rec) + "\n")
    monkeypatch.setenv(localscore.SCORE_INDEX_ENV, str(tmp_path / "index"))
    monkeypatch.setenv(localscore.SCORE_ROOT_ENV, str(root))
    todo = [{"id": "base|clip|cbr300", "stream_sha256": "aa"}]
    keys = localscore.score_keys(second.parent.parent, todo, "build", {})
    assert localscore.copy_known(second, "pc", todo, keys) == todo


def test_an_index_of_another_key_version_is_emptied(tmp_path):
    import sqlite3
    index = tmp_path / "index"
    index.mkdir()
    db = sqlite3.connect(index / localscore.INDEX_DB)
    db.execute("CREATE TABLE seen (file TEXT PRIMARY KEY, offset INTEGER)")
    db.execute("CREATE TABLE sha (sha TEXT PRIMARY KEY, file TEXT, offset INTEGER, length INTEGER)")
    db.execute("INSERT INTO seen VALUES ('f', 10)")
    db.execute("INSERT INTO sha VALUES ('aa', 'f', 0, 10)")
    db.commit()
    db.close()
    db = localscore.open_index(index)
    assert not db.execute("SELECT * FROM seen").fetchall()
    assert not db.execute("SELECT name FROM sqlite_master WHERE name = 'sha'").fetchall()


def test_a_prepared_reference_is_known_by_its_source_content(tmp_path):
    import refcache
    cache = tmp_path / refcache.CACHE.name
    cache.mkdir()
    path = cache / "clip-0123456789abcdef-300.yuv"
    path.write_bytes(b"x")
    assert refcache.identity(path) == "refcache:0123456789abcdef:300"
    assert refcache.identity(tmp_path / "clip-0123456789abcdef-300.yuv") is None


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
    rec = {"id": "f|c|cbr500", "stream_sha256": "aa", "score_key": "ka",
           "per_frame": {"vmaf_v1": [1.0]}}
    (pass_out / "scores.jsonl").write_text(json.dumps(rec) + "\n" + json.dumps(
        {**rec, "id": "f|c|cbr800", "stream_sha256": "bb", "score_key": "kb"}) + "\n")
    index = tmp_path / "index"
    assert localscore.refresh_index(index, bench)["ka"][0].endswith("out/scores.jsonl")
    (series / "scores.jsonl").write_text(json.dumps(rec) + "\n")
    (pass_out / "scores.jsonl").write_text("")  # the directory reused by a later pass
    known = localscore.refresh_index(index, bench)
    assert known["ka"][0] == str(series / "scores.jsonl") and "kb" not in known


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
    monkeypatch.setattr(localscore.gpuscore, "ensure_slice", lambda *_: None)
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
    todo = [{"id": "a|c1|cbr500"}, {"id": "b|c1|cbr500"}, {"id": "a|c2|cbr500"},
            {"id": "a|c3|cbr500"}]
    keys = {"a|c1|cbr500": "k1", "b|c1|cbr500": "k1", "a|c2|cbr500": "k2"}  # c3: no key
    assert [r["id"] for r in localscore.one_per_stream(todo, keys)] == [
        "a|c1|cbr500", "a|c2|cbr500", "a|c3|cbr500"]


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


def test_a_pool_ab_base_arm_scored_by_one_run_is_copied_into_the_next(tmp_path, monkeypatch):
    """pool_ab names its runs' root (SCORE_ROOT_ENV): the base arm, coded again bit-exactly by
    the same build, is scored once (2026-12-03)."""
    root = tmp_path / "pool-ab"
    ids = ["base|clip|cbr500", "cand|clip|cbr500"]
    first = make_run(root / "run-a", "pc", {"clip": b"ref"}, ids)
    second = make_run(root / "run-b", "pc", {"clip": b"ref"}, ids)
    rec = {"id": "base|clip|cbr500", "stream_sha256": "aa", "per_frame": {"vmaf_v1": [2.0]}}
    (first / "scores.jsonl").write_text(scored_record(first.parent.parent, rec))
    monkeypatch.setenv(localscore.SCORE_INDEX_ENV, str(tmp_path / "index"))
    monkeypatch.setenv(localscore.SCORE_ROOT_ENV, str(root))
    todo = [{"id": "base|clip|cbr500", "stream_sha256": "aa"},
            {"id": "cand|clip|cbr500", "stream_sha256": "bb"}]
    keys = localscore.score_keys(second.parent.parent, todo, "build", {})
    assert [r["id"] for r in localscore.copy_known(second, "pc", todo, keys)] == [
        "cand|clip|cbr500"]
    copied = json.loads((second / "scores.jsonl").read_text())
    assert copied["per_frame"] == rec["per_frame"] and copied["copied_from"] == "run-a/pc"


def test_the_index_reads_a_records_key_without_parsing_it():
    """The score key comes from the raw line (the per-frame arrays are never parsed); a line
    where the field is not found once as written is parsed in full."""
    import json as _json
    import localscore as _ls
    record = {"id": "a", "per_frame": {"psnr_y": [40.0] * 3}, "score_key": "ab12"}
    assert _ls.record_score_key(_json.dumps(record).encode()) == "ab12"
    assert _ls.record_score_key(_json.dumps(record, separators=(",", ":")).encode()) == "ab12"
    assert _ls.record_score_key(b'{"id": "a", "per_frame": {}}') is None


def test_a_twin_chips_record_is_referenced_not_copied(tmp_path):
    """Owner, 2026-12-10: the other chip's record of a byte-identical stream is a reference
    (no per-frame metrics, the twin named), keyed by stream hash and metrics revision, not by
    the scorer build (a build swapped between the chips' passes made every copy miss)."""
    import report
    from nceval import perframe
    bench = tmp_path / "bench"
    twin = bench / "bp4-x-ours-c8i" / "series" / "c8i"
    base = bench / "bp4-x-ours-c8g" / "series" / "c8g"
    twin.mkdir(parents=True)
    base.mkdir(parents=True)
    scored = {"id": "f|c|cbr500", "family": "f", "series": "c8i", "stream_sha256": "aa",
              "frame_bytes": [5], "pooled": {"vmaf_v1": 90.0}, "per_frame": {"vmaf_v1": [90.0]},
              "window_pooled": {}, "score_key": "built-by-an-older-scorer"}
    stale = {**scored, "id": "f|c|cbr800", "stream_sha256": "bb", "metrics_revision": 99}
    (twin / "scores.jsonl").write_text(json.dumps(scored) + "\n" + json.dumps(stale) + "\n")
    todo = [{"id": "f|c|cbr500", "family": "f", "stream_sha256": "aa"},
            {"id": "f|c|cbr800", "family": "f", "stream_sha256": "bb"},
            {"id": "f|c|cbr300", "family": "f", "stream_sha256": "cc"}]
    left = localscore.reference_twin(base.parent.parent, base, "c8g", todo)
    assert [r["id"] for r in left] == ["f|c|cbr800", "f|c|cbr300"]  # other revision: rescored
    (ref,) = [json.loads(line) for line in (base / "scores.jsonl").read_text().splitlines()]
    assert "per_frame" not in ref and ref[perframe.REFERENCE] == "bp4-x-ours-c8i/c8i"
    assert ref["series"] == "c8g" and ref["pooled"] == scored["pooled"]
    assert perframe.has_scores(ref)
    resolved = report.resolve_per_frame({ref["id"]: ref}, bench)
    assert resolved[ref["id"]]["per_frame"] == scored["per_frame"]


def test_a_merged_record_carries_the_metrics_revision(tmp_path):
    from nceval.metrics import REAL_METRICS_REVISION
    out = tmp_path / "pass.jsonl"
    out.write_text(json.dumps({"id": "a", "per_frame": {}}) + "\n"
                   + json.dumps({"id": "b", "refused": "x"}) + "\n")
    localscore.merge_pass(tmp_path, out)
    a, b = map(json.loads, (tmp_path / "scores.jsonl").read_text().splitlines())
    assert a["metrics_revision"] == REAL_METRICS_REVISION and "metrics_revision" not in b

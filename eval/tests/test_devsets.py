"""The representative dev sets' draw and monitor, and their loading through the production
path (built clip set -> definition -> lock -> entries -> seal) (nceval.devsets)."""

import json
import shutil
import subprocess
from types import SimpleNamespace

import pytest

from nceval import benchwindows, devsets


def pool():
    out = []
    for dataset, strata, per in (("ours", ("drone", "crowd", "static"), 10),
                                 ("vc1k", ("slow/good/indoor", "fast/good/outdoor"), 15),
                                 ("aomctc", ("A1", "E"), 5)):
        for s in strata:
            out += [{"name": f"{dataset}-{s}-{i}", "dataset": dataset, "stratum": s}
                    for i in range(per)]
    return out


def test_draw_follows_the_rated_mix_and_spreads_strata():
    drawn = devsets.draw(23, "2026-12-05", pool=pool())
    by = {}
    for e in drawn:
        by.setdefault(e["dataset"], []).append(e)
    # 97 : 100 : 34 of 23 -> 10 : 10 : 3
    assert {d: len(v) for d, v in by.items()} == {"ours": 10, "vc1k": 10, "aomctc": 3}
    assert len({e["stratum"] for e in by["ours"]}) == 3
    assert len({e["name"] for e in drawn}) == 23


def test_draw_is_seeded_and_rotates():
    a = devsets.draw(12, "2026-12-05", pool=pool())
    assert a == devsets.draw(12, "2026-12-05", pool=pool())
    assert a != devsets.draw(12, "2026-12-06", pool=pool())


def test_representativeness_flags_divergence():
    # 2026-12-05, chunk 1 at H.264 medium (dJ on both sides): overlapping intervals, 2 standard
    # errors apart
    assert "DIVERGENT" in devsets.representativeness((-1.13, -2.12, -0.37, 38),
                                                     (1.72, -0.64, 4.54, 30))
    assert "WATCH" in devsets.representativeness((-0.27, -0.75, 0.20, 171), (1.72, -0.64, 4.54, 30))
    assert "consistent" in devsets.representativeness((1.2, 0.1, 2.3, 50), (1.7, 0.2, 3.1, 30))


def test_monitor_compares_quality_only():
    # a CPU-only change: the score moves, dJ does not; the monitor reads dJ
    rows = [{"codec": "h264", "rung": "medium", "dj_pct": 0.0, "score": 5.0, "clip": f"c{i}"}
            for i in range(20)]
    mean, low, high, n = devsets.dev_verdict({"rows": rows}, "h264@medium")
    assert (mean, low, high, n) == (0.0, 0.0, 0.0, 20)
    history = {"families": {"nanocodec-h264@medium": {
        "paired_mean": [0.1, -0.5, 0.7],
        "clips": {"a": {"paired": 0.2}, "b": {"paired": 0.0}, "c": {}}}}}
    assert devsets.history_verdict(history, "nanocodec-h264@medium") == (0.1, -0.5, 0.7, 2)
    assert "consistent" in devsets.representativeness(
        (mean, low, high, n), devsets.history_verdict(history, "nanocodec-h264@medium"))


def test_monitor_without_data_is_incomplete_not_consistent():
    nothing = devsets.dev_verdict({"rows": []}, "h264@medium")
    assert "INCOMPLETE" in devsets.representativeness(nothing, (1.7, -0.6, 4.5, 22))
    assert "INCOMPLETE" in devsets.representativeness((0.5, 0.1, 0.9, 20), (1.7, -0.6, 4.5, 0))


# --- the production path: built clip set -> definition -> lock -> entries -> seal ----------


@pytest.fixture
def world(tmp_path, monkeypatch):
    """A sealed original (drone.webm, rated window 30-50 s), clip sets under tmp/clips, dev-A and
    dev-B definitions and locks in tmp: the real loaders read them."""
    (tmp_path / "clips").mkdir()
    drone = tmp_path / "drone.webm"
    drone.write_bytes(b"original")
    (tmp_path / "ours.json").write_text(json.dumps({"clips": [
        {"name": "ho_drone", "source": str(drone), "start": 30.0, "frames": 600, "fps": 30.0,
         "source_first": 30.0, "source_end": 50.0}]}))
    for name in ("ctc.json", "vc1k.json"):
        (tmp_path / name).write_text(json.dumps({"clips": []}))
    (tmp_path / "sel.json").write_text(json.dumps({"clips": [], "excluded": {}}))
    monkeypatch.setattr(benchwindows, "CLIPSET_DIR", tmp_path)
    monkeypatch.setattr(benchwindows, "MANIFESTS", ("ours.json",))
    monkeypatch.setattr(benchwindows, "RATED_SEQUENCES", "ctc.json")
    monkeypatch.setattr(benchwindows, "RATED_VC1K", "vc1k.json")
    monkeypatch.setattr(benchwindows, "VC1K_SELECTION", "sel.json")
    monkeypatch.setattr(benchwindows, "CERTIFIED", tmp_path / "certified.json")
    benchwindows.sealed.cache_clear()
    monkeypatch.setattr(devsets, "load_paths", lambda: SimpleNamespace(clips=tmp_path / "clips"))
    monkeypatch.setattr(devsets, "DEFINITIONS", {w: tmp_path / f"def_{w}.json" for w in "ab"})
    monkeypatch.setattr(devsets, "LOCKS", {w: tmp_path / f"lock_{w}.json" for w in "ab"})
    yield tmp_path
    benchwindows.sealed.cache_clear()


def built_clip(name, source, start, first, end, **extra):
    """A clip set row as eval/clipset/build_pool.py writes it (new recipe)."""
    return {"name": name, "yuv": f"clips/x/{name}.mp4", "width": 64, "height": 36, "fps": 30.0,
            "frames": 150, "source_kbps": 2000.0, "content_class": "drone", "source": source,
            "start": start, "source_first": first, "source_end": end, "recipe": "r",
            "sha256": name * 4, "job": extra.pop("job", {}), **extra}


def publish(world, which, clipset, rows):
    (world / "clips" / f"{clipset}.json").write_text(json.dumps({"name": clipset,
                                                                 "clips": rows}))
    devsets.DEFINITIONS[which].write_text(json.dumps({"role": which, "parts": [
        {"clipset": clipset, "dataset": "ours"}]}))
    devsets.LOCKS[which].write_text(json.dumps({"clips": {
        r["name"]: {"sha256": r["sha256"]} for r in rows}}))


def excerpt(world, name="excerpt.webm"):
    path = world / name
    path.write_bytes(b"excerpt bytes " + name.encode())
    return str(path)


def test_an_excerpts_origin_reaches_the_seal_through_the_loader(world):
    # local 2-7 s of an excerpt whose frame zero is the original's 28 s: 30-35 s, sealed.
    # The origin is only in the builder's saved job (Astra round 3, finding 1).
    row = built_clip("ex1", excerpt(world), 2.0, 2.0, 7.0,
                     job={"origin_asset": "drone", "origin_offset": 28.0})
    publish(world, "a", "set_a", [row])
    with pytest.raises(benchwindows.SealedWindowError):
        devsets.entries("a")
    row = built_clip("ex1", excerpt(world), 2.0, 2.0, 7.0,
                     job={"origin_asset": "drone", "origin_offset": 60.0})
    publish(world, "a", "set_a", [row])
    assert devsets.entries("a")[0]["origin_offset"] == 60.0


def test_a_nan_offset_is_refused_through_the_loader(world):
    row = built_clip("ex2", excerpt(world), 2.0, 2.0, 7.0, origin_asset="drone",
                     origin_offset=float("nan"))
    publish(world, "a", "set_a", [row])
    with pytest.raises(benchwindows.SealedWindowError):
        devsets.entries("a")


def test_two_excerpts_of_one_original_overlap_across_a_and_b(world):
    # A: excerpt 1, local 0-5 s at offset 60 = 60-65 s; B: excerpt 2, local 10-15 s at offset 52
    # = 62-67 s of the same original: they overlap there, though their local times do not
    a = built_clip("ea", excerpt(world, "one.webm"), 0.0, 0.0, 5.0, origin_asset="drone",
                   origin_offset=60.0)
    b = built_clip("eb", excerpt(world, "two.webm"), 10.0, 10.0, 15.0, origin_asset="drone",
                   origin_offset=52.0)
    publish(world, "a", "set_a", [a])
    publish(world, "b", "set_b", [b])
    with pytest.raises(SystemExit, match="overlap"):
        devsets.check_disjoint()
    publish(world, "b", "set_b", [{**b, "origin_offset": 70.0}])
    devsets.check_disjoint()


def test_a_legacy_build_needs_its_locks_certified_interval(world):
    row = built_clip("lg", excerpt(world, "lg.webm"), 1.0, None, None, recipe="legacy")
    publish(world, "a", "set_a", [row])
    with pytest.raises(benchwindows.SealedWindowError, match="certified"):
        devsets.entries("a")
    lock = json.loads(devsets.LOCKS["a"].read_text())
    lock["clips"]["lg"]["certified"] = [1.0, 6.2]
    devsets.LOCKS["a"].write_text(json.dumps(lock))
    assert devsets.entries("a")[0]["certified_end"] == 6.2


def test_a_built_file_that_changed_is_refused(world):
    row = built_clip("c1", excerpt(world, "c1.webm"), 1.0, 1.0, 6.0)
    publish(world, "a", "set_a", [row])
    rows = json.loads((world / "clips/set_a.json").read_text())
    rows["clips"][0]["sha256"] = "changed"
    (world / "clips/set_a.json").write_text(json.dumps(rows))
    with pytest.raises(SystemExit, match="differs"):
        devsets.entries("a")


@pytest.mark.skipif(shutil.which("ffmpeg") is None, reason="needs ffmpeg")
def test_freeze_certifies_a_legacy_span_from_frame_times(world):
    # a legacy clip of 15 frames from 1.0 s of a 10 fps source: certified to its last frame's
    # display end (2.5 s), not to an estimate
    source = world / "ten.mkv"
    subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i",
                    "color=c=gray:s=16x16:r=10:d=6", "-c:v", "ffv1", str(source)], check=True)
    row = {**built_clip("lg2", str(source), 1.0, None, None, recipe="legacy"), "fps": 10.0,
           "frames": 15}
    publish(world, "a", "set_a", [row])
    devsets.freeze("a")
    first, end = json.loads(devsets.LOCKS["a"].read_text())["clips"]["lg2"]["certified"]
    assert first == 1.0 and end == pytest.approx(2.5, abs=1e-3)


def test_both_asset_ids_through_the_loader(world):
    # Astra round 4: an excerpt that also names its own asset_id is still checked on its
    # original's timeline (30-35 s of the sealed 30-50 s)
    row = built_clip("ex3", excerpt(world, "ex3.webm"), 2.0, 2.0, 7.0, asset_id="ex3_own",
                     origin_asset="drone", origin_offset=28.0)
    publish(world, "a", "set_a", [row])
    with pytest.raises(benchwindows.SealedWindowError):
        devsets.entries("a")


def test_a_rated_vfr_cut_seals_its_recorded_end_through_the_loader(world):
    # the rated cut's recorded source end (40 s), not its frames/fps (35 s), bounds it
    (world / "ours.json").write_text(json.dumps({"clips": [
        {"name": "ho_drone", "source": str(world / "drone.webm"), "start": 30.0, "frames": 150,
         "fps": 30.0, "source_first": 30.0, "source_end": 40.0}]}))
    benchwindows.sealed.cache_clear()
    twin = built_clip("tw", str(world / "drone.webm"), 37.0, 37.0, 39.0)
    publish(world, "a", "set_a", [twin])
    with pytest.raises(benchwindows.SealedWindowError):
        devsets.entries("a")

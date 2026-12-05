"""The representative dev sets' draw and monitor, and their loading through the production
path (built clip set -> definition -> lock -> entries -> seal) (nceval.devsets)."""

import json
import os
import shutil
import subprocess
from pathlib import Path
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


def lock_rows(which, certified=None):
    """Write the published set's lock as `freeze` does (cuts as loaded, source fingerprints now,
    check digests), with `certified` intervals for the legacy rows named in it."""
    clips = {}
    for r in devsets.built_entries(which):
        member = {"sha256": r["sha256"], "cut": devsets.cut(r),
                  "source_id": benchwindows.fingerprint(Path(r["source"]))}
        if certified and r["name"] in certified:
            member["certified"] = certified[r["name"]]
        clips[r["name"]] = {**member, "check": devsets.lock_check(which, r["name"], member)}
    devsets.LOCKS[which].write_text(json.dumps({"clips": clips}))


def publish(world, which, clipset, rows):
    (world / "clips" / f"{clipset}.json").write_text(json.dumps({"name": clipset,
                                                                 "clips": rows}))
    devsets.DEFINITIONS[which].write_text(json.dumps({"role": which, "parts": [
        {"clipset": clipset, "dataset": "ours"}]}))
    lock_rows(which)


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
    lock_rows("a", {"lg": [1.0, 6.2]})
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


# --- Astra round 5 and the invariant attacks (sourcetime's docstring), through the loader ------


def legacy_rated(world, rows, intervals):
    """Rated "ours" rows without a recorded interval and the certificates `certify` writes for
    them (each its interval)."""
    (world / "ours.json").write_text(json.dumps({"clips": rows}))
    out = {}
    for row, interval in zip(rows, intervals):
        key = f"ours.json|{row['name']}"
        cert = {"cut": benchwindows.cut_digest(row),
                "fingerprint": benchwindows.fingerprint(row["source"]), "interval": interval}
        out[key] = {**cert, "check": benchwindows.certificate_check(key, cert)}
    (world / "certified.json").write_text(json.dumps({"intervals": out}))
    benchwindows.sealed.cache_clear()


def rated_row(world, start=30.0, frames=150):
    return {"name": "ho_drone", "source": str(world / "drone.webm"), "start": start,
            "frames": frames, "fps": 30.0}


def admits(world, row) -> bool:
    publish(world, "a", "set_a", [row])
    benchwindows.sealed.cache_clear()
    try:
        devsets.entries("a")
        return True
    except benchwindows.SealedWindowError:
        return False


def test_a_moved_or_lengthened_rated_cut_does_not_reuse_its_certificate(world):
    # Astra round 5, finding 1: a 30-35 s certificate; the rated row then moved to 60 s, or
    # lengthened to 20 s, on the same unchanged source: the source is sealed whole
    twin = built_clip("tw", str(world / "drone.webm"), 61.0, 61.0, 63.0)
    legacy_rated(world, [rated_row(world)], [[30.0, 35.0]])
    assert admits(world, twin)
    certs = (world / "certified.json").read_text()
    (world / "ours.json").write_text(json.dumps({"clips": [rated_row(world, start=60.0)]}))
    assert not admits(world, twin)
    assert not admits(world, {**twin, "start": 200.0, "source_first": 200.0,
                              "source_end": 202.0})
    (world / "ours.json").write_text(json.dumps({"clips": [rated_row(world, frames=600)]}))
    assert (world / "certified.json").read_text() == certs
    assert not admits(world, {**twin, "start": 45.0, "source_first": 45.0, "source_end": 47.0})


def test_two_rows_naming_one_cut_do_not_share_a_certificate(world):
    # one manifest naming ho_drone twice (30 s and 60 s): the certificate made for the second
    # row does not cover the first, so the source is sealed whole for it
    first, second = rated_row(world), rated_row(world, start=60.0)
    legacy_rated(world, [first, second], [[30.0, 35.0], [60.0, 65.0]])
    (world / "ours.json").write_text(json.dumps({"clips": [first, second]}))
    assert not admits(world, built_clip("tw", str(world / "drone.webm"), 31.0, 31.0, 33.0))
    assert not admits(world, built_clip("tw", str(world / "drone.webm"), 200.0, 200.0, 202.0))


def test_a_certificate_edited_by_hand_is_refused(world):
    legacy_rated(world, [rated_row(world)], [[30.0, 35.0]])
    twin = built_clip("tw", str(world / "drone.webm"), 200.0, 200.0, 202.0)
    assert admits(world, twin)
    certs = json.loads((world / "certified.json").read_text())
    certs["intervals"]["ours.json|ho_drone"]["interval"] = [30.0, 31.0]
    (world / "certified.json").write_text(json.dumps(certs))
    assert not admits(world, twin)


def test_a_source_replaced_by_another_file_of_the_same_name_and_size(world):
    drone = world / "drone.webm"
    legacy_rated(world, [rated_row(world)], [[30.0, 35.0]])
    twin = built_clip("tw", str(drone), 200.0, 200.0, 202.0)
    publish(world, "a", "set_a", [twin])
    devsets.entries("a")
    drone.write_bytes(b"0riginal")  # same name, same size, other bytes
    benchwindows.sealed.cache_clear()
    # the dev clip's lock binds the bytes it was cut from; the rated certificate its own
    with pytest.raises(benchwindows.SealedWindowError, match="not the file it was cut from"):
        devsets.entries("a")


def test_a_lock_entry_edited_by_hand_is_refused(world):
    row = built_clip("lg", excerpt(world, "lg.webm"), 1.0, None, None, recipe="legacy")
    publish(world, "a", "set_a", [row])
    lock_rows("a", {"lg": [1.0, 6.2]})
    devsets.entries("a")
    publish_def = json.loads(devsets.LOCKS["a"].read_text())
    publish_def["clips"]["lg"]["certified"] = [1.0, 1.5]
    devsets.LOCKS["a"].write_text(json.dumps(publish_def))
    with pytest.raises(SystemExit, match="check digest"):
        devsets.entries("a")


@pytest.mark.parametrize("link", ["symlink", "hardlink", "copy"])
def test_another_name_for_the_rated_source_is_that_source(world, link):
    other = world / "elsewhere"
    other.mkdir()
    alias = other / "unrelated_title.webm"
    if link == "symlink":
        alias.symlink_to(world / "drone.webm")
    elif link == "hardlink":
        os.link(world / "drone.webm", alias)
    else:
        shutil.copyfile(world / "drone.webm", alias)
    assert not admits(world, built_clip("tw", str(alias), 35.0, 35.0, 37.0))
    assert admits(world, built_clip("tw", str(alias), 80.0, 80.0, 82.0))


def test_renamed_copies_of_an_unrated_original_are_one_source_across_a_and_b(world):
    # Astra round 5, finding 3: byte-identical copies of an UNRATED file under other names and
    # other clip names, both at 1-4 s: one source; disjoint times of it still pass
    original = excerpt(world, "unrated_walk.webm")
    copy = world / "walk_copy_renamed.webm"
    shutil.copyfile(original, copy)
    a = built_clip("wa", original, 1.0, 1.0, 4.0)
    b = built_clip("wb", str(copy), 1.0, 1.0, 4.0)
    publish(world, "a", "set_a", [a])
    publish(world, "b", "set_b", [b])
    with pytest.raises(SystemExit, match="overlap"):
        devsets.check_disjoint()
    b = built_clip("wb", str(copy), 10.0, 10.0, 13.0)
    publish(world, "b", "set_b", [b])
    devsets.check_disjoint()


def test_a_dev_cut_moved_in_its_manifest_is_refused(world):
    # the built file's hash unchanged, its recorded source interval or origin edited: the lock
    # holds only for the cut it was frozen from
    row = built_clip("mv", excerpt(world, "mv.webm"), 1.0, 1.0, 6.0)
    publish(world, "a", "set_a", [row])
    devsets.entries("a")
    for edit in ({"source_first": 9.0, "source_end": 14.0}, {"origin_asset": "drone",
                                                             "origin_offset": 90.0}):
        rows = json.loads((world / "clips/set_a.json").read_text())
        rows["clips"][0] = {**row, **edit}
        (world / "clips/set_a.json").write_text(json.dumps(rows))
        with pytest.raises(SystemExit, match="its cut"):
            devsets.entries("a")


@pytest.mark.parametrize("original", ["removed", "replaced"])
def test_a_copy_of_the_rated_bytes_stays_sealed_when_the_rated_file_moves(world, original):
    # Astra round 6, finding 1: certified 30-35 s; the original's bytes copied under another
    # name; the original then removed, or replaced by other bytes: the copy is still the rated
    # footage (its certificate's fingerprint), now sealed whole
    drone = world / "drone.webm"
    legacy_rated(world, [rated_row(world)], [[30.0, 35.0]])
    copy = world / "renamed_footage.webm"
    shutil.copyfile(drone, copy)
    assert not admits(world, built_clip("tw", str(copy), 31.0, 31.0, 33.0))
    assert admits(world, built_clip("tw", str(copy), 80.0, 80.0, 82.0))
    if original == "removed":
        drone.unlink()
    else:
        drone.write_bytes(b"other footage entirely")
    assert not admits(world, built_clip("tw", str(copy), 31.0, 31.0, 33.0))
    assert not admits(world, built_clip("tw", str(copy), 80.0, 80.0, 82.0))


def test_a_rated_recording_sealed_whole_follows_its_certified_bytes(world):
    # the whole-recording seal (rated VC-1K) also carries its certificate's fingerprint
    call = world / "android_indoor_call_720x1280_30_9.mp4"
    call.write_bytes(b"rated call")
    row = {"name": "vc1k_android_indoor_call_720x1280_30_9", "source": str(call), "start": 2.0,
           "frames": 150, "fps": 30.0}
    (world / "vc1k.json").write_text(json.dumps({"clips": [row]}))
    key = f"vc1k.json|{row['name']}"
    cert = {"cut": benchwindows.cut_digest(row), "fingerprint": benchwindows.fingerprint(call),
            "interval": [2.0, 7.0]}
    (world / "certified.json").write_text(json.dumps({"intervals": {
        key: {**cert, "check": benchwindows.certificate_check(key, cert)}}}))
    copy = world / "some_other_call.mp4"
    shutil.copyfile(call, copy)
    call.unlink()
    assert not admits(world, built_clip("tw", str(copy), 40.0, 40.0, 42.0))


def test_a_legacy_clips_frame_rate_change_needs_a_fresh_freeze(world):
    # Astra round 6, finding 2: fps 30 -> 15 in the built manifest changes the output-time term
    # of its certified interval; the lock no longer holds
    row = built_clip("lg", excerpt(world, "lg.webm"), 1.0, None, None, recipe="legacy")
    publish(world, "a", "set_a", [row])
    lock_rows("a", {"lg": [1.0, 6.2]})
    devsets.entries("a")
    rows = json.loads((world / "clips/set_a.json").read_text())
    rows["clips"][0]["fps"] = 15.0
    (world / "clips/set_a.json").write_text(json.dumps(rows))
    with pytest.raises(SystemExit, match="its cut"):
        devsets.entries("a")


def test_regenerating_certificates_keeps_a_missing_sources_fingerprint(world):
    # Astra round 7, finding 2: certified 30-35 s; the original's bytes moved to another name;
    # the production `certify` re-run cannot read the original: its certificate is carried
    # forward, so the renamed copy is still refused (now sealed whole)
    drone = world / "drone.webm"
    legacy_rated(world, [rated_row(world)], [[30.0, 35.0]])
    moved = world / "moved_footage.webm"
    drone.rename(moved)
    benchwindows.certify()
    assert "ours.json|ho_drone" in benchwindows.certificates()
    assert not admits(world, built_clip("tw", str(moved), 31.0, 31.0, 33.0))
    assert not admits(world, built_clip("tw", str(moved), 80.0, 80.0, 82.0))


def video(path, colour, seconds=40):
    subprocess.run(["ffmpeg", "-v", "error", "-y", "-f", "lavfi", "-i",
                    f"color=c={colour}:s=16x16:r=10:d={seconds}", "-c:v", "ffv1", str(path)],
                   check=True)


@pytest.mark.skipif(shutil.which("ffmpeg") is None, reason="needs ffmpeg")
def test_regenerating_certificates_after_a_replacement_seals_the_old_bytes_whole(world):
    # a certifiable original, certified by the production `certify`; its bytes copied under
    # another name; the original replaced by another certifiable video and `certify` re-run:
    # the new certificate is of the new bytes, and the old bytes (the copy) stay sealed whole
    source = world / "drone.mkv"
    video(source, "gray")
    row = {"name": "ho_drone", "source": str(source), "start": 30.0, "frames": 50, "fps": 10.0}
    (world / "ours.json").write_text(json.dumps({"clips": [row]}))
    benchwindows.certify()
    copy = world / "renamed.mkv"
    shutil.copyfile(source, copy)
    assert not admits(world, built_clip("tw", str(copy), 31.0, 31.0, 33.0))
    assert admits(world, built_clip("tw", str(copy), 10.0, 10.0, 12.0))
    video(source, "white")
    benchwindows.certify()
    cert = benchwindows.certificates()["ours.json|ho_drone"]
    assert cert["fingerprint"] == benchwindows.fingerprint(source)
    assert cert["prior"] == [benchwindows.fingerprint(copy)]
    assert not admits(world, built_clip("tw", str(copy), 10.0, 10.0, 12.0))
    # the new bytes are certified on their own interval
    assert admits(world, built_clip("tw", str(source), 10.0, 10.0, 12.0))


# --- Astra round 8: a fingerprint once sealed is never unsealed by regeneration ---------------


def refused_refresh(world, **migrations):
    """Run the production `certify`, expecting a refusal that leaves the file byte for byte."""
    before = (world / "certified.json").read_bytes()
    with pytest.raises(benchwindows.CertificateRefusal):
        benchwindows.certify(**migrations)
    assert (world / "certified.json").read_bytes() == before


@pytest.mark.skipif(shutil.which("ffmpeg") is None, reason="needs ffmpeg")
def test_renaming_a_rated_row_keeps_its_fingerprint_history(world):
    # Astra round 8: 30-35 s certified; its bytes copied under another name; the source replaced
    # twice, each certified; then only the rated row's name corrected: the copy (the first
    # bytes) stays refused before a refresh, after a refused refresh and after the migrated one
    source = world / "drone.mkv"
    video(source, "gray")
    row = {"name": "ho_drone", "source": str(source), "start": 30.0, "frames": 50, "fps": 10.0}
    (world / "ours.json").write_text(json.dumps({"clips": [row]}))
    benchwindows.certify()
    copy = world / "renamed.mkv"
    shutil.copyfile(source, copy)
    for colour in ("white", "black"):
        video(source, colour)
        benchwindows.certify()
    twin = built_clip("tw", str(copy), 31.0, 31.0, 33.0)
    assert not admits(world, twin)
    (world / "ours.json").write_text(json.dumps({"clips": [{**row, "name": "ho_drone_corrected"}]}))
    assert not admits(world, twin)
    refused_refresh(world)
    assert not admits(world, twin)
    benchwindows.certify(rename={"ours.json|ho_drone": "ours.json|ho_drone_corrected"})
    data = benchwindows.certificate_file()
    assert set(data["intervals"]) == {"ours.json|ho_drone_corrected"}
    assert benchwindows.fingerprint(copy) in data["intervals"]["ours.json|ho_drone_corrected"][
        "prior"]
    assert data["migrations"][-1]["rename"] == ["ours.json|ho_drone", "ours.json|ho_drone_corrected"]
    assert not admits(world, twin)
    assert not admits(world, built_clip("tw", str(copy), 10.0, 10.0, 12.0))


@pytest.mark.skipif(shutil.which("ffmpeg") is None, reason="needs ffmpeg")
def test_a_rename_on_unchanged_bytes_keeps_the_interval(world):
    source = world / "drone.mkv"
    video(source, "gray")
    row = {"name": "ho_drone", "source": str(source), "start": 30.0, "frames": 50, "fps": 10.0}
    (world / "ours.json").write_text(json.dumps({"clips": [row]}))
    benchwindows.certify()
    copy = world / "renamed.mkv"
    shutil.copyfile(source, copy)
    (world / "ours.json").write_text(json.dumps({"clips": [{**row, "name": "ho_drone_v2"}]}))
    # pending: the unmatched certificate seals its bytes whole
    assert not admits(world, built_clip("tw", str(copy), 10.0, 10.0, 12.0))
    benchwindows.certify(rename={"ours.json|ho_drone": "ours.json|ho_drone_v2"})
    assert not admits(world, built_clip("tw", str(copy), 31.0, 31.0, 33.0))
    assert admits(world, built_clip("tw", str(copy), 10.0, 10.0, 12.0))


def test_deleting_a_rated_row_needs_an_explicit_retirement(world):
    drone = world / "drone.webm"
    legacy_rated(world, [rated_row(world)], [[30.0, 35.0]])
    copy = world / "copy.webm"
    shutil.copyfile(drone, copy)
    (world / "ours.json").write_text(json.dumps({"clips": []}))
    assert not admits(world, built_clip("tw", str(copy), 80.0, 80.0, 82.0))
    refused_refresh(world)
    refused_refresh(world, retire=("ours.json|nonexistent",))
    assert not admits(world, built_clip("tw", str(copy), 80.0, 80.0, 82.0))
    benchwindows.certify(retire=("ours.json|ho_drone",))
    data = benchwindows.certificate_file()
    assert data["intervals"] == {}
    assert data["retired"] == {benchwindows.fingerprint(copy): "ours.json|ho_drone"}
    assert not admits(world, built_clip("tw", str(copy), 80.0, 80.0, 82.0))
    # a later refresh keeps the retirement, under no row
    benchwindows.certify()
    assert not admits(world, built_clip("tw", str(copy), 80.0, 80.0, 82.0))


def test_a_dropped_or_renamed_manifest_needs_a_migration(world, monkeypatch):
    drone = world / "drone.webm"
    legacy_rated(world, [rated_row(world)], [[30.0, 35.0]])
    copy = world / "copy.webm"
    shutil.copyfile(drone, copy)
    (world / "ours_v2.json").write_text((world / "ours.json").read_text())
    monkeypatch.setattr(benchwindows, "MANIFESTS", ("ours_v2.json",))
    assert not admits(world, built_clip("tw", str(copy), 80.0, 80.0, 82.0))
    refused_refresh(world)
    refused_refresh(world, rename={"other.json": "ours_v2.json"})
    benchwindows.certify(rename={"ours.json": "ours_v2.json"})
    assert benchwindows.certificate_file()["retired"] == {
        benchwindows.fingerprint(copy): "ours_v2.json|ho_drone"}
    assert not admits(world, built_clip("tw", str(copy), 80.0, 80.0, 82.0))


def test_a_missing_manifest_file_writes_nothing(world):
    legacy_rated(world, [rated_row(world)], [[30.0, 35.0]])
    before = (world / "certified.json").read_bytes()
    (world / "ours.json").unlink()
    with pytest.raises(FileNotFoundError):
        benchwindows.certify()
    assert (world / "certified.json").read_bytes() == before


def test_two_rows_under_one_key_are_refused(world):
    first, second = rated_row(world), rated_row(world, start=60.0)
    legacy_rated(world, [first], [[30.0, 35.0]])
    (world / "ours.json").write_text(json.dumps({"clips": [first, second]}))
    refused_refresh(world)


@pytest.mark.skipif(shutil.which("ffmpeg") is None, reason="needs ffmpeg")
def test_one_name_in_two_manifests_is_two_keys(world, monkeypatch):
    # the same clip name in two manifests, on different sources: two certificates, neither
    # overwriting the other's fingerprint
    rows = {}
    for manifest, colour in (("ours.json", "gray"), ("ours2.json", "white")):
        source = world / f"{colour}.mkv"
        video(source, colour)
        rows[manifest] = {"name": "ho_drone", "source": str(source), "start": 30.0,
                          "frames": 50, "fps": 10.0}
        (world / manifest).write_text(json.dumps({"clips": [rows[manifest]]}))
    monkeypatch.setattr(benchwindows, "MANIFESTS", ("ours.json", "ours2.json"))
    benchwindows.certify()
    certs = benchwindows.certificates()
    assert {k: v["fingerprint"] for k, v in certs.items()} == {
        f"{m}|ho_drone": benchwindows.fingerprint(r["source"]) for m, r in rows.items()}


@pytest.mark.skipif(shutil.which("ffmpeg") is None, reason="needs ffmpeg")
@pytest.mark.parametrize("recorded", [False, True])
def test_a_changed_cut_needs_an_explicit_recut(world, recorded):
    # Astra round 9: 30-35 s certified; its bytes copied; the rated row keeps its name and
    # source but moves to 10 s (with recorded bounds 10-15, or none): the original window stays
    # refused before and after the refused refresh; only the logged --recut changes it
    source = world / "drone.mkv"
    video(source, "gray")
    row = {"name": "ho_drone", "source": str(source), "start": 30.0, "frames": 50, "fps": 10.0}
    (world / "ours.json").write_text(json.dumps({"clips": [row]}))
    benchwindows.certify()
    copy = world / "renamed.mkv"
    shutil.copyfile(source, copy)
    twin = built_clip("tw", str(copy), 31.0, 31.0, 33.0)
    assert not admits(world, twin)
    moved = {**row, "start": 10.0, **({"source_first": 10.0, "source_end": 15.0}
                                      if recorded else {})}
    (world / "ours.json").write_text(json.dumps({"clips": [moved]}))
    assert not admits(world, twin)
    refused_refresh(world)
    assert not admits(world, twin)
    assert not admits(world, built_clip("tw", str(copy), 25.0, 25.0, 27.0))  # sealed whole
    benchwindows.certify(recut=("ours.json|ho_drone",))
    assert benchwindows.certificate_file()["migrations"][-1]["recut"] == "ours.json|ho_drone"
    assert admits(world, twin)
    assert not admits(world, built_clip("tw", str(copy), 11.0, 11.0, 13.0))


SYMMETRY_CASES = ["row renamed", "row deleted", "manifest renamed", "manifest dropped",
                  "two rows under one key", "cut changed", "cut changed, recorded bounds"]


def symmetry_cases(world):
    """Every condition the certificate WRITER refuses without a migration, as the manifests it
    leaves: (MANIFESTS, {manifest file: rows})."""
    row = rated_row(world)
    return {
        "row renamed": (("ours.json",), {"ours.json": [{**row, "name": "ho_drone_v2"}]}),
        "row deleted": (("ours.json",), {"ours.json": []}),
        "manifest renamed": (("ours_v2.json",), {"ours_v2.json": [row]}),
        "manifest dropped": ((), {}),
        "two rows under one key": (("ours.json",), {"ours.json": [row, {**row, "start": 60.0}]}),
        "cut changed": (("ours.json",), {"ours.json": [{**row, "start": 60.0}]}),
        "cut changed, recorded bounds": (("ours.json",), {"ours.json": [
            {**row, "start": 10.0, "source_first": 10.0, "source_end": 15.0}]}),
    }


@pytest.mark.parametrize("case", SYMMETRY_CASES)
def test_what_the_writer_refuses_the_reader_seals_whole(world, monkeypatch, case):
    # reader/writer symmetry: for each condition `certify` refuses (the table above), the loader
    # refuses the certified bytes under another name in ANY window, before and after the
    # refused refresh
    legacy_rated(world, [rated_row(world)], [[30.0, 35.0]])
    copy = world / "copy.webm"
    shutil.copyfile(world / "drone.webm", copy)
    assert admits(world, built_clip("tw", str(copy), 80.0, 80.0, 82.0))
    manifests, files = symmetry_cases(world)[case]
    for name, rows in files.items():
        (world / name).write_text(json.dumps({"clips": rows}))
    monkeypatch.setattr(benchwindows, "MANIFESTS", manifests)
    for _ in ("before", "after a refused refresh"):
        for start in (31.0, 80.0):
            assert not admits(world, built_clip("tw", str(copy), start, start, start + 2.0))
        refused_refresh(world)


def test_the_command_line_refuses_without_a_migration(world):
    legacy_rated(world, [rated_row(world)], [[30.0, 35.0]])
    (world / "ours.json").write_text(json.dumps({"clips": []}))
    with pytest.raises(SystemExit, match="--retire ours.json\\|ho_drone"):
        benchwindows.main(["certify"])
    benchwindows.main(["certify", "--retire", "ours.json|ho_drone"])
    assert benchwindows.certificate_file()["retired"]


def test_an_excerpt_of_a_deleted_rated_row_is_refused_until_migrated(world):
    # Astra round 10: the rated row deleted by hand (certify refuses): an excerpt linked to the
    # original by its origin name is not loaded against the inconsistent manifest
    legacy_rated(world, [rated_row(world)], [[30.0, 35.0]])
    entry = built_clip("tw", excerpt(world), 2.0, 2.0, 4.0, origin_asset="drone",
                       origin_offset=29.0)
    assert not admits(world, entry)
    (world / "ours.json").write_text(json.dumps({"clips": []}))
    benchwindows.sealed.cache_clear()
    with pytest.raises(benchwindows.SealedWindowError, match="its row is gone"):
        devsets.entries("a")


def test_identical_duplicate_rated_rows_are_refused(world):
    legacy_rated(world, [rated_row(world)], [[30.0, 35.0]])
    (world / "ours.json").write_text(json.dumps({"clips": [rated_row(world)] * 2}))
    publish(world, "a", "set_a", [built_clip("tw", excerpt(world), 2.0, 2.0, 4.0)])
    benchwindows.sealed.cache_clear()
    with pytest.raises(benchwindows.SealedWindowError, match="share this name"):
        devsets.entries("a")

"""The sealed benchmark windows and sequences (nceval.benchwindows; sealed log 34): a dev clip is
admitted by its ORIGINAL ASSET and the time interval of its final cut, a rated AOM-CTC sequence
is sealed whole, an exact duplicate is refused by hash, and anything that cannot be checked is
refused (Astra's review of 2026-12-05: each case below passed the first version)."""

import json
import math
import os

import pytest

from nceval import benchwindows


@pytest.fixture
def sealed(tmp_path, monkeypatch):
    """A rated cut at 30-50 s of drone.webm and the rated CTC sequence Johnny_1280x720_60, with
    the real manifests' field shapes; the sources exist on disk."""
    videos = tmp_path / "videos"
    videos.mkdir()
    drone = videos / "drone.webm"
    drone.write_bytes(b"x")
    (tmp_path / "ours.json").write_text(json.dumps({"clips": [
        {"name": "ho_drone", "source": str(drone), "start": 30.0, "frames": 600, "fps": 30.0,
         "source_first": 30.0, "source_end": 50.0,
         "sha256": "aa" * 32, "decoded_sha256": "bb" * 32}]}))
    (tmp_path / "ctc.json").write_text(json.dumps({"clips": [
        {"name": "Johnny_1280x720_60", "start": 0, "frames": 130, "fps": "60/1",
         "md5": "cc" * 16, "decoded_sha256": "dd" * 32}]}))
    calls = tmp_path / "vc1k"
    calls.mkdir()
    rated_call = calls / "android_indoor_slowmotion_darklight_720x1280_30_111.mp4"
    rated_call.write_bytes(b"v")
    (tmp_path / "vc1k-rated.json").write_text(json.dumps({"clips": [
        {"name": "vc1k_android_indoor_slowmotion_darklight_720x1280_30_111",
         "source": str(rated_call), "start": 2.0, "frames": 150, "fps": 30.0,
         "source_first": 2.0, "source_end": 7.0}]}))
    (tmp_path / "vc1k-selection.json").write_text(json.dumps({"clips": [], "excluded": {
        "vc1k_ios_outdoor_fastmotion_goodlight_1280x720_30_222": "cut short"}}))
    monkeypatch.setattr(benchwindows, "CLIPSET_DIR", tmp_path)
    monkeypatch.setattr(benchwindows, "MANIFESTS", ("ours.json", "ctc.json", "vc1k-rated.json"))
    monkeypatch.setattr(benchwindows, "RATED_SEQUENCES", "ctc.json")
    monkeypatch.setattr(benchwindows, "RATED_VC1K", "vc1k-rated.json")
    monkeypatch.setattr(benchwindows, "VC1K_SELECTION", "vc1k-selection.json")
    monkeypatch.setattr(benchwindows, "CERTIFIED", tmp_path / "certified.json")
    benchwindows.sealed.cache_clear()
    yield tmp_path
    benchwindows.sealed.cache_clear()


def dev(source, start, frames=150, fps=30.0, **extra):
    """A dev clip as the builder records it: its source interval from its frames' times."""
    rate = float(eval(str(fps))) if isinstance(fps, str) and "/" in fps else float(fps or 1)
    return {"name": f"tw_{start}", "source": str(source), "start": start, "frames": frames,
            "fps": fps, "recipe": "test-recipe", "source_first": start,
            "source_end": start + frames / rate,
            "source_id": benchwindows.fingerprint(source) if os.path.isfile(source) else None,
            **extra}


@pytest.mark.parametrize("start", [25.0, 35.0, 49.0, 50.5, 24.1])
def test_overlapping_or_too_close_is_refused(sealed, start):
    # 150 frames = 5 s: 24.1 ends 0.9 s before 30; 50.5 starts 0.5 s after 50
    assert benchwindows.problems(dev(sealed / "videos/drone.webm", start))


@pytest.mark.parametrize("start", [0.0, 23.9, 51.0, 80.0])
def test_window_beyond_the_guard_passes(sealed, start):
    assert not benchwindows.problems(dev(sealed / "videos/drone.webm", start))


def test_a_symlink_a_second_mount_or_a_copy_is_the_same_asset(sealed):
    other = sealed / "mount2"
    other.mkdir()
    os.symlink(sealed / "videos/drone.webm", other / "drone.webm")
    copy = sealed / "downloads" / "Drone.webm"
    copy.parent.mkdir()
    copy.write_bytes(b"y")
    for source in (other / "drone.webm", copy):
        assert benchwindows.problems(dev(source, 35.0))


def test_a_rated_ctc_sequence_is_sealed_whole_in_any_directory_and_variant(sealed):
    # Astra's case: the rated Johnny's own metadata, as a file in an eligible class directory
    eligible = sealed / "a3_720p"
    eligible.mkdir()
    for name in ("Johnny_1280x720_60.y4m", "Johnny_1920x1080_60_10bit.y4m"):
        (eligible / name).write_bytes(b"z")
        for start in (0.0, 1.5):  # its rated window and any other
            assert any("rated AOM-CTC sequence" in p for p in
                       benchwindows.problems(dev(eligible / name, start, 130, "60/1")))
    assert benchwindows.conflicts(str(eligible / "Johnny_1280x720_60.y4m"), 5.0, 6.0)


def test_an_exact_duplicate_is_refused_by_hash(sealed):
    other = sealed / "videos/unrelated.webm"
    other.write_bytes(b"w")
    assert any("duplicate" in p for p in benchwindows.problems(
        dev(other, 0.0, decoded_sha256="bb" * 32)))
    assert any("duplicate" in p for p in benchwindows.problems(
        dev(other, 0.0, source_md5="cc" * 16)))


@pytest.mark.parametrize("bad", [{"source": None}, {"source": "/nonexistent/x.webm"},
                                 {"source_first": math.nan}, {"source_first": -1.0},
                                 {"source_end": math.inf}, {"source_end": None},
                                 {"source_end": 70.0},  # before its first frame
                                 {"origin_offset": math.nan}, {"origin_offset": "x"},
                                 {"origin_asset": "drone"},  # an origin without an offset
                                 {"origin_asset": "drone", "origin_offset": math.nan},
                                 {"recipe": "legacy"},  # a legacy build without certification
                                 {"recipe": "legacy", "certified_first": 80.0,
                                  "certified_end": math.nan}])
def test_what_cannot_be_checked_is_refused(sealed, bad):
    entry = {**dev(sealed / "videos/drone.webm", 80.0), **bad}
    assert benchwindows.problems(entry)


def test_the_final_cut_counts_its_spare(sealed):
    # 5.5 s stored (150 frames + spare) ending 0.95 s before the sealed window: refused, though
    # the 5.0 s coded window alone would keep 1.45 s
    assert benchwindows.problems(dev(sealed / "videos/drone.webm", 23.55, frames=165))


def test_check_raises(sealed):
    with pytest.raises(benchwindows.SealedWindowError):
        benchwindows.check([dev(sealed / "videos/drone.webm", 35.0)])


def test_canonical_asset_ids():
    c = benchwindows.canonical
    assert c("Johnny_1280x720_60.y4m") == c("Johnny_1920x1080_60") == "johnny"
    assert c("BlueSky_360p25.y4m") == c("BlueSky_360p25_v2", True) == "bluesky"
    assert c("ControlledBurn_1280x720p30_420", True) == "controlledburn"
    assert c("FoodMarket2_1280x720_5994fps_10bit_420.y4m") == "foodmarket"  # KNOWN_VARIANTS
    # an ordinary file keeps its whole stem: dates and numbers are part of a title
    assert c("/a/2025-01-10_St._Johannes.webm") == c("/b/2025-01-10_St._Johannes.webm")
    assert c("/a/2025-01-10_St._Johannes.webm") != c("/a/2025-01-11_Other.webm")


def test_real_manifests_load():
    benchwindows.sealed.cache_clear()
    s = benchwindows.sealed()
    assert sum(len(v) for v in s.windows.values()) >= 97 + 100
    assert len(s.sequences) >= 30  # 34 rated rows; resolution variants share an asset ID
    assert "johnny" in s.sequences


def test_a_differently_named_symlink_to_a_rated_file_is_refused(sealed):
    eligible = sealed / "a3_720p"
    eligible.mkdir()
    (eligible / "Johnny_1280x720_60.y4m").write_bytes(b"z")
    os.symlink(eligible / "Johnny_1280x720_60.y4m", sealed / "harmless_name.y4m")
    assert benchwindows.problems(dev(sealed / "harmless_name.y4m", 0.0, 130, "60/1"))


def test_rated_and_build_excluded_vc1k_recordings_are_sealed_whole(sealed):
    rated = sealed / "vc1k/android_indoor_slowmotion_darklight_720x1280_30_111.mp4"
    # its rated window is 2-7 s; any other window of the recording is refused too
    assert any("sealed whole" in p for p in benchwindows.problems(dev(rated, 10.0)))
    excluded = sealed / "vc1k/ios_outdoor_fastmotion_goodlight_1280x720_30_222.mp4"
    excluded.write_bytes(b"e")
    assert any("sealed whole" in p for p in benchwindows.problems(dev(excluded, 3.0)))
    unused = sealed / "vc1k/ios_indoor_slowmotion_goodlight_720x1280_30_333.mp4"
    unused.write_bytes(b"u")
    assert not benchwindows.problems(dev(unused, 2.0))


def test_the_recorded_source_interval_is_what_is_checked(sealed):
    # a variable-rate cut whose 150 frames span 9.5 s of source: 20-29.5 s comes within 1 s of 30
    entry = dev(sealed / "videos/drone.webm", 20.0, source_end=29.5)
    assert benchwindows.problems(entry)
    assert not benchwindows.problems({**entry, "source_end": 28.5})
    # a legacy build is checked on its lock's certified interval, never an estimate
    legacy = {**entry, "recipe": "legacy", "certified_first": 20.0, "certified_end": 29.5}
    assert benchwindows.problems(legacy)
    assert not benchwindows.problems({**legacy, "certified_end": 28.5})


def test_a_renamed_copy_of_a_sealed_file_is_that_file(sealed):
    # identity by content: the same bytes under another name and directory
    copy = sealed / "elsewhere"
    copy.mkdir()
    (copy / "unrelated_title.webm").write_bytes((sealed / "videos/drone.webm").read_bytes())
    benchwindows.sealed.cache_clear()
    assert benchwindows.problems(dev(copy / "unrelated_title.webm", 35.0))
    assert not benchwindows.problems(dev(copy / "unrelated_title.webm", 80.0))


def test_an_excerpt_is_checked_on_its_originals_timeline(sealed):
    excerpt = sealed / "excerpt_of_drone.webm"
    excerpt.write_bytes(b"different bytes")
    # frame zero of the excerpt is second 28 of the rated drone video: its 2-7 s are 30-35 s
    entry = dev(excerpt, 2.0, origin_asset="drone", origin_offset=28.0)
    assert benchwindows.problems(entry)
    assert not benchwindows.problems({**entry, "origin_offset": 60.0})


def rated(sealed, rows):
    """Replace the rated "ours" manifest's rows (the loader re-reads it)."""
    (sealed / "ours.json").write_text(json.dumps({"clips": rows}))
    benchwindows.sealed.cache_clear()


def test_a_rated_cut_is_sealed_on_its_recorded_source_interval(sealed):
    # Astra round 4: a VFR rated cut from 30 s, 150 frames at an output rate of 30 fps, whose
    # frames span source 30-40 s; frames/fps would say 30-35 s
    drone = sealed / "videos/drone.webm"
    rated(sealed, [{"name": "ho_drone", "source": str(drone), "start": 30.0, "frames": 150,
                    "fps": 30.0, "source_first": 30.0, "source_end": 40.0}])
    assert benchwindows.problems(dev(drone, 37.0, frames=60))
    assert not benchwindows.problems(dev(drone, 41.5, frames=60))


def certify(sealed, rows, intervals, manifest="ours.json"):
    """Write the certificates `benchwindows.certify` would for `rows` (each its interval)."""
    out = {}
    for row, interval in zip(rows, intervals):
        key = f"{manifest}|{row['name']}"
        cert = {"cut": benchwindows.cut_digest(row),
                "fingerprint": benchwindows.fingerprint(row["source"]), "interval": interval}
        out[key] = {**cert, "check": benchwindows.certificate_check(key, cert)}
    (sealed / "certified.json").write_text(json.dumps({"intervals": out}))
    benchwindows.sealed.cache_clear()


def test_a_rated_cut_without_a_recorded_or_certified_interval_seals_its_whole_source(sealed):
    drone = sealed / "videos/drone.webm"
    row = {"name": "ho_drone", "source": str(drone), "start": 30.0, "frames": 150, "fps": 30.0}
    rated(sealed, [row])
    assert benchwindows.problems(dev(drone, 200.0))
    # a current certificate (sourcetime.certified_interval of its frame times) replaces it
    certify(sealed, [row], [[30.0, 40.0]])
    assert not benchwindows.problems(dev(drone, 200.0))
    assert benchwindows.problems(dev(drone, 37.0, frames=60))
    # a certificate of other bytes is not this file's
    drone.write_bytes(b"other bytes")
    benchwindows.sealed.cache_clear()
    assert benchwindows.problems(dev(drone, 200.0))


def test_an_own_asset_id_does_not_hide_the_original(sealed):
    excerpt = sealed / "excerpt.webm"
    excerpt.write_bytes(b"excerpt")
    entry = dev(excerpt, 2.0, asset_id="excerpt_own_id", origin_asset="drone",
                origin_offset=28.0)
    assert benchwindows.problems(entry)

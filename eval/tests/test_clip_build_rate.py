"""Clip builds take a source's real frame rate and never invent or drop frames
(eval/clipset/build_pool.py, dupcheck.py; 2026-12-05: a ~30 fps VC-1K call was built at 60 fps from
its r_frame_rate of 120/1, every other frame a near-copy, and a 30.02 fps one at 15.01 fps)."""

import json
import shutil
import subprocess
import sys
from pathlib import Path

import numpy as np
import pytest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "clipset"))
import build_pool  # noqa: E402
import dupcheck  # noqa: E402


def test_a_variable_rate_phone_file_takes_its_average_not_its_base_rate():
    # the defective clip's own ffprobe readings: 577 frames in 19.24 s, avg 29.99, r 120/1
    fps, vfr = build_pool.frame_rate(577, 19.2402, 17310000 / 577193, 120.0)
    assert fps == pytest.approx(29.99, abs=0.01) and vfr


def test_a_constant_rate_file_keeps_its_rate():
    assert build_pool.frame_rate(300, 10.0, 30.0, 30.0) == (30.0, False)
    # a webm whose average reads 0/0 takes its base rate when frames over duration agree
    assert build_pool.frame_rate(1404, 58.568, 0.0, 24000 / 1001)[0] == pytest.approx(24000 / 1001)


def test_a_variable_rate_file_whose_declared_rates_lie_takes_frames_over_duration():
    # a vcd2 call: 226 frames in 15.033 s, declared 30/1 average and base
    fps, vfr = build_pool.frame_rate(226, 15.033, 30.0, 30.0)
    assert fps == pytest.approx(15.03, abs=0.01) and vfr


def test_no_frame_count_or_duration_is_refused():
    with pytest.raises(build_pool.RateError):
        build_pool.frame_rate(0, 0.0, 30.0, 30.0)
    with pytest.raises(build_pool.RateError):
        build_pool.frame_rate(577, 0.0, 30.0, 120.0)


def test_30_02_fps_is_not_halved():
    assert not 30.02 > build_pool.MAX_FPS * (1 + build_pool.RATE_TOLERANCE)
    assert 50.0 > build_pool.MAX_FPS * (1 + build_pool.RATE_TOLERANCE)


def test_repeats_flag_copies_among_moving_frames_not_a_still_camera():
    rng = np.random.default_rng(0)
    moving = rng.uniform(1.0, 2.0, 200)
    doubled = moving.copy()
    doubled[::2] = 0.01  # every other frame a near-copy (the 60 fps build)
    still = rng.uniform(0.15, 0.3, 200)  # a static camera: every difference small together
    assert dupcheck.repeats(doubled).mean() == pytest.approx(0.5, abs=0.02)
    assert dupcheck.repeats(moving).mean() == 0
    assert dupcheck.repeats(still).mean() < 0.02
    held = moving.copy()
    held[[50, 120]] = 0.0  # two held frames in a call: real content, under the limit
    assert dupcheck.repeats(held).mean() < dupcheck.MAX_REPEAT_SHARE


def test_the_build_reads_the_final_progress_record():
    progress = "frame=60\ndup_frames=0\ndrop_frames=0\nprogress=continue\n" \
               "frame=120\ndup_frames=29\ndrop_frames=0\nprogress=end\n"
    assert build_pool.resampled(progress) == {"dup_frames": 29, "drop_frames": 0}


@pytest.mark.parametrize("progress", [
    "frame=60\ndup_frames=0\ndrop_frames=0\nprogress=continue\n",  # no final record
    "frame=60\ndrop_frames=0\nprogress=end\n",  # a count missing
    "frame=60\ndup_frames=x\ndrop_frames=0\nprogress=end\n",  # malformed
    ""])
def test_an_incomplete_progress_record_is_an_integrity_failure(progress):
    with pytest.raises(build_pool.IntegrityError):
        build_pool.resampled(progress)


def test_an_integrity_failure_fails_the_build_and_publishes_nothing(tmp_path, monkeypatch):
    source = tmp_path / "src.mp4"
    source.write_bytes(b"s")
    selection = tmp_path / "sel.json"
    selection.write_text(json.dumps({"name": "t_set", "clips": [
        {"name": "a", "source": str(source), "content_class": "static"}]}))
    inventory = tmp_path / "inv.json"
    inventory.write_text(json.dumps({"clips": []}))

    def refuse(*_args, **_kwargs):
        raise build_pool.IntegrityError("the encode duplicated 1 and dropped 0 frames")
    monkeypatch.setattr(build_pool, "encode", refuse)
    monkeypatch.setattr(sys, "argv", ["build_pool.py", str(selection), "--data-root",
                                      str(tmp_path), "--inventory", str(inventory)])
    assert build_pool.main() == 1
    assert not (tmp_path / "clips" / "t_set.json").exists()


def segments_fixture(tmp_path, segments, name="vfr.mkv"):
    """One file of (colour, rate, seconds) segments, frame times as the rates give them."""
    parts = []
    for i, (colour, rate, seconds) in enumerate(segments):
        part = tmp_path / f"{name}.{i}.mkv"
        subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i",
                        f"color=c={colour}:s=16x16:r={rate}:d={seconds}", "-c:v", "ffv1",
                        str(part)], check=True)
        parts.append(f"file '{part}'")
    (tmp_path / f"{name}.txt").write_text("\n".join(parts) + "\n")
    source = tmp_path / name
    subprocess.run(["ffmpeg", "-v", "error", "-f", "concat", "-safe", "0", "-i",
                    str(tmp_path / f"{name}.txt"), "-c", "copy", str(source)], check=True)
    return source


def luma(path):
    raw = subprocess.run(["ffmpeg", "-v", "error", "-i", str(path), "-fps_mode", "passthrough",
                          "-pix_fmt", "gray", "-f", "rawvideo", "-"], capture_output=True,
                         check=True).stdout
    return np.frombuffer(raw, np.uint8).reshape(-1, 16 * 16)


def build_one(tmp_path, job):
    """encode() as main runs it: in a staging directory; returns (entry, staged file)."""
    staging = tmp_path / "staging"
    staging.mkdir(exist_ok=True)
    return build_pool.encode({"content_class": "static", "form": "camera", "max_height": 16,
                              **job}, staging, {})


#: Two greys close enough that the scene-cut check sees no cut between them.
DARK, LIGHT = "0x101010", "0x1c1c1c"
needs_ffmpeg = pytest.mark.skipif(shutil.which("ffmpeg") is None, reason="needs ffmpeg")


@needs_ffmpeg
def test_a_window_is_cut_in_source_time(tmp_path):
    """Astra's case at the production minimum: 8 s at 10 fps then 8 s at 30 fps (20 fps on
    average). A 9-second window from 0 holds 80 + 30 = 110 frames and ends at source 9 s; an
    output-time limit (9 s at 20 fps = 180 frames) would have run to source 11 s."""
    source = segments_fixture(tmp_path, [(DARK, 10, 8), (LIGHT, 30, 8)])
    entry, staged = build_one(tmp_path, {"name": "w", "source": str(source), "start": 0.0,
                                         "seconds": 9.0})
    frames = luma(staged)
    assert len(frames) == 110 == entry["frames"]
    assert (frames.mean(1) < 22).sum() == 80
    assert entry["source_first"] == pytest.approx(0.0, abs=1e-3)
    assert entry["source_last"] == pytest.approx(9.0 - 1 / 30, abs=1e-3)
    assert entry["source_end"] == pytest.approx(9.0, abs=1e-3)


@needs_ffmpeg
def test_a_window_across_sparse_and_dense_frames_records_its_true_span(tmp_path):
    """6-10 s of the fixture: 20 sparse frames (6-8 s) then 60 dense ones (8-10 s)."""
    source = segments_fixture(tmp_path, [(DARK, 10, 8), (LIGHT, 30, 8)])
    entry, staged = build_one(tmp_path, {"name": "w2", "source": str(source), "start": 6.0,
                                         "seconds": 4.0})
    frames = luma(staged)
    assert len(frames) == 80 == entry["frames"]
    dark = frames.mean(1) < 22
    assert dark.sum() == 20 and dark[:20].all()
    assert entry["source_first"] == pytest.approx(6.0, abs=1e-3)
    assert entry["source_end"] == pytest.approx(10.0, abs=1e-3)


@needs_ffmpeg
def test_a_scene_cut_on_variable_rate_input_shortens_the_window_in_source_time(tmp_path):
    """Astra's loop case at the production minimum: 30 fps black, slowing to 10 fps white at
    source 5 s (19.1 fps on average). The cut is found at stored second 7.9; it is source second
    5.0, so the retry takes [0, 4.8) and the clip is 144 black frames, once."""
    source = segments_fixture(tmp_path, [("black", 30, 5), ("white", 10, 6)])
    entry, staged = build_one(tmp_path, {"name": "cut", "source": str(source), "start": 0.0,
                                         "seconds": 11.0})
    frames = luma(staged)
    assert len(frames) == 144 == entry["frames"]
    assert frames.max() < 64
    assert entry["source_end"] == pytest.approx(4.8, abs=0.04)


@needs_ffmpeg
def test_a_failed_rebuild_leaves_the_clip_set_and_its_files_byte_for_byte(tmp_path, monkeypatch):
    """Generation 1 builds clip a. Generation 2 changes a (it builds fine) and adds b, whose
    source cannot be read: the build fails, and the manifest and every file it lists are the
    generation-1 bytes; nothing staged is left behind."""
    source = segments_fixture(tmp_path, [(DARK, 10, 8), (LIGHT, 30, 8)])
    broken = tmp_path / "broken.mkv"
    broken.write_bytes(b"not a video")
    inventory = tmp_path / "inv.json"
    inventory.write_text(json.dumps({"clips": []}))

    def run(clips):
        selection = tmp_path / "sel.json"
        selection.write_text(json.dumps({"name": "t_set", "clips": clips}))
        monkeypatch.setattr(sys, "argv", ["build_pool.py", str(selection), "--data-root",
                                          str(tmp_path), "--inventory", str(inventory),
                                          "--workers", "1"])
        return build_pool.main()

    clip_a = {"name": "a", "source": str(source), "start": 0.0, "seconds": 9.0,
              "content_class": "static", "height": 16}
    assert run([clip_a]) == 0
    manifest = tmp_path / "clips" / "t_set.json"
    before = manifest.read_bytes()
    listed = {e["yuv"]: (tmp_path / e["yuv"]).read_bytes()
              for e in json.loads(before)["clips"]}
    clip_b = {"name": "b", "source": str(broken), "start": 0.0, "seconds": 5.0,
              "content_class": "static", "height": 16}
    assert run([{**clip_a, "seconds": 8.5}, clip_b]) == 1
    assert manifest.read_bytes() == before
    assert {p: (tmp_path / p).read_bytes() for p in listed} == listed
    assert not list((tmp_path / "clips" / "t_set").glob(".staging-*"))
    assert sorted(p.name for p in (tmp_path / "clips" / "t_set").iterdir()) == \
        sorted(Path(p).name for p in listed)


@needs_ffmpeg
def test_the_whole_path_from_build_to_seal(tmp_path, monkeypatch):
    """build_pool.main writes the clip set; devsets loads it through its definition and lock;
    the seal judges the interval the builder recorded. A rated window at 10.5-12 s of the same
    file: a 0-9.6 s cut (last frame shown until 9.6) comes within the 1 s guard and is refused;
    a 0-9 s cut is admitted. (At 20 fps on average an output-time reading of the 9 s cut, 180
    frames, would have run to source 11 s.)"""
    from types import SimpleNamespace
    from nceval import benchwindows, devsets
    source = segments_fixture(tmp_path, [(DARK, 10, 8), (LIGHT, 30, 8)])
    (tmp_path / "rated.json").write_text(json.dumps({"clips": [
        {"name": "rated", "source": str(source), "start": 10.5, "seconds": 1.5,
         "source_first": 10.5, "source_end": 12.0}]}))
    for name in ("ctc.json", "vc1k.json"):
        (tmp_path / name).write_text(json.dumps({"clips": []}))
    (tmp_path / "sel.json").write_text(json.dumps({"clips": [], "excluded": {}}))
    monkeypatch.setattr(benchwindows, "CLIPSET_DIR", tmp_path)
    monkeypatch.setattr(benchwindows, "MANIFESTS", ("rated.json",))
    monkeypatch.setattr(benchwindows, "RATED_SEQUENCES", "ctc.json")
    monkeypatch.setattr(benchwindows, "RATED_VC1K", "vc1k.json")
    monkeypatch.setattr(benchwindows, "VC1K_SELECTION", "sel.json")
    monkeypatch.setattr(benchwindows, "CERTIFIED", tmp_path / "certified.json")
    benchwindows.sealed.cache_clear()
    monkeypatch.setattr(devsets, "load_paths", lambda: SimpleNamespace(clips=tmp_path / "clips"))
    monkeypatch.setattr(devsets, "DEFINITIONS", {"a": tmp_path / "def_a.json"})
    monkeypatch.setattr(devsets, "LOCKS", {"a": tmp_path / "lock_a.json"})
    inventory = tmp_path / "inv.json"
    inventory.write_text(json.dumps({"clips": []}))
    (tmp_path / "def_a.json").write_text(json.dumps({"role": "active", "parts": [
        {"clipset": "t_set", "dataset": "ours"}]}))
    try:
        for seconds, admitted in ((9.6, False), (9.0, True)):
            selection = tmp_path / "sel_build.json"
            selection.write_text(json.dumps({"name": "t_set", "clips": [
                {"name": "a", "source": str(source), "start": 0.0, "seconds": seconds,
                 "content_class": "static", "height": 16}]}))
            monkeypatch.setattr(sys, "argv", ["build_pool.py", str(selection), "--data-root",
                                              str(tmp_path), "--inventory", str(inventory)])
            assert build_pool.main() == 0
            if admitted:
                devsets.freeze("a")
                assert devsets.entries("a")[0]["source_end"] == pytest.approx(9.0, abs=1e-3)
            else:
                with pytest.raises(benchwindows.SealedWindowError):
                    devsets.freeze("a")
    finally:
        benchwindows.sealed.cache_clear()


def run_main(tmp_path, monkeypatch, clips, name="t_set"):
    """build_pool.main on a selection of `clips` under tmp_path (its data root)."""
    inventory = tmp_path / "inv.json"
    inventory.write_text(json.dumps({"clips": []}))
    selection = tmp_path / "sel.json"
    selection.write_text(json.dumps({"name": name, "clips": clips}))
    monkeypatch.setattr(sys, "argv", ["build_pool.py", str(selection), "--data-root",
                                      str(tmp_path), "--inventory", str(inventory),
                                      "--workers", "1"])
    return build_pool.main()


@needs_ffmpeg
def test_a_successful_build_deletes_only_what_its_previous_manifest_listed(tmp_path,
                                                                          monkeypatch):
    """Astra round 4: an unmanaged file in the set's directory survives every build; a clip the
    new manifest drops is removed by its listed path."""
    source = segments_fixture(tmp_path, [(DARK, 10, 8), (LIGHT, 30, 8)])
    out = tmp_path / "clips" / "t_set"
    out.mkdir(parents=True)
    (out / "manual.mp4").write_bytes(b"not ours")
    clip = {"name": "a", "source": str(source), "start": 0.0, "seconds": 9.0,
            "content_class": "static", "height": 16}
    assert run_main(tmp_path, monkeypatch, [clip]) == 0
    first = json.loads((tmp_path / "clips" / "t_set.json").read_text())["clips"][0]["yuv"]
    assert run_main(tmp_path, monkeypatch, [{**clip, "seconds": 8.5}]) == 0
    assert (out / "manual.mp4").read_bytes() == b"not ours"
    assert not (tmp_path / first).exists()  # the previous build of a, listed and replaced


def test_retirement_unlinks_only_listed_builder_files_never_a_links_target(tmp_path,
                                                                            monkeypatch):
    """Astra round 5, finding 2: the previous manifest lists a symlink (to an unlisted manual
    file), a hand-placed file under another name, a file outside the set's directory and a
    file the builder published; an empty replacement retires only the last, by its own
    directory entry."""
    out = tmp_path / "clips" / "t_set"
    other = tmp_path / "clips" / "elsewhere"
    out.mkdir(parents=True)
    other.mkdir()
    (out / "manual.mp4").write_bytes(b"not ours")
    (out / "old.0123456789ab.mp4").symlink_to(out / "manual.mp4")
    (out / "hand.mp4").write_bytes(b"placed by hand")
    (other / "far.0123456789ab.mp4").write_bytes(b"another set's")
    (out / "built.0123456789ab.mp4").write_bytes(b"ours")
    rows = [{"name": "old", "yuv": "clips/t_set/old.0123456789ab.mp4"},
            {"name": "hand", "yuv": "clips/t_set/hand.mp4.bak"},
            {"name": "far", "yuv": "clips/elsewhere/far.0123456789ab.mp4"},
            {"name": "built", "yuv": "clips/t_set/built.0123456789ab.mp4"},
            {"name": "x", "yuv": "clips/t_set/hand.mp4"}]
    (tmp_path / "clips" / "t_set.json").write_text(json.dumps({"name": "t_set", "clips": rows}))
    assert run_main(tmp_path, monkeypatch, []) == 0
    assert (out / "manual.mp4").read_bytes() == b"not ours"
    assert (out / "old.0123456789ab.mp4").is_symlink()
    assert (out / "hand.mp4").read_bytes() == b"placed by hand"
    assert (other / "far.0123456789ab.mp4").read_bytes() == b"another set's"
    assert not (out / "built.0123456789ab.mp4").exists()


def test_a_second_writer_of_the_same_set_is_refused(tmp_path, monkeypatch):
    (tmp_path / "clips").mkdir()
    held = open(tmp_path / "clips" / "t_set.lock", "w")
    import fcntl
    fcntl.flock(held, fcntl.LOCK_EX)
    try:
        with pytest.raises(SystemExit, match="another build"):
            run_main(tmp_path, monkeypatch, [])
    finally:
        held.close()


@needs_ffmpeg
def test_the_first_video_stream_is_the_one_encoded(tmp_path):
    """Astra round 4: two video tracks of equal length, black 16x16 first and white 32x32
    second; the builder probes v:0 and must encode v:0."""
    for colour, size, name in (("black", "16x16", "v0.mkv"), ("white", "32x32", "v1.mkv")):
        subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i",
                        f"color=c={colour}:s={size}:r=10:d=8", "-c:v", "ffv1",
                        str(tmp_path / name)], check=True)
    source = tmp_path / "two.mkv"
    subprocess.run(["ffmpeg", "-v", "error", "-i", str(tmp_path / "v0.mkv"), "-i",
                    str(tmp_path / "v1.mkv"), "-map", "0:v", "-map", "1:v", "-c", "copy",
                    str(source)], check=True)
    entry, staged = build_one(tmp_path, {"name": "two", "source": str(source), "start": 0.0,
                                         "seconds": 6.0})
    assert (entry["width"], entry["height"]) == (16, 16)
    assert luma(staged).max() < 64


@needs_ffmpeg
def test_a_window_starting_between_frames_of_a_late_starting_file(tmp_path):
    """The file's frames start at 0.033 s (a phone recording's start time) and the window starts
    between two frames: ffmpeg's seek and the builder's frame times agree on which 50 frames are
    taken; the trim counts from the first frame taken."""
    plain = segments_fixture(tmp_path, [(DARK, 10, 12)], name="plain.mkv")
    source = tmp_path / "late.mkv"
    subprocess.run(["ffmpeg", "-v", "error", "-i", str(plain), "-c", "copy",
                    "-output_ts_offset", "0.033", str(source)], check=True)
    entry, staged = build_one(tmp_path, {"name": "late", "source": str(source), "start": 2.05,
                                         "exact_frames": 50})
    assert entry["frames"] == 50 == len(luma(staged))
    assert entry["source_first"] == pytest.approx(2.1, abs=1e-3)
    assert entry["source_end"] == pytest.approx(7.1, abs=1e-3)

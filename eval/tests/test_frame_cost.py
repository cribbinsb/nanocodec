"""tools/dev/frame_cost.py: the callgrind format parser, frame classes, the benchmark command,
and the report's labels and stream-identity line."""
import json
import os
import sys
import time
from pathlib import Path
from types import SimpleNamespace

import pytest

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "tools" / "dev"))
import frame_cost  # noqa: E402

#: A callgrind file with name compression, an inlined file (fi/fe), subposition compression
#: and a call whose inclusive cost must not count as self cost.
CALLGRIND = """# callgrind format
version: 1
positions: line
events: Ir
summary: 160

ob=(1) /bin/nanocodec
fl=(1) src/main.rs
fn=(1) main
10 5
+2 5
cfl=(2) src/enc.rs
cfn=(2) encode
calls=3 20
* 100
fi=(3) src/kernel.rs
40 50
fe=(1)
-28 0
fl=(2)
fn=(2)
20 100
"""


def test_parse_self_costs_by_function_file_and_line():
    # self costs: main 5+5+50+0 (the call line's 100 is the callee's inclusive cost)
    text = CALLGRIND.replace("summary: 160", "summary: 160")
    profile = frame_cost.parse_callgrind(text)
    assert profile.events == ["Ir"]
    assert profile.by("fn") == {"main": [60], "encode": [100]}
    assert profile.by("file") == {"src/main.rs": [10], "src/kernel.rs": [50],
                                  "src/enc.rs": [100]}
    lines = profile.by("line")
    assert lines["src/main.rs:10"] == [5] and lines["src/main.rs:12"] == [5]
    assert lines["src/kernel.rs:40"] == [50] and lines["src/enc.rs:20"] == [100]
    assert lines["src/main.rs:12"] == [5]          # '*' and -28 resolved against the last line
    assert profile.totals == [160]
    # who calls what: the call line's inclusive cost, per caller and callee
    assert profile.by("call") == {"main -> encode": [100]}


def test_parse_refuses_costs_that_do_not_add_up():
    with pytest.raises(ValueError, match="add up"):
        frame_cost.parse_callgrind(CALLGRIND.replace("summary: 160", "summary: 161"))


def test_parse_refuses_instruction_positions():
    with pytest.raises(ValueError, match="dump-instr"):
        frame_cost.parse_callgrind("positions: instr line\nevents: Ir\n")


def test_frame_classes():
    assert frame_cost.frame_class({"type": "Key", "temporal_layer": "0"}) == "key"
    assert frame_cost.frame_class({"type": "Inter", "temporal_layer": "1"}) == "T1"
    assert frame_cost.frame_class({"type": "Held", "temporal_layer": "0"}) == "held"


def clip():
    return SimpleNamespace(name="c", yuv=Path("/clips/c.yuv"), width=1280, height=720,
                           fps=30.0, frames=300, source_kbps=3000.0)


def test_encode_argv_is_the_benchmark_command_plus_params():
    arm = frame_cost.Arm("cand", Path("/b/nanocodec-x"), ["a.b=1"])
    argv = frame_cost.encode_argv(arm, "h264", "veryfast", clip(), 30, 500, ["layers.count=2"],
                                  Path("/o/s.264"), Path("/o/rate.csv"))
    assert argv[0] == "/b/nanocodec-x"
    assert argv[argv.index("--preset") + 1] == "veryfast"
    assert argv[argv.index("--bitrate") + 1] == "500"
    assert argv[argv.index("--frames") + 1] == "30"
    assert "--strict-buffer" in argv                    # the record's CBR conditions
    assert argv[-6:] == ["--param", "layers.count=2", "--param", "a.b=1",
                         "--rate-log", "/o/rate.csv"]


def test_rate_above_the_source_cap_is_refused():
    assert "half its source" in frame_cost.cap_problem(clip(), 2000)
    assert frame_cost.cap_problem(clip(), 1500) is None


def test_missing_inputs_are_named_before_launch(tmp_path, monkeypatch):
    monkeypatch.setattr(frame_cost.fairness, "RECORD", tmp_path / "benchmark-fairness.toml")
    arm = frame_cost.Arm("base", tmp_path / "nanocodec", [])
    problems = frame_cost.input_problems([arm], [clip()])
    assert len(problems) == 3                           # the record, the binary, the clip
    assert "benchmark command record" in problems[0]
    with pytest.raises(SystemExit, match="refused before launch"):
        frame_cost.refuse(problems)
    frame_cost.refuse([])                               # nothing wrong: no stop


def test_identity_needs_every_arm_complete():
    base, cand = result("base", 90, "s"), result("cand", 90, "s")
    assert "IDENTICAL" in frame_cost.identity_line([base, cand], 4)
    assert "NO VERDICT" in frame_cost.identity_line([base, cand], 5)     # frames missing
    assert "NO VERDICT" in frame_cost.identity_line([base, {**cand, "stream_sha256": ""}], 4)


def test_arm_parse(tmp_path):
    binary = tmp_path / "nanocodec"
    binary.write_text("elf")
    arm = frame_cost.Arm.parse(f"cand={binary},a.b=1,c.d=2")
    assert (arm.name, arm.binary, arm.params) == ("cand", binary, ["a.b=1", "c.d=2"])


def profile(ir_main, ir_kernel):
    return frame_cost.Profile(["Ir"], [ir_main + ir_kernel],
                              {("m.rs", 1, "main"): [ir_main], ("k.rs", 2, "kernel"): [ir_kernel]})


def result(name, kernel_cost, sha):
    rows = [{"type": "Key", "temporal_layer": "0", "bytes": "900"},
            {"type": "Inter", "temporal_layer": "0", "bytes": "100"},
            {"type": "Inter", "temporal_layer": "1", "bytes": "50"},
            {"type": "Inter", "temporal_layer": "0", "bytes": "100"}]
    profiles = [profile(1000, 0), profile(10, kernel_cost), profile(10, 5), profile(10, kernel_cost)]
    out = frame_cost.summarise(frame_cost.Arm(name, Path("/b"), []), rows, profiles)
    out.update(stream_sha256=sha, stream_bytes=1150)
    return out


def data(arms):
    return {"codec": "h264", "preset": "veryfast", "clip": "c", "frames": 4, "kbps": 500,
            "params": [], "cache_sim": False, "arms": arms}


def test_class_means_and_attribution():
    base = result("base", 90, "s")
    means = frame_cost.class_means(base, 0)
    assert means["T0"] == {"frames": 2, "Ir": 100.0}
    assert means["key"]["Ir"] == 1000.0               # frame 0: key with start-up
    assert frame_cost.attribution(base, "T0", "fn") == {"main": 10.0, "kernel": 90.0}
    assert frame_cost.class_means(base, 2)["T0"]["frames"] == 1    # --skip


def test_report_labels_identity_and_diff():
    text = frame_cost.report(data([result("base", 90, "s"), result("cand", 80, "s")]),
                             "T0", "fn", 5, None, 0)
    assert text.startswith("measured: callgrind instructions")
    assert "streams: IDENTICAL" in text
    assert "-10.00 % vs base" in text
    assert "kernel" in text.split("T0 frames")[1].splitlines()[2]   # largest change first
    differ = frame_cost.report(data([result("base", 90, "s"), result("cand", 80, "t")]),
                               None, "fn", 5, None, 0)
    assert "streams: DIFFER" in differ


def test_decode_rows_leave_out_frames_without_an_access_unit():
    rows = [{"type": "Key", "bytes": "900"}, {"type": "Dropped", "bytes": "0"},
            {"type": "Held", "bytes": "3"}, {"type": "Inter", "bytes": "40"}]
    assert [r["type"] for r in frame_cost.decoded_rows(rows)] == ["Key", "Held", "Inter"]
    argv = frame_cost.decode_argv(Path("/b/nanocodec"), "h264", Path("/s.bin"))
    assert argv == ["/b/nanocodec", "decode", "--codec", "h264", "--input", "/s.bin",
                    "--output", "/dev/null"]


def test_report_adds_decode_cost_and_ratio():
    base = result("base", 90, "s")
    decode = result("base", 15, "s")
    base["decode"] = {key: decode[key] for key in ("arm", "events", "frames", "attribution")}
    text = frame_cost.report(data([base]), "T0", "fn", 5, None, 0)
    lines = text.split("our decoder on the same streams")[1].splitlines()
    t0 = next(line for line in lines if line.strip().startswith("T0"))
    assert "Ir              25" in t0 and "encode/decode 4.00x" in t0
    assert "our decoder" not in frame_cost.report(data([result("b", 90, "s")]), "T0", "fn",
                                                  5, None, 0)


def test_remote_command_stages_the_binaries_and_clip_entry(tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    binary = tmp_path / "elsewhere" / "nanocodec"
    binary.parent.mkdir()
    binary.write_bytes(b"bin")
    clip_info = frame_cost.ClipInfo("c", Path.home() / "nanocodec-data/clips/quick/c.yuv",
                                    1280, 720, 30.0, 300, 3000.0)
    a = SimpleNamespace(out="remote-out/fc", expect_minutes=5.0, codec="h264",
                        preset="veryfast", frames=10, skip=0, param=["layers.count=2"],
                        rung=None, kbps=None, cache_sim=False, decode=True, labels=True,
                        input_format="i420",
                        arm=[frame_cost.Arm("base", binary, []),
                             frame_cost.Arm("cand", binary, ["a.b=1"])])
    command, stage = frame_cost.remote_command(a, clip_info)
    split = command.index("--")
    outer, inner = command[:split], command[split + 1:]
    assert "--labels" in inner
    assert outer[outer.index("--clip") + 1] == str(clip_info.yuv)
    assert outer[outer.index("--data") + 1] == "remote-out/fc/box"
    assert outer[outer.index("--fetch") + 1] == "remote-out/fc"
    assert "base=remote-out/fc/box/base/nanocodec" in inner
    assert "cand=remote-out/fc/box/cand/nanocodec,a.b=1" in inner
    assert "--decode" in inner
    assert (stage / "cand" / "nanocodec").read_bytes() == b"bin"
    entry = json.loads((stage / "clip.json").read_text())
    assert entry["yuv"] == "~/nanocodec-data/clips/quick/c.yuv"
    assert frame_cost.find_clip(str(stage / "clip.json")).yuv == clip_info.yuv


def test_remote_runs_from_one_worktree_get_their_own_job_directories(tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    first = frame_cost.remote_job_name(tmp_path / "remote-out" / "prof-av1-fast")
    second = frame_cost.remote_job_name(tmp_path / "remote-out" / "prof-av2-fast")
    assert first != second
    assert first.startswith(f"{tmp_path.name}-fc-") and "/" not in first
    assert first == frame_cost.remote_job_name(tmp_path / "remote-out" / "prof-av1-fast")


def test_a_raw_clip_from_frame_0_is_read_from_its_own_file(tmp_path):
    raw = frame_cost.ClipInfo("c", tmp_path / "c.yuv", 4, 2, 30.0, 3, 100.0)
    assert not raw.encoded
    with frame_cost.served_frames(raw, 2) as encode_input:
        assert encode_input() == raw


def test_a_stored_clip_is_served_decoded_through_a_fifo(tmp_path, monkeypatch):
    # nceval.clipframes serves the frames; a stand-in decoder writes them.
    from nceval import clipframes
    width, height, frames = 4, 2, 3
    frame = bytes(range(width * height * 3 // 2))
    script = tmp_path / "decode.sh"
    script.write_text(f"#!/bin/sh\nhead -c {frames * len(frame)} {tmp_path / 'frames.yuv'}\n")
    script.chmod(0o755)
    (tmp_path / "frames.yuv").write_bytes(frame * frames)
    monkeypatch.setattr(clipframes, "decode_command", lambda clip, n: [str(script)])
    monkeypatch.setenv("TMPDIR", str(tmp_path))
    stored = frame_cost.ClipInfo("c", tmp_path / "c.mp4", width, height, 30.0, 300, 3000.0)
    assert stored.encoded
    with frame_cost.served_frames(stored, frames) as encode_input:
        served = encode_input()
        assert served.yuv != stored.yuv and served.yuv.suffix == ".yuv"
        assert (served.width, served.height) == (width, height)
        assert served.yuv.read_bytes() == frame * frames


def test_find_clip_carries_the_start_frame_to_the_box_entry(tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    clip_info = frame_cost.ClipInfo("c", Path.home() / "nanocodec-data/clips/pool/c.mp4",
                                    1280, 720, 30.0, 1200, 8000.0, start_frame=90)
    entry = tmp_path / "clip.json"
    entry.write_text(json.dumps(clip_info.to_json()))
    assert frame_cost.find_clip(str(entry)) == clip_info


def test_label_shares_are_area_weighted_per_class_and_reported():
    rows = [{"type": "Key", "temporal_layer": "0"}, {"type": "Inter", "temporal_layer": "0"},
            {"type": "Inter", "temporal_layer": "1"}]
    # Frame 0 is left out; frame 1 codes a 16x16 static skip and four 8x8 searched leaves.
    leaves = {"frame": [0, 1, 1, 1, 1, 1, 2],
              "log2": [[4, 4], [4, 4], [3, 3], [3, 3], [3, 3], [3, 3], [4, 4]],
              "mode": [0, 4, 1, 1, 1, 0, 1],
              "skip": [0, 1, 0, 0, 1, 0, 0],
              "static_block": [0, 1, 0, 0, 0, 0, 1],
              "search": [255, 0, 3, 3, 3, 3, 1],
              "copied": [0, 1, 0, 0, 0, 0, 0]}
    shares = frame_cost.label_shares(leaves, rows)
    assert shares["T0"]["static-offered"] == 0.5 and shares["T0"]["static-skip"] == 0.5
    assert shares["T0"]["search hierarchical"] == 0.5 and shares["T0"]["intra"] == 0.125
    assert shares["T0"]["no-residual"] == 0.625
    assert shares["T1"] == {"search one-position": 1.0, "static-offered": 1.0,
                            "leaf 16x16": 1.0}
    assert shares["T0"]["leaf 16x16"] == 0.5 and shares["T0"]["leaf 8x8"] == 0.5
    base, cand = result("base", 90, "s"), result("cand", 80, "t")
    frames = len(base["frames"])
    per_frame = frame_cost.frame_shares(leaves, frames)
    assert len(per_frame) == frames
    assert all(0.0 <= f["no-residual"] <= 1.0 and 0.0 <= f["intra"] <= 1.0 for f in per_frame)
    for f in per_frame:
        f["luma_mse"] = 2.5
    base["labels"] = {"classes": shares, "frames": per_frame}
    cand["labels"] = {"classes": {"T0": {"static-offered": 0.25}}, "frames": per_frame}
    text = frame_cost.report(data([base, cand]), "T0", "fn", 5, None, 0)
    line = next(l for l in text.splitlines() if "static-offered" in l)
    assert "50.0%" in line and "25.0%" in line
    assert "\nper frame (qp" not in text
    assert "per class, mean per frame" in text and "psnr-y" in text
    listed = frame_cost.report(data([base, cand]), "T0", "fn", 5, None, 0, frames=True)
    assert "\nper frame (qp" in listed and "2.50" in listed
    assert "decisions, share" not in frame_cost.report(data([result("b", 90, "s")]), "T0",
                                                       "fn", 5, None, 0)


def test_an_encoder_that_exits_at_once_gets_its_error_back_from_the_nv12_path(tmp_path,
                                                                              monkeypatch):
    """External review 2026-12-04: the NV12 converter (ffmpeg writing a FIFO) waited forever
    to open it when the encoder failed before reading its input, and the profiler never
    returned the encoder's error. The converter here ignores SIGTERM, so it must be killed."""
    import signal
    import subprocess
    from nceval import clipframes
    script = tmp_path / "convert.sh"
    script.write_text("#!/bin/sh\ntrap '' TERM\nfor a; do last=$a; done\necho x > \"$last\"\n")
    script.chmod(0o755)
    monkeypatch.setattr(clipframes, "clip_decoder", lambda: script)
    monkeypatch.setattr(frame_cost, "STOP_TIMEOUT_S", 0.5, raising=False)
    monkeypatch.setenv("TMPDIR", str(tmp_path))
    started = []
    real = subprocess.Popen

    def popen(*args, **kwargs):
        started.append(real(*args, **kwargs))
        return started[-1]
    monkeypatch.setattr(frame_cost.subprocess, "Popen", popen)

    def hung(*_):
        raise TimeoutError("the NV12 path hung on its converter")
    previous = signal.signal(signal.SIGALRM, hung)
    signal.alarm(20)
    try:
        raw = frame_cost.ClipInfo("c", tmp_path / "c.yuv", 4, 2, 30.0, 3, 100.0)
        with pytest.raises(RuntimeError, match="invalid argument"):
            with frame_cost.nv12_frames(lambda: raw, 3) as encode_input:
                encode_input()
                raise RuntimeError("encoder: invalid argument")  # exits before opening it
    finally:
        signal.alarm(0)
        signal.signal(signal.SIGALRM, previous)
    assert started and all(p.returncode is not None for p in started)


def test_a_feeder_that_fails_fails_the_run_with_its_own_error_at_once(tmp_path, monkeypatch):
    """2026-12-04: an encoder whose FIFO feeder had died slept 32 min opening its input. A
    converter (the NV12 feeder) that exits with an error before writing anything now fails
    the run with its own stderr, the encoder (blocked opening the FIFO) killed, in seconds."""
    from nceval import clipframes
    script = tmp_path / "convert.sh"
    script.write_text("#!/bin/sh\necho 'clip.mp4: Invalid data found' >&2\nexit 1\n")
    script.chmod(0o755)
    monkeypatch.setattr(clipframes, "clip_decoder", lambda: script)
    monkeypatch.setattr(frame_cost, "STOP_TIMEOUT_S", 0.5)
    monkeypatch.setenv("TMPDIR", str(tmp_path))
    raw = frame_cost.ClipInfo("c", tmp_path / "c.yuv", 4, 2, 30.0, 3, 100.0)
    feeders = []
    started = time.monotonic()
    with pytest.raises(SystemExit, match="Invalid data found"):
        with frame_cost.nv12_frames(lambda: raw, 3, feeders) as encode_input:
            fifo = encode_input().yuv
            frame_cost.supervise(["cat", str(fifo)], "encode", feeders, stall_timeout_s=60)
    assert time.monotonic() - started < 10


def test_the_watchdog_stops_an_encoder_whose_input_never_comes(tmp_path):
    """No feeder error, but nothing writes the encoder's FIFO: the watchdog stops it after
    the stall timeout and says the feeder side stalled (the kernel wait, when readable)."""
    fifo = tmp_path / "reader0.yuv"
    os.mkfifo(fifo)
    started = time.monotonic()
    with pytest.raises(SystemExit, match="no CPU used for 1 s") as stalled:
        frame_cost.supervise(["cat", str(fifo)], "encode", [lambda: None], stall_timeout_s=1)
    assert time.monotonic() - started < 10
    if "wait_for_partner" in str(stalled.value):
        assert "stalled: the feeder" in str(stalled.value)


def test_a_supervised_run_returns_its_status_and_stderr():
    assert frame_cost.supervise(["sh", "-c", "echo bad >&2; exit 3"], "encode") == (3, "bad\n")


def test_a_failed_feeder_fails_a_run_that_exits_with_success():
    """External review 2026-12-04, reproduced: `supervise(["/bin/true"], "audit", [lambda:
    "already failed"])` returned (0, ''), a successful child winning the race over its failed
    feeder."""
    with pytest.raises(SystemExit, match="its input feeder failed: already failed"):
        frame_cost.supervise(["/bin/true"], "audit", [lambda: "already failed"])


def test_a_converter_whose_encode_ended_without_reading_is_stopped_in_bounded_time(
        tmp_path, monkeypatch):
    """External review 2026-12-04: the NV12 teardown waited without bound on a converter
    whose encode returned success without opening its FIFO."""
    from nceval import clipframes
    script = tmp_path / "convert.sh"
    script.write_text("#!/bin/sh\nfor a; do last=$a; done\necho x > \"$last\"\n")
    script.chmod(0o755)
    monkeypatch.setattr(clipframes, "clip_decoder", lambda: script)
    monkeypatch.setattr(frame_cost, "FEEDER_END_TIMEOUT_S", 1)
    monkeypatch.setattr(frame_cost, "STOP_TIMEOUT_S", 0.5)
    monkeypatch.setenv("TMPDIR", str(tmp_path))
    raw = frame_cost.ClipInfo("c", tmp_path / "c.yuv", 4, 2, 30.0, 3, 100.0)
    started = time.monotonic()
    with pytest.raises(SystemExit, match="had not ended 1 s after its encode ended"):
        with frame_cost.nv12_frames(lambda: raw, 3) as encode_input:
            encode_input()
            assert frame_cost.supervise(["/bin/true"], "encode") == (0, "")
    assert time.monotonic() - started < 10


def test_every_converter_is_stopped_when_collecting_an_earlier_one_fails(tmp_path, monkeypatch):
    """External review 2026-12-04 (2nd): with two NV12 converters, the first one's failure
    ended the collection loop before the second was stopped and reaped."""
    import subprocess
    from nceval import clipframes
    script = tmp_path / "convert.sh"  # converter 0 fails at once, converter 1 never ends
    script.write_text("#!/bin/sh\nfor a; do last=$a; done\n"
                      "case $last in *nv12-0.yuv) echo broken >&2; exit 1;; esac\nexec sleep 60\n")
    script.chmod(0o755)
    monkeypatch.setattr(clipframes, "clip_decoder", lambda: script)
    monkeypatch.setattr(frame_cost, "STOP_TIMEOUT_S", 0.5)
    monkeypatch.setenv("TMPDIR", str(tmp_path))
    started = []
    real_popen = subprocess.Popen

    def recording_popen(*args, **kwargs):
        started.append(real_popen(*args, **kwargs))
        return started[-1]

    monkeypatch.setattr(subprocess, "Popen", recording_popen)
    raw = frame_cost.ClipInfo("c", tmp_path / "c.yuv", 4, 2, 30.0, 3, 100.0)
    try:
        with pytest.raises(SystemExit, match="NV12 conversion failed .exit 1.: broken"):
            with frame_cost.nv12_frames(lambda: raw, 3) as encode_input:
                encode_input()
                encode_input()
                started[0].wait(timeout=10)
        assert len(started) == 2
        assert all(p.returncode is not None for p in started)  # both ended and reaped
    finally:
        for process in started:
            if process.poll() is None:
                process.kill()
                process.wait()

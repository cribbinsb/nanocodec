"""nceval.gpuscore and aws_measure's GPU path: the guards, the refusal, the encode rounds
and a reclaim mid-round (nothing is rented, no GPU is used)."""
import time
import argparse
import json
import threading
import sys
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "dev"))
import aws_measure  # noqa: E402
from nceval import gpuscore  # noqa: E402


def test_the_memory_gate_needs_the_free_memory_it_asks_for():
    assert gpuscore.gate_reason(gpuscore.START_FREE_MIB, lambda: 11788) is None
    assert "under 8192" in gpuscore.gate_reason(gpuscore.START_FREE_MIB, lambda: 8000)
    assert gpuscore.gate_reason(gpuscore.BATCH_FREE_MIB, lambda: 8000) is None
    assert gpuscore.gate_reason(gpuscore.START_FREE_MIB, lambda: None).startswith("GPU memory")


def test_the_gate_has_no_fixed_hours():
    """Coordinator, 2026-11-24: no quiet hours; the free-memory gate decides at 02:19 too."""
    assert not hasattr(gpuscore, "in_quiet_hours")
    assert gpuscore.gate_reason(0, lambda: 32000) is None


def test_the_batch_gate_waits_for_memory_then_gives_up(monkeypatch):
    free = iter([1000, 1000, 5000])
    slept = []
    assert gpuscore.wait_for_gpu(4096, lambda: next(free), wait_s=60, poll_s=1,
                                 sleep=slept.append) is None
    assert slept == [1, 1]
    assert "under 4096" in gpuscore.wait_for_gpu(4096, lambda: 1000, wait_s=0, poll_s=1,
                                                 sleep=slept.append)


def rounds(tmp_path, run_round, gpu_check=lambda: None):
    return gpuscore.EncodeRounds(["python3", "-m", "nceval.quick", "--json", "x"],
                                 tmp_path / "home" / "prebuilt", tmp_path / "work",
                                 run_round, gpu_check)


def test_a_guard_failing_before_a_batch_stops_the_run(tmp_path):
    encode = rounds(tmp_path, lambda argv: 0, gpu_check=lambda: "1000 MiB free")
    with pytest.raises(SystemExit) as stop:
        encode.ensure([1], lambda jobs: jobs)
    assert stop.value.code == gpuscore.UNAVAILABLE_EXIT


def test_a_failed_round_stops_the_run(tmp_path):
    encode = rounds(tmp_path, lambda argv: 1)
    with pytest.raises(SystemExit) as stop:
        encode.ensure([1], lambda jobs: jobs)
    assert stop.value.code == gpuscore.UNAVAILABLE_EXIT


def test_one_round_per_batch_seeded_with_the_used_results(tmp_path):
    work = tmp_path / "work"
    used = work / "realuse" / "f150-ip300" / "clip" / "fam" / "cbr300-abc.json"
    used.parent.mkdir(parents=True)
    used.write_text("{}")
    missing = {"a", "b", "c"}
    calls = []

    def run_round(argv):
        calls.append(argv)
        seed = Path(argv[argv.index("--seed") + 1])
        assert (seed / used.relative_to(work)).read_text() == "{}"
        missing.difference_update({"a", "b"})  # the box brought back two of three
        return 0
    encode = rounds(tmp_path, run_round)
    encode.note(used)
    encode.ensure(["a", "b", "c"], lambda jobs: [j for j in jobs if j in missing])
    encode.ensure(["a", "b"], lambda jobs: [j for j in jobs if j in missing])  # no new round
    assert len(calls) == 1 and encode.rounds == 1 and encode.local_encodes == 1
    assert calls[0][calls[0].index("--") + 1:] == encode.command


def complete(prebuilt: Path, key: str, suffix: str = ".h264") -> None:
    base = prebuilt / key
    base.parent.mkdir(parents=True, exist_ok=True)
    for ext in (suffix, ".recon.txt", ".times.txt"):
        Path(f"{base}{ext}").write_text(ext)
    Path(f"{base}.done").touch()


def test_a_reclaim_mid_round_loses_only_the_points_in_flight(tmp_path):
    """The box finished two points, was writing a third (no .done yet) when it was
    reclaimed: the pull brings the two complete ones into the PC's prebuilt directory,
    the third does not count as there, and the retry's box is told to skip the two."""
    back, target = tmp_path / "back" / aws_measure.PREBUILT / "0", tmp_path / "prebuilt"
    complete(back, "clip/fam/cbr300-a")
    complete(back, "clip/fam/cbr600-b")
    Path(f"{back}/clip/fam/cbr900-c.h264").parent.mkdir(parents=True, exist_ok=True)
    Path(f"{back}/clip/fam/cbr900-c.h264").write_text("half")  # in flight
    have = tmp_path / "have.txt"
    have.write_text("")
    pull = aws_measure.Pull([target], [have])
    assert pull.merge(tmp_path / "back") == 2
    assert gpuscore.done_keys(target) == ["clip/fam/cbr300-a", "clip/fam/cbr600-b"]
    pull.refresh_have()
    assert have.read_text().split() == ["clip/fam/cbr300-a", "clip/fam/cbr600-b"]
    assert pull.remote(aws_measure.warm_layout("job")).endswith("/prebuilt")


def test_a_truncated_stream_holds_its_point_back_for_a_new_encode(tmp_path):
    """2026-11-27: anchor streams came back cut at 512-byte multiples and scored as decoder
    mismatches. The box's `.done` records each file's size and SHA-256; a point whose stream
    is not here whole is not complete on the PC, so the retry's box codes it again."""
    back, target = tmp_path / "back" / aws_measure.PREBUILT / "0", tmp_path / "prebuilt"
    for key in ("clip/fam/cbr566-a", "clip/fam/cbr849-b"):
        base = back / key
        base.parent.mkdir(parents=True, exist_ok=True)
        Path(f"{base}.h264").write_bytes(bytes(range(256)) * 40)
        Path(f"{base}.recon.txt").write_text("digests\n")
        gpuscore.write_done(base, [".h264", ".recon.txt", ".rate.csv"])  # no rate log: left out
    whole = Path(f"{back}/clip/fam/cbr566-a.h264").read_bytes()
    Path(f"{back}/clip/fam/cbr849-b.h264").write_bytes(whole[:512 * 9])  # the cut copy
    have = tmp_path / "have.txt"
    have.write_text("")
    pull = aws_measure.Pull([target], [have])
    assert pull.merge(tmp_path / "back") == 1
    assert gpuscore.done_keys(target) == ["clip/fam/cbr566-a"]
    assert Path(f"{back}/clip/fam/cbr849-b.done").exists()  # held back, not lost
    pull.refresh_have()
    assert have.read_text().split() == ["clip/fam/cbr566-a"]  # the box codes b again
    Path(f"{back}/clip/fam/cbr849-b.h264").write_bytes(whole)  # a later pull: whole
    assert pull.merge(tmp_path / "back") == 1
    assert gpuscore.done_keys(target) == ["clip/fam/cbr566-a", "clip/fam/cbr849-b"]


def test_a_reclaimed_round_s_retry_skips_what_came_back(tmp_path, monkeypatch):
    target, have = tmp_path / "prebuilt", tmp_path / "have.txt"
    have.write_text("")
    stage = tmp_path / "stage"
    stage.mkdir()
    (stage / "manifest.txt").write_text("")
    monkeypatch.setattr(aws_measure, "CLOUD_WORK", tmp_path / "cloud")
    runs = [type("R", (), {"clips": [], "remote_json": "r.json"})()]
    seen = []

    def warm_session(*args):
        seen.append(have.read_text().split())
        if len(seen) == 1:
            complete(target, "clip/fam/cbr300-a")  # pulled while it ran
            raise aws_measure.RemoteFailure("the instance is terminated: "
                                            "Server.SpotInstanceTermination", [])
        return {"stage_minutes": {}}
    monkeypatch.setattr(aws_measure, "warm_session", warm_session)
    aws_measure.rent(None, True, aws_measure.ARM, (), 0, None, stage, tmp_path, [], {}, runs,
                     aws_measure.warm_layout("job"), {}, aws_measure.Pull([target], [have]))
    assert seen == [[], ["clip/fam/cbr300-a"]]


def test_the_box_runs_the_command_encode_only_in_its_own_cache():
    layout = aws_measure.warm_layout("job")
    env = aws_measure.encode_env(layout, 1)
    assert f"{gpuscore.ENCODE_ONLY_ENV}=1" in env
    assert f"NC_WORK={layout.root}/{aws_measure.ENCODE_WORK}/1" in env  # its own cache
    setup = " && ".join(aws_measure.encode_setup(layout, 2))
    assert f"{layout.root}/seed/1/." in setup and f"{layout.root}/have-1.txt" in setup


def test_a_full_service_does_not_refuse_at_the_start(tmp_path, monkeypatch):
    """Places are taken only while scoring: a full service never refuses a command before
    its rounds; a GPU guard still does."""
    monkeypatch.setattr(gpuscore, "queue_dir", lambda: tmp_path / "queue")
    monkeypatch.setattr(gpuscore, "memory_reason", lambda commands: None)
    holders = [gpuscore.GpuQueue() for _ in range(gpuscore.SERVICE_COMMANDS)]
    assert all(h.acquire(wait_s=0) is None for h in holders)
    commands = [["python3", "-m", "nceval.quick", "--json", "x"]]
    monkeypatch.setattr(gpuscore, "gate_reason", lambda minimum: "GPU memory: 7000 MiB free")
    assert aws_measure.gpu_score(None, commands) == ["GPU memory: 7000 MiB free"]
    for holder in holders:
        holder.release()


def test_scoring_holds_one_place_only_while_inside(tmp_path, monkeypatch):
    monkeypatch.setattr(gpuscore, "queue_dir", lambda: tmp_path / "queue")
    monkeypatch.setattr(gpuscore, "memory_reason", lambda commands: None)
    rounds = gpuscore.EncodeRounds(["python3"], tmp_path / "prebuilt", tmp_path)
    others = []
    with rounds.scoring(), rounds.scoring():  # two concurrent batches share one place
        probe = [gpuscore.GpuQueue() for _ in range(gpuscore.SERVICE_COMMANDS)]
        taken = [q for q in probe if q.acquire(wait_s=0) is None]
        assert len(taken) == gpuscore.SERVICE_COMMANDS - 1
        others.extend(taken)
    for queue in others:
        queue.release()
    # kept for the command's next batch (its streams here), then released
    others = [gpuscore.GpuQueue() for _ in range(gpuscore.SERVICE_COMMANDS)]
    assert sum(q.acquire(wait_s=0) is None for q in others) == gpuscore.SERVICE_COMMANDS - 1
    with rounds.scoring():  # the next batch takes the kept place: no wait in the queue
        pass
    rounds._drop_place()  # the linger's end
    for queue in others:
        queue.release()
    held = [gpuscore.GpuQueue() for _ in range(gpuscore.SERVICE_COMMANDS)]
    assert all(q.acquire(wait_s=0) is None for q in held)  # all free again after
    monkeypatch.setenv(gpuscore.PLACE_WAIT_ENV, "0")
    with pytest.raises(SystemExit) as stop, rounds.scoring():
        pass
    assert stop.value.code == gpuscore.UNAVAILABLE_EXIT
    for queue in held:
        queue.release()


def test_have_keys_reads_the_pc_s_list(tmp_path):
    (tmp_path / gpuscore.HAVE_FILE).write_text("a/b/c\nd/e/f\n")
    assert gpuscore.have_keys(tmp_path) == {"a/b/c", "d/e/f"}
    assert json.dumps(sorted(gpuscore.have_keys(tmp_path / "none"))) == "[]"


def test_every_runner_of_a_command_shares_one_rounds_instance(tmp_path, monkeypatch):
    monkeypatch.setenv(gpuscore.ROUND_COMMAND_ENV, json.dumps(["python3", "-m", "nceval.quick"]))
    monkeypatch.setenv(gpuscore.PREBUILT_ENV, str(tmp_path / "prebuilt"))
    monkeypatch.delenv(gpuscore.ENCODE_ONLY_ENV, raising=False)
    first = gpuscore.EncodeRounds.from_env(tmp_path / "work")
    assert first is not None and gpuscore.EncodeRounds.from_env(tmp_path / "work") is first
    monkeypatch.setenv(gpuscore.ENCODE_ONLY_ENV, "1")  # the box: no rounds
    assert gpuscore.EncodeRounds.from_env(tmp_path / "work") is None


def test_the_disk_budget_is_a_guard_before_every_round(tmp_path, monkeypatch):
    """2026-11-24: a quick's round encoded its points, then the run died on the work
    directory's budget. The budget is now checked before each batch (so before its
    round), and the run stops for aws_measure to refuse."""
    def over(work):
        raise gpuscore.DiskBudgetExceeded("work holds 111 GiB (budget 100 GiB)")
    monkeypatch.setattr(gpuscore, "check_disk", over)
    rounds_run = []
    encode = gpuscore.EncodeRounds(["python3", "-m", "nceval.quick"], tmp_path / "prebuilt",
                                   tmp_path / "work", rounds_run.append,
                                   gpu_check=None)
    monkeypatch.setattr(gpuscore, "wait_for_gpu", lambda: None)
    with pytest.raises(SystemExit) as stop:
        encode.ensure([1], lambda jobs: jobs)
    assert stop.value.code == gpuscore.UNAVAILABLE_EXIT and rounds_run == []
    assert "111 GiB" in gpuscore.local_reason(tmp_path, lambda: None)


def test_a_budget_hit_while_scoring_stops_the_gpu_run(tmp_path, monkeypatch):
    from nceval import realuse
    monkeypatch.setattr(gpuscore, "queue_dir", lambda: tmp_path / "queue")
    monkeypatch.setattr(gpuscore, "memory_reason", lambda commands: None)
    runner = realuse.Runner.__new__(realuse.Runner)
    runner.cached_only, runner.skip_missing, runner.skipped = False, False, 0
    runner.encode_only, runner.workers = False, 1
    runner.rounds = gpuscore.EncodeRounds(["x"], tmp_path / "p", tmp_path, lambda a: 0,
                                          gpu_check=lambda: None)

    def full(job):
        raise gpuscore.DiskBudgetExceeded("full")
    runner._measure_one = full
    point = type("P", (), {"clip": type("C", (), {"name": "c", "start_frame": 0})()})()
    bench = type("B", (), {"cached": lambda self, p: True, "has_prebuilt": lambda self, p: True})()
    with pytest.raises(SystemExit) as stop:
        runner.run_jobs([(bench, point)])
    assert stop.value.code == gpuscore.UNAVAILABLE_EXIT
    runner.rounds = None  # outside GPU scoring the budget still fails the run
    with pytest.raises(gpuscore.DiskBudgetExceeded):
        runner.run_jobs([(bench, point)])


def test_a_retry_of_the_same_command_reuses_its_streams(tmp_path, monkeypatch):
    monkeypatch.setattr(aws_measure, "STAGE_ROOT", tmp_path)
    command = aws_measure.Command.parse(["python3", "-m", "nceval.quick", "--rotation", "d",
                                         "--json", "x"])
    home = aws_measure.prebuilt_home(command)
    assert aws_measure.prebuilt_home(aws_measure.Command.parse(command.argv())) == home
    other = aws_measure.Command.parse(["python3", "-m", "nceval.quick", "--rotation", "e",
                                       "--json", "x"])
    assert aws_measure.prebuilt_home(other) != home
    complete(home / aws_measure.PREBUILT, "clip/fam/cbr300-a")
    assert aws_measure.prune_prebuilt(tmp_path) == 0  # fresh: kept for the retry
    assert aws_measure.prune_prebuilt(tmp_path, now=time.time() + 25 * 3600) == 1
    assert not home.exists()


def entry_env(tmp_path, index):
    return {gpuscore.PREBUILT_ENV: str(tmp_path / f"home{index}" / "prebuilt"),
            gpuscore.ROUND_COMMAND_ENV: json.dumps(["python3", "-m", "nceval.quick"])}


def test_a_batch_runs_side_by_side_and_records_each_status(tmp_path):
    spec = [{"argv": [sys.executable, "-c", f"import sys; sys.exit({code})"],
             "env": entry_env(tmp_path, code), "status": str(tmp_path / f"s{code}")}
            for code in (0, gpuscore.UNAVAILABLE_EXIT)]
    (tmp_path / "batch.json").write_text(json.dumps(spec))
    gpuscore.run_batch(tmp_path / "batch.json", lambda argv: 0)
    assert (tmp_path / "s0").read_text().strip() == "0"
    assert (tmp_path / f"s{gpuscore.UNAVAILABLE_EXIT}").read_text().strip() == "75"


def test_which_commands_take_the_gpu_path():
    quick = ["python3", "-m", "nceval.quick", "--json", "x"]
    screen = ["python3", "-m", "nceval.screen", "--codec", "h264", "--json", "x"]
    fixedqp = ["python3", "-m", "nceval.fixedqp", "gap", "--json", "x"]
    assert aws_measure.gpu_scored([quick])
    assert aws_measure.gpu_scored([screen])
    assert aws_measure.gpu_scored([screen, screen])
    assert not aws_measure.gpu_scored([fixedqp])


def test_points_of_one_clip_window_in_flight_share_its_frames(tmp_path):
    from nceval.cbr import Bench
    made = []

    class Frames:
        def __init__(self):
            self.closed = False
            made.append(self)

        def close(self, raise_errors=True):
            self.closed = True
    bench = Bench(None, 150, 300, tmp_path, prebuilt=tmp_path / "prebuilt")
    bench.frames_of = lambda clip: Frames()
    clip = type("C", (), {"name": "c", "yuv": Path("/c.yuv"), "start_frame": 7})()
    with bench.scoring_frames(clip) as first, bench.scoring_frames(clip) as second:
        assert first is second and not first.closed
    assert first.closed and len(made) == 1
    with bench.scoring_frames(clip) as third:  # a later point: a new one
        assert third is not first
    assert len(made) == 2 and not bench._shared_frames


def test_the_service_admits_its_places_then_queues_then_gives_up(tmp_path):
    """SERVICE_COMMANDS commands score at once; the next waits for a place, and takes
    one as soon as a command ends; it gives up (CPU scoring) only after its wait."""
    places = [gpuscore.GpuQueue(tmp_path, places=2) for _ in range(2)]
    assert all(p.acquire(wait_s=0) is None for p in places)
    waiting, slept = gpuscore.GpuQueue(tmp_path, places=2), []

    def sleep(seconds):
        slept.append(seconds)
        places[1].release()  # a command ends while the next waits
    assert waiting.acquire(wait_s=600, sleep=sleep) is None
    assert slept == [gpuscore.QUEUE_POLL_SECONDS]
    late = gpuscore.GpuQueue(tmp_path, places=2)
    reason = late.acquire(wait_s=0)
    assert reason.startswith("all 2 places busy") and "pid" in reason
    waiting.release()
    places[0].release()


def test_a_free_place_goes_to_the_oldest_waiter(tmp_path):
    """2026-11-28: places went to whichever poll came first, and a quick waited 5 min
    while later arrivals were let in. A live older waiter's ticket keeps the one free
    place for it; a dead waiter's ticket is dropped."""
    import os
    held = gpuscore.GpuQueue(tmp_path, places=2)
    assert held.acquire(wait_s=0) is None
    tickets = tmp_path / gpuscore.TICKET_DIR
    older = tickets / f"{0:020d}-{os.getpid()}-1"  # a live waiter that came first
    older.touch()
    late = gpuscore.GpuQueue(tmp_path, places=2)
    assert late.acquire(wait_s=0).startswith("all 2 places busy")
    older.unlink()
    (tickets / f"{0:020d}-4194999-1").touch()  # above pid_max: a waiter that died
    assert late.acquire(wait_s=0) is None
    assert list(tickets.iterdir()) == []
    late.release()
    held.release()


def test_a_command_alone_in_the_service_can_fill_every_gpu_slot():
    assert gpuscore.worker_share() == gpuscore.LOCAL_SLOTS


def test_fixedqp_ab_takes_the_gpu_path_but_gap_and_cost_stay_on_boxes():
    ab = ["python3", "-m", "nceval.fixedqp", "ab", "--codec", "av1", "--json", "x"]
    gap = ["python3", "-m", "nceval.fixedqp", "gap", "--codec", "av1", "--json", "x"]
    assert aws_measure.gpu_scored([ab])
    assert not aws_measure.gpu_scored([gap])


def test_an_encode_round_of_our_encoder_may_go_to_an_arm_box_whatever_its_module():
    command = aws_measure.Command.parse(["python3", "-m", "nceval.fixedqp", "gap", "--json", "x"])
    run = aws_measure.Plan(command, [], [])
    assert "reference encoders" in aws_measure.arm_reason([run], [])
    run.encode_only = True
    reason = aws_measure.arm_reason([run], [])
    assert reason is None or "reference encoders" not in reason


def test_the_box_s_rate_probes_come_here_without_its_cpu_times(tmp_path):
    """fixedqp chooses its quantizers on rate probes: the box's are kept here so the
    choice is not coded again, but not its CPU seconds (its own load)."""
    source, work = tmp_path / "rate-probes", tmp_path / "work"
    probe = source / "realuse" / "f150-ip300" / "clip" / "fam" / "rate-qp30-abc.json"
    probe.parent.mkdir(parents=True)
    probe.write_text(json.dumps({"kbps": 512.5, "cpu_s": 3.2}))
    mine = work / "realuse" / "f150-ip300" / "clip" / "fam" / "rate-qp32-abc.json"
    mine.parent.mkdir(parents=True)
    mine.write_text(json.dumps({"kbps": 400.0, "cpu_s": 1.0}))
    (source / mine.relative_to(work)).write_text(json.dumps({"kbps": 999.0}))
    assert gpuscore.import_rate_probes(source, work) == 1
    assert json.loads((work / probe.relative_to(source)).read_text()) == {"kbps": 512.5}
    assert json.loads(mine.read_text())["kbps"] == 400.0  # kept


def test_a_prefetch_round_respects_the_guards_and_imports_probes(tmp_path):
    calls = []
    encode = rounds(tmp_path, lambda argv: calls.append(argv) or 0)
    encode.prefetch()
    assert len(calls) == 1 and encode.rounds == 1
    blocked = rounds(tmp_path, calls.append, gpu_check=lambda: "1000 MiB free")
    with pytest.raises(SystemExit) as stop:
        blocked.prefetch()
    assert stop.value.code == gpuscore.UNAVAILABLE_EXIT and len(calls) == 1


def test_a_command_starts_only_with_memory_headroom_in_the_slice():
    gib = 2 ** 30
    assert gpuscore.memory_reason(1, lambda: (int(6.33 * gib), 10 * gib)) is None
    assert "GiB needed" in gpuscore.memory_reason(1, lambda: (int(9.5 * gib), 10 * gib))
    # a batch needs room for the commands it runs at once, not all of them
    big = gpuscore.memory_reason(26, lambda: (1 * gib, 10 * gib))
    assert (big is None) == (gpuscore.COMMAND_MEMORY_BYTES * gpuscore.BATCH_PARALLEL <= 9 * gib)
    assert gpuscore.memory_reason(1, lambda: None) is None  # no slice yet: nothing in it


def test_a_full_slice_reports_why_the_gpu_cannot_score(tmp_path, monkeypatch):
    monkeypatch.setattr(gpuscore, "queue_dir", lambda: tmp_path / "queue")
    monkeypatch.setattr(gpuscore, "memory_reason", lambda n: "no room")
    monkeypatch.setattr(gpuscore, "local_reason", lambda *a: None)
    args = type("A", (), {"gpu_wait": 0})()
    assert aws_measure.gpu_score(args, [["python3", "-m", "nceval.quick", "--json", "x"]]) == \
        ["service memory: no room"]
    assert gpuscore.GpuQueue(tmp_path / "queue").acquire(wait_s=0) is None  # place released


def test_a_batch_runs_at_most_batch_parallel_commands_at_once(tmp_path):
    marker = tmp_path / "running"
    marker.mkdir()
    code = ("import os, sys, time; d = sys.argv[1]; n = os.path.join(d, str(os.getpid())); "
            "open(n, 'w').close(); time.sleep(0.3); "
            "c = len(os.listdir(d)); os.remove(n); sys.exit(min(c, 50))")
    spec = [{"argv": [sys.executable, "-c", code, str(marker)], "env": entry_env(tmp_path, i),
             "status": str(tmp_path / f"s{i}")} for i in range(gpuscore.BATCH_PARALLEL + 3)]
    (tmp_path / "batch.json").write_text(json.dumps(spec))
    gpuscore.run_batch(tmp_path / "batch.json", lambda argv: 0)
    peaks = [int((tmp_path / f"s{i}").read_text()) for i in range(len(spec))]
    assert max(peaks) <= gpuscore.BATCH_PARALLEL


def test_a_batch_s_first_round_packs_every_command_into_one_round(tmp_path):
    """2026-11-24: a 26-quick batch whose commands each ran their own round launched 14
    boxes ($1.19). The batch's first round now carries all 26 commands."""
    rounds_run = []

    def call(argv):
        rounds_run.append(json.loads(Path(argv[argv.index("--encode-rounds") + 1]).read_text()))
        return 0
    spec = [{"argv": [sys.executable, "-c", "pass"], "env": entry_env(tmp_path, i),
             "status": str(tmp_path / f"s{i}")} for i in range(26)]
    (tmp_path / "batch.json").write_text(json.dumps(spec))
    gpuscore.run_batch(tmp_path / "batch.json", call)
    assert len(rounds_run) == 1 and len(rounds_run[0]) == 26
    assert {r["prebuilt"] for r in rounds_run[0]} == \
        {e["env"][gpuscore.PREBUILT_ENV] for e in spec}


def test_requests_waiting_together_go_to_one_round(tmp_path):
    calls = []
    broker = gpuscore.RoundBroker(tmp_path, tmp_path / "rounds.jsonl", None,
                                  lambda argv: calls.append(argv) or 0, gather_s=60)
    for index in range(5):
        (tmp_path / f"req-{index}.json").write_text(json.dumps({"command": [str(index)]}))
    assert broker.serve_once(running=6) == 0  # one more command may still ask
    assert broker.serve_once(running=5) == 5  # every running command is waiting
    assert len(calls) == 1
    assert sorted(p.name for p in tmp_path.glob("req-*.status")) == \
        [f"req-{i}.json.status" for i in range(5)]
    (tmp_path / "req-9.json").write_text("{}")
    assert broker.serve_once(running=3, now=time.time() + 61) == 1  # waited long enough


def test_a_round_past_the_batch_budget_is_refused(tmp_path):
    log = tmp_path / "rounds.jsonl"
    log.write_text(json.dumps({"estimated_usd": 0.2}) + "\n" +
                   json.dumps({"estimated_usd": 0.15}) + "\n")
    calls = []
    broker = gpuscore.RoundBroker(tmp_path, log, 0.3, calls.append)
    assert broker.run_round([{"command": ["x"]}]) == 1 and calls == []
    assert gpuscore.rounds_spent(log) == pytest.approx(0.35)


def test_a_command_s_round_goes_through_the_broker(tmp_path, monkeypatch):
    broker = tmp_path / "broker"
    broker.mkdir()
    monkeypatch.setenv(gpuscore.BROKER_ENV, str(broker))

    def answer(seconds):
        for request in broker.glob("req-*.json"):
            Path(f"{request}.status").write_text("0\n")
            request.unlink()
    monkeypatch.setattr(gpuscore.time, "sleep", answer)
    calls = []
    encode = rounds(tmp_path, calls.append)
    encode.ensure([1], lambda jobs: jobs if encode.rounds == 0 else [])
    assert encode.rounds == 1 and calls == []  # the broker ran it, not this process


def test_a_26_command_round_is_one_box_job(tmp_path, monkeypatch):
    """Fake session: the 26 requests of a batch's first round are staged, rented and
    pulled as ONE warm-box job."""
    rents = []
    monkeypatch.setattr(aws_measure, "STAGE_ROOT", tmp_path / "stage")
    monkeypatch.setattr(aws_measure, "plan", lambda command, index, layout: aws_measure.Plan(
        command, [], [], layout=layout))
    monkeypatch.setattr(aws_measure, "choose_machine", lambda *a: aws_measure.ARM)
    monkeypatch.setattr(aws_measure, "stage", lambda stage_dir, *a: stage_dir.mkdir(parents=True))
    monkeypatch.setattr(aws_measure, "local_decodes", lambda run: {})
    monkeypatch.setattr(aws_measure, "rent", lambda *a: rents.append(a) or {
        "estimated_usd": 0.02, "stage_minutes": {"run": 1.0}, "warm_box": "i-1"})
    requests = []
    for i in range(26):
        (tmp_path / f"seed{i}").mkdir()
        (tmp_path / f"have{i}").write_text("")
        requests.append({"command": ["python3", "-m", "nceval.quick", "--json", f"o{i}"],
                         "prebuilt": str(tmp_path / f"p{i}"), "seed": str(tmp_path / f"seed{i}"),
                         "have": str(tmp_path / f"have{i}")})
    args = type("A", (), {"arch": "auto", "tree_commit": None, "dry_run": False,
                          "run_minutes": 35, "rounds_log": str(tmp_path / "rounds.jsonl")})()
    cloud = aws_measure.encode_rounds(args, requests)
    assert len(rents) == 1 and cloud["commands"] == 26
    runs, pull = rents[0][10], rents[0][13]
    assert len(runs) == 26 and len(pull.targets) == 26
    assert gpuscore.rounds_spent(tmp_path / "rounds.jsonl") == pytest.approx(0.02)


def test_stop_if_idle_stops_only_a_box_with_no_job(tmp_path, monkeypatch):
    import aws_warm
    monkeypatch.setattr(aws_warm, "REGISTRY", tmp_path / "warm")
    (tmp_path / "warm").mkdir()
    stopped = []
    monkeypatch.setattr(aws_warm.Box, "session",
                        lambda self: type("S", (), {"cleanup": lambda s: stopped.append(
                            self.instance_id)})())
    for name, jobs in (("i-free", {}), ("i-busy", {"other-job": 1})):
        aws_warm.path_of(name).write_text(json.dumps(
            {"instance_id": name, "prepared": True, "jobs": jobs, "vcpus": 32}))
    assert aws_warm.stop_if_idle("i-free") and stopped == ["i-free"]
    assert not aws_warm.path_of("i-free").exists()
    assert not aws_warm.stop_if_idle("i-busy") and stopped == ["i-free"]
    assert not aws_warm.stop_if_idle("i-gone")


QUICK = ["python3", "-m", "nceval.quick", "--json", "x"]


def refusing_args():
    return argparse.Namespace(command=QUICK, batch=None, dry_run=False)


@pytest.mark.parametrize("reason, fix", [
    ("disk floor: 195 GiB free, under the 200 GiB floor", "free disk"),
    ("GPU memory: nvidia-smi reports none", "free GPU memory"),
    ("queue wait: the GPU scoring service was full for 10 min", "--gpu-wait"),
    ("encode round 1 failed (status 1)", "kept for the retry"),
])
def test_a_measurement_the_gpu_cannot_score_is_refused_never_scored_on_a_box(
        monkeypatch, reason, fix):
    """Owner, 2026-11-27: a quick went to cloud CPU scoring unnoticed when the PC's free
    disk reached diskguard's floor. Now the measurement is refused, saying what is wrong
    and how to fix it, and no box is rented to score it."""
    monkeypatch.setattr(aws_measure, "gpu_score", lambda args, commands: [reason])

    def no_box(*args, **kwargs):
        raise AssertionError("a box was planned for scoring")
    monkeypatch.setattr(aws_measure, "plan", no_box)
    with pytest.raises(SystemExit) as stop:
        aws_measure.measure(refusing_args())
    message = str(stop.value.code)
    assert message.startswith("0 of 1 command(s) scored") and "refused" in message
    assert reason in message and fix in message and "Nothing was scored on a cloud CPU" in message


def test_a_batch_mixing_gpu_and_box_only_commands_is_refused():
    gap = ["python3", "-m", "nceval.fixedqp", "gap", "--json", "y"]
    with pytest.raises(SystemExit, match="split it into two batches"):
        aws_measure.gpu_scored([QUICK, gap])


def test_there_is_no_cpu_scoring_choice_left():
    assert not hasattr(aws_measure, "SCORE_CHOICES")
    assert not hasattr(aws_measure, "cpu_rest")


def test_a_stopped_command_writes_why(tmp_path, monkeypatch):
    monkeypatch.setenv(gpuscore.UNAVAILABLE_REASON_ENV, str(tmp_path / "why.txt"))
    with pytest.raises(SystemExit):
        raise gpuscore.GpuUnavailable("disk floor: 195 GiB free")
    assert (tmp_path / "why.txt").read_text().strip() == "disk floor: 195 GiB free"


def test_ledger_rows_say_where_they_were_scored(monkeypatch, tmp_path):
    from nceval import levers
    seen = []
    monkeypatch.setattr(levers, "append", lambda rows, path=None: seen.extend(rows) or len(rows))
    monkeypatch.setenv(levers.SCORED_ON_ENV, aws_measure.SCORED_GPU)
    levers.record([{"id": "x", "source": "quick.json"}], "nceval.quick")
    assert seen[0]["source"] == f"quick.json; scored on {aws_measure.SCORED_GPU}"


def test_the_box_is_held_while_commands_still_score_then_left_to_its_idle_timer(tmp_path):
    """2026-11-25: a staged screen's box stopped 2 min into a 9.5-min scoring pass. While a
    command runs, the broker renews the box's idle timer; after the run the box is left to
    that timer for the next screen (coordinator, 2026-11-28), never stopped by the broker."""
    log, now, calls = tmp_path / "rounds.jsonl", [1000.0], []

    def call(argv):
        calls.append(argv)
        if "--encode-rounds" in argv:
            with log.open("a") as out:
                out.write(json.dumps({"warm_box": "i-3", "spot_usd_per_hour": 0.18,
                                      "estimated_usd": 0.02}) + "\n")
        return 0
    broker = gpuscore.RoundBroker(tmp_path, log, None, call, clock=lambda: now[0])
    broker.run_round([{"command": ["x"]}])
    now[0] += 600
    assert broker.hold(running=1)
    assert calls[-1][-2:] == ["hold", "i-3"]
    now[0] += 10
    assert not broker.hold(running=1)  # renewed at most every HOLD_EVERY_SECONDS
    assert not broker.hold(running=0)  # nothing runs: nothing to hold for
    done = threading.Event()
    done.set()
    broker.serve(lambda: 0, done)
    assert not any("stop-if-idle" in argv for argv in calls)



def test_points_are_scored_as_their_streams_arrive_while_a_round_is_in_flight(tmp_path,
                                                                              monkeypatch):
    """Owner, 2026-11-28: overlap scoring with encoding. While the round's marker is there,
    each job comes out as soon as its stream is here; after it, what is still missing gets
    one round (ensure), then comes out too."""
    monkeypatch.setattr(gpuscore, "STREAM_POLL_SECONDS", 0)
    rounds = gpuscore.EncodeRounds(["python3"], tmp_path / "prebuilt", tmp_path,
                                   runner_round=lambda argv: 0, gpu_check=lambda: None)
    marker = gpuscore.round_marker(rounds.prebuilt)
    marker.touch()
    from types import SimpleNamespace
    point = lambda name, clip: SimpleNamespace(name=name, clip=SimpleNamespace(
        name=clip, start_frame=0))
    bench = SimpleNamespace(frames=150)
    # a and d read clip x (one window: out together), b clip y, c clip z
    jobs = [(bench, point("a", "x")), (bench, point("b", "y")), (bench, point("c", "z")),
            (bench, point("d", "x"))]
    here, polls = {"b", "d"}, []

    def missing_of(batch):
        polls.append(1)
        if len(polls) == 8:  # the second look (one call per pending job)
            here.add("a")
            marker.unlink()  # the round ends with "c" still missing
        # new tuples, as Runner's missing_of returns: never the jobs themselves
        return [(b, p) for b, p in batch if p.name not in here]
    rounded = []
    monkeypatch.setattr(rounds, "_round", lambda: rounded.append(1) or here.add("c"))
    # b first; d waits for a (same window), then both together; c after its own round
    assert list(rounds.ready_order(jobs, missing_of)) == [1, 0, 3, 2]
    assert rounded == [1]


def test_a_retry_holding_its_streams_runs_no_first_round(tmp_path):
    """2026-11-28: a retry with all 164 of its streams kept still ran a 3-min round."""
    def entry(name):
        return {"env": {gpuscore.PREBUILT_ENV: str(tmp_path / name / "prebuilt"),
                        gpuscore.ROUND_COMMAND_ENV: json.dumps(["python3", name])}}
    kept = tmp_path / "retry" / "prebuilt" / "k"
    kept.mkdir(parents=True)
    (kept / "point.done").write_text("")
    requests = gpuscore.first_requests([entry("retry"), entry("fresh")], tmp_path)
    assert [r["command"] for r in requests] == [["python3", "fresh"]]

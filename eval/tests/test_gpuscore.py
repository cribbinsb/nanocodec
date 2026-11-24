"""nceval.gpuscore and aws_measure's GPU path: the guards, the fallback, the encode rounds
and a reclaim mid-round (nothing is rented, no GPU is used)."""
import datetime
import time
import json
import sys
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "dev"))
import aws_measure  # noqa: E402
from nceval import gpuscore  # noqa: E402


def test_a_second_gpu_run_is_refused_until_the_first_ends(tmp_path):
    first, second = gpuscore.GpuLock(tmp_path / "gpu.lock"), gpuscore.GpuLock(tmp_path / "gpu.lock")
    assert first.acquire() is None
    assert "pid" in second.acquire()  # names the holder, never waits
    first.release()
    assert second.acquire() is None
    second.release()


def test_the_memory_gate_needs_the_free_memory_it_asks_for():
    noon = datetime.datetime(2026, 11, 24, 12, 0)
    assert gpuscore.gate_reason(gpuscore.START_FREE_MIB, lambda: 11788, noon) is None
    assert "under 8192" in gpuscore.gate_reason(gpuscore.START_FREE_MIB, lambda: 8000, noon)
    assert gpuscore.gate_reason(gpuscore.BATCH_FREE_MIB, lambda: 8000, noon) is None
    assert "no GPU memory" in gpuscore.gate_reason(gpuscore.START_FREE_MIB, lambda: None, noon)


@pytest.mark.parametrize("hour,minute,quiet", [(0, 44, False), (0, 45, True), (2, 19, True),
                                               (2, 59, True), (3, 0, False), (12, 0, False)])
def test_never_in_the_quiet_hours(hour, minute, quiet):
    now = datetime.datetime(2026, 11, 24, hour, minute)
    assert gpuscore.in_quiet_hours(now) is quiet
    reason = gpuscore.gate_reason(0, lambda: 32000, now)
    assert (reason is not None and "quiet hours" in reason) is quiet


def test_the_batch_gate_waits_for_memory_then_gives_up(monkeypatch):
    monkeypatch.setattr(gpuscore, "in_quiet_hours", lambda now=None: False)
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


def test_a_guard_failing_before_a_batch_falls_back_to_cpu_scoring(tmp_path):
    encode = rounds(tmp_path, lambda argv: 0, gpu_check=lambda: "1000 MiB free")
    with pytest.raises(SystemExit) as stop:
        encode.ensure([1], lambda jobs: jobs)
    assert stop.value.code == gpuscore.FALLBACK_EXIT


def test_a_failed_round_falls_back_to_cpu_scoring(tmp_path):
    encode = rounds(tmp_path, lambda argv: 1)
    with pytest.raises(SystemExit) as stop:
        encode.ensure([1], lambda jobs: jobs)
    assert stop.value.code == gpuscore.FALLBACK_EXIT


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
    back, target = tmp_path / "back" / aws_measure.PREBUILT, tmp_path / "prebuilt"
    complete(back, "clip/fam/cbr300-a")
    complete(back, "clip/fam/cbr600-b")
    Path(f"{back}/clip/fam/cbr900-c.h264").parent.mkdir(parents=True, exist_ok=True)
    Path(f"{back}/clip/fam/cbr900-c.h264").write_text("half")  # in flight
    have = tmp_path / "have.txt"
    have.write_text("")
    pull = aws_measure.Pull(target, have)
    assert pull.merge(tmp_path / "back") == 2
    assert gpuscore.done_keys(target) == ["clip/fam/cbr300-a", "clip/fam/cbr600-b"]
    pull.refresh_have()
    assert have.read_text().split() == ["clip/fam/cbr300-a", "clip/fam/cbr600-b"]
    assert pull.remote(aws_measure.warm_layout("job")).endswith("/prebuilt")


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
                     aws_measure.warm_layout("job"), {}, aws_measure.Pull(target, have))
    assert seen == [[], ["clip/fam/cbr300-a"]]


def test_the_box_runs_the_command_encode_only_in_its_own_cache():
    layout = aws_measure.warm_layout("job")
    env = aws_measure.encode_env(layout)
    assert f"{gpuscore.ENCODE_ONLY_ENV}=1" in env
    assert f"NC_WORK={layout.root}/" in env  # never the box's CPU-scored cache
    setup = " && ".join(aws_measure.encode_setup(layout))
    assert f"{layout.root}/seed/." in setup and gpuscore.HAVE_FILE in setup


def test_a_busy_gpu_scores_on_a_box_instead(tmp_path, monkeypatch):
    monkeypatch.setattr(gpuscore, "lock_path", lambda: tmp_path / "gpu.lock")
    holder = gpuscore.GpuLock()
    assert holder.acquire() is None
    commands = [["python3", "-m", "nceval.quick", "--json", "x"]]
    assert aws_measure.gpu_score(None, commands) is None
    holder.release()
    monkeypatch.setattr(gpuscore, "gate_reason", lambda minimum: "7000 MiB free")
    assert aws_measure.gpu_score(None, commands) is None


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
    directory's budget with no fallback. The budget is now checked before each batch
    (so before its round) and fails over to the CPU path."""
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
    assert stop.value.code == gpuscore.FALLBACK_EXIT and rounds_run == []
    assert "111 GiB" in gpuscore.local_reason(tmp_path, lambda: None)


def test_a_budget_hit_while_scoring_falls_back_instead_of_failing(tmp_path, monkeypatch):
    from nceval import realuse
    runner = realuse.Runner.__new__(realuse.Runner)
    runner.cached_only, runner.skip_missing, runner.skipped = False, False, 0
    runner.encode_only, runner.workers = False, 1
    runner.rounds = gpuscore.EncodeRounds(["x"], tmp_path / "p", tmp_path, lambda a: 0,
                                          gpu_check=lambda: None)

    def full(job):
        raise gpuscore.DiskBudgetExceeded("full")
    runner._measure_one = full
    point = type("P", (), {"clip": type("C", (), {"name": "c"})()})()
    bench = type("B", (), {"cached": lambda self, p: True, "has_prebuilt": lambda self, p: True})()
    with pytest.raises(SystemExit) as stop:
        runner.run_jobs([(bench, point)])
    assert stop.value.code == gpuscore.FALLBACK_EXIT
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


def test_a_run_of_the_same_group_queues_for_the_gpu(tmp_path):
    """A training round's batches take the GPU in turn; any other run falls back at once."""
    first = gpuscore.GpuLock(tmp_path / "gpu.lock")
    assert first.acquire(group="train-1") is None
    waited = []

    def sleep(seconds):
        waited.append(seconds)
        first.release()  # the holder finishes while the second waits
    second = gpuscore.GpuLock(tmp_path / "gpu.lock")
    assert second.acquire(group="train-1", wait_s=60, sleep=sleep) is None
    assert waited == [gpuscore.LOCK_POLL_SECONDS]
    other = gpuscore.GpuLock(tmp_path / "gpu.lock")
    assert "group train-1" in other.acquire(group="train-2", wait_s=60, sleep=waited.append)
    assert "group train-1" in other.acquire(wait_s=60, sleep=waited.append)
    assert len(waited) == 1  # neither waited
    second.release()


def test_a_batch_runs_side_by_side_and_records_each_status(tmp_path):
    spec = [{"argv": [sys.executable, "-c", f"import sys; sys.exit({code})"], "env": {},
             "status": str(tmp_path / f"s{code}")} for code in (0, gpuscore.FALLBACK_EXIT)]
    (tmp_path / "batch.json").write_text(json.dumps(spec))
    gpuscore.run_batch(tmp_path / "batch.json")
    assert (tmp_path / "s0").read_text().strip() == "0"
    assert (tmp_path / f"s{gpuscore.FALLBACK_EXIT}").read_text().strip() == "75"


def test_which_commands_take_the_gpu_path():
    quick = ["python3", "-m", "nceval.quick", "--json", "x"]
    screen = ["python3", "-m", "nceval.screen", "--codec", "h264", "--json", "x"]
    fixedqp = ["python3", "-m", "nceval.fixedqp", "ab", "--json", "x"]
    assert aws_measure.gpu_scored([quick], "auto", False)
    assert not aws_measure.gpu_scored([screen], "auto", False)
    assert aws_measure.gpu_scored([screen], "gpu", False)
    assert not aws_measure.gpu_scored([fixedqp], "gpu", False)
    assert aws_measure.gpu_scored([screen, screen], "auto", True) == aws_measure.GPU_DEFAULT_BATCH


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


def test_an_explicit_wait_queues_behind_any_holder(tmp_path):
    first = gpuscore.GpuLock(tmp_path / "gpu.lock")
    assert first.acquire() is None
    second = gpuscore.GpuLock(tmp_path / "gpu.lock")
    assert second.acquire(wait_s=60, any_holder=True,
                          sleep=lambda s: first.release()) is None
    second.release()

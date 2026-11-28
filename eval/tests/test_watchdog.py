"""The watchdog (tools/dev/watchdog.py) catches each 2026-11-28 silent-failure incident,
simulated on heartbeats (nceval.heartbeat), within 10 minutes of its cause."""

import json
import sys
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "dev"))
import watchdog  # noqa: E402
from nceval import heartbeat  # noqa: E402

CAUGHT_WITHIN = 10 * 60
TIMER = 60  # the watchdog runs every minute


class Clock:
    def __init__(self):
        self.now = 1_800_000_000.0

    def __call__(self):
        return self.now


def beat(tmp_path, clock, planned=10, job="job"):
    return heartbeat.Heartbeat(job, planned, directory=tmp_path, clock=clock, beat_seconds=None)


def first_flag(tmp_path, clock, alive=lambda pid: True, keep_alive=None):
    """Seconds from now until a watchdog pass (every TIMER) reports a problem."""
    start = clock.now
    while clock.now - start <= CAUGHT_WITHIN + TIMER:
        if keep_alive:
            keep_alive()
        found = watchdog.heartbeat_problems(tmp_path, clock.now, alive)
        if found:
            return clock.now - start, found[0]
        clock.now += TIMER
    return None, None


def test_settled_with_skipped_jobs_is_a_failure(tmp_path):
    """A driver that skipped 282 of 300 jobs and said "settled"."""
    clock = Clock()
    job = beat(tmp_path, clock, planned=300)
    job.progress(18)
    with pytest.raises(heartbeat.IncompleteRun):
        job.finish()
    after, problem = first_flag(tmp_path, clock)
    assert after == 0 and problem.kind == "FAILED" and "282 missing" in problem.message


def test_a_done_file_with_fewer_results_is_caught(tmp_path):
    """Even a job that wrote done itself (not through finish) is checked."""
    clock = Clock()
    job = beat(tmp_path, clock, planned=5)
    data = json.loads(job.path.read_text())
    job.path.write_text(json.dumps({**data, "state": "done", "done": 3}))
    assert first_flag(tmp_path, clock)[1].kind == "FAILED"


@pytest.mark.parametrize("incident", [
    "report job swapping under a memory cap",
    "driver logs quiet for 60 min",
])
def test_no_progress_is_a_stall(tmp_path, incident):
    clock = Clock()
    job = beat(tmp_path, clock)
    job.progress(2)
    after, problem = first_flag(tmp_path, clock, keep_alive=job._write)
    assert problem.kind == "STALL" and after <= CAUGHT_WITHIN, incident


@pytest.mark.parametrize("reason", [
    "missing input: corpus conformance/av1-argon not on the box",  # the verifier since 11-25
    "GPU scoring stopped: disk floor: 180 GiB free",  # scoring refused, batches stopped
])
def test_a_reported_failure_alerts_at_once(tmp_path, monkeypatch, reason):
    said = []
    monkeypatch.setattr(heartbeat, "alert", lambda source, message: said.append(message))
    clock = Clock()
    beat(tmp_path, clock).fail(reason)
    after, problem = first_flag(tmp_path, clock)
    assert after == 0 and problem.kind == "FAILED" and reason in problem.message
    assert said == [reason]


@pytest.mark.parametrize("what", [
    "a GPU scoring place",  # screens waiting on a stale 3-place gpuscore copy
    "binary_for 5b09e06ab aarch64",  # quick screens blocked on a shared build
])
def test_a_long_wait_is_flagged(tmp_path, what):
    clock = Clock()
    job = beat(tmp_path, clock)
    job.waiting(what)
    after, problem = first_flag(tmp_path, clock, keep_alive=job._write)
    assert problem.kind == "WAITING" and what in problem.message and after <= CAUGHT_WITHIN


def test_a_stated_wait_may_take_its_time(tmp_path):
    clock = Clock()
    job = beat(tmp_path, clock)
    job.waiting("encode round 1 on a box", expected_seconds=20 * 60)
    clock.now += 25 * 60
    job._write()
    assert watchdog.heartbeat_problems(tmp_path, clock.now) == []
    clock.now += 6 * 60
    job._write()
    assert watchdog.heartbeat_problems(tmp_path, clock.now)[0].kind == "WAITING"


def test_redone_work_from_a_stale_checkpoint_is_an_overrun(tmp_path):
    clock = Clock()
    job = beat(tmp_path, clock, planned=10)
    job.progress(10)
    job.progress(4)  # a replacement box re-scored done items
    after, problem = first_flag(tmp_path, clock, keep_alive=job._write)
    assert after == 0 and problem.kind == "OVERRUN"


def test_a_box_that_shut_itself_down_is_gone(tmp_path):
    """Its heartbeat stops updating (a box's file synced here, or a killed process)."""
    clock = Clock()
    job = beat(tmp_path, clock)
    job.progress(3)
    after, problem = first_flag(tmp_path, clock)
    assert problem.kind in ("DIED", "STALL") and after <= CAUGHT_WITHIN


def test_a_dead_local_process_is_caught_at_once(tmp_path):
    clock = Clock()
    beat(tmp_path, clock).progress(1)
    after, problem = first_flag(tmp_path, clock, alive=lambda pid: False)
    assert after == 0 and problem.kind == "DIED"


def test_a_healthy_job_raises_nothing(tmp_path):
    clock = Clock()
    job = beat(tmp_path, clock, planned=20)
    for _ in range(20):
        clock.now += 120
        job.progress(1)
        assert watchdog.heartbeat_problems(tmp_path, clock.now) == []
    job.finish()
    assert watchdog.heartbeat_problems(tmp_path, clock.now) == []


def test_alerts_repeat_only_every_half_hour(tmp_path):
    said = []
    problem = watchdog.Problem("STALL", "job", "quiet")
    prev, state = {}, {}
    assert watchdog.report([problem], prev, state, 0, lambda s, m: said.append(m)) == 1
    assert watchdog.report([problem], state, {}, 60, lambda s, m: said.append(m)) == 0
    assert watchdog.report([problem], state, {}, watchdog.REALERT_SECONDS,
                           lambda s, m: said.append(m)) == 1


def test_an_exception_in_the_job_is_a_failure(tmp_path, monkeypatch):
    monkeypatch.setattr(heartbeat, "alert", lambda source, message: None)
    clock = Clock()
    with pytest.raises(RuntimeError):
        with beat(tmp_path, clock):
            raise RuntimeError("conformance failed")
    assert watchdog.heartbeat_problems(tmp_path, clock.now)[0].kind == "FAILED"


def test_the_shell_wrapper_fails_a_failing_command(tmp_path, monkeypatch):
    monkeypatch.setattr(heartbeat, "alert", lambda source, message: None)
    monkeypatch.setenv(heartbeat.HEARTBEAT_DIR_ENV, str(tmp_path))
    assert heartbeat.main(["run", "verify", "--", "false"]) == 1
    assert heartbeat.main(["run", "ok", "--", "true"]) == 0
    kinds = sorted(p.kind for p in watchdog.heartbeat_problems(tmp_path, 2e9 - 1e9))
    assert kinds == ["FAILED"]

"""tools/dev/nc_remote.py: a job that found no slot on the build box within
OVERFLOW_AFTER_SECONDS (the box side's STATUS_REQUEUE: not started) runs on the overflow
box; verify's jobs, the overflow box's own and a paused overflow never move. No AWS."""
import argparse
import importlib.util
import sys
from pathlib import Path

import pytest

SCRIPT = Path(__file__).resolve().parents[2] / "tools" / "dev" / "nc_remote.py"
spec = importlib.util.spec_from_file_location("nc_remote", SCRIPT)
nc_remote = importlib.util.module_from_spec(spec)
sys.modules["nc_remote"] = nc_remote
spec.loader.exec_module(nc_remote)


class FakeBeat:
    def __init__(self, *_, **__):
        pass

    def finish(self):
        pass


@pytest.fixture
def run(monkeypatch, tmp_path):
    moved = []
    monkeypatch.setattr(nc_remote, "Aws", lambda: None)
    monkeypatch.setattr(nc_remote, "main_box_full", lambda aws: False)
    monkeypatch.setattr(nc_remote, "overflow_paused", lambda: False)
    monkeypatch.setattr(nc_remote, "diff_identity", lambda worktree: "")
    monkeypatch.setattr(nc_remote.heartbeat, "Heartbeat", FakeBeat)
    monkeypatch.setattr(nc_remote.launch, "gate", lambda *a, **k: None)
    monkeypatch.setattr(nc_remote, "run_on_overflow", lambda: moved.append(1) or 7)

    def go(name: str, status: int) -> int:
        monkeypatch.setattr(nc_remote, "run_retrying", lambda *a: status)
        args = argparse.Namespace(command=["true"], allow_release=False, expect_minutes=1,
                                  worktree=str(tmp_path), name=name, justify=None)
        return nc_remote.cmd_run(args)
    go.moved = moved
    return go


def test_a_job_not_started_for_want_of_a_slot_moves_to_the_overflow_box(run):
    assert run("agent", nc_remote.STATUS_REQUEUE) == 7 and run.moved == [1]


def test_a_job_that_ran_keeps_its_status(run):
    assert run("agent", 3) == 3 and run.moved == []


def test_verify_and_the_overflow_box_itself_never_take_a_queue_limit(monkeypatch):
    assert nc_remote.may_overflow("agent")
    assert not nc_remote.may_overflow("verifier-tests")
    monkeypatch.setattr(nc_remote, "overflow_paused", lambda: True)
    assert not nc_remote.may_overflow("agent")
    monkeypatch.setattr(nc_remote, "overflow_paused", lambda: False)
    monkeypatch.setattr(nc_remote, "POOL", nc_remote.OVERFLOW)
    assert not nc_remote.may_overflow("agent")

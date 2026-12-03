"""Launch-time gates (nceval.launch): a job with no expected wall time is refused, the
short commands default, a big job needs a justification, and the watchdog alerts its
owner past twice its expected minutes or USD (owner, 2026-11-28: plan before launch)."""

import argparse
import importlib.util
import json
import sys
from pathlib import Path

import pytest

TOOLS = Path(__file__).resolve().parents[2] / "tools" / "dev"
sys.path.insert(0, str(TOOLS))
import watchdog  # noqa: E402
from nceval import heartbeat, launch  # noqa: E402


@pytest.fixture(autouse=True)
def on_the_pc(monkeypatch):
    """The gates judge launches on the PC (conftest marks every test as on a box)."""
    for name in launch.BOX_ENVS:
        monkeypatch.delenv(name, raising=False)


class Clock:
    def __init__(self):
        self.now = 1_800_000_000.0

    def __call__(self):
        return self.now


def beat(tmp_path, clock, **kwargs):
    return heartbeat.Heartbeat("job", directory=tmp_path, clock=clock, beat_seconds=None,
                               **kwargs)


# --- an expectation is required, the short commands default ----------------------------

@pytest.mark.parametrize("command", [
    "cargo build --profile gate -p nanocodec-cli",
    "cargo check --all-targets",
    "cargo clippy --all-targets -- -D warnings",
    "cargo fmt --check",
    "cargo test -p nc-h264 deblock",
    "cargo test --profile gate -p nanocodec-cli --test integration static_recovery",
    "cd crates/nc-av1 && CARGO_BUILD_JOBS=8 cargo test -- intra",
    "cargo +stable build -q --release",
])
def test_short_commands_default_to_ten_minutes(command):
    assert launch.expected_minutes(None, command) == launch.SHORT_MINUTES == 10


@pytest.mark.parametrize("command", [
    "cargo test",  # the whole suite: no filter
    "cargo test -p nc-hevc",  # a whole crate: a value, not a filter
    "cargo build && python3 tools/ci/landing_conformance.py",
    "bash tools/ci/nightly_checks.sh x86",
    "python3 -m nceval.screen --codec av1",
])
def test_anything_else_is_refused_without_an_expectation(command):
    with pytest.raises(launch.Refused, match="no expected wall time.*--expect-minutes"):
        launch.expected_minutes(None, command)


def test_an_expectation_comes_from_the_option_or_the_environment(monkeypatch):
    assert launch.expected_minutes(25, "bash long.sh") == 25
    monkeypatch.setenv(launch.EXPECT_ENV, "40")
    assert launch.expected_minutes(None, "bash long.sh") == 40


def test_nc_remote_run_refuses_before_touching_aws(monkeypatch):
    spec = importlib.util.spec_from_file_location("nc_remote", TOOLS / "nc_remote.py")
    nc_remote = importlib.util.module_from_spec(spec)
    monkeypatch.setitem(sys.modules, "nc_remote", nc_remote)  # dataclasses look it up
    spec.loader.exec_module(nc_remote)
    monkeypatch.setattr(nc_remote, "Aws", lambda: pytest.fail("AWS touched before the gate"))
    args = argparse.Namespace(command=["bash tools/ci/nightly_checks.sh x86"],
                              expect_minutes=None, justify=None, worktree=".", name=None,
                              allow_release=False)
    with pytest.raises(launch.Refused):
        nc_remote.cmd_run(args)


# --- big jobs say why; the plan is recorded ---------------------------------------------

def test_a_big_job_needs_a_justification(tmp_path, monkeypatch):
    monkeypatch.setenv(launch.OWNER_ENV, "agent-x")
    clock = Clock()
    job = beat(tmp_path, clock)
    with pytest.raises(launch.Refused, match="over 15 min"):
        launch.gate("screen", 20, beat=job)
    with pytest.raises(launch.Refused, match=r"\$2"):
        launch.gate("fleet", 5, usd=3.0, beat=beat(tmp_path, clock))


def test_a_justified_job_is_recorded_in_its_heartbeat_and_the_ledger(tmp_path, monkeypatch):
    monkeypatch.setenv(launch.OWNER_ENV, "agent-x")
    job = beat(tmp_path, Clock())
    launch.gate("nightly", 110, justify="the nightly set, once a day", beat=job)
    state = json.loads(job.path.read_text())
    assert state["expected_wall_seconds"] == 110 * 60
    assert (state["justify"], state["owner"]) == ("the nightly set, once a day", "agent-x")
    row = json.loads((heartbeat.heartbeat_dir() / launch.LEDGER_NAME).read_text()
                     .splitlines()[-1])
    assert row["justify"] == "the nightly set, once a day" and row["expected_minutes"] == 110


def test_stages_add_up_and_the_sum_is_judged(tmp_path):
    clock = Clock()
    job = beat(tmp_path, clock)
    launch.gate("L1", 8, beat=job)
    clock.now += 8 * 60
    with pytest.raises(launch.Refused):
        launch.gate("L2", 9, beat=job)  # 17 min in all


def test_a_parents_plan_covers_the_jobs_it_starts(tmp_path, monkeypatch):
    monkeypatch.setenv(launch.PLANNED_ENV, "pid 1")  # a train driver's gate passed
    job = beat(tmp_path, Clock())
    launch.gate("one box of the round", 24, beat=job)
    assert job.snapshot()["expected_wall_seconds"] == 24 * 60


# --- the watchdog: past twice the plan, the owner is told -------------------------------

def test_overtime_alerts_the_owner_at_twice_the_expectation(tmp_path):
    clock = Clock()
    job = beat(tmp_path, clock, tracks_progress=False)
    job.expect(10, owner="gaudit-b3")
    clock.now += 19 * 60
    job._write()
    assert watchdog.heartbeat_problems(tmp_path, clock.now, lambda pid: True) == []
    clock.now += 2 * 60
    job._write()
    [problem] = watchdog.heartbeat_problems(tmp_path, clock.now, lambda pid: True)
    assert problem.kind == "OVERTIME" and "owner gaudit-b3" in problem.message
    assert "over 2x its expected 10 min" in problem.message


def test_a_finished_job_is_never_overtime(tmp_path):
    clock = Clock()
    job = beat(tmp_path, clock, tracks_progress=False)
    job.expect(1)
    clock.now += 10 * 60
    job.finish()
    assert watchdog.heartbeat_problems(tmp_path, clock.now, lambda pid: True) == []


def test_overspend_alerts_at_twice_the_expected_usd(tmp_path):
    clock = Clock()
    job = beat(tmp_path, clock, tracks_progress=False)
    job.expect(None, usd=0.5, owner="agent-y")
    job.spending(1.0)  # $1/h
    clock.now += 59 * 60
    job._write()
    assert watchdog.heartbeat_problems(tmp_path, clock.now, lambda pid: True) == []
    clock.now += 2 * 60
    job._write()
    [problem] = watchdog.heartbeat_problems(tmp_path, clock.now, lambda pid: True)
    assert problem.kind == "OVERSPEND" and "owner agent-y" in problem.message


def test_a_job_without_counted_items_never_stalls(tmp_path):
    """nc-remote's and a session's heartbeats count nothing: only life, time and spend."""
    clock = Clock()
    job = beat(tmp_path, clock, tracks_progress=False)
    clock.now += 30 * 60
    job._write()
    assert watchdog.heartbeat_problems(tmp_path, clock.now, lambda pid: True) == []


def test_a_sessions_expectation_follows_the_launching_jobs_plan(monkeypatch):
    from aws_session import EXPECT_USD_ENV, Session, SessionSpec
    session = object.__new__(Session)
    session.spec, session.price = SessionSpec("eu-north-1", "c8g.8xlarge", "measure"), 0.5
    assert session.expected_usd({}) is None
    hour = session.expected_usd({"expected_wall_seconds": 3600})
    assert hour == pytest.approx(session.cost(0.5, 1.0))
    monkeypatch.setenv(EXPECT_USD_ENV, "1.25")
    assert session.expected_usd({"expected_wall_seconds": 3600}) == 1.25
    session.spec.expected_usd = 0.4
    assert session.expected_usd({}) == 0.4


def test_on_a_box_the_pcs_gate_already_planned_the_job(tmp_path, monkeypatch):
    monkeypatch.setenv(launch.BOX_ENVS[0], "1")
    job = beat(tmp_path, Clock())
    launch.gate("the screen aws_measure runs on the box", 30, beat=job)
    assert job.snapshot()["expected_wall_seconds"] == 30 * 60


# --- spend over ATTEST_USD needs a signed attestation (owner, 2026-12-01) ---------------

GOOD_ATTEST = ("cheaper: the local screen cannot time SIMD tiers here; "
               "likely: free windows gave -1.2 percent J on 30 clips; "
               "minimal: one rung on the stage one subset only")


def test_spend_over_fifty_cents_needs_an_attestation(tmp_path, monkeypatch):
    monkeypatch.delenv(launch.ATTEST_ENV, raising=False)
    monkeypatch.delenv(launch.PLANNED_ENV, raising=False)
    with pytest.raises(launch.Refused, match="attestation"):
        launch.gate("screen", 5, 0.6, beat=beat(tmp_path, Clock()))


def test_an_attestation_must_answer_every_part(tmp_path, monkeypatch):
    monkeypatch.delenv(launch.PLANNED_ENV, raising=False)
    monkeypatch.setenv(launch.ATTEST_ENV, "cheaper: no; likely: yes")
    with pytest.raises(launch.Refused, match="minimal"):
        launch.gate("screen", 5, 0.6, beat=beat(tmp_path, Clock()))


def test_a_signed_spend_launches_and_is_recorded(tmp_path, monkeypatch):
    monkeypatch.delenv(launch.PLANNED_ENV, raising=False)
    monkeypatch.setenv(launch.ATTEST_ENV, GOOD_ATTEST)
    monkeypatch.setattr(heartbeat, "heartbeat_dir", lambda: tmp_path)
    launch.gate("screen", 5, 0.6, beat=beat(tmp_path, Clock()))
    line = json.loads((tmp_path / launch.LEDGER_NAME).read_text().splitlines()[-1])
    assert line["attest"] == GOOD_ATTEST


def test_free_and_cheap_jobs_need_no_attestation(tmp_path, monkeypatch):
    monkeypatch.delenv(launch.ATTEST_ENV, raising=False)
    monkeypatch.delenv(launch.PLANNED_ENV, raising=False)
    launch.gate("local screen", 5, 0.0, beat=beat(tmp_path, Clock()))
    launch.gate("small", 5, 0.4, beat=beat(tmp_path, Clock()))

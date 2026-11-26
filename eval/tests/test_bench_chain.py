"""BP-4 machine chains (owner, 2026-11-26): a run is claimed atomically before a machine
serves it, a stale claim (its driver gone) is taken over, and a run's remaining families are
the planned ones no machine of it has settled."""

import json
import os
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "bench"))
import fleet  # noqa: E402


def test_a_run_is_claimed_once_and_released(tmp_path):
    run = tmp_path / "bp4-x-c8g"
    assert fleet.claim_run(run, "c8g", "box0")
    assert fleet.claim_run(run, "c8g", "box0")  # this driver already holds it
    holder = fleet.run_claim(run, "c8g")
    assert holder["pid"] == os.getpid() and holder["box"] == "box0"
    assert not fleet.claimed_elsewhere(run, "c8g")
    fleet.release_run(run, "c8g")
    assert fleet.run_claim(run, "c8g") is None


def test_a_live_drivers_claim_is_respected_and_a_dead_ones_taken_over(tmp_path):
    run = tmp_path / "bp4-y-c8g"
    path = run / "series" / "c8g" / fleet.CLAIM_FILE
    path.parent.mkdir(parents=True)
    path.write_text(json.dumps({"pid": os.getppid(), "box": "other"}))  # alive
    assert fleet.claimed_elsewhere(run, "c8g")
    assert not fleet.claim_run(run, "c8g", "box1")
    path.write_text(json.dumps({"pid": 2 ** 22 + 12345, "box": "gone"}))  # no such process
    assert not fleet.claimed_elsewhere(run, "c8g")
    assert fleet.claim_run(run, "c8g", "box1")
    assert fleet.run_claim(run, "c8g")["box"] == "box1"


def test_remaining_families_leave_out_the_settled_ones(tmp_path, monkeypatch):
    import wholebox
    run = tmp_path / "bp4-z-c8i"
    (run / "series" / "c8i" / "box0-1").mkdir(parents=True)
    (run / wholebox.PLAN_FILE).write_text(json.dumps({
        "machines": [{"index": 0, "families": ["f1", "f2", "f3"]}], "jobs": {"a": 1.0}}))
    (run / "jobs.json").write_text(json.dumps([{"id": "a", "family": "f1"}]))
    (run / "series" / "c8i" / "box0-1" / "encodes.jsonl").write_text("")
    monkeypatch.setattr(wholebox, "settled_families", lambda records: {"f2"})
    plan, jobs, families = fleet.run_remaining(run, "c8i")
    assert families == ["f1", "f3"] and jobs["a"]["expected_s"] == 1.0


def test_the_next_run_of_a_chain_moves_the_machines_own_stop_on():
    command = fleet.next_stage_command("bench-bp4-hist-c8i")
    assert "shutdown -c" in command and f"shutdown -h +{fleet.MACHINE_EXTEND_MINUTES}" in command
    assert "bench-bp4-hist-c8i/clips" in command and "out-bench-bp4-hist-c8i" in command

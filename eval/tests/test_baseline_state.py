"""nceval.baseline_state: a missing, failed or stale central rebaseline is never silent."""

import json

from nceval import baseline_state


def test_only_a_completed_rebaseline_under_todays_conditions_is_quiet(tmp_path, monkeypatch):
    monkeypatch.setenv("NC_DATA_ROOT", str(tmp_path))
    assert "no rebaseline" in baseline_state.notice()
    baseline_state.record("08c752f1f2ee", baseline_state.FAILED, "aws_measure exit 1")
    assert "failed: aws_measure exit 1" in baseline_state.notice()
    baseline_state.record("08c752f1f2ee", baseline_state.OK)
    assert baseline_state.notice() is None
    monkeypatch.setattr(baseline_state, "conditions_tag", lambda: "conditions=other")
    assert "other benchmark conditions" in baseline_state.notice()


def test_a_running_record_whose_process_ended_says_so(tmp_path, monkeypatch):
    """2026-11-30: a rebaseline killed on 2026-11-25 read "is running" in every landing."""
    monkeypatch.setenv("NC_DATA_ROOT", str(tmp_path))
    baseline_state.record("59b99a2170c3", baseline_state.RUNNING)
    assert "is still running" in baseline_state.notice()  # this process
    path = baseline_state.state_file()
    state = json.loads(path.read_text())
    state["pid"] = 2 ** 22 + 1  # past the kernel's pid range: no such process
    path.write_text(json.dumps(state))
    assert "never finished" in baseline_state.notice()
    del state["pid"]  # a record from before the pid was kept
    path.write_text(json.dumps(state))
    assert "never finished" in baseline_state.notice()

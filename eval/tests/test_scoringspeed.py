"""nceval.scoringspeed: the local scoring passes' worker sizing and their slow-rate warning rule
(no GPU needed)."""

import pytest

from nceval import scoringspeed as ss


def test_workers_take_the_free_cpus_within_the_bounds():
    assert ss.scoring_workers({}, nproc=30, busy=2.0)[0] == ss.SCORING_WORKERS_MAX
    workers, why = ss.scoring_workers({}, nproc=30, busy=14.5)
    assert workers == 15 and "15 free CPUs" in why and ss.WORKERS_ENV in why
    assert ss.scoring_workers({}, nproc=30, busy=28.0)[0] == ss.SCORING_WORKERS_MIN


def test_niced_work_does_not_count_as_busy(monkeypatch):
    ticks = iter([(100, 1000), (110, 1100)])  # 10 of 100 ticks busy at normal priority
    monkeypatch.setattr(ss, "cpu_ticks", lambda: next(ticks))
    monkeypatch.setattr(ss.time, "sleep", lambda s: None)
    assert ss.busy_cpus(30) == 3.0


def test_the_environment_overrides_the_sizing():
    workers, why = ss.scoring_workers({ss.WORKERS_ENV: "6"}, nproc=30, busy=0.0)
    assert workers == 6 and ss.WORKERS_ENV in why
    with pytest.raises(ValueError):
        ss.scoring_workers({ss.WORKERS_ENV: "0"})


def test_rate_line_gives_streams_per_minute_frames_per_second_and_the_reference():
    line = ss.rate_line(120, 78_000, 60.0, 1300)
    assert "120 streams/min" in line and "1300 frames/s" in line and "reference" in line
    assert "reference" not in ss.rate_line(1, 150, 10.0, None)


def test_warning_after_two_slow_reports_in_a_row():
    watch = ss.RateWatch(1300)
    slow = 0.4 * 1300 * ss.REPORT_EVERY_S  # frames in one interval at 40 % of the reference
    fast = 0.9 * 1300 * ss.REPORT_EVERY_S
    frames, warnings = 0, []
    for t, add in enumerate([slow, fast, slow, slow, slow, fast], start=1):
        frames += int(add)
        warnings.append(watch.report(t, frames, t * ss.REPORT_EVERY_S)[1])
    assert warnings == [False, False, False, True, True, False]


def test_no_warning_without_a_reference():
    watch = ss.RateWatch(None)
    assert not any(watch.report(1, 1, t * 60.0)[1] for t in range(1, 5))


def test_the_reference_says_what_it_holds_for():
    ref = ss.REFERENCE
    assert ss.REFERENCE_FRAMES_PER_S == ref.frames_per_s
    assert ref.mpx_per_s > 0 and "serve13" in ref.scorer and "Mpx" in ref.mix


def test_ledger_sums_every_process_completions_in_the_interval(tmp_path):
    ledger = ss.CompletionLedger(tmp_path / "ledger.log")
    for t, frames in [(100.0, 600), (110.0, 150), (130.0, 600), (170.0, 150)]:
        ledger.record(frames, now=t)
    assert ledger.frames_between(100.0, 130.0) == 750
    assert ledger.frames_between(0.0, 1000.0) == 1500


def test_two_passes_sharing_the_gpu_do_not_read_as_slow(tmp_path):
    """Each pass scores 45 % of the reference; together they score 90 %: no warning."""
    ledger = ss.CompletionLedger(tmp_path / "ledger.log")
    ref, step = 2900, ss.REPORT_EVERY_S
    alone, shared = ss.RateWatch(ref), ss.RateWatch(ref, ledger)
    start = 1000.0
    alone._last = shared._last = (0, 0.0, start)
    own, warnings_alone, warnings_shared = 0, [], []
    for k in range(1, 5):
        now = start + k * step
        mine = int(0.45 * ref * step)
        own += mine
        ledger.record(mine, now=now - 1)
        ledger.record(mine, now=now - 2)  # the other pass's completions
        warnings_alone.append(alone.report(k, own, k * step, now=now)[1])
        line, warn = shared.report(k, own, k * step, now=now)
        warnings_shared.append(warn)
    assert warnings_alone[-1] and not any(warnings_shared)
    assert "all passes on the GPU" in line and "90% of the reference" in line


def test_a_slow_scorer_still_warns_with_the_ledger(tmp_path):
    ledger = ss.CompletionLedger(tmp_path / "ledger.log")
    watch = ss.RateWatch(2900, ledger)
    watch._last = (0, 0.0, 0.0)
    warnings = []
    for k in range(1, 4):
        now = k * ss.REPORT_EVERY_S
        ledger.record(int(0.3 * 2900 * ss.REPORT_EVERY_S), now=now - 1)
        warnings.append(watch.report(k, 0, now, now=now)[1])
    assert warnings == [False, True, True]


def test_ledger_trims_to_its_last_hour_once_large(tmp_path, monkeypatch):
    ledger = ss.CompletionLedger(tmp_path / "ledger.log")
    now = ss.time.time()
    for k in range(20):
        ledger.record(150, now=now - 2 * ss.LEDGER_KEEP_S + k)
    monkeypatch.setattr(ss, "LEDGER_MAX_BYTES", 200)  # the next record finds it large
    ledger.record(600, now=now)
    assert ledger.frames_between(0.0, now + 1) == 600

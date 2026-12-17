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
    assert "120 streams/min" in line and "1300 frames/s" in line and "100%" in line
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

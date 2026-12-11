"""The rate-control stability checks (nceval.rc_stability) on hand-made runs: a steady run
passes every check, and each check has a run built to fail it (its negative control)."""

import pytest

from nceval import rc_stability as rc

FPS, KBPS, PIXELS = 30.0, 300, 640 * 480
DRAIN = KBPS * 1000 / FPS
STEADY_SSE = PIXELS * 255 ** 2 / 10 ** 3.5  # 35 dB


def steady_frames(count=300, key_every=150):
    return [rc.Frame(index=i, key=i % key_every == 0, bits=int(8 * DRAIN if i % key_every == 0
                                                               else 0.94 * DRAIN),
                     sse_y=STEADY_SSE, predicted=8 * DRAIN if i % key_every == 0 else DRAIN,
                     qp=30) for i in range(count)]


def moving_evidence(count=300):
    return rc.Evidence([3.0] * count, [0.01] * count, [100.0] * count)


def run_of(frames, evidence=None):
    evidence = evidence or moving_evidence(len(frames))
    return rc.check(rc.Run("test", "h264", "flat", frames, evidence, KBPS * 1000, FPS, PIXELS))


def failing(run):
    return {v.check for v in run.violations if v.status == rc.FAIL}


def replace(frames, index, **changes):
    frames[index] = rc.Frame(**{**frames[index].__dict__, **changes})


def test_steady_run_passes_every_check():
    assert failing(run_of(steady_frames())) == set()


def test_c1_buffer_overrun():
    frames = steady_frames()
    for i in range(40, 46):
        replace(frames, i, bits=int(9 * DRAIN), predicted=9 * DRAIN)
    assert "C1" in failing(run_of(frames))


def test_c2_undershoot_fails_on_moving_content_but_not_on_resolved_static():
    frames = [rc.Frame(**{**f.__dict__, "bits": int(f.bits * 0.5),
                          "predicted": f.predicted * 0.5}) for f in steady_frames()]
    assert "C2" in failing(run_of(frames))
    resolved = [rc.Frame(**{**f.__dict__, "sse_y": STEADY_SSE / 100}) for f in frames]
    static = rc.Evidence([0.2] * 300, [0.0] * 300, [100.0] * 300)
    assert "C2" not in failing(run_of(resolved, static))


def test_c3_first_coding_scored_against_its_forecast():
    frames = steady_frames()
    replace(frames, 60, bits=int(5 * DRAIN))  # forecast DRAIN: 5x
    assert "C3" in failing(run_of(frames))


def test_c3_miss_at_a_source_cut_is_listed_but_excused():
    frames = steady_frames()
    replace(frames, 60, bits=int(5 * DRAIN))
    evidence = moving_evidence()
    evidence.histogram[60] = 1.0  # a cut
    run = run_of(frames, evidence)
    assert "C3" not in failing(run)
    assert any(v.check == "C3" and v.status == rc.EXCUSED for v in run.violations)


def test_c4_huge_inter_frame():
    frames = steady_frames()
    replace(frames, 60, bits=int(12 * DRAIN), predicted=12 * DRAIN)
    assert "C4" in failing(run_of(frames))


def test_c5_chunk_swing_without_a_source_change():
    frames = steady_frames()
    for i in range(80, 84):
        replace(frames, i, bits=int(9 * DRAIN), predicted=9 * DRAIN)
    assert "C5" in failing(run_of(frames))


def test_c6_quality_collapse():
    frames = steady_frames()
    for i in range(80, 84):
        replace(frames, i, sse_y=STEADY_SSE * 10 ** 0.7)  # 7 dB worse
    assert "C6" in failing(run_of(frames))


def test_c7_chunk_start_pulse():
    frames = steady_frames()
    for i in range(1, 300):
        if i % 150 and (i % 150) % rc.CHUNK == 0:
            replace(frames, i, sse_y=STEADY_SSE / 10 ** 0.3)  # chunk starts 3 dB better
    assert "C7" in failing(run_of(frames))


def test_c8_recode_storm_and_unsettled_key():
    frames = steady_frames()
    replace(frames, 70, codings=4)
    assert "C8" in failing(run_of(frames))
    frames = steady_frames()
    for i in range(154, 200):
        replace(frames, i, bits=int(0.2 * DRAIN), predicted=0.2 * DRAIN)
    assert "C8" in failing(run_of(frames))


def test_read_logs_uses_the_first_codings_own_forecast(tmp_path):
    rate = tmp_path / "r.csv"
    rate.write_text("frame,type,qp,bytes,predicted_bits,codings,first_coding_bits,"
                    "forecast_first_bits,temporal_layer\n"
                    "0,Key,30,1000,8000,1,8000,8000,0\n"
                    "1,Inter,30,100,800,2,32000,2000,0\n")
    sse = tmp_path / "s.csv"
    sse.write_text("frame,sse_y,sse_u,sse_v\n0,10,1,1\n1,10,1,1\n")
    frames = rc.read_logs(rate, sse)
    assert frames[1].predicted == 2000 and frames[1].first_bits == 32000
    assert frames[0].key and frames[0].bits == 8000


@pytest.mark.parametrize("histogram, luma, expected", [(0.9, 100.0, True), (0.0, 130.0, True),
                                                      (0.0, 100.0, False)])
def test_source_cut_and_flash(histogram, luma, expected):
    evidence = moving_evidence(20)
    evidence.histogram[10], evidence.luma[10] = histogram, luma
    run = rc.Run("t", "h264", "flat", steady_frames(20), evidence, KBPS * 1000, FPS, PIXELS)
    assert (10 in run.cuts) is expected


def test_c7_worse_chunk_starts_pulse_too():
    """Review 2: starts 8 dB worse must not pass as a negative (cancelling) pulse."""
    frames = steady_frames()
    for i in range(1, 300):
        if i % 150 and (i % 150) % rc.CHUNK == 0:
            replace(frames, i, sse_y=STEADY_SSE * 10 ** 0.8)
    assert "C7" in failing(run_of(frames))


def test_c8_later_cut_does_not_erase_a_missed_deadline():
    """Review 2: six out-of-band chunks after the key at 150, then a cut at 182."""
    frames = steady_frames()
    for i in range(154, 178):
        replace(frames, i, bits=int(0.2 * DRAIN), predicted=0.2 * DRAIN)
    evidence = moving_evidence()
    evidence.histogram[182] = 1.0
    assert "C8" in failing(run_of(frames, evidence))


def test_c3_recode_without_first_forecast_is_incomplete():
    frames = steady_frames()
    replace(frames, 60, codings=2, first_forecast_logged=False)
    run = run_of(frames)
    assert any(v.check == "C3" and v.status == rc.INCOMPLETE for v in run.violations)
    assert rc.failed(run)


def test_settle_verdict():
    assert rc.settle_verdict([False, True, True, True, True]) is True
    assert rc.settle_verdict([False] * 6) is False
    assert rc.settle_verdict([False, True]) is None


def test_recode_measured_only_from_logged_first_coding_values(tmp_path):
    """Review 3: a kept-coding `misprediction_ratio` of 1 must not stand in for the first
    coding's forecast: a 300,000-bit first coding kept as 10,000 bits is INCOMPLETE."""
    header = ("frame,type,qp,bytes,predicted_bits,codings,first_coding_bits,"
              "misprediction_ratio,temporal_layer\n")
    rate = tmp_path / "r.csv"
    rows = ["0,Key,30,10000,80000,1,80000,1.0,0"]
    # frame 5's kept packet (100,000 b) is 10x its kept forecast: it must not be graded
    rows += [f"{i},Inter,30,{12500 if i == 5 else 1250},10000,{2 if i == 5 else 1},"
             f"{300000 if i == 5 else 10000},1.0,0" for i in range(1, 40)]
    rate.write_text(header + "\n".join(rows) + "\n")
    sse = tmp_path / "s.csv"
    sse.write_text("frame,sse_y,sse_u,sse_v\n" + "".join(f"{i},10,1,1\n" for i in range(40)))
    frames = rc.read_logs(rate, sse)
    assert not frames[5].first_forecast_logged and frames[5].first_bits is None
    run = run_of(frames, moving_evidence(40))
    results = [v for v in run.violations if v.check == "C3" and v.where == "frame 5"]
    assert [v.status for v in results] == [rc.INCOMPLETE]
    assert rc.stats(run)["miss"] < rc.MISS_FACTOR  # the unmeasured frame is not in the basis
    assert rc.failed(run)


def test_psnr_yuv_weights_planes_six_one_one():
    frames = [rc.Frame(index=i, key=i == 0, bits=8000, sse_y=STEADY_SSE,
                       sse_u=STEADY_SSE / 4 / 10, sse_v=STEADY_SSE / 4 / 10) for i in range(8)]
    run = rc.Run("t", "h264", "flat", frames, moving_evidence(8), KBPS * 1000, FPS, PIXELS)
    assert run.psnr_yuv() == pytest.approx((6 * 35 + 45 + 45) / 8)
    exact = [rc.Frame(**{**f.__dict__, "sse_u": 0.0, "sse_v": 0.0}) for f in frames]
    capped = rc.Run("t", "h264", "flat", exact, moving_evidence(8), KBPS * 1000, FPS, PIXELS)
    assert capped.psnr_yuv() == pytest.approx((6 * 35 + 60 + 60) / 8)  # the benchmark's cap
    assert rc.Run("t", "h264", "flat", steady_frames(8), moving_evidence(8), KBPS * 1000, FPS,
                  PIXELS).psnr_yuv() is None


def load_cli():
    import importlib.util
    from pathlib import Path
    path = Path(__file__).resolve().parents[2] / "tools" / "dev" / "rc_stability.py"
    import sys
    spec = importlib.util.spec_from_file_location("rc_stability_cli", path)
    cli = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = cli  # dataclasses look their module up while it loads
    spec.loader.exec_module(cli)
    return cli


def test_baseline_must_not_be_the_output_directory(tmp_path):
    cli = load_cli()
    (tmp_path / "runs.json").write_text("{}")
    with pytest.raises(SystemExit):
        cli.check_baseline(tmp_path / ".", tmp_path)
    cli.check_baseline(tmp_path / "other", tmp_path)  # a different directory is fine


def test_c2_excuses_only_a_late_keys_own_loan():
    """A periodic key 10 frames before the end of a 160-frame run: its excess over one
    drain is excused, the frames after it are not (review 8: 14 frames at 2 drains after
    a normal key must still fail)."""
    frames = steady_frames(160)
    replace(frames, 150, key=True, bits=int(30 * DRAIN), predicted=30 * DRAIN)
    run = run_of(frames, moving_evidence(160))
    assert rc.outstanding_loan(run) == pytest.approx((29 - 9 * 0.06) * DRAIN, abs=2)
    assert "C2" not in failing(run)
    frames = steady_frames(160)
    replace(frames, 150, key=True, bits=int(8 * DRAIN), predicted=8 * DRAIN)
    for i in range(146, 160):
        if i != 150:
            replace(frames, i, bits=int(2 * DRAIN), predicted=2 * DRAIN)
    assert "C2" in failing(run_of(frames, moving_evidence(160)))


def test_c2_late_key_allowance_shrinks_as_it_is_repaid():
    """Review 9: a late key's loan already paid back by the frames after it is not
    subtracted again."""
    frames = steady_frames(160)  # inter frames at 0.94 drains: 0.06 drain repaid each
    replace(frames, 150, key=True, bits=int(3 * DRAIN), predicted=3 * DRAIN)
    run = run_of(frames, moving_evidence(160))
    assert rc.outstanding_loan(run) == pytest.approx((2 - 9 * 0.06) * DRAIN, abs=2)
    for i in range(151, 160):
        replace(frames, i, bits=int(0.2 * DRAIN), predicted=0.2 * DRAIN)  # fully repaid
    assert rc.outstanding_loan(run_of(frames, moving_evidence(160))) == 0.0


def test_codings_share():
    frames = steady_frames(100)
    replace(frames, 10, codings=2)
    replace(frames, 11, codings=3)
    replace(frames, 12, codings=5)
    share = rc.codings_share([run_of(frames, moving_evidence(100))])
    assert share["frames"] == 100 and share["recoded"] == pytest.approx(0.03)
    assert (share["codings_2"], share["codings_3"], share["codings_4+"]) == (0.01, 0.01, 0.01)


def test_saved_runs_carry_codings_and_failed_checks(tmp_path):
    import json
    cli = load_cli()
    frames = steady_frames()
    replace(frames, 20, codings=2)
    replace(frames, 60, bits=int(5 * DRAIN))
    run = rc.check(rc.Run("clip|h264@medium|flat|300k", "h264", "flat", frames,
                          moving_evidence(), KBPS * 1000, FPS, PIXELS))
    cli.save_runs({"clip": [run]}, tmp_path)
    row = json.loads((tmp_path / "runs.json").read_text())["clip|h264@medium|flat|300k"]
    assert row["codings"] == {"1": 299, "2": 1}
    assert row["failed_checks"] == ["C3"]
    assert row["planned"] == {"refinement": [], "recovery": []}
    assert row["recovery_frames"] is None  # no declared disturbance


def test_repeat_frames_are_not_counted_as_recoded(tmp_path):
    """A coded repeat keeps the previous frame's `codings`; only a frame where the
    cumulative recoded_frames counter moves (and that is not a repeat) is re-coded."""
    rate = tmp_path / "r.csv"
    rate.write_text("frame,type,qp,bytes,predicted_bits,codings,recoded_frames,repeat,"
                    "temporal_layer\n"
                    "0,Key,30,10000,80000,1,0,0,0\n"
                    "1,Inter,30,1250,10000,2,1,0,0\n"
                    "2,Inter,30,10,10000,2,1,1,0\n"
                    "3,Inter,30,10,10000,2,1,0,0\n")
    sse = tmp_path / "s.csv"
    sse.write_text("frame,sse_y,sse_u,sse_v\n" + "".join(f"{i},10,1,1\n" for i in range(4)))
    assert [f.codings for f in rc.read_logs(rate, sse)] == [1, 2, 1, 1]


def static_evidence(count=300):
    return rc.Evidence([0.2] * count, [0.0] * count, [100.0] * count)


def refinement_frames(forecast_factor=1.0):
    frames = steady_frames()
    replace(frames, 60, bits=int(12 * DRAIN), predicted=12 * DRAIN / forecast_factor,
            planned_refinement=True)
    return frames


def test_c4_planned_refinement_on_static_source_is_excused_but_listed():
    run = run_of(refinement_frames(), static_evidence())
    assert "C4" not in failing(run)
    assert any(v.check == "C4" and v.status == rc.EXCUSED and "planned refinement" in v.detail
               for v in run.violations)


def test_c4_planned_refinement_on_moving_source_still_fails():
    assert "C4" in failing(run_of(refinement_frames(), moving_evidence()))


def test_c4_mis_forecast_planned_refinement_still_fails():
    assert "C4" in failing(run_of(refinement_frames(forecast_factor=5.0), static_evidence()))


def test_c4_unflagged_burst_on_static_source_still_fails():
    frames = steady_frames()
    replace(frames, 60, bits=int(12 * DRAIN), predicted=12 * DRAIN)
    assert "C4" in failing(run_of(frames, static_evidence()))


def test_c4_planned_refinement_with_a_buffer_overrun_still_fails():
    frames = refinement_frames()
    for i in range(40, 46):
        replace(frames, i, bits=int(9 * DRAIN), predicted=9 * DRAIN)
    assert "C4" in failing(run_of(frames, static_evidence()))


def frame_two_refinement(count):
    frames = steady_frames(count)
    replace(frames, 2, bits=int(12 * DRAIN), predicted=12 * DRAIN, planned_refinement=True)
    return frames


def test_c4_first_chunk_refinement_needs_the_following_chunk_static():
    """Review 11: the first-key refinement (frame 2, chunk 0) has no chunk before it: the
    excuse then needs chunks 0 and 1 static, never one chunk of evidence."""
    static = run_of(frame_two_refinement(300), static_evidence())
    assert "C4" not in failing(static)
    moving_after = static_evidence()
    for i in range(4, 8):
        moving_after.activity[i] = 3.0  # chunk 1 moves
    assert "C4" in failing(run_of(frame_two_refinement(300), moving_after))
    assert "C4" in failing(run_of(frame_two_refinement(6), static_evidence(6)))  # no chunk 1


def chunk_swing_frames(planned):
    """A quiet run (a quarter drain a frame) whose frame 80 spends 12 drains: chunk 80-83 is
    over 8x its trailing median (a C5 swing) and the buffer holds; frame 80 is flagged a
    planned refinement when `planned`."""
    frames = steady_frames()
    for i in range(1, 150):
        replace(frames, i, bits=int(0.25 * DRAIN), predicted=0.25 * DRAIN)
    replace(frames, 80, bits=int(12 * DRAIN), predicted=12 * DRAIN, planned_refinement=planned)
    return frames


def test_c5_planned_refinement_swing_on_static_source_is_excused_but_listed():
    run = run_of(chunk_swing_frames(True), static_evidence())
    assert "C5" not in failing(run)
    assert any(v.check == "C5" and v.status == rc.EXCUSED and "planned refinement" in v.detail
               for v in run.violations)


def test_c5_swing_not_excused_on_moving_source_or_without_the_flag():
    assert "C5" in failing(run_of(chunk_swing_frames(True), moving_evidence()))
    assert "C5" in failing(run_of(chunk_swing_frames(False), static_evidence()))


def test_per_frame_target_rate_dip():
    """The declared rate-dip case: a 124 -> 15 -> 124 kbps dip at frame 60. A frame that fits
    the normal buffer overruns the dipped one; the rate is judged against the per-frame
    target, so spending each frame's own drain is exactly on target."""
    cli = load_cli()
    case = cli.HardCase("clip", 124, ((60, 15), (61, 124)), (60,), "dip")
    targets = case.targets(300)
    assert targets[59] == targets[61] == 124000 and targets[60] == 15000
    assert case.arguments() == ["--rate-change", "60:15:15", "--rate-change", "61:124:124",
                                "--keyframe", "60"]
    frames = [rc.Frame(index=i, key=i in (0, 60), bits=int(t / FPS), sse_y=STEADY_SSE,
                       predicted=t / FPS) for i, t in enumerate(targets)]
    run = rc.check(rc.Run("t", "h264", "flat", frames, moving_evidence(), 124000, FPS, PIXELS,
                          targets=targets))
    assert rc.stats(run)["rate"] == pytest.approx(1.0, abs=1e-3)
    assert "C1" not in failing(run)
    replace(frames, 60, bits=20000)  # over the dipped 15,000-bit buffer
    run = rc.check(rc.Run("t", "h264", "flat", frames, moving_evidence(), 124000, FPS, PIXELS,
                          targets=targets))
    assert "C1" in failing(run)


def test_c5_excuse_does_not_cover_another_frames_burst():
    """Review: flagged frame 80 at its own forecast, unflagged frame 81 bursting: the chunk
    swing is 81's, so C5 still fails (the flagged frame counts as an ordinary frame)."""
    frames = steady_frames()
    for i in range(1, 150):
        replace(frames, i, bits=int(0.25 * DRAIN), predicted=0.25 * DRAIN)
    replace(frames, 80, planned_refinement=True)  # 0.25 drain, as forecast
    replace(frames, 81, bits=int(9 * DRAIN), predicted=9 * DRAIN)
    run = run_of(frames, static_evidence())
    assert "C5" in failing(run)
    assert any(v.check == "C5" and "without its planned refinement" in v.detail
               for v in run.violations)


def test_c5_excuse_never_covers_a_downward_swing():
    frames = steady_frames()
    for i in range(84, 88):
        replace(frames, i, bits=10, predicted=10, planned_refinement=i == 84)
    for i in range(40, 84):
        replace(frames, i, bits=int(2 * DRAIN), predicted=2 * DRAIN)
    assert "C5" in failing(run_of(frames, static_evidence()))


def test_logs_mode_refuses_a_changing_target(tmp_path):
    cli = load_cli()
    rate = tmp_path / "r.csv"
    rate.write_text("frame,target_bps\n0,124000\n1,15000\n")
    assert cli.constant_target(rate) is None
    rate.write_text("frame,target_bps\n0,124000\n1,124000\n")
    assert cli.constant_target(rate) == 124000


def test_declared_rate_dip_lasts_one_second():
    cli = load_cli()
    (case,) = cli.HARD_CASES
    assert case.disturbance == (60, 90)
    targets = case.targets(150)
    assert targets[59] == targets[90] == 124000 and set(targets[60:90]) == {15000}
    assert case.arguments() == ["--rate-change", "60:15:15", "--rate-change", "90:124:124",
                                "--keyframe", "60"]


def test_recovery_frames():
    """Spend starved from frame 60 and back to normal from frame 96 (a chunk start): the
    stream recovers 6 frames after the target is restored at 90 (the measure counts whole
    chunks); a stream that stays starved never does."""
    frames = steady_frames()
    for i in range(60, 96):
        replace(frames, i, bits=int(0.1 * DRAIN), predicted=0.1 * DRAIN)
    run = run_of(frames)
    assert rc.recovery_frames(run, 60, 90) == 6
    for i in range(96, 150):
        replace(frames, i, bits=int(0.1 * DRAIN), predicted=0.1 * DRAIN)
    assert rc.recovery_frames(run_of(frames), 60, 90) is None


def dip_run(bits_in_dip, carried_frames=10):
    """124 kbps, 8x lower from frame 60 to 89: frames 50-59 queue up `carried_frames`
    frames' worth of 2 drains (a carried queue), frames in the dip spend `bits_in_dip`."""
    targets = [124000.0] * 60 + [15500.0] * 30 + [124000.0] * 60
    frames = []
    for i, t in enumerate(targets):
        bits = (2 * 124000 / FPS) if 60 - carried_frames <= i < 60 else (
            bits_in_dip if 60 <= i < 90 else 0.9 * t / FPS)
        frames.append(rc.Frame(index=i, key=i in (0, 60), bits=int(bits), sse_y=STEADY_SSE,
                               predicted=bits))
    run = rc.Run("t", "h264", "flat", frames, moving_evidence(150), 124000, FPS, PIXELS,
                 targets=targets, disturbance=(60, 90))
    return rc.check(run)


def test_c1_dip_excuses_the_carried_queue_but_not_new_overrun():
    """A queue carried into the dip is over the dipped buffer whatever the encoder codes:
    listed EXCUSED, counted. Frames coded at the dipped rate pass; frames that overrun their
    own dipped buffer behind that queue fail."""
    quiet = dip_run(bits_in_dip=15500 / FPS * 0.9)
    assert "C1" not in failing(quiet)
    assert any(v.check == "C1" and v.status == rc.EXCUSED for v in quiet.violations)
    assert quiet.overruns[1] > 0
    loud = dip_run(bits_in_dip=3 * 15500 / FPS)  # 3x the dipped channel for a second
    assert "C1" in failing(loud)


def test_c1_constant_rate_unchanged_by_the_carried_rule():
    """No target drop: the replay is the benchmark's, nothing is carried."""
    frames = steady_frames()
    for i in range(40, 46):
        replace(frames, i, bits=int(9 * DRAIN), predicted=9 * DRAIN)
    run = run_of(frames)
    assert run.overruns[1] == 0 and "C1" in failing(run)


def test_c6_not_judged_inside_the_dip_and_judged_after_against_pre_dip_level():
    frames = steady_frames()
    for i in range(60, 90):
        replace(frames, i, sse_y=STEADY_SSE * 10 ** 2.0)  # 20 dB worse inside the dip
    run = rc.check(rc.Run("t", "h264", "flat", frames, moving_evidence(), KBPS * 1000, FPS,
                          PIXELS, disturbance=(60, 90)))
    assert "C6" not in failing(run)
    for i in range(92, 100):
        replace(frames, i, sse_y=STEADY_SSE * 10 ** 0.7)  # 7 dB under the pre-dip level after
    run = rc.check(rc.Run("t", "h264", "flat", frames, moving_evidence(), KBPS * 1000, FPS,
                          PIXELS, disturbance=(60, 90)))
    assert "C6" in failing(run)


def dip_targets():
    return [124000.0] * 60 + [15000.0] * 30 + [124000.0] * 90


def test_controller_at_the_requested_rate_passes_the_rate_dip():
    """Review: every frame exactly at its current drain through the declared 124 -> 15 -> 124
    kbps dip (key at 60), exact forecasts, constant quality: every check passes."""
    targets = dip_targets()
    frames = [rc.Frame(index=i, key=i in (0, 60, 150), bits=round(t / FPS), sse_y=STEADY_SSE,
                       predicted=round(t / FPS), qp=30) for i, t in enumerate(targets)]
    run = rc.check(rc.Run("t", "h264", "flat", frames, moving_evidence(180), 124000, FPS,
                          PIXELS, targets=targets, disturbance=(60, 90)))
    assert failing(run) == set()
    assert rc.recovery_frames(run, 60, 90) == 2  # the first whole chunk after the restore


def test_c1_rise_ends_the_inherited_queue_exemption():
    """Review: a queue carried into the dip, nothing spent in it, then a 100,000-bit frame at
    the restore: the restored buffer overflows and that is a failure, not an excuse."""
    targets = dip_targets()
    bits = [round(t / FPS) for t in targets]
    bits[59] = 64000
    for i in range(60, 90):
        bits[i] = 0
    bits[90] = 100000
    frames = [rc.Frame(index=i, key=i in (0, 60, 150), bits=b, sse_y=STEADY_SSE,
                       predicted=max(b, 1)) for i, b in enumerate(bits)]
    run = rc.check(rc.Run("t", "h264", "flat", frames, moving_evidence(180), 124000, FPS,
                          PIXELS, targets=targets, disturbance=(60, 90)))
    assert "C1" in failing(run)


def test_c5_exact_eight_times_boundary_passes_at_a_constant_target():
    """Review: a chunk at exactly 8x its trailing median (244,992 = 8 x 30,624 bits) passes
    at a constant target; the comparison is the plain integer one, no round trip."""
    bits = [9400] * 180
    for i in range(20, 80):
        bits[i] = 7656
    for i in range(80, 84):
        bits[i] = 61248
    frames = [rc.Frame(index=i, key=i in (0, 150), bits=b, sse_y=STEADY_SSE, predicted=b)
              for i, b in enumerate(bits)]
    run = rc.check(rc.Run("t", "h264", "flat", frames, moving_evidence(180), KBPS * 1000, FPS,
                          PIXELS))
    chunk = run.chunk_of(80)
    assert run.trailing_median(chunk) == 30624 and chunk.bits == 8 * 30624
    assert "C5" not in failing(run)

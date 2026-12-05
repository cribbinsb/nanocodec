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


def test_baseline_must_not_be_the_output_directory(tmp_path):
    import importlib.util
    from pathlib import Path
    path = Path(__file__).resolve().parents[2] / "tools" / "dev" / "rc_stability.py"
    spec = importlib.util.spec_from_file_location("rc_stability_cli", path)
    cli = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(cli)
    (tmp_path / "runs.json").write_text("{}")
    with pytest.raises(SystemExit):
        cli.check_baseline(tmp_path / ".", tmp_path)
    cli.check_baseline(tmp_path / "other", tmp_path)  # a different directory is fine

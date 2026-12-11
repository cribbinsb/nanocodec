"""Dev conditions match the benchmark's (owner, 2026-11-24): how ours is run, the ladder and the
metrics come from one shared definition each; the intended differences are listed."""
from pathlib import Path


from nceval.codecs import Codec

BENCH = Path(__file__).resolve().parents[2] / "tools" / "bench"


#: Differences between dev and the benchmark that are intended, each with its reason
#: (docs/PROCEDURES.md "Three-stage checks"); anything else must be the same.
INTENDED_DIFFERENCES = {
    "zero_line": "dev compares a candidate against its own base, not x264 medium",
    "long_windows": "dev adds the 600/900-frame key-share windows the benchmark defers",
    "cpu": "dev's CPU is a paired change on its own encodes, not an absolute speed",
    "class_balance": "dev averages per class first: its draws are stratified by class",
}


def test_the_intended_differences_are_the_documented_ones():
    procedures = (Path(__file__).resolve().parents[2] / "docs" / "PROCEDURES.md").read_text()
    for phrase in ("its own base",
                   "600/900-frame key-share windows", "paired change on its own encodes",
                   "class-balanced"):
        assert phrase in procedures, phrase


def curve_points(rates, psnr, vmaf, ssim):
    return [{"kbps": r, "target_kbps": r, "psnr_yuv": a, "vmaf_v1": b, "ms_ssim": c,
             "worst_psnr_yuv": a - 2, "worst_vmaf_v1": b - 5, "flicker_psnr_y": 0.3,
             "first_key_pulse_psnr_y": 0.5}
            for r, a, b, c in zip(rates, psnr, vmaf, ssim)]


def test_the_ladder_and_metrics_are_the_benchmarks():
    """The rate ladder (one module) and the scored VMAF model."""
    import sys
    from nceval import metrics, rate_ladder
    sys.path.insert(0, str(BENCH))
    import plan
    assert tuple(plan.LADDER_720P30) == rate_ladder.LADDER_720P30_KBPS
    assert metrics.VMAF_V1_MODEL.name in (BENCH / "score.py").read_text()


def test_our_fixed_qp_points_are_the_benchmarks():
    """tools/bench/plan.py takes our Fixed QP points from nceval.ctc.conditions."""
    import sys
    from nceval.ctc.conditions import ours_points
    sys.path.insert(0, str(BENCH))
    import plan
    for codec in Codec:
        assert plan.quantizers("nanocodec", codec.value) == ours_points(codec)


def test_the_screen_and_the_report_take_the_same_clips_out_of_view():
    """V14: a clip whose anchor curve breaks the rules leaves the view for every family. The
    report's zero line and the screen's base arm are both judged by bdj.anchor_refusals."""
    import inspect
    import sys
    from nceval import bdj
    sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "bench"))
    import devscreen
    import report
    flat = [(r, {"psnr_yuv": 38.0, "vmaf_v1": v, "ms_ssim": m}) for r, v, m in
            zip((300, 500, 800, 1200), (70, 73, 76, 78), (0.98546, 0.98526, 0.98526, 0.98539))]
    assert set(bdj.anchor_refusals(flat)) == {"psnr_yuv", "ms_ssim"}
    rising = [(r, {"psnr_yuv": 30 + i, "vmaf_v1": 70 + i, "ms_ssim": 0.95 + i / 100})
              for i, r in enumerate((300, 500, 800, 1200))]
    assert bdj.anchor_refusals(rising) == {}
    for module in (report, devscreen):
        assert "anchor_refusals" in inspect.getsource(module)


def test_the_screen_and_the_report_drop_curves_that_do_not_overlap_alike():
    """V14: a family whose quality range does not touch the zero line's on a metric has no BD
    there (report.NoOverlap, never extrapolated or clamped) and the clip leaves the common set;
    the screen, whose base is the zero line, takes it out of view for both arms, with the
    direction the report's refusal carries."""
    import sys
    import pytest
    from nceval import bdj
    sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "bench"))
    import devscreen
    import report
    zero = [{"family": "z", "id": f"z{r}", "kbps_coded": r,
             "pooled": {"psnr_y": 30 + i, "psnr_u": 35 + i, "psnr_v": 35 + i,
                        "vmaf_v1": 60 + i, "ms_ssim": 0.95 + i / 100}}
            for i, r in enumerate((300, 500, 800, 1200))]
    above = [{**p, "family": "t", "id": "t" + p["id"],
              "pooled": {**p["pooled"], "ms_ssim": p["pooled"]["ms_ssim"] + 0.045}} for p in zero]
    with pytest.raises(report.NoOverlap) as refusal:
        report.clip_bd(above, zero, "ms_ssim")
    assert refusal.value.direction == bdj.TEST_ABOVE
    assert isinstance(refusal.value, report.CurveRefusal)  # the family loses the clip
    assert devscreen.DIRECTION_KIND[bdj.TEST_ABOVE] == devscreen.CANDIDATE_ABOVE


def test_every_launcher_takes_our_rate_flags_from_the_fairness_record():
    """Our encoder's rate and condition flags come from nceval.fairness only
    (tools/ci/check_rate_flags.py; 2026-12-10: the CPU A/B and the NN data coded --bitrate
    alone, a configuration the benchmark never runs)."""
    import importlib.util
    script = Path(__file__).resolve().parents[2] / "tools" / "ci" / "check_rate_flags.py"
    spec = importlib.util.spec_from_file_location("check_rate_flags", script)
    check = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(check)
    assert check.main() == 0
    own = 'argv = ["encode", "--bitrate", str(kbps)]\n'
    assert check.problems({"tools/dev/new_ab.py": own}, {})
    assert not check.problems({"tools/dev/new_ab.py": '"""Run --bitrate 600."""\n'
                                                       'p.add_argument("--bitrate")\n'}, {})
    assert check.problems({}, {"tools/dev/gone.py": "a reason"})  # the list only shrinks


def test_the_cpu_ab_the_nn_data_and_the_ctc_code_ours_under_the_benchmarks_conditions(
        monkeypatch):
    import sys
    from types import SimpleNamespace
    from nceval import fairness
    from nceval.encoders.base import CodingStructure, EncodeJob
    from nceval.encoders.nanocodec import nanocodec_encoders
    from nceval.clips import Clip
    from nceval.nndata import generate
    cbr = fairness.own_mode(600, None, fairness.BENCHMARK)
    qp = fairness.own_mode(None, 30, fairness.BENCHMARK)
    assert "--strict-buffer" in cbr and "hold.code_skip=1" in cbr and "hold.enable=0" in qp

    def contains(argv, flags):
        return any(argv[i:i + len(flags)] == flags for i in range(len(argv)))

    sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "dev"))
    import aws_cpu_ab
    assert list(aws_cpu_ab.rate_flags(600, None)) == cbr
    assert list(aws_cpu_ab.rate_flags(None, 30)) == qp
    args = SimpleNamespace(qp=None, bitrate=600, plan=None, base="a", cand="b",
                           base_param=[], cand_param=[], rungs="av1:fast", clips="c",
                           frames=30, key_shares=None)
    assert list(aws_cpu_ab.pairs_from_args(args)[0].rate) == cbr

    job = generate.Job("av1", "fast", "cbr", None, 600, "c", "x.mkv", 0, 64, 64, 30.0, 0, 30, {})
    assert contains(generate.encode_command(job, Path("nanocodec"), Path("o"), None), cbr)
    job = generate.Job("av1", "fast", "qp-low", 30, None, "c", "x.mkv", 0, 64, 64, 30.0, 0, 30,
                       {})
    assert contains(generate.encode_command(job, Path("nanocodec"), Path("o"), None), qp)

    from nceval.encoders import nanocodec
    monkeypatch.setattr(nanocodec, "find_tool", lambda name, paths: Path(name))
    ours = nanocodec_encoders()[0]
    clip = Clip(name="c", yuv=Path("c.yuv"), width=64, height=64, fps=30.0, frames=30,
                source_kbps=0.0, content_class="x", split="ctc")
    encode = EncodeJob(clip=clip, quantizer=30, structure=CodingStructure(intra_period_frames=30),
                       frames=30, bitstream=Path("o"))
    from nceval.config import load_paths
    paths = load_paths()
    assert contains(ours.command(encode, paths), qp)
    templated = ours.command(EncodeJob(**{**encode.__dict__, "kbps": "{KBPS}"}), paths)
    assert contains(templated, fairness.own_mode("{KBPS}", None, fairness.BENCHMARK))

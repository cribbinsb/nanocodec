"""Dev conditions match the benchmark's (owner, 2026-11-24): how ours is run, the ladder and the
metrics come from one shared definition each; the intended differences are listed."""
from pathlib import Path

from nceval import cbr, fairness
from nceval.clips import Clip
from nceval.codecs import Codec


def clip(tmp_path):
    yuv = tmp_path / "c.yuv"
    yuv.write_bytes(b"")
    return Clip(name="c", yuv=yuv, width=1280, height=720, fps=30.0, frames=150,
                source_kbps=6000, content_class="static", split="train")


def record_tail(mode, value):
    values = {"BIN": "B", "INPUT": "I", "OUTPUT": "O", "W": 1280, "H": 720, "FPS_NUM": 30,
              "FPS_DEN": 1, "N": 150, "KEYINT": 300, ("KBPS" if mode == "cbr" else "QP"): value}
    argv = fairness.command("nanocodec-av1@medium", mode, values)
    return argv[argv.index("--bitrate" if mode == "cbr" else "--qp"):]


def test_our_cbr_and_fixed_qp_conditions_are_the_benchmark_records(tmp_path, monkeypatch):
    monkeypatch.delenv(fairness.CONDITIONS_ENV, raising=False)
    ours = cbr.Family("nanocodec-av1", Codec.AV1, Path("/t/nanocodec"), own=True)
    for mode, kwargs, value in (("cbr", {"kbps": 300}, 300), ("qp", {"qp": 140}, 140)):
        argv = ours.command(clip(tmp_path), 150, 300, Path("O"), None, **kwargs)
        tail = argv[argv.index("--bitrate" if mode == "cbr" else "--qp"):]
        assert tail == record_tail(mode, value), mode


def test_the_shipped_defaults_are_an_explicit_escape_with_their_own_point_identity(
        tmp_path, monkeypatch):
    ours = cbr.Family("nanocodec-av1", Codec.AV1, Path("/t/nanocodec"), own=True)
    monkeypatch.setenv(fairness.CONDITIONS_ENV, fairness.SHIPPED_DEFAULTS)
    assert ours.own_conditions() == fairness.SHIPPED_DEFAULTS
    argv = ours.command(clip(tmp_path), 150, 300, Path("O"), None, kbps=300)
    assert "--strict-buffer" not in argv and "rate.first_key_lookahead_off=1" not in argv
    # benchmark-condition points carry the record's flags in their identity; shipped-default
    # points keep the identities they had before 2026-11-24
    assert cbr.conditions_tag().startswith("conditions=")


def test_the_ladder_and_metrics_are_the_benchmarks():
    """The rate ladder (one module) and the scored VMAF model."""
    import sys
    from nceval import metrics, rate_ladder, realuse
    sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "bench"))
    import plan
    assert tuple(realuse.LADDER_KBPS) == tuple(plan.LADDER_720P30) == \
        rate_ladder.LADDER_720P30_KBPS
    score = (Path(__file__).resolve().parents[2] / "tools" / "bench" / "score.py").read_text()
    assert metrics.VMAF_V1_MODEL.name in score


#: Differences between dev and the benchmark that are intended, each with its reason
#: (docs/PROCEDURES.md "Three-stage checks"); anything else must be the same.
INTENDED_DIFFERENCES = {
    "scored": "dev scores the encoder's reconstruction; decoding is checked separately",
    "zero_line": "dev compares a candidate against its own base, not x264 medium",
    "long_windows": "dev adds the 600/900-frame key-share windows the benchmark defers",
    "cpu": "dev's CPU is a paired change on its own encodes, not an absolute speed",
}


def test_the_intended_differences_are_the_documented_ones():
    procedures = (Path(__file__).resolve().parents[2] / "docs" / "PROCEDURES.md").read_text()
    for phrase in ("scores the encoder's reconstruction", "its own base",
                   "600/900-frame key-share windows", "paired change on its own encodes"):
        assert phrase in procedures, phrase


def test_the_pre_bp3_charts_keep_the_shipped_defaults_and_their_point_identities(tmp_path):
    """The published charts were measured at the shipped defaults: their families say so and
    their points keep the identities they had (no conditions part)."""
    from nceval import site
    family = site.chart_family("nanocodec-av1")
    assert family.own_conditions() == fairness.SHIPPED_DEFAULTS
    argv = family.command(clip(tmp_path), 150, 300, Path("O"), None, kbps=600)
    assert "--strict-buffer" not in argv

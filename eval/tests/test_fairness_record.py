"""The fairness record (docs/benchmark-fairness.toml): every family's command keeps the
shared constraints, every flag group is explained, and the procedure's tables are its render."""
from pathlib import Path

import pytest

from nceval import fairness

CLIP = {"BIN": "/b", "CFG": "/cfg", "INPUT": "in.yuv", "OUTPUT": "out", "W": 1280, "H": 720,
        "FPS_NUM": 30, "FPS_DEN": 1, "N": 150, "KEYINT": 300, "KBPS": 600, "QP": 32}
FAMILIES = sorted(fairness.families())
PHASE = fairness.phase_values(fairness.load())


def pairs(argv):
    joined = {}
    for i, a in enumerate(argv):
        if "=" in a and a.startswith("--"):
            k, v = a.split("=", 1)
            joined[k] = v
        elif a.startswith("-") and i + 1 < len(argv):
            joined.setdefault(a, argv[i + 1])
    return joined


@pytest.mark.parametrize("family", FAMILIES)
@pytest.mark.parametrize("mode", ["cbr", "qp"])
def test_every_command_fills(family, mode):
    argv = fairness.command(family, mode, CLIP)
    assert all("{" not in a for a in argv)


@pytest.mark.parametrize("family", FAMILIES)
def test_shared_cbr_constraints(family):
    argv = fairness.command(family, "cbr", CLIP)
    tool = argv[0].rsplit("/", 1)[-1]
    f = pairs(argv)
    if tool == "nanocodec":
        assert f["--buffer-ms"] == "1000" and f["--peak-bitrate"] == "600" and "--strict-buffer" in argv
        for p in (f"rate.key_cap_buffer={PHASE['KEY_CAP']}", "rate.first_key_lookahead_off=1",
                  "hold.enable=0"):
            assert p in argv
        assert f["--intra-period"] == "300"
    elif tool in ("x264", "x265"):
        assert f["--vbv-bufsize"] == f["--vbv-maxrate"] == f["--bitrate"] == "600"
        assert f["--vbv-init"] == PHASE["VBV_INIT"]
        assert f["--rc-lookahead"] == "0" and f["--bframes"] == "0"
        assert f["--keyint"] == f["--min-keyint"] == "300" and "--no-scenecut" in argv
        assert (f["--threads"] == "1") if tool == "x264" else \
            (f["--frame-threads"] == "1" and f["--pools"] == "none" and "--no-wpp" in argv)
    elif tool == "SvtAv1EncApp":
        assert (f["--buf-sz"], f["--buf-initial-sz"], f["--buf-optimal-sz"]) == \
            ("1000", PHASE["INIT_MS"], "600")
        assert f["--lp"] == "1" and f["--scd"] == "0" and f["--keyint"] == "300"
    elif tool in ("vpxenc", "aomenc"):
        assert (f["--buf-sz"], f["--buf-initial-sz"], f["--buf-optimal-sz"]) == \
            ("1000", PHASE["INIT_MS"], "600")
        assert f["--threads"] == "1" and f["--lag-in-frames"] == "0" and f["--drop-frame"] == "0"
        assert f["--kf-max-dist"] == f["--kf-min-dist"] == "300"
        assert f.get("--resize-mode", f.get("--resize-allowed")) == "0"
    elif tool == "openh264-harness":
        assert f["--frame-skip"] == "0" and f["--threads"] == "1" and f["--intra-period"] == "300"
    elif tool == "kvazaar":
        # --gop 0: no GOP structure, so no B pictures and no reordering; Kvazaar has no lookahead
        assert f["--gop"] == "0" and f["--period"] == "300" and f["--bitrate"] == "600"
        assert f["--threads"] == "0" and f["--owf"] == "0"
        for flag in ("--no-wpp", "--no-psnr", "--no-info", "--no-open-gop"):
            assert flag in argv
    elif tool == "vvencFFapp":
        # low-delay configs: no reordering, past references only (verified, record); the
        # one-pass RC's look-ahead is the stated exception
        assert any(a.endswith(("lowdelay_faster.cfg", "lowdelay_fast.cfg")) for a in argv)
        assert f["--IntraPeriod"] == "300" and f["--TargetBitrate"] == "600000"
        assert f["--MaxBitrate"] == "900000"
        assert "--Threads=1" in argv and "--MaxParallelFrames=0" in argv
    else:
        pytest.fail(f"no shared-constraint rule for {tool}")


def test_phases_hold_one_initial_fullness_for_every_encoder():
    record = fairness.load()
    assert record["phase"]["current"] in ("interim", "final")
    interim, final = record["phase"]["interim"], record["phase"]["final"]
    assert (interim["INIT_MS"], interim["VBV_INIT"], interim["KEY_CAP"]) == ("1000", "1.0", "1.0")
    assert (final["INIT_MS"], final["VBV_INIT"], final["KEY_CAP"]) == ("600", "0.6", "0.6")


def test_fixed_qp_is_each_encoders_no_rate_control_mode():
    for family in FAMILIES:
        argv = fairness.command(family, "qp", CLIP)
        assert "--ipratio" not in argv and "rate.constant_qp=1" not in argv, family
        tool = argv[0].rsplit("/", 1)[-1]
        f = pairs(argv)
        if tool == "SvtAv1EncApp":
            assert f["--rc"] == "0" and f["--aq-mode"] == "0"  # CQP, not CRF (SVT --help)
        if tool in ("vpxenc", "aomenc"):
            assert f["--end-usage"] == "q" and "--min-q" not in f and "--max-q" not in f


def test_every_flag_group_is_explained():
    for e in fairness.load()["encoder"]:
        assert e["why"], e["family"]
        for w in e["why"]:
            for key in ("flags", "controls", "value", "fair", "remaining"):
                assert w.get(key, "").strip(), (e["family"], key)


def test_procedure_tables_are_the_render():
    doc = (Path(fairness.RECORD).parent / "benchmark-procedure.md").read_text()
    assert fairness.render() in doc

"""The PC's scoring backend switch (tools/bench/localscore.py NC_SCORE_BACKEND): libvmaf on the
CPU is chosen explicitly, runs score.py's libvmaf backend outside the GPU service, and its
records name the backend that scored them."""
import json
import sys
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "bench"))
import localscore  # noqa: E402
import score  # noqa: E402
from nceval.yuv import YuvFormat  # noqa: E402


def test_the_gpu_is_the_default(monkeypatch):
    monkeypatch.delenv(localscore.SCORE_BACKEND_ENV, raising=False)
    argv = localscore.score_command(Path("/r"), Path("/o"), Path("/c"), 8, 8 << 30)
    assert localscore.on_gpu()
    assert argv[argv.index("--metrics-backend") + 1] == score.VMAFX_BACKEND
    assert any(a.startswith("--slice=") for a in argv)


def test_the_env_selects_libvmaf_outside_the_gpu_service(monkeypatch):
    monkeypatch.setenv(localscore.SCORE_BACKEND_ENV, "libvmaf")
    argv = localscore.score_command(Path("/r"), Path("/o"), Path("/c"), 8, 8 << 30)
    assert not localscore.on_gpu()
    assert argv[argv.index("--metrics-backend") + 1] == score.LIBVMAF_BACKEND
    assert not any(a.startswith("--slice=") for a in argv)
    assert argv[argv.index("--workers") + 1] == "8"
    assert localscore.scorer_tool() == (localscore.LOCAL_DECODERS / "vmaf").resolve()
    assert localscore.local_env(Path("/x"), 8 << 30)[score.DECODE_IN_MEMORY_ENV] == "1"


def test_an_unknown_backend_is_refused(monkeypatch):
    monkeypatch.setenv(localscore.SCORE_BACKEND_ENV, "gpu-or-whatever")
    with pytest.raises(SystemExit):
        localscore.score_backend()


def test_the_backend_is_part_of_the_score_key(monkeypatch):
    job = {"frames": 150, "w": 960, "h": 540, "fps": "30/1", "family": "ours"}
    keys = {}
    for backend in ("vmafx", "libvmaf"):
        monkeypatch.setenv(localscore.SCORE_BACKEND_ENV, backend)
        keys[backend] = localscore.score_key(job, "sha", "ref", "tool")
    assert keys["vmafx"] != keys["libvmaf"]


def test_a_libvmaf_record_names_its_backend(tmp_path, monkeypatch):
    frames = 2
    report = {"pooled_metrics": {k: {"mean": 40.0} for k in
                                 ("psnr_y", "psnr_cb", "psnr_cr", "vmaf_v1", "float_ms_ssim")},
              "frames": [{"metrics": {k: 40.0 for k in ("psnr_y", "psnr_cb", "psnr_cr",
                                                        "vmaf_v1", "float_ms_ssim")}}] * frames}
    ran = []

    def fake_run(argv):
        ran.append(argv)
        Path(argv[argv.index("-o") + 1]).write_text(json.dumps(report))
    monkeypatch.setattr(score, "run", fake_run)
    monkeypatch.setattr(score, "BIN", tmp_path / "bin")
    record = score.picture_metrics(tmp_path / "src.yuv", tmp_path / "dec.yuv", YuvFormat(16, 16),
                                   frames, 30.0, tmp_path, score.LIBVMAF_BACKEND)
    assert record["metrics_backend"] == score.LIBVMAF_BACKEND
    assert ran[0][0] == str(tmp_path / "bin" / "vmaf")
    # no model beside the tools: the install's share/ copy (the PC's anchors layout)
    model = tmp_path / score.INSTALLED_MODEL_DIR / score.VMAF_MODEL_NAME
    assert any(str(model) in a for a in ran[0])

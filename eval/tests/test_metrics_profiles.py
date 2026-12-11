"""V1 preprocessing/model identity and the metric engine behind tools/bench/score.py."""
import io
import json
import math
import os
import sys
from pathlib import Path
from unittest.mock import patch
from types import SimpleNamespace

import pytest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from nceval import gpuserve, metrics, fingerprint
from nceval.config import Paths
from nceval.yuv import YuvFormat


def scorer_metrics(spec, xpsnr=False):
    """The metric set tools/bench/score.py scores with (its `gpu_metrics`), XPSNR optional."""
    return [metrics.PsnrMetric(spec), *metrics.vmaf_v1_and_ms_ssim(spec, ms_ssim=True, xpsnr=xpsnr)]


def model_paths(tmp_path):
    paths = Paths(tmp_path / 'data', tmp_path / 'anchors', tmp_path / 'bin')
    model = paths.anchors / metrics.VMAF_V1_MODEL
    model.parent.mkdir(parents=True)
    model.write_text('{"test_model":1}')
    return paths, model


def test_v1_geometry_preserves_orientation_aspect_and_even_420_dimensions():
    for w, h, expected in [(1280, 720, (1920, 1080)), (720, 1280, (1080, 1920)),
                           (854, 480, (1922, 1080)), (320, 320, (1080, 1080))]:
        width, height = metrics.vmaf_v1_geometry(YuvFormat(w, h))
        assert (width, height) == expected
        assert width % 2 == height % 2 == 0


class RecordingProcesses:
    """A ProcessSet stand-in that records spawn() calls instead of running them."""

    def __init__(self):
        self.calls = []

    def spawn(self, cmd, label, **kwargs):
        self.calls.append((cmd, label, kwargs))
        return SimpleNamespace(stdin=io.BytesIO())


def test_native_v1_feeds_libvmaf_directly_at_encoded_geometry(tmp_path):
    paths, model = model_paths(tmp_path)
    reference = tmp_path / 'clip.yuv'
    spec = metrics.StreamSpec(reference, YuvFormat(1280, 720), 150, 30, paths)
    processes = RecordingProcesses()
    with patch.object(metrics, 'find_tool', side_effect=lambda name, _: Path('/tools') / name):
        sinks = metrics.VmafV1Metric(spec).start(processes, tmp_path)
    assert len(sinks) == 1
    ((vmaf, label, kwargs),) = processes.calls  # libvmaf only: no ffmpeg
    assert Path(vmaf[0]).name == 'vmaf' and label == 'vmaf_v1'
    assert vmaf[vmaf.index('-r') + 1] == str(reference) and vmaf[vmaf.index('-d') + 1] == '/dev/stdin'
    assert [vmaf[vmaf.index(o) + 1] for o in ('-w', '-h', '-b', '--frame_cnt', '--subsample')] == \
        ['1280', '720', '8', '150', '1']
    assert f'path={model}:name=vmaf_v1:cambi.enc_width=1280:cambi.enc_height=720:cambi.enc_bitdepth=8' \
        == vmaf[vmaf.index('--model') + 1]


def test_v1_display_streams_10bit_upscales_with_original_encode_cambi_hints(tmp_path):
    paths, _ = model_paths(tmp_path)
    reference = tmp_path / 'clip.yuv'
    spec = metrics.StreamSpec(reference, YuvFormat(1280, 720), 150, 30, paths)
    processes = RecordingProcesses()
    with patch.object(metrics, 'find_tool', side_effect=lambda name, _: Path('/tools') / name):
        sinks = metrics.VmafV1DisplayMetric(spec).start(processes, tmp_path)
    assert len(sinks) == 1
    (ref_up, _, ref_kw), (dist_up, _, dist_kw), (vmaf, _, vmaf_kw) = processes.calls
    # The reference upscale reads only the encoded prefix of the clip itself.
    assert ref_up[ref_up.index('-i') + 1] == str(reference)
    assert ref_up[ref_up.index('-frames:v') + 1] == '150'
    assert dist_up[dist_up.index('-i') + 1] == 'pipe:0' and '-frames:v' not in dist_up
    for command in (ref_up, dist_up):
        assert 'scale=1920:1080:flags=bicubic,format=yuv420p10le' in command
        assert command[-1] == 'pipe:1'  # never a display copy on disk
    assert vmaf[vmaf.index('-b') + 1] == '10'
    assert vmaf[vmaf.index('--subsample') + 1] == '1'
    assert 'name=vmaf_v1:cambi.enc_width=1280:cambi.enc_height=720:cambi.enc_bitdepth=8' in vmaf[vmaf.index('--model') + 1]
    fds = vmaf_kw['pass_fds']
    assert [vmaf[vmaf.index('-r') + 1], vmaf[vmaf.index('-d') + 1]] == [f'/dev/fd/{fd}' for fd in fds]


def test_v1_report_is_sorted_by_frame(tmp_path):
    report = tmp_path / 'vmaf.json'
    report.write_text(json.dumps({
        'pooled_metrics': {'vmaf_v1': {'mean': 90.5}},
        'frames': [{'frameNum': 1, 'metrics': {'vmaf_v1': 91}},
                   {'frameNum': 0, 'metrics': {'vmaf_v1': 90}}]}))
    result = metrics._parse_vmaf_v1(report)
    assert result.summary == {'vmaf_v1': 90.5}
    assert result.per_frame == [{'vmaf_v1': 90.0}, {'vmaf_v1': 91.0}]


def test_model_bytes_and_preprocessing_revision_change_v1_not_legacy_identity(tmp_path):
    paths, model = model_paths(tmp_path)
    with patch.object(metrics, 'find_tool', return_value=model), \
         patch.object(metrics.subprocess, 'run', return_value=SimpleNamespace(stdout='ffmpeg')):
        fp = lambda profile: fingerprint.measurement_fingerprint(profile, paths)
        native, display, legacy = fp(metrics.V1_PROFILE), fp(metrics.DISPLAY_PROFILE), fp(metrics.LEGACY_PROFILE)
        assert len({native, display, legacy}) == 3  # profiles never share results
        model.write_text('{"test_model":2}')
        assert fp(metrics.V1_PROFILE) != native and fp(metrics.DISPLAY_PROFILE) != display
        native, display = fp(metrics.V1_PROFILE), fp(metrics.DISPLAY_PROFILE)
        with patch.object(metrics, 'VMAF_V1_PREPROCESS_REVISION', 2):
            assert fp(metrics.DISPLAY_PROFILE) != display
            assert fp(metrics.V1_PROFILE) == native  # native has no preprocessing
        assert fp(metrics.LEGACY_PROFILE) == legacy


def test_psnr_cap_is_part_of_every_profiles_identity(tmp_path):
    """Results under the old 100 dB cap are never mixed with 60 dB ones."""
    paths, model = model_paths(tmp_path)
    with patch.object(metrics, 'find_tool', return_value=model), \
         patch.object(metrics.subprocess, 'run', return_value=SimpleNamespace(stdout='ffmpeg')):
        fp = lambda profile: fingerprint.measurement_fingerprint(profile, paths)
        current = {profile: fp(profile) for profile in metrics.PROFILES}
        uncapped = fingerprint.measurement_fingerprint(metrics.V1_PROFILE, paths, psnr_cap=False)
        with patch.object(fingerprint, 'PSNR_CAP_DB', 100.0):
            assert all(fp(profile) != current[profile] for profile in metrics.PROFILES)
            # a key may leave the cap out (psnr_cap=False)
            assert fingerprint.measurement_fingerprint(metrics.V1_PROFILE, paths,
                                                       psnr_cap=False) == uncapped


def test_ms_ssim_is_explicit_not_default_sweep_work(tmp_path):
    paths, _ = model_paths(tmp_path)
    spec = metrics.StreamSpec(tmp_path / 'clip.yuv', YuvFormat(320, 240), 2, 30, paths)
    kinds = lambda components: [type(c).__name__ for c in components]
    assert kinds(metrics.profile_metrics(spec)) == ['PsnrMetric', 'VmafV1Metric']  # XPSNR opt-in
    assert kinds(metrics.profile_metrics(spec, include_xpsnr=True)) == ['PsnrMetric', 'XpsnrMetric', 'VmafV1Metric']
    assert kinds(metrics.profile_metrics(spec, metrics.DISPLAY_PROFILE)) == ['PsnrMetric', 'XpsnrMetric', 'VmafV1DisplayMetric']
    explicit = metrics.profile_metrics(spec, include_ms_ssim=True)
    assert kinds(explicit)[-1] == 'MsSsimMetric'
    legacy = metrics.profile_metrics(spec, metrics.LEGACY_PROFILE)
    assert legacy[-1]._label == 'vmaf_legacy'


def test_preprocessing_ffmpeg_binary_and_library_build_change_protocol(tmp_path):
    paths, _ = model_paths(tmp_path)
    tool = tmp_path / "ffmpeg"
    tool.write_bytes(b"binary-one")
    with patch.object(metrics, "find_tool", return_value=tool), \
         patch.object(metrics.subprocess, "run", return_value=SimpleNamespace(stdout="build and libs one")):
        first = metrics.vmaf_v1_protocol(paths, display=True)
        tool.write_bytes(b"binary-two")
        assert metrics.vmaf_v1_protocol(paths, display=True) != first
        second = metrics.vmaf_v1_protocol(paths, display=True)
    with patch.object(metrics, "find_tool", return_value=tool), \
         patch.object(metrics.subprocess, "run", return_value=SimpleNamespace(stdout="build and libs two")):
        assert metrics.vmaf_v1_protocol(paths, display=True) != second


def test_the_scorers_metric_set_is_psnr_one_vmaf_pass_and_every_frame_ms_ssim(tmp_path):
    paths, model = model_paths(tmp_path)
    spec = metrics.StreamSpec(tmp_path / 'clip.yuv', YuvFormat(640, 360), 150, 30, paths)
    psnr, vmaf, ms_ssim = scorer_metrics(spec)
    assert isinstance(psnr, metrics.PsnrMetric) and isinstance(ms_ssim, metrics.MsSsimMetric)
    processes = RecordingProcesses()
    with patch.object(metrics, 'find_tool', side_effect=lambda name, _: Path('/tools') / name):
        vmaf.start(processes, tmp_path)
    (pass_one, _, _), = processes.calls  # MS-SSIM runs in-process, not in libvmaf
    models = [pass_one[i + 1] for i, a in enumerate(pass_one) if a == '--model']
    assert len(models) == 1 and models[0].startswith(f'path={model}:name=vmaf_v1:')
    ms_ssim._sink = SimpleNamespace(scores=[0.96, 0.98])
    measured = ms_ssim.measurement(processes)
    assert measured.summary == {'ms_ssim': pytest.approx(0.97)}
    assert measured.per_frame == [{'ms_ssim': 0.96}, {'ms_ssim': 0.98}]


def fake_vmafx(tmp_path, monkeypatch):
    """Select the VMAFx backend with a dummy tool and no GPU self-check."""
    vmafx = tmp_path / 'vmafx'
    vmafx.write_text('#!/bin/sh\n')
    vmafx.chmod(0o755)
    monkeypatch.setenv(metrics.METRICS_BACKEND_ENV, metrics.VMAFX_CUDA_BACKEND)
    monkeypatch.setenv(metrics.VMAFX_ENV, str(vmafx))
    monkeypatch.setattr(metrics, '_vmafx_self_check', lambda tool, model: None)
    # no server is started for the dummy tool (gpuserve.ensure_server would run systemd-run)
    monkeypatch.setattr(gpuserve, 'ensure_server', lambda tool, name: True)
    return vmafx


def vmafx_report(frames, backends=('adm_cuda', 'float_ms_ssim_cuda'), score=93.1234567):
    return {'feature_backends': [{'extractor': name, 'backend': name.rsplit('_', 1)[-1]
                                  if name.endswith('_cpu') else 'cuda'} for name in backends],
            'pooled_metrics': {'vmaf_v1': {'mean': score}},
            'frames': [{'frameNum': i, 'metrics': {'vmaf_v1': score, 'float_ms_ssim': 0.9 + i / 100}}
                       for i in range(frames)]}


def test_vmafx_backend_scores_v1_and_ms_ssim_in_one_gpu_process(tmp_path, monkeypatch):
    paths, model = model_paths(tmp_path)
    vmafx = fake_vmafx(tmp_path, monkeypatch)
    spec = metrics.StreamSpec(tmp_path / 'clip.yuv', YuvFormat(640, 360), 6, 30, paths)
    psnr, gpu = scorer_metrics(spec)
    assert isinstance(gpu, metrics.VmafxMetric)
    assert gpu.cpu_threads == metrics.GPU_METRIC_SLOT_WEIGHT and gpu.uses_gpu
    assert metrics.gpu_slot_need([psnr, gpu]) == 1 and metrics.gpu_slot_need([psnr]) == 0
    processes = RecordingProcesses()
    gpu.start(processes, tmp_path)
    (cmd, _, _), = processes.calls
    assert cmd[0] == str(vmafx)
    assert cmd[cmd.index('--backend') + 1] == 'cuda' and cmd[cmd.index('--precision') + 1] == 'max'
    assert cmd[cmd.index('--model') + 1].startswith(f'path={model}:name=vmaf_v1:')
    assert cmd[cmd.index('--feature') + 1] == 'float_ms_ssim' and '--threads' not in cmd
    measured = gpu._parse_report(vmafx_report(6))
    # VMAF at libvmaf's %.6f; MS-SSIM on every frame.
    assert measured.summary == {'vmaf_v1': 93.123457, 'ms_ssim': pytest.approx(0.925)}
    assert measured.per_frame[1] == {'vmaf_v1': 93.123457, 'ms_ssim': pytest.approx(0.91)}


def test_vmafx_runs_go_to_a_scoring_server_of_this_build(tmp_path, monkeypatch):
    paths, _ = model_paths(tmp_path)
    vmafx = fake_vmafx(tmp_path, monkeypatch)
    monkeypatch.setenv(gpuserve.POOL_SIZE_ENV, '3')
    names = set()
    for _ in range(60):
        command = metrics.vmafx_command(paths)
        assert command[:2] == [str(vmafx), '--via-server']
        names.add(command[2])
    assert names == {gpuserve.server_name(vmafx, i) for i in range(3)}
    # A rebuilt tool never reaches a server of the old build.
    stat = vmafx.stat()
    os.utime(vmafx, ns=(stat.st_atime_ns, stat.st_mtime_ns + 1))
    assert gpuserve.server_name(vmafx, 0) not in names
    monkeypatch.setenv(metrics.VMAFX_SERVER_ENV, '0')
    assert metrics.vmafx_command(paths) == [str(vmafx)]


def test_vmafx_report_must_be_cuda_complete_and_finite(tmp_path, monkeypatch):
    paths, _ = model_paths(tmp_path)
    fake_vmafx(tmp_path, monkeypatch)
    spec = metrics.StreamSpec(tmp_path / 'clip.yuv', YuvFormat(640, 360), 3, 30, paths)
    gpu = metrics.VmafxMetric(spec, ms_ssim=True)
    for bad in (vmafx_report(2),  # a frame short
                vmafx_report(3, backends=('adm_cuda',)),  # MS-SSIM not on CUDA
                vmafx_report(3, backends=('adm_cuda', 'float_ms_ssim_cuda', 'cambi_cpu')),
                vmafx_report(3, score=float('nan'))):
        with pytest.raises(RuntimeError):
            gpu._parse_report(bad)


def test_point_measurement_rejects_short_or_non_finite_rows():
    good = metrics.Measurement({'vmaf_v1': 90.0}, [{'vmaf_v1': 90.0}] * 2)
    metrics.check_measurement(good, 2)
    with pytest.raises(RuntimeError):
        metrics.check_measurement(good, 3)
    with pytest.raises(RuntimeError):
        metrics.check_measurement(metrics.Measurement({'ms_ssim': float('nan')}), None)
    metrics.check_measurement(metrics.Measurement({'xpsnr_y': float('inf')}), None)


def test_metrics_backend_defaults_to_vmafx_and_fails_loudly(tmp_path, monkeypatch):
    monkeypatch.delenv(metrics.METRICS_BACKEND_ENV, raising=False)
    assert metrics.metrics_backend() == metrics.VMAFX_CUDA_BACKEND
    monkeypatch.setenv(metrics.METRICS_BACKEND_ENV, 'opencl')
    with pytest.raises(ValueError):
        metrics.metrics_backend()
    monkeypatch.setenv(metrics.METRICS_BACKEND_ENV, metrics.VMAFX_CUDA_BACKEND)
    monkeypatch.setenv(metrics.VMAFX_ENV, str(tmp_path / 'missing'))
    paths, _ = model_paths(tmp_path)
    with pytest.raises(FileNotFoundError):
        scorer_metrics(metrics.StreamSpec(tmp_path / 'clip.yuv', YuvFormat(64, 64), 1, 30, paths))
    broken = tmp_path / 'broken'
    broken.write_text('#!/bin/sh\nexit 3\n')
    broken.chmod(0o755)
    monkeypatch.setenv(metrics.VMAFX_ENV, str(broken))
    with pytest.raises(RuntimeError, match='self-check'):
        scorer_metrics(metrics.StreamSpec(tmp_path / 'clip.yuv', YuvFormat(64, 64), 1, 30, paths))


def test_sequence_xpsnr_is_the_square_mean_root_of_the_frames():
    # ffmpeg's xpsnr filter pools so (its summary of these per-frame values; 2026-11-17)
    assert metrics.sequence_xpsnr([30.0, 30.0]) == pytest.approx(30.0)
    assert metrics.sequence_xpsnr([30.0, 40.0]) == pytest.approx(
        20 * math.log10(2 / (10 ** -1.5 + 10 ** -2.0)))
    assert metrics.sequence_xpsnr([30.0, 40.0]) < (30.0 + 40.0) / 2


def test_vmafx_scores_xpsnr_in_the_same_gpu_pass_when_asked(tmp_path, monkeypatch):
    paths, _ = model_paths(tmp_path)
    fake_vmafx(tmp_path, monkeypatch)
    spec = metrics.StreamSpec(tmp_path / 'clip.yuv', YuvFormat(640, 360), 2, 59.94, paths)
    _, plain = scorer_metrics(spec)
    psnr, gpu = scorer_metrics(spec, xpsnr=True)
    processes = RecordingProcesses()
    gpu.start(processes, tmp_path)
    (cmd, _, _), = processes.calls
    features = [cmd[i + 1] for i, a in enumerate(cmd) if a == '--feature']
    assert features == ['float_ms_ssim', 'xpsnr=fps=59.94']
    report = vmafx_report(2, backends=('adm_cuda', 'float_ms_ssim_cuda', 'xpsnr_cuda'))
    for frame, (y, u, v) in zip(report['frames'], [(30.0, 40.0, 41.0), (32.0, 40.0, 41.0)]):
        frame['metrics'].update(xpsnr_y=y, xpsnr_cb=u, xpsnr_cr=v)
    measured = gpu._parse_report(report)
    y = metrics.sequence_xpsnr([30.0, 32.0])
    assert measured.summary['xpsnr_y'] == pytest.approx(y)
    assert measured.summary['xpsnr_yuv'] == pytest.approx((6 * y + 40.0 + 41.0) / 8)
    assert measured.per_frame[1]['xpsnr_u'] == 40.0
    assert 'xpsnr_yuv' not in plain._parse_report(vmafx_report(2)).summary
    # an XPSNR that did not run on the GPU fails the point
    with pytest.raises(RuntimeError, match='did not score on CUDA'):
        gpu._parse_report(vmafx_report(2))

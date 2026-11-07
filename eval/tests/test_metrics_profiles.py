"""V1 preprocessing/model identity and legacy storage/report isolation."""
import json
import sqlite3
import sys
from pathlib import Path
from unittest.mock import patch
from types import SimpleNamespace

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from nceval import metrics, fingerprint, report, tune, metric_scratch
from nceval.clips import Clip, ClipSet
from nceval.config import Paths
from nceval.framestats import FrameInfo
from nceval.results import ResultsDb, EncodeRecord, SCHEMA
from nceval.sweep import SweepConfig
from nceval.yuv import YuvFormat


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


def test_v1_cli_uses_display_10bit_and_original_encode_cambi_hints(tmp_path):
    paths, _ = model_paths(tmp_path)
    reference, distorted = tmp_path / 'reference.yuv', tmp_path / 'distorted.yuv'
    reference.write_bytes(bytes(YuvFormat(1280, 720).frame_size * 2))
    distorted.write_bytes(reference.read_bytes())
    commands = []
    def run(command, **kwargs):
        commands.append(command)
        if Path(command[0]).name == 'vmaf':
            Path(command[command.index('-o') + 1]).write_text(json.dumps({
                'pooled_metrics': {'vmaf_v1': {'mean': 90.5}},
                'frames': [{'frameNum': 1, 'metrics': {'vmaf_v1': 91}},
                           {'frameNum': 0, 'metrics': {'vmaf_v1': 90}}]}))
    with patch.object(metrics, 'find_tool', side_effect=lambda name, _: Path('/tools') / name), \
         patch.object(metrics.subprocess, 'run', side_effect=run), \
         patch.object(metrics, 'check_disk'), \
         patch.object(metric_scratch.shutil, 'disk_usage', return_value=SimpleNamespace(free=1 << 40)):

        result = metrics.vmaf_v1(reference, distorted, YuvFormat(1280, 720), paths)
    assert result.summary == {'vmaf_v1': 90.5}
    assert result.per_frame == [{'vmaf_v1': 90.0}, {'vmaf_v1': 91.0}]
    assert len(commands) == 3
    assert [c[c.index('-i') + 1] for c in commands[:2]] == [str(reference), str(distorted)]
    assert all('scale=1920:1080:flags=bicubic,format=yuv420p10le' in c for c in commands[:2])
    cmd = commands[2]
    assert cmd[cmd.index('-b') + 1] == '10'
    assert cmd[cmd.index('--subsample') + 1] == '1'
    assert 'name=vmaf_v1:cambi.enc_width=1280:cambi.enc_height=720:cambi.enc_bitdepth=8' in cmd[cmd.index('--model') + 1]
    assert not list(paths.work.iterdir())


def test_model_bytes_and_preprocessing_revision_change_v1_not_legacy_identity(tmp_path):
    paths, model = model_paths(tmp_path)
    a = fingerprint.measurement_fingerprint(metrics.V1_PROFILE, paths)
    legacy = fingerprint.measurement_fingerprint(metrics.LEGACY_PROFILE, paths)
    model.write_text('{"test_model":2}')
    b = fingerprint.measurement_fingerprint(metrics.V1_PROFILE, paths)
    assert a != b
    with patch.object(metrics, 'VMAF_V1_PREPROCESS_REVISION', 2):
        assert fingerprint.measurement_fingerprint(metrics.V1_PROFILE, paths) != b
    assert fingerprint.measurement_fingerprint(metrics.LEGACY_PROFILE, paths) == legacy


def record(structure):
    return EncodeRecord('enc', structure, 'clip', 30, 1, 10, 100, True, '', 'test', 'fp', 'test')


def test_old_database_keeps_legacy_values_and_migrates_per_frame_v1_fields(tmp_path):
    path = tmp_path / 'results.sqlite'
    old_schema = SCHEMA.replace(', vmaf_v1 REAL, ms_ssim REAL', '')
    with sqlite3.connect(path) as conn:
        conn.executescript(old_schema)
    db = ResultsDb(path)
    db.store(record('ip10s-tl1'), {'vmaf_neg': 77}, [FrameInfo(10, 'I')], [{'vmaf_neg': 77}])
    db.store(record('ip10s-tl1-vmaf-v1'), {'vmaf_v1': 91, 'ms_ssim': .95},
             [FrameInfo(10, 'I')], [{'vmaf_v1': 91, 'ms_ssim': .95}])
    assert db.rd_points('enc', 'ip10s-tl1', 'clip', 'test', 'vmaf_neg') == [(100, 77)]
    assert db.rd_points('enc', 'ip10s-tl1-vmaf-v1', 'clip', 'test', 'vmaf_v1') == [(100, 91)]
    assert db.conn.execute('select vmaf_neg,vmaf_v1,ms_ssim from frames order by encode_id').fetchall() == [(77, None, None), (None, 91, .95)]
    db.conn.close()


def test_namespace_and_legacy_metric_report_lookup_do_not_mix(tmp_path):
    assert SweepConfig(10).structure_tag == 'ip10s-tl1-vmaf-v1'
    assert SweepConfig(10, measurement_profile='legacy').structure_tag == 'ip10s-tl1'
    db = ResultsDb(tmp_path / 'results.sqlite')
    for encoder in ['anchor', 'candidate']:
        for q, rate, quality in [(10, 100, 30), (20, 200, 33), (30, 400, 36), (40, 800, 40)]:
            for structure, metric, score in [('ip10s-tl1', 'vmaf_neg', quality),
                                              ('ip10s-tl1-vmaf-v1', 'vmaf_v1', quality + 10)]:
                rec = EncodeRecord(encoder, structure, 'clip', q, 1, 10, rate, True, '', 'test', 'fp', 'test')
                db.store(rec, {metric: score})
    clips = ClipSet('test', (Clip('clip', Path('/clip'), 1280, 720, 30, 1, 2000, 'static', 'val'),))
    for metric in ['vmaf_neg', 'vmaf_v1']:
        rows = report.compute(db, clips, 'anchor', metric, 'ip10s-tl1-vmaf-v1', 'test', ['candidate'])
        assert abs(rows[0].result.bd_rate_percent) < 1e-8
    db.conn.close()


def test_new_curve_storage_never_renames_legacy_values():
    old = tune.Curve([100], [30], [77], [20])
    try:
        tune.curve_record(old)
    except ValueError as error:
        assert 'legacy' in str(error)
    else:
        assert False, 'legacy curve must not masquerade as v1'
    new = tune.Curve([100], [30], quantizers=[20], vmaf_v1=[91])
    assert tune.curve_record(new) == {'kbps': [100], 'psnr': [30], 'quantizers': [20], 'vmaf_v1': [91]}


def test_ms_ssim_is_explicit_not_default_sweep_work(tmp_path):
    part = metrics.Measurement({'psnr_yuv': 40}, [{'psnr_y': 40}])
    v1 = metrics.Measurement({'vmaf_v1': 90}, [{'vmaf_v1': 90}])
    secondary = metrics.Measurement({'ms_ssim': .95}, [{'ms_ssim': .95}])
    paths, _ = model_paths(tmp_path)
    with patch.object(metrics, 'psnr', return_value=part), \
         patch.object(metrics, 'xpsnr', return_value=metrics.Measurement({'xpsnr_y': 40})), \
         patch.object(metrics, 'vmaf_v1', return_value=v1), \
         patch.object(metrics, 'ms_ssim', return_value=secondary) as ms:
        default = metrics.all_metrics(Path('/ref'), Path('/dist'), YuvFormat(320, 240), 30, paths)
        assert 'vmaf_v1' in default.summary and 'ms_ssim' not in default.summary
        ms.assert_not_called()
        explicit = metrics.all_metrics(Path('/ref'), Path('/dist'), YuvFormat(320, 240), 30, paths,
                                       include_ms_ssim=True)
        assert explicit.summary['ms_ssim'] == .95
        ms.assert_called_once()


def test_tuner_calls_shared_v1_protocol_and_legacy_labels_remain_explicit(tmp_path):
    from types import SimpleNamespace
    paths, _ = model_paths(tmp_path)
    reference, distorted, fmt = Path('/ref'), Path('/dist'), YuvFormat(1280, 720)
    with patch.object(tune, 'load_paths', return_value=paths), \
         patch.object(metrics, 'vmaf_v1', return_value=metrics.Measurement({'vmaf_v1': 93})) as score:
        assert tune.vmaf_v1(reference, distorted, fmt) == 93
    score.assert_called_once_with(reference, distorted, fmt, paths, subsample=1)
    assert tune.study_vmaf_metric(SimpleNamespace(user_attrs={})) == 'vmaf_neg'
    assert 'legacy' in tune.vmaf_label('vmaf_neg')
    assert 'v1.0.16' in tune.vmaf_label('vmaf_v1')


def test_cli_defaults_new_namespace_and_autodetects_explicit_legacy_metric(tmp_path):
    from nceval import __main__ as cli
    paths, _ = model_paths(tmp_path)
    for extra, expected in [([], 'ip10s-tl1-vmaf-v1'),
                            (['--metric', 'vmaf_neg'], 'ip10s-tl1'),
                            (['--legacy-metrics', '--metric', 'psnr_yuv'], 'ip10s-tl1')]:
        args = cli._parser().parse_args(['report', '--clipset', '/clips'] + extra)
        with patch.object(cli, 'load_paths', return_value=paths), \
             patch.object(cli, 'load_clipset', return_value=ClipSet('empty', ())):
            _, db, _, cfg = cli._setup(args)
        assert cfg.structure_tag == expected
        db.conn.close()


def test_v1_display_buffers_respect_free_space_floor_before_subprocess(tmp_path):
    paths, _ = model_paths(tmp_path)
    fmt = YuvFormat(320, 240)
    ref, dist = tmp_path / 'ref', tmp_path / 'dist'
    ref.write_bytes(bytes(fmt.frame_size))
    dist.write_bytes(ref.read_bytes())
    with patch.object(metrics, 'check_disk'), \
         patch.object(metric_scratch.shutil, 'disk_usage', return_value=SimpleNamespace(free=metric_scratch.MIN_FREE_BYTES+1)), \
         patch.object(metrics.subprocess, 'run') as run:
        try:
            metrics.vmaf_v1(ref, dist, fmt, paths)
        except metric_scratch.DiskBudgetExceeded:
            pass
        else:
            assert False, 'display conversion must not consume reserved free space'
    run.assert_not_called()


def test_preprocessing_ffmpeg_binary_and_library_build_change_protocol(tmp_path):
    paths, _ = model_paths(tmp_path)
    tool = tmp_path / "ffmpeg"
    tool.write_bytes(b"binary-one")
    with patch.object(metrics, "find_tool", return_value=tool), \
         patch.object(metrics.subprocess, "run", return_value=SimpleNamespace(stdout="build and libs one")):
        first = metrics.vmaf_v1_protocol(paths)
        tool.write_bytes(b"binary-two")
        assert metrics.vmaf_v1_protocol(paths) != first
        second = metrics.vmaf_v1_protocol(paths)
    with patch.object(metrics, "find_tool", return_value=tool), \
         patch.object(metrics.subprocess, "run", return_value=SimpleNamespace(stdout="build and libs two")):
        assert metrics.vmaf_v1_protocol(paths) != second

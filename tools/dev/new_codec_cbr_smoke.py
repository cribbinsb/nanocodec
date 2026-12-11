#!/usr/bin/env python3
"""Four streamed, fully gated CBR control points; no quality scoring or raw copies."""
import argparse
import csv
from dataclasses import asdict
import hashlib
import json
from pathlib import Path
import sys
sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'eval'))
from nceval.cbr_stats import replay_buffer
from nceval.clips import load_clipset
from nceval.codecs import Codec
from nceval.config import load_paths
from nceval.encoders.base import fps_fraction
from nceval.fairness import conditions, own_mode
from nceval.metrics import StreamSpec
from nceval.point import run_point
from nceval.yuv import YuvFormat

#: The column of the quantizer the frame was coded at in the rate log
#: (`replay_qp` is the planned index past the codec's range).
QUANTIZER_COLUMN = 'qp'


def coded_quantizers(rows: list[dict]) -> list[int]:
    """The coded quantizer of every row that has one."""
    return [int(r[QUANTIZER_COLUMN]) for r in rows if r[QUANTIZER_COLUMN]]


parser = argparse.ArgumentParser()
parser.add_argument('--binary', type=Path, required=True)
parser.add_argument('--output', type=Path, required=True)
args = parser.parse_args()
paths = load_paths()
args.output.mkdir(parents=True, exist_ok=True)
clips = load_clipset(paths.clips / 'quick360.json', paths.data_root).clips
report = {'binary_sha256': hashlib.sha256(args.binary.read_bytes()).hexdigest(),
          'frames': 90, 'buffer_ms': 1000, 'frame_drop_enabled': False,
          'quality_scored': False, 'points': []}
for codec in (Codec.VP9, Codec.AV2):
    for prefix, target in [('static_', 250), ('bodycam_', 100)]:
        clip = next(c for c in clips if c.name.startswith(prefix))
        stem = args.output / f'{codec.value}-{clip.name}'
        log, stream = stem.with_suffix('.csv'), stem.with_suffix('.ivf')
        num, den = fps_fraction(clip.fps)
        encode = [str(args.binary), 'encode', '--codec', codec.value, '--input', str(clip.yuv),
                  '--width', str(clip.width), '--height', str(clip.height),
                  '--fps', f'{num}/{den}', '--frames', '90', '--intra-period', '300',
                  '--output', str(stream), *own_mode(target, None, conditions()),
                  '--rate-log', str(log)]
        spec = StreamSpec(clip.yuv, YuvFormat(clip.width, clip.height), 90, clip.fps, paths)
        result = run_point(lambda recon: [*encode, '--display-recon', recon],
                           stream, codec, spec, paths, own_decoder=args.binary, serial_gate=True)
        assert result.gate.passed, result.gate.reason
        with log.open() as source:
            rows = list(csv.DictReader(source))
        assert len(rows) == 90
        bits = [int(r['bytes']) * 8 for r in rows]
        actual = sum(bits) * clip.fps / 90 / 1000
        point = {'codec': codec.value, 'clip': clip.name, 'target_kbps': target,
                 'actual_kbps': actual, 'rate_error_percent': 100 * (actual / target - 1),
                 'source_cap_kbps': clip.max_test_kbps, 'within_cap': clip.allows_kbps(actual),
                 'quantizer_min': min(coded_quantizers(rows)),
                 'quantizer_max': max(coded_quantizers(rows)),
                 'dropped_frames': sum(r['type'] == 'Dropped' for r in rows),
                 'controller_buffer_overflows': int(rows[-1]['buffer_overflows']),
                 'strict_buffer_replay': asdict(replay_buffer(bits, target * 1000, clip.fps, 1000)),
                 'gate': result.gate.level, 'stream_sha256': hashlib.sha256(stream.read_bytes()).hexdigest()}
        report['points'].append(point)
        (args.output / 'summary.json').write_text(json.dumps(report, indent=2))
        print(json.dumps(point), flush=True)

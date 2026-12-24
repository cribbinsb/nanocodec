#!/usr/bin/env python3
"""Reproduce a browser demo debug report natively and check every number in it.

The page's "Debug report" button (web/debug-report.js) saves its whole state as
Markdown with one JSON block. This tool reads that block and, independently of
the page:

- recomputes each view's shown bitrate, PSNR-YUV, encode and decode times from
  the report's own window with the page's formulas;
- for a pre-encoded view, checks the stream file's SHA-256 and every reported
  access unit's hash and size against the file;
- for a live view of a sample clip (the frames are regenerated with
  tools/web/make-reference-streams.py `write_source`, the demo's own source
  frames), encodes the same frames with the native CLI at the view's
  configuration (live rate changes become --rate-change, requested key frames
  --keyframe) and checks every
  reported access unit's hash and size: the WASM and native encoders are the
  same code, so the streams must be identical;
- for an Original view (the uncompressed source shown as a version), checks
  that each kept picture it showed is byte for byte the regenerated source
  frame of its tick, and that it shows no bitrate, time or PSNR;
- decodes the stream (the native one, a pre-encoded file, or a stream embedded
  in the report) with an independent decoder (ffmpeg; AV2, and VP9 with
  spatial layers, with nanocodec's own) and scores every reported frame against its source frame: the page's
  PSNR-YUV and, with analysis on, PSNR-Y/Cb/Cr must agree within PSNR_TOLERANCE_DB,
  and each MS-SSIM the page scored must agree with eval/nceval/msssim.py within
  MS_SSIM_TOLERANCE.

A view with a frame of delay (`config.oneFrameDelay`) sent its pictures in another order than it
showed them: its frames carry their packet's place in the stream (`order`) and size
(`unitBytes`) and their picture's place among those shown (`picture`).

It prints one row per checked number and exits non-zero on any mismatch. A
webcam, local file or test scene cannot be regenerated: their statistics and
any embedded streams are still checked. Scratch files live in a temporary
directory removed on exit; no decoded video is kept.

  python3 tools/web/replay-debug-report.py REPORT.md [--nanocodec BIN]
"""
from __future__ import annotations

import argparse
import base64
import hashlib
import importlib.util
import json
import os
import re
import subprocess
import sys
import tempfile
from dataclasses import dataclass
from decimal import ROUND_FLOOR, Decimal, localcontext
from pathlib import Path

import numpy as np

REPO = Path(__file__).resolve().parents[2]
WEB = REPO / 'web'
DATA = Path(os.environ.get('NC_DATA_ROOT', Path.home() / 'nanocodec-data'))
SCHEMA = 'nanocodec-debug-report/1'
SOURCE_FPS = 30
PSNR_TOLERANCE_DB = 0.01
# The page's MS-SSIM against the evaluation's, per scored frame.
MS_SSIM_TOLERANCE = 0.001
# Shown numbers are rounded: bitrate to 1 kbps, PSNR and times to 0.1.
SHOWN_DECIMALS = {'bitrate': 0, 'psnr': 1, 'encode': 1, 'decode': 1}
MAX_PSNR_DB = 100.0
PLANE_WEIGHTS = (6, 1, 1)
PLANES = ('Y', 'Cb', 'Cr')
IVF_CODECS = {'av1': b'AV01', 'vp9': b'VP90', 'av2': b'AV02'}
IVF_HEADER, IVF_FRAME_HEADER = 32, 12
# The page's preset the CLI codes without --preset (web/options.js cliPreset).
DEFAULT_PRESET = 'medium'
# A replay longer than this many frames is not attempted (30 minutes at 30 fps).
MAX_REPLAY_FRAMES = 54000
# The coded pictures (VCL NAL units) of the Annex-B codecs: the types, and where in the NAL's first bytes the type is.
VCL_TYPES = {'h264': range(1, 6), 'hevc': range(0, 32), 'vvc': range(0, 12)}
NAL_TYPE = {'h264': lambda nal: nal[0] & 31, 'hevc': lambda nal: nal[0] >> 1 & 63, 'vvc': lambda nal: nal[1] >> 3}


@dataclass
class Check:
    view: str
    item: str
    page: object
    independent: object
    ok: bool
    note: str = ''


def parse_report(path: Path) -> dict:
    text = path.read_text()
    start = text.rfind('```json')
    if start < 0:
        raise SystemExit(f'{path}: no machine-readable state')
    body = text[start + len('```json'):text.index('\n```', start + len('```json'))]
    report = json.loads(body)
    if report.get('schema') != SCHEMA:
        raise SystemExit(f'{path}: schema {report.get("schema")}, this tool reads {SCHEMA}')
    return report


def generator():
    spec = importlib.util.spec_from_file_location('make_reference_streams', REPO / 'tools/web/make-reference-streams.py')
    module = importlib.util.module_from_spec(spec)
    sys.modules['make_reference_streams'] = module
    spec.loader.exec_module(module)
    return module


def frame_bytes(width: int, height: int) -> int:
    return width * height + 2 * ((width + 1) // 2) * ((height + 1) // 2)


def ivf_packets(data: bytes) -> list[bytes]:
    packets, at = [], IVF_HEADER
    while at + IVF_FRAME_HEADER <= len(data):
        size = int.from_bytes(data[at:at + 4], 'little')
        at += IVF_FRAME_HEADER
        packets.append(data[at:at + size])
        at += size
    return packets


def ivf_file(codec: str, width: int, height: int, packets: list[bytes]) -> bytes:
    header = bytearray(IVF_HEADER)
    header[0:4] = b'DKIF'
    header[6:8] = IVF_HEADER.to_bytes(2, 'little')
    header[8:12] = IVF_CODECS[codec]
    header[12:14] = width.to_bytes(2, 'little')
    header[14:16] = height.to_bytes(2, 'little')
    header[16:20] = (1).to_bytes(4, 'little')
    header[20:24] = (1).to_bytes(4, 'little')
    header[24:28] = len(packets).to_bytes(4, 'little')
    out = bytearray(header)
    for index, packet in enumerate(packets):
        out += len(packet).to_bytes(4, 'little') + index.to_bytes(8, 'little') + packet
    return bytes(out)


def annexb_units(codec: str, data: bytes) -> list[bytes]:
    """An Annex-B stream cut after each coded picture (our streams have one slice a picture)."""
    starts = [match.start() for match in re.finditer(b'\x00?\x00\x00\x01', data)]
    units, begin = [], 0
    for start, end in zip(starts, [*starts[1:], len(data)]):
        header = data[data.index(b'\x01', start) + 1:end]
        if NAL_TYPE[codec](header) in VCL_TYPES[codec]:
            units.append(data[begin:end])
            begin = end
    return units


def decode(config: dict, stream: Path, nanocodec: Path | None) -> tuple[np.ndarray, str]:
    """Every frame of `stream`, coded as `config` says, as packed I420 rows, and the decoder used."""
    codec, width, height = config['codec'], config['width'], config['height']
    own = None
    if codec == 'av2':
        own = 'no other AV2 decoder reads raw output here'
    elif codec == 'vp9' and config.get('spatialLayers', 1) > 1:
        own = "ffmpeg scales VP9's spatial layers to the base layer's size"
    if own:
        if not nanocodec:
            raise SystemExit(f'{codec} needs --nanocodec to decode: {own}')
        raw = subprocess.run([str(nanocodec), 'decode', '--codec', codec, '--input', str(stream), '--output', '-'],
                             capture_output=True, check=True).stdout
        decoder = f'nanocodec (not independent: {own})'
    else:
        raw = subprocess.run([str(DATA / 'anchors/x86_64/bin/ffmpeg-decode'), '-v', 'error', '-i', str(stream),
                              '-f', 'rawvideo', '-pix_fmt', 'yuv420p', '-'], capture_output=True, check=True).stdout
        decoder = 'ffmpeg'
    return np.frombuffer(raw, np.uint8).reshape(-1, frame_bytes(width, height)), decoder


def plane_psnr(decoded: np.ndarray, source: np.ndarray, width: int, height: int) -> list[float]:
    luma, chroma = width * height, ((width + 1) // 2) * ((height + 1) // 2)
    result = []
    for start, end in ((0, luma), (luma, luma + chroma), (luma + chroma, luma + 2 * chroma)):
        mse = ((decoded[start:end].astype(np.int64) - source[start:end].astype(np.int64)) ** 2).mean()
        result.append(MAX_PSNR_DB if mse == 0 else min(MAX_PSNR_DB, 10 * np.log10(255 ** 2 / mse)))
    return result


def yuv(planes: list[float]) -> float:
    return sum(w * p for w, p in zip(PLANE_WEIGHTS, planes)) / sum(PLANE_WEIGHTS)


def page_sum(values: list[float]) -> float:
    """Left-to-right float sum, as the page's `reduce((s, v) => s + v, 0)` (Python 3.12's
    `sum` compensates, and can differ in the last place)."""
    total = 0.
    for value in values:
        total += value
    return total


def to_fixed(value: float, decimals: int) -> str:
    """JavaScript `Number.prototype.toFixed`, which the page shows numbers with: the exact
    binary value rounded, an exact tie to the larger neighbour (ECMA-262 §21.1.3.3).
    Python's format rounds a tie to even, so a window whose mean encode time is exactly
    68.25 ms (sums of the page's timings are often exact) showed 68.3 and was expected
    as 68.2."""
    with localcontext() as context:
        context.prec = 400
        scaled = (Decimal(value).scaleb(decimals) + Decimal('0.5')).to_integral_value(ROUND_FLOOR)
        return f'{scaled.scaleb(-decimals):.{decimals}f}'


def window_checks(view: dict) -> list[Check]:
    """The panel's bitrate, PSNR-YUV and times from the report's window, as the page computes them."""
    frames, fps, shown = view['window']['frames'], view['window']['fps'], view['shown']['metrics']
    if not frames:
        return []
    seconds = (frames[-1]['timestamp'] - frames[0]['timestamp'] + 1000 / fps) / 1000
    mean = lambda key: (lambda values: page_sum(values) / len(values) if values else None)([f[key] for f in frames if f[key] is not None])
    values = {'bitrate': sum(f['bytes'] for f in frames) * 8 / seconds / 1000, 'psnr': mean('psnr'),
              'encode': mean('encodeMs'), 'decode': mean('decodeMs')}
    checks = []
    for key, value in values.items():
        text = shown.get(key)
        if value is None:
            checks.append(Check(view['letter'], f'shown {key}', text, 'n/a', text in ('n/a', '—')))
            continue
        expected = to_fixed(value, SHOWN_DECIMALS[key])
        checks.append(Check(view['letter'], f'shown {key}', text, expected, text == expected, view['window']['bitrateFormula'] if key == 'bitrate' else ''))
    return checks


def original_shown_checks(view: dict) -> list[Check]:
    """An Original view codes nothing: every metric it shows is n/a."""
    return [Check(view['letter'], f'shown {key}', text, 'n/a', text == 'n/a') for key, text in view['shown']['metrics'].items()]


def unit_checks(letter: str, frames: list[dict], units: list[bytes], label: str) -> list[Check]:
    """Each reported coded frame (repeats code nothing) against the last of `units`, in order."""
    coded = [f for f in frames if not f['repeat']]
    if len(units) < len(coded):
        return [Check(letter, f'{label} access units', len(coded), len(units), False, 'fewer units than reported frames')]
    checks = []
    for frame, unit in zip(coded, units[len(units) - len(coded):]):
        digest = hashlib.sha256(unit).hexdigest()
        checks.append(Check(letter, f'tick {frame["tick"]} {label} unit', f'{frame["bytes"]} B {frame["sha256"][:12]}',
                            f'{len(unit)} B {digest[:12]}', digest == frame['sha256'] and len(unit) == frame['bytes']))
    return checks


def sent_unit_checks(letter: str, frames: list[dict], units: list[bytes], label: str, first: int = 0) -> list[Check]:
    """With a frame of delay: each reported coded frame against its place in `units`, the stream from packet `first` on."""
    checks = []
    for frame in frames:
        if frame['repeat'] or frame['order'] < first:
            continue
        place = frame['order'] - first
        unit = units[place] if place < len(units) else b''
        digest = hashlib.sha256(unit).hexdigest()
        checks.append(Check(letter, f'tick {frame["tick"]} {label} unit', f'{frame["unitBytes"]} B {frame["sha256"][:12]}',
                            f'{len(unit)} B {digest[:12]}', digest == frame['sha256'] and len(unit) == frame['unitBytes']))
    return checks


def shown_psnr_checks(letter: str, frames: list[dict], pictures: np.ndarray, source_of, width: int, height: int, decoder: str,
                      first: int = 0) -> list[Check]:
    """With a frame of delay: each reported frame's PSNR against the picture it showed, `pictures` being those shown from the `first` on."""
    checks, place = [], None
    for frame in frames:
        place = place if frame['repeat'] else frame['picture'] - first
        source = source_of(frame['tick'])
        if source is not None and place is not None and 0 <= place < len(pictures):
            checks += frame_checks(letter, frame, pictures[place], source, width, height, decoder)
    return checks


def psnr_checks(letter: str, frames: list[dict], pictures: list[np.ndarray], source_of, width: int, height: int, decoder: str) -> list[Check]:
    """Each reported frame's PSNR against the decoded picture it showed (`pictures`, the last ones, coded frames only)."""
    coded = [f for f in frames if not f['repeat']]
    pictures = pictures[len(pictures) - len(coded):]
    checks, shown = [], None
    index = -1
    for frame in frames:
        if not frame['repeat']:
            index += 1
            shown = pictures[index]
        source = source_of(frame['tick'])
        if shown is not None and source is not None:
            checks += frame_checks(letter, frame, shown, source, width, height, decoder)
    return checks


def frame_checks(letter: str, frame: dict, decoded: np.ndarray, source: np.ndarray, width: int, height: int, decoder: str) -> list[Check]:
    """A reported frame's PSNR-YUV, per-plane PSNR and MS-SSIM (where the page scored them) against `decoded` and `source`."""
    checks = []
    tick = frame['tick']
    if frame['psnr'] is not None:
        planes = plane_psnr(decoded, source, width, height)
        checks.append(Check(letter, f'tick {tick} PSNR-YUV', round(frame['psnr'], 4), round(yuv(planes), 4),
                            abs(frame['psnr'] - yuv(planes)) <= PSNR_TOLERANCE_DB, decoder))
        for name, page, offline in zip(PLANES, frame.get('planes') or [], planes):
            checks.append(Check(letter, f'tick {tick} PSNR-{name}', round(page, 4), round(offline, 4), abs(page - offline) <= PSNR_TOLERANCE_DB))
    if frame.get('msSsim') is not None:
        luma = width * height
        offline = evaluation_ms_ssim(source[:luma].reshape(height, width), decoded[:luma].reshape(height, width))
        checks.append(Check(letter, f'tick {tick} MS-SSIM', round(frame['msSsim'], 6), round(offline, 6),
                            abs(frame['msSsim'] - offline) <= MS_SSIM_TOLERANCE, 'eval/nceval/msssim.py'))
    return checks


def evaluation_ms_ssim(reference: np.ndarray, distorted: np.ndarray) -> float:
    """The evaluation's MS-SSIM (eval/nceval/msssim.py, libvmaf's float_ms_ssim), loaded on first use (it needs OpenCV)."""
    sys.path.insert(0, str(REPO / 'eval'))
    from nceval.msssim import ms_ssim
    return ms_ssim(reference, distorted)


def cli_command(nanocodec: Path, config: dict, frames: int, colour: str | None, rate_changes: list[str], keyframes: list[int],
                source: Path, out: Path) -> list[str]:
    """The native encode of the page's configuration (web/options.js cliCommand, plus colour, rate changes and requested key frames)."""
    args = [str(nanocodec), 'encode', '--codec', config['codec'], '--input', str(source), '--width', str(config['width']),
            '--height', str(config['height']), '--fps', str(config['fps']), '--frames', str(frames),
            '--intra-period', str(config['keyInterval']), '--qp', str(config['qp']), '--output', str(out)]
    if config['rateMode'] == 'cbr':
        args += ['--bitrate', str(config['targetKbps']), '--peak-bitrate', str(config['peakKbps']), '--buffer-ms', str(config['bufferMs'])]
    if config['preset'] != DEFAULT_PRESET:
        args += ['--preset', config['preset']]
    if config.get('spatialLayers', 1) > 1:
        args += ['--scalability', f'L{config["spatialLayers"]}T1']
    for line in (config.get('overrides') or '').split('\n'):
        setting = line.split('#')[0].strip()
        if setting:
            args += ['--param', '='.join(part.strip() for part in setting.split('='))]
    if config.get('filmGrain'):
        args.append('--film-grain')
    if config.get('stillCamera'):
        args.append('--still-camera')
    if config.get('psyRd'):
        args += ['--psy-rd', str(config['psyRd'])]
    if colour and config['codec'] != 'av2':
        family, _, full = colour.partition('-')
        args += ['--colour', family, '--range', 'full' if full else 'limited']
    for change in rate_changes:
        args += ['--rate-change', change]
    for frame in keyframes:
        args += ['--keyframe', str(frame)]
    return args


class Replay:
    def __init__(self, report: dict, scratch: Path, nanocodec: Path | None):
        self.report, self.scratch, self.nanocodec = report, scratch, nanocodec
        self.source = report['source']
        self.sources: dict[tuple[int, int, int], np.ndarray] = {}
        self.make = generator() if self.source['reproducible'] else None

    def source_frames(self, config: dict) -> np.ndarray | None:
        """A view's source frames (one per coded tick of a loop): the clip rendition the page
        says the view coded (`config['rendition']`), placed at the view's size."""
        if not self.make:
            return None
        width, height, fps, file = config['width'], config['height'], config['fps'], config['rendition']
        key = (width, height, fps, file)
        if key not in self.sources:
            path = self.scratch / f'source-{width}x{height}-{fps}.yuv'
            entry = self.make.Entry(self.source['clip'], '', width, height, fps, 0)
            self.make.write_source(entry, path, WEB / 'clips' / file)
            self.sources[key] = np.fromfile(path, np.uint8).reshape(-1, frame_bytes(width, height))
            path.unlink()
        return self.sources[key]

    def source_of(self, config: dict):
        frames = self.source_frames(config)
        loop, step = self.source.get('loopLength'), SOURCE_FPS // config['fps']
        if frames is None or not loop:
            return lambda tick: None
        return lambda tick: frames[(tick % loop) // step]

    def renditions(self) -> list[Check]:
        """Each clip file the views coded: the repository's file has the hash the page measured."""
        checks = []
        for rendition in self.source.get('renditions') or []:
            digest = hashlib.sha256((WEB / 'clips' / rendition['file']).read_bytes()).hexdigest()
            checks.append(Check('-', f'{rendition["file"]} SHA-256', rendition['sha256'][:16], digest[:16], digest == rendition['sha256']))
        return checks

    def view(self, view: dict) -> list[Check]:
        config, letter, frames = view['config'], view['letter'], view['frames']
        checks = original_shown_checks(view) if config['source'] == 'original' else window_checks(view)
        if self.make:
            # A view codes its own size's rendition, as the pre-encoded streams were made (clips.js clipUrl).
            own = self.make.clip_file(self.source['clip'], config['height']).name
            checks.append(Check(letter, 'source rendition', config['rendition'], own, config['rendition'] == own,
                                '' if config['rendition'] == own else 'the view coded another rendition than one of its size'))
        if config['source'] == 'original':
            checks += self.original(view)
        elif config['source'] == 'reference':
            checks += self.reference(view)
        elif self.make and self.source['path'].startswith('exact'):
            checks += self.live(view)
        else:
            checks.append(Check(letter, 'native re-encode', '—', '—', True, self.source.get('reason') or 'the clip was sampled while it played'))
        if view.get('stream', {}).get('complete'):
            checks += self.embedded(view)
        if not frames:
            checks.append(Check(letter, 'frames', 0, '—', False, 'no coded frames in the report'))
        return checks

    def original(self, view: dict) -> list[Check]:
        """Each picture an Original view showed (hashed in the report) is the source frame of its tick."""
        letter, config = view['letter'], view['config']
        source_of = self.source_of(config)
        checks = []
        for frame in view['frames']:
            source = source_of(frame['tick'])
            if source is None:
                checks.append(Check(letter, f'tick {frame["tick"]} source picture', frame['sha256'][:12], '—', True,
                                    self.source.get('reason') or 'the source cannot be regenerated'))
                continue
            digest = hashlib.sha256(source.tobytes()).hexdigest()
            checks.append(Check(letter, f'tick {frame["tick"]} source picture', f'{frame["bytes"]} B {frame["sha256"][:12]}',
                                f'{source.nbytes} B {digest[:12]}', digest == frame['sha256'] and source.nbytes == frame['bytes']))
        return checks

    def reference(self, view: dict) -> list[Check]:
        letter, config = view['letter'], view['config']
        path = WEB / 'streams-ref' / view['streamFile']
        data = path.read_bytes()
        digest = hashlib.sha256(data).hexdigest()
        checks = [Check(letter, 'stream file SHA-256', view['streamSha256'][:16], digest[:16], digest == view['streamSha256'])]
        packets = ivf_packets(data)
        step, loop = SOURCE_FPS // config['fps'], self.source.get('loopLength')
        for frame in view['frames']:
            packet = packets[(frame['tick'] % loop) // step]
            unit = hashlib.sha256(packet).hexdigest()
            checks.append(Check(letter, f'tick {frame["tick"]} stream unit', frame['sha256'][:12], unit[:12], unit == frame['sha256']))
        pictures, decoder = decode(config, path, self.nanocodec)
        source_of = self.source_of(config)
        for frame in view['frames']:
            source = source_of(frame['tick'])
            if source is not None:
                checks += frame_checks(letter, frame, pictures[(frame['tick'] % loop) // step], source, config['width'], config['height'], decoder)
        return checks

    def live(self, view: dict) -> list[Check]:
        """Re-encode the session from its first tick natively and compare units and PSNR."""
        letter, config, frames = view['letter'], view['config'], view['frames']
        step = SOURCE_FPS // config['fps']
        if not self.nanocodec:
            return [Check(letter, 'native re-encode', '—', '—', False, 'no native nanocodec (--nanocodec or NC_NANOCODEC_BIN)')]
        count = frames[-1]['tick'] // step + 1
        if count > MAX_REPLAY_FRAMES:
            return [Check(letter, 'native re-encode', '—', '—', True, f'{count} frames since the start: too long to replay')]
        delayed = config.get('oneFrameDelay', False)
        # The page's encoder had seen one frame more than it showed.
        count += delayed
        source = self.source_frames(config)
        loop_frames = self.source['loopLength'] // step
        input_path = self.scratch / f'{letter}-input.yuv'
        with input_path.open('wb') as out:
            for index in range(count):
                out.write(source[index % loop_frames].tobytes())
        # Rate changes at the first frame the encode worker coded with them (`rateChanges`).
        changes = view.get('rateChanges', [])
        if any(change['rateMode'] != 'cbr' for change in changes):
            return [Check(letter, 'native re-encode', '—', '—', True, 'not replayed: a live switch to a fixed quantizer has no CLI equivalent')]
        rate_changes = [f'{c["tick"] // step}:{c["targetKbps"]}:{c["peakKbps"]}:{c["bufferMs"]}' for c in changes]
        # Key frames the page requested ("Request keyframes", back to a full SVC layer), by the frame that coded them.
        keyframes = [tick // step for tick in view.get('requestedKeys', [])]
        colour = next((f['colour'] for f in frames if f.get('colour')), None)
        out_path = self.scratch / f'{letter}.stream'
        # The encode starts at the run's first rate settings; `config` holds the latest.
        start = {**config, **view.get('initialRate', {})}
        command = cli_command(self.nanocodec, start, count, colour, rate_changes, keyframes, input_path, out_path)
        subprocess.run(command, capture_output=True, check=True)
        input_path.unlink()
        data = out_path.read_bytes()
        if config['codec'] in IVF_CODECS:
            units = ivf_packets(data)
        else:
            units = annexb_units(config['codec'], data) if delayed else self.split_tail(data, frames)
        checks = (sent_unit_checks if delayed else unit_checks)(letter, frames, units, 'native')
        pictures, decoder = decode(config, out_path, self.nanocodec)
        out_path.unlink()
        if delayed:
            return checks + shown_psnr_checks(letter, frames, pictures, self.source_of(config), config['width'], config['height'], decoder)
        checks += psnr_checks(letter, frames, list(pictures), self.source_of(config), config['width'], config['height'], decoder)
        return checks

    @staticmethod
    def split_tail(data: bytes, frames: list[dict]) -> list[bytes]:
        """An Annex-B stream's last access units, cut at the reported sizes (the window ends the session)."""
        sizes = [f['bytes'] for f in frames if not f['repeat']]
        at, units = len(data) - sum(sizes), []
        for size in sizes:
            units.append(data[at:at + size])
            at += size
        return units

    def embedded(self, view: dict) -> list[Check]:
        """The access units embedded in the report: hashes against the frames, then decoded and scored."""
        letter, config, stream = view['letter'], view['config'], view['stream']
        units = [base64.b64decode(u['data']) for u in stream['units']]
        frames = [f for f in view['frames'] if f['tick'] >= stream['firstTick']]
        delayed = config.get('oneFrameDelay', False)
        # The stream starts at a key frame, the first of these.
        key = frames[0]
        checks = (sent_unit_checks(letter, [f for f in frames if not f['repeat'] and f['order'] < key['order'] + len(units)], units,
                                   'embedded', key['order']) if delayed else unit_checks(letter, frames, units, 'embedded'))
        path = self.scratch / f'{letter}-embedded'
        path.write_bytes(ivf_file(config['codec'], config['width'], config['height'], units) if config['codec'] in IVF_CODECS else b''.join(units))
        pictures, decoder = decode(config, path, self.nanocodec)
        path.unlink()
        if delayed:
            return checks + shown_psnr_checks(letter, frames, pictures, self.source_of(config), config['width'], config['height'], decoder, key['picture'])
        return checks + psnr_checks(letter, frames, list(pictures), self.source_of(config), config['width'], config['height'], decoder)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.split('\n\n')[0])
    parser.add_argument('report', type=Path)
    parser.add_argument('--nanocodec', type=Path, default=os.environ.get('NC_NANOCODEC_BIN'))
    args = parser.parse_args()
    report = parse_report(args.report)
    print(f'Report from demo commit {report["build"]["commit"]}{" (local changes)" if report["build"]["dirty"] else ""}; '
          f'source {report["source"]["kind"]} {report["source"].get("clip") or ""}')
    with tempfile.TemporaryDirectory(prefix='nanocodec-replay-', dir=DATA / 'work' if (DATA / 'work').is_dir()
                                     else tempfile.gettempdir()) as scratch:
        replay = Replay(report, Path(scratch), args.nanocodec)
        checks = replay.renditions() + [check for view in report['views'] for check in replay.view(view)]
    for check in checks:
        print(f'{"ok " if check.ok else "BAD"} {check.view} {check.item:<28} page {check.page!s:<22} independent {check.independent!s:<22} {check.note}')
    bad = [c for c in checks if not c.ok]
    print(json.dumps({'status': 'fail' if bad else 'pass', 'checks': len(checks), 'mismatches': len(bad)}))
    return 1 if bad else 0


if __name__ == '__main__':
    sys.exit(main())

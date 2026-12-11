"""Spatial scalability (SVC): the results site's SVC page, two- and three-layer streams against
the benchmark's zero line.

Spatial SVC is its own optimisation target (docs/STATUS.md): one AV1 or VP9
stream carries a half-resolution base layer (operating point 1, e.g. 360p30)
and the full resolution (operating point 0, 720p30); a three-layer stream
also a quarter-resolution one under them (operating point 2, 180p30). Every point is coded on
the development set's natural VAL clips (nceval.clips.natural_val) at the benchmark's CBR
ladder (nceval.rate_ladder, scaled per clip and capped at half the source rate), 150 frames,
one key frame, a 1 s buffer, with:

  - rate: the TOTAL stream rate, every layer (IVF framing excluded);
  - quality: PSNR-YUV, VMAF v1 and MS-SSIM of operating point 0 against the source; its BD
    against the benchmark's zero lines (x264 medium --tune psnr, --tune ssim for MS-SSIM) at
    the same total rate, computed by the benchmark's own report functions (`headline`,
    `METHOD`);
  - lower operating points: the 360p (and a three-layer stream's 180p) view against the
    source downscaled to its size (ffmpeg Lanczos), at its own rate, as BD-J against the same
    codec coding that view alone (the simulcast streams); the 720p receiver's view against the
    codec's single-layer 720p (`lower_views`);
  - speed: tools/dev/svc_timing.py's summaries of the timing plan (`plan`).

Points (`POINTS`):

  - ours: the `l2-medium` presets (presets/<codec>/l2-medium.toml, AV1 and VP9)
    in L2T1 and in L2T3, and their speed points `l2-fast` in L2T1; the
    three-layer `l3-medium` in L3T1 and L3T3 and its `l3-fast` in L3T1;
  - libaom `svc_encoder_rtc` (the real-time SVC example WebRTC's AV1 SVC is
    modelled on; tools/anchors `aomsvc`) in L2T1, L2T3, L3T1 and L3T3 at two
    speeds, CBR
    with its 1 s buffer, no lookahead, cyclic-refresh AQ as WebRTC sets it, no
    frame drops (every frame is scored), its encode-time test decode off;
  - libvpx `vp9_spatial_svc_encoder` (tools/anchors `vpxsvc`) in L2T1 at two
    real-time speeds, CBR, no lookahead, cyclic-refresh AQ (WebRTC's VP9
    setting), no frame drops, inter-layer prediction on;
  - simulcast: our AV1 or VP9 Default at 720p and at 360p as two independent
    streams, the rate summed (operating point 0 is the 720p stream, the base
    the 360p); and AV1 at 720p, 360p and 180p as three;
  - and the reference lines (`LINE_POINTS`): the zero lines in the benchmark record's CBR
    command (nceval.fairness), also past both ends of the ladder as the benchmark codes its
    anchors, and single-layer AV1 and VP9 Default at 720p.

Every two-layer stream splits its total target the same way: BASE_RATE_SHARE
to the base layer (our `spatial.base_rate_share` default, which our encoder
then adapts per frame), the rest to the full-resolution layer; every
three-layer stream THREE_LAYER_RATE_SHARES to the 180p and 360p layers (our
`spatial.s0_rate_share` / `spatial.s1_rate_share` defaults).

Scoring (owner, 2026-12-09: one scoring path): every operating point of every stream is
decoded by a standard decoder and scored by the benchmark's scorer, `tools/bench/score.py`
(`picture_metrics`, through nceval.svcbase.decode_scored). Our streams' operating points
(AV1: dav1d; VP9: vpxdec, on `nanocodec extract`'s stream below the top) must equal the
encoder's own reconstruction of that layer (`--layer-md5`): a conformance check, never the
pictures scored. The references' streams are decoded at each operating point (AV1: dav1d
scored, aomdec hash-compared; VP9: vpxdec scored; libvpx codes every layer shown, so its
base-only stream is each superframe's first frame); the lines' streams by ours (H.264, the
scorer's choice), dav1d and vpxdec. Never ffmpeg (owner, 2026-12-10; conformance is the
landing check's, D18). Decoded pictures live in a scratch directory only while
one is scored; results are cached per point by identity.

    python3 -m nceval.svc_chart measure --binary BIN [--points a,b] [--part I/N]
    python3 -m nceval.svc_chart plan --binary BIN [--points a,b] --out DIR
    python3 -m nceval.svc_chart encode-plan --binary BIN --points a,b --out PLAN
    python3 -m nceval.svc_chart measure|site ... --prebuilt STREAMS
    python3 -m nceval.svc_chart site --binary BIN [--points a,b] \
        --timing c8i=SUMMARY --timing c8g=SUMMARY [--out DIR]

Our points run the benchmark's CBR conditions (nceval.fairness.own_conditions: strict buffer,
peak at the target), so the results site's SVC page matches the benchmark's rate rules. `plan`
writes the timing plan (the zero line's benchmark CBR command, our single-layer Default, every
non-simulcast point, at the 600 kbps rung) that tools/dev/svc_timing.py times on a rented spot
box per architecture; `site` writes the results site's record (SITE_FILE, rendered by
web/results/svc.html).

Encodes rented, scoring here (VP9 points of ours): `encode-plan` lists the encodes not yet
cached as shell commands, tools/dev/aws_svc_encodes.py runs them on a spot box and brings
the streams back, and `measure` / `site` with `--prebuilt` score each from its stream
(vpxdec's pictures, proved equal to the encoder's reconstruction) on this PC's GPU, cached
under the same identity as an encode here.
"""

from __future__ import annotations

import argparse
import contextlib
import csv
import datetime
import hashlib
import json
import math
import shutil
import statistics
import subprocess
import sys
import tempfile
import threading
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field
from pathlib import Path

from .cachefile import entry_lock, read_json, write_atomic
from . import bdj, buildinfo, fairness
from .cbr_stats import replay_buffer
from .clips import Clip, main_clips, natural_val
from .codecs import Codec
from .config import Paths, find_anchor_tool, find_tool, load_paths
from .diskguard import check_disk
from .encoders.base import fps_fraction
from .encoders.nanocodec import PRESETS_DIR, param_text, preset_cli_args, preset_path, preset_values
from .fairness import BUFFER_MS, conditions_tag, own_mode
from .fingerprint import measurement_fingerprint
from .framepipe import ProcessFailed
from .framestats import coded_at_times, probe_frames, with_held_frames
from .metrics import REAL_METRICS_REVISION
from .point import encode_streamed, run_encoder
from .rate_ladder import LADDER_720P30_KBPS as LADDER_KBPS, clip_targets
from .scorer import bench_module, shared_scorer
from .slots import cpu_slots
from .svcbase import (BASE_RATE_SHARE, IVF_FILE_HEADER_BYTES, THREE_LAYER_RATE_SHARES,
                      Md5Sink, ScaledFrames, base_decode_command, decode_scored,
                      ivf_frames,
                      ksvc_receiver_bits, layer_size, operating_point, operating_point_bits,
                      own_base_layer, per_input, split_rate, split_rate3,
                      h264_scoring_decoder, stream_decode_command, stream_layer_bits,
                      vp9_extract_view, write_ivf)
from .yuv import YuvFormat

#: libaom three-temporal-layer split (L2T3, L3T3): cumulative share of a spatial
#: layer's rate by temporal layer 0, 1, 2. libaom's own allocation, as its tests
#: set it (test/svc_datarate_test.cc: 60/80/100 when switching to three layers;
#: 50/70/100 for one spatial layer). WebRTC's 40/60/100, used before
#: 2026-11-13, understated libaom: on crowd_mot20_06 (150 frames, speed 10,
#: 1400 kbps total) its L2T3 720p PSNR-Y was 28.9 dB at 40/60/100, 29.6 dB at
#: 50/70/100 and 30.0 dB at 60/80/100, against 30.9 dB for L2T1.
TEMPORAL_SHARES_L2T3 = (0.6, 0.8, 1.0)
#: svc_encoder_rtc layering modes by (spatial, temporal) layers
#: (examples/svc_encoder_rtc.cc set_layer_pattern: 5 L2T1, 7 L2T3, 6 L3T1, 9 L3T3, 10 L3T3_KEY).
AOM_LAYERING_MODES = {(2, 1): 5, (2, 3): 7, (3, 1): 6, (3, 3): 9}
AOM_KEY_LAYERING_MODES = {(3, 3): 10}
#: svc_encoder_rtc's quantizer ceiling: the full range, as aomenc's default (the
#: main chart's libaom points). The example's own 52 cannot reach the low rungs:
#: pan_jaad_0101 at 600 kbps L2T1 came out at 2.4x the target (1.0x with 63).
AOM_MAX_Q = 63
#: Our spatial SVC preset stems (presets/<codec>/<stem>.toml, AV1 and VP9 alike):
#: two layers (L2T1 at 720p + 360p) at the codec's Medium and Fast levers (Fast
#: adds SVC-only speed levers), and three (L3T1 at 720p + 360p + 180p).
L2_MEDIUM = "l2-medium"
L2_FAST = "l2-fast"
L3_MEDIUM = "l3-medium"
L3_FAST = "l3-fast"
#: vp9_spatial_svc_encoder: cyclic-refresh AQ (aq-mode 3, as WebRTC's VP9 sets
#: it) and the full quantizer range, as svc_encoder_rtc (AOM_MAX_Q); its minimum
#: is WebRTC's VP9 one.
VPX_AQ_MODE = 3
VPX_MIN_Q = 2
VPX_MAX_Q = 63
#: Spatial scale factors, lowest layer first (`vp9_spatial_svc_encoder -r`), and
#: 3-temporal-layer scheme (`VP9E_TEMPORAL_LAYERING_MODE_0212`, `-tlm 3`).
VPX_SCALE_FACTORS = "1/2,1/1"
VPX_SCALE_FACTORS_3 = "1/4,1/2,1/1"
VPX_TEMPORAL_LAYERING_MODE_T3 = 3
#: The reference encoders' point kinds (every other kind is ours).
REFERENCE_KINDS = ("aom", "vpx", "anchor")
#: Result layout revision: part of every SVC point's identity. 3 (2026-12-09): every operating
#: point scored from a decode by tools/bench/score.py, not from our encoder's reconstruction,
#: and the result keeps the pooled per-plane PSNR the benchmark's BD reads.
PROTOCOL = 3
WORK_SUBDIR = "svc-chart"
FRAMES = 150
#: One key frame in the chart's 150 frames.
INTRA_PERIOD = 300
DEFAULT_WORKERS = 4
#: The main chart's single-layer AV1 and VP9 Default (reference lines on this chart).
SINGLE_LAYER = "nanocodec-av1"
SINGLE_LAYERS = {Codec.AV1: SINGLE_LAYER, Codec.VP9: "nanocodec-vp9"}


@dataclass(frozen=True)
class SvcPoint:
    """One SVC chart point: `kind` ours / aom / vpx / simulcast, its temporal
    layers, the reference program's speed (aom, vpx), our preset and extra
    --param pairs, the codec, its spatial layers (2 or 3), and whether it uses
    K-SVC (`key_mode`: inter-layer prediction on key temporal units only)."""
    name: str
    label: str
    kind: str
    temporal_layers: int = 1
    speed: int = 0
    params: tuple[str, ...] = ()
    preset: str = L2_MEDIUM
    codec: Codec = Codec.AV1
    layers: int = 2
    key_mode: bool = False

    @property
    def ours(self) -> bool:
        return self.kind not in REFERENCE_KINDS

    @property
    def scalability(self) -> str:
        """The `--scalability` mode this point codes (L2T1, L3T3_KEY, ...)."""
        return f"L{self.layers}T{self.temporal_layers}" + ("_KEY" if self.key_mode else "")

    def layer_rates(self, kbps: int) -> tuple[int, ...]:
        """Each spatial layer's share of the total `kbps`, lowest first."""
        return split_rate3(kbps) if self.layers == 3 else split_rate(kbps)


POINTS = (
    SvcPoint(f"nanocodec-av1@{L2_MEDIUM}", "AV1 L2T1", "ours", 1),
    # A fixed L2T3 pattern, like libaom's: AV1 Default's adaptive layering
    # (`layers.adaptive`) codes moving mini-GOPs flat, which a receiver that
    # drops temporal layers cannot use.
    SvcPoint(f"nanocodec-av1@{L2_MEDIUM}+L2T3", "AV1 L2T3", "ours", 3,
             params=("--param", "layers.adaptive=0")),
    SvcPoint(f"nanocodec-av1@{L2_FAST}", "AV1 L2T1 Fast", "ours", 1,
             preset=L2_FAST),
    SvcPoint("simulcast-av1", "AV1 simulcast 720p+360p", "simulcast"),
    SvcPoint("libaom-svc-cpu8-L2T1", "libaom SVC L2T1 rt 8", "aom", 1, 8),
    SvcPoint("libaom-svc-cpu10-L2T1", "libaom SVC L2T1 rt 10", "aom", 1, 10),
    SvcPoint("libaom-svc-cpu8-L2T3", "libaom SVC L2T3 rt 8", "aom", 3, 8),
    SvcPoint("libaom-svc-cpu10-L2T3", "libaom SVC L2T3 rt 10", "aom", 3, 10),
    SvcPoint(f"nanocodec-vp9@{L2_MEDIUM}", "VP9 L2T1", "ours", 1,
             preset=L2_MEDIUM, codec=Codec.VP9),
    SvcPoint(f"nanocodec-vp9@{L2_MEDIUM}+L2T3", "VP9 L2T3", "ours", 3,
             params=("--param", "layers.adaptive=0"), preset=L2_MEDIUM, codec=Codec.VP9),
    SvcPoint(f"nanocodec-vp9@{L2_FAST}", "VP9 L2T1 Fast", "ours", 1,
             preset=L2_FAST, codec=Codec.VP9),
    SvcPoint("simulcast-vp9", "VP9 simulcast 720p+360p", "simulcast", codec=Codec.VP9),
    # libvpx's real-time speeds of the main chart (libvpx-vp9-cpu7 / cpu9).
    SvcPoint("libvpx-svc-cpu7-L2T1", "libvpx SVC L2T1 rt 7", "vpx", 1, 7, codec=Codec.VP9),
    SvcPoint("libvpx-svc-cpu9-L2T1", "libvpx SVC L2T1 rt 9", "vpx", 1, 9, codec=Codec.VP9),
    SvcPoint(f"nanocodec-av1@{L3_MEDIUM}", "AV1 L3T1", "ours", 1, preset=L3_MEDIUM,
             layers=3),
    SvcPoint(f"nanocodec-av1@{L3_MEDIUM}+L3T3", "AV1 L3T3", "ours", 3,
             params=("--param", "layers.adaptive=0"), preset=L3_MEDIUM, layers=3),
    SvcPoint(f"nanocodec-av1@{L3_FAST}", "AV1 L3T1 Fast", "ours", 1,
             preset=L3_FAST, layers=3),
    SvcPoint("simulcast3-av1", "AV1 simulcast 720p+360p+180p", "simulcast", layers=3),
    SvcPoint("libaom-svc-cpu8-L3T1", "libaom SVC L3T1 rt 8", "aom", 1, 8, layers=3),
    SvcPoint("libaom-svc-cpu10-L3T1", "libaom SVC L3T1 rt 10", "aom", 1, 10, layers=3),
    SvcPoint("libaom-svc-cpu8-L3T3", "libaom SVC L3T3 rt 8", "aom", 3, 8, layers=3),
    SvcPoint("libaom-svc-cpu10-L3T3", "libaom SVC L3T3 rt 10", "aom", 3, 10, layers=3),
    SvcPoint(f"nanocodec-av1@{L2_MEDIUM}+L2T1_KEY", "AV1 L2T1_KEY", "ours", 1,
             params=("--param", "spatial.inter_layer=2"), key_mode=True),
    SvcPoint(f"nanocodec-av1@{L2_MEDIUM}+L2T3_KEY", "AV1 L2T3_KEY", "ours", 3,
             params=("--param", "spatial.inter_layer=2", "--param", "layers.adaptive=0"),
             key_mode=True),
    SvcPoint(f"nanocodec-av1@{L2_FAST}+L2T1_KEY", "AV1 L2T1_KEY Fast", "ours", 1,
             params=("--param", "spatial.inter_layer=2"), preset=L2_FAST,
             key_mode=True),
    SvcPoint(f"nanocodec-av1@{L3_MEDIUM}+L3T1_KEY", "AV1 L3T1_KEY", "ours", 1,
             params=("--param", "spatial.inter_layer=2"), preset=L3_MEDIUM, layers=3,
             key_mode=True),
    SvcPoint(f"nanocodec-av1@{L3_MEDIUM}+L3T3_KEY", "AV1 L3T3_KEY", "ours", 3,
             params=("--param", "spatial.inter_layer=2", "--param", "layers.adaptive=0"),
             preset=L3_MEDIUM, layers=3, key_mode=True),
    SvcPoint(f"nanocodec-av1@{L3_FAST}+L3T1_KEY", "AV1 L3T1_KEY Fast", "ours", 1,
             params=("--param", "spatial.inter_layer=2"), preset=L3_FAST, layers=3,
             key_mode=True),
    SvcPoint("libaom-svc-cpu8-L3T3_KEY", "libaom SVC L3T3_KEY rt 8", "aom", 3, 8, layers=3,
             key_mode=True),
    SvcPoint("libaom-svc-cpu10-L3T3_KEY", "libaom SVC L3T3_KEY rt 10", "aom", 3, 10, layers=3,
             key_mode=True),
    SvcPoint(f"nanocodec-vp9@{L2_MEDIUM}+L2T1_KEY", "VP9 L2T1_KEY", "ours", 1,
             params=("--param", "spatial.inter_layer=2"), preset=L2_MEDIUM,
             codec=Codec.VP9, key_mode=True),
    SvcPoint(f"nanocodec-vp9@{L2_MEDIUM}+L2T3_KEY", "VP9 L2T3_KEY", "ours", 3,
             params=("--param", "spatial.inter_layer=2", "--param", "layers.adaptive=0"),
             preset=L2_MEDIUM, codec=Codec.VP9, key_mode=True),
    SvcPoint(f"nanocodec-vp9@{L2_FAST}+L2T1_KEY", "VP9 L2T1_KEY Fast", "ours", 1,
             params=("--param", "spatial.inter_layer=2"), preset=L2_FAST,
             codec=Codec.VP9, key_mode=True),
    SvcPoint(f"nanocodec-vp9@{L3_MEDIUM}", "VP9 L3T1", "ours", 1,
             preset=L3_MEDIUM, codec=Codec.VP9, layers=3),
    SvcPoint(f"nanocodec-vp9@{L3_MEDIUM}+L3T3", "VP9 L3T3", "ours", 3,
             params=("--param", "layers.adaptive=0"), preset=L3_MEDIUM,
             codec=Codec.VP9, layers=3),
    SvcPoint(f"nanocodec-vp9@{L3_FAST}", "VP9 L3T1 Fast", "ours", 1,
             preset=L3_FAST, codec=Codec.VP9, layers=3),
    SvcPoint(f"nanocodec-vp9@{L3_MEDIUM}+L3T1_KEY", "VP9 L3T1_KEY", "ours", 1,
             params=("--param", "spatial.inter_layer=2"), preset=L3_MEDIUM,
             codec=Codec.VP9, layers=3, key_mode=True),
    SvcPoint(f"nanocodec-vp9@{L3_MEDIUM}+L3T3_KEY", "VP9 L3T3_KEY", "ours", 3,
             params=("--param", "spatial.inter_layer=2", "--param", "layers.adaptive=0"),
             preset=L3_MEDIUM, codec=Codec.VP9, layers=3, key_mode=True),
    SvcPoint(f"nanocodec-vp9@{L3_FAST}+L3T1_KEY", "VP9 L3T1_KEY Fast", "ours", 1,
             params=("--param", "spatial.inter_layer=2"), preset=L3_FAST,
             codec=Codec.VP9, layers=3, key_mode=True),
    SvcPoint("simulcast3-vp9", "VP9 simulcast 720p+360p+180p", "simulcast", codec=Codec.VP9,
             layers=3),
    # libvpx L2T1_KEY rt 7 and L3T3_KEY rt 7/9 lack x264 overlap on pan_jaad_0101 /
    # crowd_mot20_06 / lowlight_bdd_00ce95b0 (like libvpx L2T3), which would drop the
    # shared chart from 8/8 clips to 5/5; reported in spatial-svc.md §14.5 instead.
    SvcPoint("libvpx-svc-cpu9-L2T1_KEY", "libvpx SVC L2T1_KEY rt 9", "vpx", 1, 9,
             codec=Codec.VP9, key_mode=True),
    SvcPoint("libvpx-svc-cpu7-L3T1", "libvpx SVC L3T1 rt 7", "vpx", 1, 7,
             codec=Codec.VP9, layers=3),
    SvcPoint("libvpx-svc-cpu9-L3T1", "libvpx SVC L3T1 rt 9", "vpx", 1, 9,
             codec=Codec.VP9, layers=3),
    SvcPoint("libvpx-svc-cpu7-L3T1_KEY", "libvpx SVC L3T1_KEY rt 7", "vpx", 1, 7,
             codec=Codec.VP9, layers=3, key_mode=True),
    SvcPoint("libvpx-svc-cpu9-L3T1_KEY", "libvpx SVC L3T1_KEY rt 9", "vpx", 1, 9,
             codec=Codec.VP9, layers=3, key_mode=True),
)
#: The benchmark's zero lines (tools/bench/report.py ZERO_FAMILY): x264 medium, tuned for
#: PSNR (the zero of BD-J, BD-PSNR-YUV and BD-VMAF) and for SSIM (of BD-MS-SSIM), in the
#: benchmark record's CBR command, each also coded past both ends of the ladder as the
#: benchmark codes its anchors (tools/bench/plan.py anchor_points).
ZERO_PSNR, ZERO_SSIM = "x264-medium~psnr", "x264-medium~ssim"
ZERO_LINES = (ZERO_PSNR, ZERO_SSIM)
#: The reference lines: the zero lines and our single-layer AV1 and VP9 Default at 720p.
LINE_POINTS = (
    SvcPoint(ZERO_PSNR, "x264 medium --tune psnr (720p; the zero line)", "anchor",
             codec=Codec.H264, layers=1),
    SvcPoint(ZERO_SSIM, "x264 medium --tune ssim (720p; the MS-SSIM zero line)", "anchor",
             codec=Codec.H264, layers=1),
    SvcPoint(SINGLE_LAYER, "AV1 Medium 720p (single layer)", "single", layers=1),
    SvcPoint(SINGLE_LAYERS[Codec.VP9], "VP9 Medium 720p (single layer)", "single",
             codec=Codec.VP9, layers=1),
)
#: The scorer's pooled figures a result keeps (PSNR-YUV is 6:1:1 of the planes).
POOLED_METRICS = ("psnr_y", "psnr_u", "psnr_v", "psnr_yuv", "vmaf_v1", "ms_ssim")
#: Each codec's decoder for the scored decode (part of a point's identity; H.264:
#: svcbase.h264_scoring_decoder).
SCORING_DECODERS = {Codec.AV1: "dav1d", Codec.VP9: "vpxdec"}


# --- AV1 streams: libaom's framing ---------------------------------------------------

def merge_temporal_units(path: Path) -> None:
    """Rewrite an IVF file whose layers are separate frames (svc_encoder_rtc writes
    one IVF frame per layer, with the temporal unit's pts) as one IVF frame per
    temporal unit, the framing our streams and the decoders' operating-point
    selection expect (AV1 section 7.5)."""
    data = path.read_bytes()
    units: list[tuple[int, bytes]] = []
    for pts, payload in ivf_frames(data):
        if units and units[-1][0] == pts:
            units[-1] = (pts, units[-1][1] + payload)
        else:
            units.append((pts, payload))
    write_ivf(path, data[:IVF_FILE_HEADER_BYTES], units)


def _vpx_temporal_bitrates(rate: int, shares: tuple[float, ...]) -> list[int]:
    """Cumulative temporal bitrates for one spatial layer (`vp9_spatial_svc_encoder`
    requires strictly increasing positive integer targets across temporal layers)."""
    out = [max(1, round(rate * s)) for s in shares]
    out[-1] = max(rate, len(shares))
    for i in range(len(out) - 2, -1, -1):
        out[i] = min(out[i], out[i + 1] - 1)
    for i in range(len(out)):
        out[i] = max(out[i], (out[i - 1] + 1) if i else 1)
    return out


# --- measurement ------------------------------------------------------------------------

@dataclass
class SvcBench:
    """Measures and caches SVC chart points (one clip, one total target each)."""
    paths: Paths
    binary: Path
    presets: Path
    frames: int = FRAMES
    intra: int = INTRA_PERIOD
    #: Points of ours measured on another build than `binary` (a preset whose
    #: levers landed later): point name -> binary (--binary-for).
    point_binaries: dict[str, Path] = field(default_factory=dict)
    #: Our streams encoded elsewhere (`encode-plan`, run on a rented box): a point
    #: whose stream is here is scored from it instead of encoded (--prebuilt).
    prebuilt: Path | None = None

    def __post_init__(self) -> None:
        self.work = self.paths.work / WORK_SUBDIR / f"f{self.frames}-ip{self.intra}"
        self.measurement = measurement_fingerprint()
        self._hashes: dict[Path, str] = {}
        self._lock = threading.Lock()

    def binary_of(self, name: str) -> Path:
        return self.point_binaries.get(name, self.binary)

    def tool_hash(self, tool: Path) -> str:
        with self._lock:
            if tool not in self._hashes:
                self._hashes[tool] = hashlib.sha256(tool.read_bytes()).hexdigest()
            return self._hashes[tool]

    def aom_tool(self) -> Path:
        return find_anchor_tool("svc_encoder_rtc", self.paths)

    def vpx_tool(self) -> Path:
        return find_anchor_tool("vp9_spatial_svc_encoder", self.paths)

    def encoder_tool(self, point: SvcPoint) -> Path:
        """The program that codes `point`."""
        return {"aom": self.aom_tool, "vpx": self.vpx_tool,
                "anchor": lambda: find_anchor_tool("x264", self.paths)}.get(
            point.kind, lambda: self.binary_of(point.name))()

    def own_params(self, preset: str | None, codec: Codec = Codec.AV1) -> tuple[str, ...]:
        """A preset's values as --param pairs (no preset: medium, the engine defaults)."""
        values = preset_values(self.presets, codec, preset or "")
        return tuple(x for k, v in sorted(values.items())
                     for x in ("--param", f"{k}={param_text(v)}"))

    def identity(self, point: SvcPoint, clip: Clip, kbps: int) -> str:
        decoder = (h264_scoring_decoder(self.paths) if point.codec is Codec.H264
                   else find_anchor_tool(SCORING_DECODERS[point.codec], self.paths))
        own = (self.own_params(point.preset if point.kind == "ours" else None, point.codec)
               if point.codec in SINGLE_LAYERS else ())
        parts = [PROTOCOL, self.tool_hash(self.encoder_tool(point)),
                 self.tool_hash(decoder),
                 self.tool_hash(shared_scorer_path()),
                 point.kind, point.temporal_layers, point.speed, point.params, own,
                 clip.name, clip.yuv.stat().st_size, self.frames, self.intra, kbps, BUFFER_MS,
                 BASE_RATE_SHARE, self.measurement, REAL_METRICS_REVISION]
        if point.layers == 3:  # two-layer identities (and their caches) stay as they were
            parts += [point.layers, THREE_LAYER_RATE_SHARES]
        if point.kind == "aom" and point.temporal_layers == 3:
            parts += [list(TEMPORAL_SHARES_L2T3)]
        if point.key_mode:  # full-SVC identities (and their caches) stay as they were
            parts.append("key")
        if point.ours:  # our condition flags (the benchmark's, fairness.own_conditions)
            parts.append(conditions_tag())
        if point.kind == "anchor":  # the record's command for it
            parts.append(fairness.families()[point.name])
        return hashlib.sha256(json.dumps(parts).encode()).hexdigest()[:16]

    def result_path(self, point: SvcPoint, clip: Clip, kbps: int) -> Path:
        directory = self.work / clip.name / point.name
        directory.mkdir(parents=True, exist_ok=True)
        return directory / f"cbr{kbps}-{self.identity(point, clip, kbps)}.json"

    def cached(self, point: SvcPoint, clip: Clip, kbps: int) -> bool:
        return read_json(self.result_path(point, clip, kbps)) is not None

    def measure(self, point: SvcPoint, clip: Clip, kbps: int) -> dict:
        path = self.result_path(point, clip, kbps)
        cached = read_json(path)
        if cached is not None:
            return cached
        with entry_lock(path):
            cached = read_json(path)
            if cached is not None:
                return cached
            check_disk(self.paths.work)
            measure = {"ours": self._ours, "aom": self._aom, "vpx": self._vpx,
                       "simulcast": self._simulcast, "anchor": self._line,
                       "single": self._line}
            with tempfile.TemporaryDirectory(prefix="nc-svc-", dir=path.parent) as scratch:
                result = measure[point.kind](point, clip, kbps, Path(scratch))
            write_atomic(path, json.dumps(result, indent=1))
            return result

    # -- the three kinds

    def own_command(self, clip: Clip, kbps: int, out: Path, preset: str | None, layers: int,
                    source: Path, size: tuple[int, int], extra: list[str],
                    binary: Path | None = None, codec: Codec = Codec.AV1) -> list[str]:
        num, den = fps_fraction(clip.fps)
        # One layer keeps the preset's own structure, as the benchmark codes it.
        structure = ["--temporal-layers", str(layers)] if layers > 1 else []
        return [str(binary or self.binary), "encode", "--codec", codec.value,
                "--input", str(source),
                "--width", str(size[0]), "--height", str(size[1]), "--fps", f"{num}/{den}",
                "--frames", str(self.frames), "--intra-period", str(self.intra),
                *structure, "--output", str(out),
                *own_mode(kbps, None, fairness.conditions()),
                *self.own_params(preset, codec), *extra]

    def prebuilt_name(self, point: SvcPoint, clip: Clip, kbps: int) -> str:
        """The file stem of a point's stream encoded elsewhere (`encode-plan`)."""
        return f"{clip.name}--cbr{kbps}--{self.identity(point, clip, kbps)}"

    def own_encode(self, point: SvcPoint, clip: Clip, kbps: int, files: tuple[Path, Path, Path],
                   extra: list[str], source: Path | None = None,
                   binary: Path | None = None) -> list[str]:
        """Our encode of `point` writing `files` (stream, `--layer-md5`, `--timestamps-out`)."""
        stream, md5, times = files
        return self.own_command(
            clip, kbps, stream, point.preset, point.temporal_layers, source or clip.yuv,
            (clip.width, clip.height),
            [*point.params, *extra, "--layer-md5", str(md5), "--timestamps-out", str(times)],
            binary or self.binary_of(point.name), point.codec)

    def _ours(self, point: SvcPoint, clip: Clip, kbps: int, scratch: Path) -> dict:
        stream, md5, times = scratch / "s.ivf", scratch / "layers.csv", scratch / "times.txt"
        built = (self.prebuilt / self.prebuilt_name(point, clip, kbps)
                 if self.prebuilt is not None else None)
        if built is not None and built.with_suffix(".ivf").is_file():
            for target, suffix in ((stream, ".ivf"), (md5, ".layers.csv"), (times, ".times.txt")):
                shutil.copyfile(built.with_suffix(suffix), target)
        else:
            with cpu_slots(1):
                run_encoder(self.own_encode(point, clip, kbps, (stream, md5, times), []), (),
                            None)
        coded = coded_at_times(times, clip.fps, self.frames)
        measurement = self.top_layer(point, clip, stream, md5, coded, scratch)
        binary = self.binary_of(point.name)
        # The 360p operating point (op 1): the base of two layers, S1 of three.
        base = own_base_layer(stream, point.codec, binary, md5, clip, self.frames, coded,
                              scratch, self.paths, spatial_id=point.layers - 2,
                              key_mode=point.key_mode)
        lowest = own_base_layer(stream, point.codec, binary, md5, clip, self.frames, coded,
                                scratch, self.paths, steps=2,
                                key_mode=point.key_mode) if point.layers == 3 else None
        return self.result(point, clip, kbps, stream, measurement, base, coded, lowest)

    def top_layer(self, point: SvcPoint, clip: Clip, stream: Path, md5: Path,
                  coded: list[bool], scratch: Path):
        """Operating point 0 of our stream, decoded by the standard decoder (AV1: dav1d at
        the top layer's operating point; VP9: vpxdec, which shows each unit's top frame) and
        scored by the shared scorer; its pictures must equal the encoder's reconstruction of
        each unit's top layer (`md5`)."""
        top: dict[int, str] = {}
        with md5.open(newline="") as handle:
            for row in csv.DictReader(handle):
                top[int(row["tu"])] = row["md5"].strip().lower()
        measured, md5s = decode_scored(
            base_decode_command(stream, point.codec, self.paths, spatial_id=point.layers - 1),
            clip.yuv, YuvFormat(clip.width, clip.height), self.frames, clip.fps, coded,
            self.paths, scratch)
        if md5s != [top[tu] for tu in sorted(top)]:
            raise RuntimeError(f"{stream}: the decoder's pictures differ from the encoder's")
        return measured

    def _aom(self, point: SvcPoint, clip: Clip, kbps: int, scratch: Path) -> dict:
        stream = scratch / "s.ivf"
        with cpu_slots(1):
            returncode, stderr = run_fed(self.aom_command(point, clip, kbps, stream), clip,
                                         self.frames)
        if returncode:
            raise RuntimeError(f"{point.name} {clip.name} {kbps}: {stderr[-300:]}")
        merge_temporal_units(stream)
        top = point.layers - 1
        full, base, *lowest = (self.aom_decode_scored(stream, clip, sid, top, scratch)
                               for sid in range(top, -1, -1))
        return self.result(point, clip, kbps, stream, full, base,
                           lowest=lowest[0] if lowest else None)

    def _vpx(self, point: SvcPoint, clip: Clip, kbps: int, scratch: Path) -> dict:
        stream = scratch / "s.ivf"
        with cpu_slots(1):
            returncode, stderr = run_fed(self.vpx_command(point, clip, kbps, stream), clip,
                                         self.frames)
        if returncode:
            raise RuntimeError(f"{point.name} {clip.name} {kbps}: {stderr[-300:]}")
        top = point.layers - 1
        views = []
        for sid in range(top, -1, -1):
            if sid == top and not point.key_mode:
                view_stream = stream
            else:
                view_stream = scratch / f"view_s{sid}.ivf"
                vp9_extract_view(stream, view_stream, spatial_id=sid, key_mode=point.key_mode)
            views.append(self.vpx_decode_scored(view_stream, clip, spatial_id=sid, top=top,
                                                scratch=scratch))
        full, base, *lowest = views
        return self.result(point, clip, kbps, stream, full, base,
                           lowest=lowest[0] if lowest else None)

    def _simulcast(self, point: SvcPoint, clip: Clip, kbps: int, scratch: Path) -> dict:
        """Independent single-layer streams, one per layer size (lowest first), at the
        layers' shares of `kbps`; operating point 0 is the full-size stream."""
        binary, codec = self.binary_of(point.name), point.codec
        measured, bits = [], []
        for steps, layer_kbps in zip(range(point.layers - 1, -1, -1), point.layer_rates(kbps)):
            stream, times = scratch / f"layer{steps}.ivf", scratch / f"layer{steps}.times"
            size = layer_size(clip, steps)
            with contextlib.ExitStack() as stack:
                if steps:
                    scaled = stack.enter_context(
                        ScaledFrames(clip, self.frames, scratch, self.paths, size=size))
                    reference, source = scaled, scaled.reader
                else:
                    reference, source = clip.yuv, lambda: clip.yuv
                with cpu_slots(1):
                    run_encoder(self.own_command(
                        clip, layer_kbps, stream, None, 1, source(), size,
                        ["--timestamps-out", str(times)], binary, codec), (), None)
                coded = coded_at_times(times, clip.fps, self.frames)
                measured.append(decode_scored(
                    stream_decode_command(stream, codec, self.paths), reference,
                    YuvFormat(*size), self.frames, clip.fps, coded, self.paths, scratch)[0])
            bits.append(per_input(stream_layer_bits(stream, codec)[0], coded))
            if not steps:
                keys = [f.frame_type == "I" for f in
                        with_held_frames(probe_frames(stream, self.paths), coded)]
        totals = [sum(unit) for unit in zip(*bits)]
        # The 360p operating point is the 360p stream; a receiver of it in a
        # three-way simulcast takes that stream alone.
        lowest = (bits[0], measured[0]) if point.layers == 3 else None
        return self.summary(point, clip, kbps, totals, bits[-2], keys, measured[-1],
                            measured[-2], lowest)

    # -- decoding and summarising

    def aom_command(self, point: SvcPoint, clip: Clip, kbps: int, out: Path) -> list[str]:
        """svc_encoder_rtc in CBR (its defaults: 1 s buffer, 600 ms start and optimal
        levels, no lag), WebRTC's cyclic-refresh AQ, no frame drops, one thread, the
        full quantizer range (AOM_MAX_Q). It reads the clip's frames on stdin
        (run_fed): it has no frame limit (its --frames is listed but not parsed).
        It also writes one IVF file per layer beside `out`, removed with it."""
        num, den = fps_fraction(clip.fps)
        rates = point.layer_rates(kbps)
        layers = [round(rate * share) for rate in rates
                  for share in (TEMPORAL_SHARES_L2T3 if point.temporal_layers == 3 else (1.0,))]
        lm_table = AOM_KEY_LAYERING_MODES if point.key_mode else AOM_LAYERING_MODES
        return [str(self.aom_tool()), "-w", str(clip.width), "-h", str(clip.height),
                "-t", f"{den}/{num}", "-k", str(self.intra),
                "-sl", str(point.layers), "-tl", str(point.temporal_layers),
                "-lm", str(lm_table[(point.layers, point.temporal_layers)]),
                "-sp", str(point.speed), "-aq", "1", "-th", "1", "--drop-frame=0",
                "--error-resilient=0", "--test-decode=0", f"--max-q={AOM_MAX_Q}",
                "-b", str(sum(rates)), "-bl", ",".join(map(str, layers)),
                "-o", str(out), "-"]

    def vpx_command(self, point: SvcPoint, clip: Clip, kbps: int, out: Path) -> list[str]:
        """vp9_spatial_svc_encoder in one-pass CBR at a real-time speed: 2- or
        3-layer 2:1 downscales, Full SVC (`--inter-layer-pred=0`) or K-SVC
        (`--inter-layer-pred=2`), cyclic-refresh AQ (VPX_AQ_MODE), no lag, no
        frame drops, one thread, the full quantizer range (`-f` frames)."""
        num, den = fps_fraction(clip.fps)
        rates = point.layer_rates(kbps)
        shares = TEMPORAL_SHARES_L2T3 if point.temporal_layers == 3 else (1.0,)
        bitrates = [b for rate in rates for b in _vpx_temporal_bitrates(rate, shares)]
        total_kbps = sum(bitrates[point.temporal_layers - 1 :: point.temporal_layers])
        scale_factors = VPX_SCALE_FACTORS_3 if point.layers == 3 else VPX_SCALE_FACTORS
        tlm = (["-tlm", str(VPX_TEMPORAL_LAYERING_MODE_T3)]
               if point.temporal_layers == 3 else [])
        ilp = 2 if point.key_mode else 0
        bounds = lambda q: ",".join([str(q)] * point.layers)  # noqa: E731
        return [str(self.vpx_tool()), "-w", str(clip.width), "-h", str(clip.height),
                "-t", f"{den}/{num}", "-k", str(self.intra), "-f", str(self.frames),
                "-sl", str(point.layers), "-tl", str(point.temporal_layers), *tlm,
                "-r", scale_factors, "-sp", str(point.speed), "-aq", str(VPX_AQ_MODE),
                "-th", "1", "--rc-end-usage=1", "--lag-in-frames=0", "--drop-frame=0",
                f"--inter-layer-pred={ilp}", f"--min-q={bounds(VPX_MIN_Q)}",
                f"--max-q={bounds(VPX_MAX_Q)}", "-b", str(total_kbps),
                "-bl", ",".join(map(str, bitrates)), "-o", str(out), str(clip.yuv)]

    def layer_reference(self, clip: Clip, spatial_id: int, top: int, scratch: Path,
                        stack: contextlib.ExitStack) -> tuple[Path | ScaledFrames, YuvFormat]:
        """What a reference encoder's layer `spatial_id` (of `top + 1`) is scored
        against: the source, or its downscale to that layer's size."""
        if spatial_id == top:
            return clip.yuv, YuvFormat(clip.width, clip.height)
        size = layer_size(clip, top - spatial_id)
        return (stack.enter_context(ScaledFrames(clip, self.frames, scratch, self.paths,
                                                 size=size)), YuvFormat(*size))

    def vpx_decode_scored(self, stream: Path, clip: Clip, spatial_id: int, scratch: Path,
                          top: int = 1):
        """libvpx's layer `spatial_id` (of `top + 1`, `stream`: that receiver's
        view stream) decoded by vpxdec and scored (decode_scored)."""
        vpxdec = find_anchor_tool("vpxdec", self.paths)
        with contextlib.ExitStack() as stack:
            reference, fmt = self.layer_reference(clip, spatial_id, top, scratch, stack)
            measured, _ = decode_scored(lambda out: [
                str(vpxdec), "--codec=vp9", "--rawvideo", "--i420", "--threads=1",
                "-o", out, str(stream)], reference, fmt, self.frames, clip.fps,
                [True] * self.frames, self.paths, scratch)
        return measured

    def aom_decode_scored(self, stream: Path, clip: Clip, spatial_id: int, top: int,
                          scratch: Path):
        """libaom's operating point of spatial layer `spatial_id` (all temporal layers;
        `top`: the stream's highest) decoded by dav1d and scored (decode_scored),
        checked against aomdec's decode of the same operating point."""
        operating = operating_point(stream, spatial_id)
        dav1d = find_anchor_tool("dav1d", self.paths)
        with contextlib.ExitStack() as stack:
            reference, fmt = self.layer_reference(clip, spatial_id, top, scratch, stack)
            measured, md5s = decode_scored(lambda out: [
                str(dav1d), "-q", "--threads", "1", "--filmgrain", "0",
                "--oppoint", str(operating), "--alllayers", "0", "--muxer", "yuv",
                "-i", str(stream), "-o", out], reference, fmt, self.frames, clip.fps,
                [True] * self.frames, self.paths, scratch)
        aom = Md5Sink()
        with cpu_slots(1):
            encode_streamed(lambda out: [
                str(find_tool("aomdec", self.paths)), "--rawvideo", "--i420",
                "--skip-film-grain", f"--oppoint={operating}", "-o", out,
                str(stream)], fmt, [aom])
        if md5s != aom.digests:
            raise RuntimeError(f"{stream}: operating point {operating} decodes differ")
        return measured

    def result(self, point: SvcPoint, clip: Clip, kbps: int, stream: Path, full, base,
               coded: list[bool] | None = None, lowest=None) -> dict:
        """The summary of one SVC stream; `coded`: the input frames our encoder coded
        (it holds repeats); `lowest`: a three-layer stream's 180p measurement."""
        coded = coded or [True] * self.frames
        totals, bases = stream_layer_bits(stream, point.codec)
        lowest_bits = None
        if point.layers == 3:  # full SVC carries S0+S1; K-SVC carries S0+S1 on key, S1 on inter
            lowest_bits = bases
            bases = (ksvc_receiver_bits(stream, point.codec, 1) if point.key_mode
                     else operating_point_bits(stream, point.codec, 1))
        top_bits = (per_input(ksvc_receiver_bits(stream, point.codec, point.layers - 1), coded)
                    if point.key_mode else None)
        keys = [f.frame_type == "I" for f in
                with_held_frames(probe_frames(stream, self.paths), coded)]
        return self.summary(point, clip, kbps, per_input(totals, coded),
                            per_input(bases, coded), keys, full, base,
                            (per_input(lowest_bits, coded), lowest) if lowest else None,
                            top_bits=top_bits)

    def summary(self, point: SvcPoint, clip: Clip, kbps: int, totals: list[int],
                bases: list[int], keys: list[bool], full, base, lowest=None,
                top_bits: list[int] | None = None) -> dict:
        """Operating point 0's result (`one_result`) at the total rate, with the 360p
        operating point's own result (at its own rate) under "base", a three-layer stream's
        180p result under "lowest", and (for K-SVC) the 720p receiver's own downloaded stream
        rate under "top_view"."""
        if not len(totals) == len(bases) == len(keys) == self.frames:
            raise RuntimeError(f"{point.name} {clip.name} {kbps}: {len(totals)} temporal "
                               f"units, expected {self.frames}")

        def one(target: int, sizes: list[int], measured) -> dict:
            return self.one_result(point, clip, target, sizes, measured, keys)
        rates = point.layer_rates(kbps)
        result = one(kbps, totals, full)
        base_target = rates[-2] if point.key_mode else sum(rates[:-1])
        result["base"] = one(base_target, bases, base)
        if lowest:
            result["lowest"] = one(rates[0], *lowest)
        if top_bits is not None:
            result["top_view"] = one(rates[-1], top_bits, full)
        if point.ours:
            result["binary_commit"] = buildinfo.info_of(self.binary_of(point.name))["commit"]
        return result

    def one_result(self, point: SvcPoint, clip: Clip, target: int, sizes: list[int],
                   measured, keys: list[bool]) -> dict:
        """One operating point's result: its achieved rate (`sizes`: bits per input frame),
        the shared scorer's pooled metrics (`measured`), its key frames, and its buffer at the
        target (BUFFER_MS)."""
        achieved = sum(sizes) * clip.fps / self.frames / 1000.0
        replay = replay_buffer(sizes, target * 1000.0, clip.fps, BUFFER_MS)
        return {"family": point.name, "clip": clip.name, "target_kbps": target,
                "kbps": achieved, "rate_error": achieved / target - 1.0,
                **{m: measured.summary[m] for m in POOLED_METRICS},
                "frame_bits": sizes, "frame_key": keys, "overruns": replay.overruns,
                "max_fullness": replay.max_fullness}

    def line_command(self, point: SvcPoint, clip: Clip, kbps: int, stream: Path,
                     times: Path) -> list[str]:
        """A reference line's encode: x264 medium in the benchmark record's CBR command, or
        our single-layer Default (its timestamps in `times`)."""
        if point.kind == "anchor":
            num, den = fps_fraction(clip.fps)
            return fairness.command(point.name, "cbr", {
                "BIN": str(self.encoder_tool(point).parent), "INPUT": str(clip.yuv),
                "OUTPUT": str(stream), "W": clip.width, "H": clip.height, "FPS_NUM": num,
                "FPS_DEN": den, "N": self.frames, "KEYINT": self.intra, "KBPS": kbps})
        return self.own_command(clip, kbps, stream, None, 1, clip.yuv,
                                (clip.width, clip.height), ["--timestamps-out", str(times)],
                                self.binary_of(point.name), point.codec)

    def _line(self, point: SvcPoint, clip: Clip, kbps: int, scratch: Path) -> dict:
        """A reference line's point: one single-layer stream, decoded by the codec's standard
        decoder and scored by the shared scorer, at its own rate."""
        stream = scratch / f"s{point.codec.bitstream_suffix}"
        times = scratch / "times.txt"
        with cpu_slots(1):
            run_encoder(self.line_command(point, clip, kbps, stream, times), (), None)
        coded = (coded_at_times(times, clip.fps, self.frames) if point.ours
                 else [True] * self.frames)
        measured, _ = decode_scored(stream_decode_command(stream, point.codec, self.paths),
                                    clip.yuv, YuvFormat(clip.width, clip.height), self.frames,
                                    clip.fps, coded, self.paths, scratch)
        coded_bytes = shared_scorer().frame_bytes(stream, point.codec, stream.read_bytes())
        sizes = per_input([8 * n for n in coded_bytes], coded)
        keys = [f.frame_type == "I" for f in
                with_held_frames(probe_frames(stream, self.paths), coded)]
        result = self.one_result(point, clip, kbps, sizes, measured, keys)
        if point.ours:
            result["binary_commit"] = buildinfo.info_of(self.binary_of(point.name))["commit"]
        return result


def shared_scorer_path() -> Path:
    """The shared scorer's source (its hash is part of every point's identity)."""
    return Path(shared_scorer().__file__)


def run_fed(cmd: list[str], clip: Clip, frames: int) -> tuple[int, str]:
    """Run `cmd` (fed the clip's first `frames` frames on stdin when its input is "-");
    (exit status, stderr)."""
    fed = cmd[-1] == "-"
    frame_size = clip.width * clip.height * 3 // 2
    process = subprocess.Popen(cmd, stdin=subprocess.PIPE if fed else subprocess.DEVNULL,
                               stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)

    def feed() -> None:
        try:
            with clip.yuv.open("rb") as source:
                for _ in range(frames):
                    process.stdin.write(source.read(frame_size))
        except BrokenPipeError:
            pass  # the encoder failed; its stderr says why
        finally:
            with contextlib.suppress(BrokenPipeError):
                process.stdin.close()
    writer = threading.Thread(target=feed, daemon=True) if fed else None
    if writer:
        writer.start()
    stderr = process.stderr.read().decode(errors="replace")
    returncode = process.wait()
    if writer:
        writer.join()
    return returncode, stderr


# --- the points to code ---------------------------------------------------------------------

def chart_clips() -> list[Clip]:
    return natural_val(load_paths())


def binary_overrides(pairs: list[str]) -> dict[str, Path]:
    """`--binary-for POINT=PATH` pairs: the points of ours measured on another build."""
    out = {}
    for pair in pairs:
        name, sep, path = pair.partition("=")
        if not sep:
            raise SystemExit(f"--binary-for needs POINT=PATH, got {pair!r}")
        out[name] = Path(path).resolve()
    return out


def jobs_for(points: list[SvcPoint], clips: list[Clip], ladder=None) -> list[tuple]:
    return [(p, c, kbps) for c in clips
            for kbps in (ladder(c) if ladder else clip_targets(c, LADDER_KBPS)) for p in points]


def zero_extra_jobs(clips: list[Clip], rungs: tuple[int, ...]) -> list[tuple]:
    """The zero lines' points past both ends of the ladder `rungs`, as the benchmark codes its
    anchors (tools/bench/plan.py `anchor_points`: half the bottom rung, two and four times
    the top, within the clip's cap): they extend the zero curve only, never a row's own."""
    plan = bench_module("plan")
    jobs = []
    for clip in clips:
        manifest = {"width": clip.width, "height": clip.height, "fps": clip.fps,
                    "source_kbps": clip.source_kbps}
        for _, kbps, _ in plan.anchor_points(manifest, list(rungs), "cbr", ()):
            jobs += [(p, clip, kbps) for p in LINE_POINTS if p.name in ZERO_LINES]
    return jobs


def run_jobs(bench: SvcBench, jobs: list[tuple], workers: int) -> dict:
    """{(point, clip, kbps): result}; a job our encoder refused is left out."""
    results = {}

    def one(job):
        point, clip, kbps = job
        try:
            results[(point.name, clip.name, kbps)] = bench.measure(point, clip, kbps)
        except ProcessFailed as refusal:
            if not point.ours:
                raise
            print(f"refused: {point.name} {clip.name} {kbps}: {str(refusal)[:160]}", flush=True)
        print(f"  {point.name} {clip.name} {kbps}", flush=True)
    with ThreadPoolExecutor(workers) as pool:
        list(pool.map(one, jobs))
    return results


def chosen_rungs(args: argparse.Namespace) -> tuple[int, ...]:
    """`--rungs KBPS,...`: only these 720p ladder rungs (a pipe-clean or a partial refresh);
    the whole ladder by default."""
    rungs = getattr(args, "rungs", None)
    if not rungs:
        return tuple(LADDER_KBPS)
    chosen = tuple(int(k) for k in rungs.split(","))
    unknown = set(chosen) - set(LADDER_KBPS)
    if unknown:
        raise SystemExit(f"--rungs: not ladder rungs: {sorted(unknown)} (ladder {LADDER_KBPS})")
    return chosen


@dataclass
class Measured:
    """Everything the page is computed from: every point's result by (point, clip, kbps),
    and which of them extend a zero line past the ladder."""
    results: dict
    zero_extra: set


def measure_all(args: argparse.Namespace, clips: list[Clip], points: list[SvcPoint],
                lines: bool = True) -> Measured:
    """Measure (or read from the cache) every point and line on `clips` at the ladder, and the
    zero lines past its ends."""
    paths = load_paths()
    binary, presets = Path(args.binary).resolve(), Path(args.presets_dir)
    prebuilt = getattr(args, "prebuilt", None)
    bench = SvcBench(paths, binary, presets, point_binaries=binary_overrides(args.binary_for),
                     prebuilt=Path(prebuilt).resolve() if prebuilt else None)
    rungs = chosen_rungs(args)
    ladder = (lambda clip: clip_targets(clip, rungs))
    line_points = list(LINE_POINTS) if lines else []
    extra = zero_extra_jobs(clips, rungs) if lines else []
    results = run_jobs(bench, jobs_for(line_points + points, clips, ladder) + extra,
                       args.workers)
    return Measured(results, {(p.name, c.name, k) for p, c, k in extra})


#: Environment variables an encode plan's commands read: our encoder, the
#: directory of the clips' sources (`<clip>.yuv`) and the output directory.
PLAN_BIN, PLAN_CLIPS, PLAN_OUT = "$NC_SVC_BIN", "$NC_SVC_CLIPS", "$NC_SVC_OUT"


def encode_plan(args: argparse.Namespace) -> None:
    """Our points' encodes not yet cached, as shell commands (one a line) for a rented
    box: every clip at the ladder. `measure --prebuilt OUT` then scores them here, on the GPU."""
    points = selected_points(args.points)
    if not all(p.ours and p.codec is Codec.VP9 for p in points):
        raise SystemExit("encode-plan takes our VP9 points (prebuilt streams are scored "
                         "through vpxdec)")
    paths = load_paths()
    bench = SvcBench(paths, Path(args.binary).resolve(), Path(args.presets_dir),
                     point_binaries=binary_overrides(args.binary_for))
    clips = chart_clips()
    lines = []
    for point, clip, kbps in jobs_for(points, clips):
        if bench.cached(point, clip, kbps):
            continue
        stem = f"{PLAN_OUT}/{bench.prebuilt_name(point, clip, kbps)}"
        files = (Path(f"{stem}.ivf"), Path(f"{stem}.layers.csv"), Path(f"{stem}.times.txt"))
        command = bench.own_encode(point, clip, kbps, files, [],
                                   source=Path(f"{PLAN_CLIPS}/{clip.name}.yuv"),
                                   binary=Path(PLAN_BIN))
        lines.append(" ".join(command) + " >/dev/null 2>&1")
    out = Path(args.out)
    out.write_text("".join(f"{line}\n" for line in lines))
    print(f"wrote {out}: {len(lines)} encodes of {len(points)} points on {len(clips)} clips")


def selected_points(spec: str | None) -> list[SvcPoint]:
    if not spec:
        return list(POINTS)
    by_name = {p.name: p for p in POINTS}
    unknown = [n for n in spec.split(",") if n not in by_name]
    if unknown:
        raise SystemExit(f"unknown points: {', '.join(unknown)}")
    return [by_name[n] for n in spec.split(",")]


def balanced_parts(clips: list[Clip], count: int) -> list[list[Clip]]:
    """`count` class-balanced parts (dealt round-robin within each class)."""
    ordered = sorted(clips, key=lambda c: (c.content_class, c.name))
    return [ordered[index::count] for index in range(count) if ordered[index::count]]


def measure(args: argparse.Namespace) -> None:
    clips = selected_clips(args)
    if args.part:
        index, count = (int(x) for x in args.part.split("/"))
        clips = balanced_parts(clips, count)[index - 1]
    print(f"svc chart measure: {len(clips)} clips: {', '.join(c.name for c in clips)}",
          flush=True)
    measure_all(args, clips, selected_points(args.points), lines=not args.no_lines)


# --- the timing plan ---------------------------------------------------------------------

#: The clips and rung every point's speed is timed on (tools/dev/svc_timing.py).
TIMING_CLIPS = ("lowlight_city_night", "crowd_mot17_09", "bodycam_bc1")
TIMING_RUNG_KBPS = 600


#: The SVC timing plan (`plan`, timed by tools/dev/svc_timing.py on the benchmark's timing
#: boxes): the zero line's command, our single-layer Default, and every point but simulcast
#: (independent encodes, not one stream).
PLAN_FILE = "svc-chart-plan.json"


def plan_argv(bench: SvcBench, point: SvcPoint, clip: Clip, kbps: int) -> list[str]:
    """A point's command with the plan's {BIN}/{INPUT}/{OUTPUT} placeholders: our
    encoder by --preset (each build applies its own), libaom and libvpx reading a file."""
    if point.kind == "aom":
        argv = bench.aom_command(point, clip, kbps, Path("{OUTPUT}"))
        return ["{BIN}/svc_encoder_rtc", *argv[1:-1], "{INPUT}"]
    if point.kind == "vpx":
        argv = bench.vpx_command(point, clip, kbps, Path("{OUTPUT}"))
        return ["{BIN}/vp9_spatial_svc_encoder", *argv[1:-1], "{INPUT}"]
    num, den = fps_fraction(clip.fps)
    preset = preset_cli_args(point.codec, point.preset, bench.presets, point.scalability)
    # --scalability carries the temporal layers (the CLI refuses both); a frozen
    # pre-rename build gets its old --preset name and --temporal-layers.
    layers = () if "--scalability" in preset else ("--temporal-layers", str(point.temporal_layers))
    return ["{BIN}/nanocodec", "encode", "--codec", point.codec.value, "--input", "{INPUT}",
            "--width", str(clip.width), "--height", str(clip.height), "--fps", f"{num}/{den}",
            "--frames", str(FRAMES), "--intra-period", str(bench.intra),
            *layers, "--output", "{OUTPUT}",
            *own_mode(kbps, None, fairness.conditions()), *preset, *point.params]


def single_layer_argv(bench: SvcBench, codec: Codec, clip: Clip) -> list[str]:
    """The codec's Default coding the clip alone at the timing rung, as the plan's points."""
    num, den = fps_fraction(clip.fps)
    kbps = clip_targets(clip, (TIMING_RUNG_KBPS,))[0]
    return ["{BIN}/nanocodec", "encode", "--codec", codec.value, "--input", "{INPUT}",
            "--width", str(clip.width), "--height", str(clip.height), "--fps", f"{num}/{den}",
            "--frames", str(FRAMES), "--intra-period", str(bench.intra),
            "--output", "{OUTPUT}",
            *own_mode(kbps, None, fairness.conditions())]


def anchor_argv(bench: SvcBench, clip: Clip) -> list[str]:
    """x264 medium's benchmark CBR command (fairness record) at the timing rung."""
    num, den = fps_fraction(clip.fps)
    return fairness.command(ZERO_PSNR, "cbr", {
        "BIN": "{BIN}", "INPUT": "{INPUT}", "OUTPUT": "{OUTPUT}", "W": clip.width,
        "H": clip.height, "FPS_NUM": num, "FPS_DEN": den, "N": FRAMES, "KEYINT": bench.intra,
        "KBPS": clip_targets(clip, (TIMING_RUNG_KBPS,))[0]})


def write_plan(args: argparse.Namespace) -> None:
    """svc-chart-plan.json: the timing plan (tools/dev/svc_timing.py), with our streams'
    sizes from this machine (bit-exact across platforms)."""
    paths = load_paths()
    bench = SvcBench(paths, Path(args.binary).resolve(), Path(args.presets_dir),
                     point_binaries=binary_overrides(args.binary_for))
    clips = main_clips(paths)
    plan = {"anchor": ZERO_PSNR, "points": {ZERO_PSNR: {clip: {
        "argv": anchor_argv(bench, clips[clip]), "fps": clips[clip].fps}
        for clip in TIMING_CLIPS}}}
    for codec, name in SINGLE_LAYERS.items():  # the single-layer Default beside each codec
        plan["points"][name] = {clip: {
            "argv": single_layer_argv(bench, codec, clips[clip]), "fps": clips[clip].fps}
            for clip in TIMING_CLIPS}
    for point in (p for p in selected_points(args.points) if p.kind != "simulcast"):
        entry = plan["points"].setdefault(point.name, {})
        for name in TIMING_CLIPS:
            clip = clips[name]
            kbps = clip_targets(clip, (TIMING_RUNG_KBPS,))[0]
            argv = plan_argv(bench, point, clip, kbps)
            with tempfile.TemporaryDirectory(dir=paths.work) as tmp:
                out = Path(tmp) / "s.ivf"
                cmd = [str(bench.binary_of(point.name)) if a == "{BIN}/nanocodec" else
                       "-" if a == "{INPUT}" and point.kind == "aom" else
                       str(clip.yuv) if a == "{INPUT}" else str(out) if a == "{OUTPUT}" else
                       a for a in argv]
                if not point.ours:
                    cmd[0] = str(bench.encoder_tool(point))
                else:  # the preset file itself: this build may predate its registration
                    at = cmd.index("--preset")
                    cmd[at:at + 2] = ["--params",
                                      str(preset_path(bench.presets, point.codec, point.preset))]
                returncode, stderr = run_fed(cmd, clip, FRAMES)
                if returncode:
                    raise RuntimeError(f"{point.name} {name}: {stderr[-300:]}")
                size = out.stat().st_size
            entry[name] = {"argv": argv, "bytes": size, "fps": clip.fps,
                           "target_bytes": round(kbps * 1000 / 8 * FRAMES / clip.fps)}
    out = Path(args.out) / PLAN_FILE
    out.write_text(json.dumps(plan, indent=1) + "\n")
    print(f"wrote {out}")


# --- BD: the benchmark's ---------------------------------------------------------------

#: How the page's BDs are computed (the record's `method`; owner, 2026-12-09).
METHOD = {
    "bd": ("The benchmark's BD (tools/bench/report.py, nceval.bdj): per clip, the BD-rate on "
           "PSNR-YUV, VMAF v1 and MS-SSIM over the quality range the curve shares with the zero "
           "line (x264 medium --tune psnr; --tune ssim for MS-SSIM), after the monotone envelope; "
           "BD-J the mean of the three. A row's figure is the mean over the common set (the clips "
           "where every row with any BD has one) of the per-clip log rate ratios, with a "
           "bootstrap interval. No chaining and no extra rungs for a row: a clip without a BD "
           "leaves the common set, and a row without any BD shows no figure, with the reason."),
    "lower_views": ("The 360p, 180p and 720p-receiver views: the same per-clip BD-J (nceval.bdj) "
                    "against the codec coding that view alone, over the clips where every row "
                    "of that table has one."),
    "quality": ("Every operating point decoded by dav1d, vpxdec or (H.264) our decoder, and "
                "scored by tools/bench/score.py; our streams' decodes checked against the "
                "encoder's layer hashes."),
    "changed": ("2026-12-09: from the pre-BP-3 chart engine (J_real per-clip terms against untuned "
                "x264 medium, chained through an intermediate encoder and extra low rungs where "
                "overlap was missing; our 720p scored from the encoder's reconstruction) to the "
                "benchmark's BD and scorer."),
}


def bench_point(name: str, clip: str, kbps: int, result: dict) -> dict:
    """One point as the benchmark's report reads it (report.curves: coded rate, pooled scores)."""
    return {"id": f"{name}|{clip}|{kbps}", "family": name, "input": clip,
            "kbps_coded": result["kbps"],
            "pooled": {m: result[m] for m in ("psnr_y", "psnr_u", "psnr_v", "vmaf_v1",
                                              "ms_ssim")}}


@dataclass
class Bd:
    """A row's BD figures: {metric: {mean, low, high}} (percent) over `clips`, or `none_why`."""
    bd: dict | None
    clips: int
    iqr: tuple[float, float] | None
    none_why: str | None


def headline(measured: Measured, names: list[str]) -> tuple[dict[str, Bd], list[str], dict]:
    """Every row's BD against the zero lines with the benchmark's own functions
    (report.clip_table, common_clips, mean_interval): ({row: Bd}, the common set, {clip: why}
    for the clips the zero lines' curves keep out of the view)."""
    report = bench_module("report")
    fam: dict = {n: {} for n in names}
    zero: dict = {n: {} for n in ZERO_LINES}
    for (name, clip, kbps), result in measured.results.items():
        point = bench_point(name, clip, kbps, result)
        if name in ZERO_LINES:
            zero[name].setdefault(clip, []).append(point)
        if name in fam and (name, clip, kbps) not in measured.zero_extra:
            fam[name].setdefault(clip, []).append(point)
    for table in (fam, zero):
        for curves in table.values():
            for curve in curves.values():
                curve.sort(key=lambda q: q["kbps_coded"])
    table = report.clip_table(fam, zero)
    scored = [n for n in names if table.logs.get(n)]
    common = report.common_clips(table.view, table.logs, scored) if scored else []
    rng = report.np.random.default_rng(report.BOOTSTRAP_SEED)
    out = {}
    for name in names:
        if name not in scored:
            reasons = table.missing.get(name) or {"": "not coded"}
            out[name] = Bd(None, 0, None, "no BD on any clip: " + "; ".join(
                f"{clip}: {why}" for clip, why in sorted(reasons.items())))
        elif not common:
            out[name] = Bd(None, 0, None, "the common set is empty: no clip where every row "
                           "has a BD")
        else:
            logs = table.logs[name]
            bd = {m: report.mean_interval([logs[c][m] for c in common], rng)
                  for m in (*bdj.METRICS, "j")}
            out[name] = Bd(bd, len(common), quartiles([logs[c]["j"] for c in common]), None)
    return out, common, table.out_of_view


def quartiles(logs: list[float]) -> tuple[float, float]:
    """The interquartile range of per-clip log rate ratios, as percentages."""
    values = sorted(math.expm1(v) * 100 for v in logs)
    return (statistics.quantiles(values, n=4)[0], statistics.quantiles(values, n=4)[2]) \
        if len(values) > 1 else (values[0], values[0])


def view_points(measured: Measured, name: str, key: str | None) -> dict[str, list[dict]]:
    """{clip: points by rate} of point `name`'s view `key`: None, operating point 0 at the total
    rate; "base" / "lowest", its 360p / 180p operating point at its own rate; "top_view", the
    720p receiver's downloaded rate (operating point 0 itself in full SVC)."""
    out: dict[str, list[dict]] = {}
    for (n, clip, kbps), result in measured.results.items():
        if n != name or (n, clip, kbps) in measured.zero_extra:
            continue
        view = result if key is None else result.get(key, result) if key == "top_view" \
            else result[key]
        out.setdefault(clip, []).append(bench_point(n, clip, kbps, view))
    for curve in out.values():
        curve.sort(key=lambda q: q["kbps_coded"])
    return out


#: A view table's row: (the row's view key, the anchor point, the anchor's view key).
ViewRow = tuple[str | None, str, str | None]


def view_bd(measured: Measured, rows: dict[str, ViewRow], clips: list[str]) -> dict[str, Bd]:
    """Each row's BD-J (nceval.bdj, the mean of the three metrics' BD-rates) of its view
    against its anchor's, over the clips where every row with any BD has one."""
    report = bench_module("report")
    logs: dict[str, dict[str, float]] = {}
    why: dict[str, dict[str, str]] = {}
    for row, (key, anchor, anchor_key) in rows.items():
        test, zero = view_points(measured, row, key), view_points(measured, anchor, anchor_key)
        logs[row], why[row] = {}, {}
        for clip in clips:
            try:
                rates = [bdj.bd(report.bdj_curve(test.get(clip, [])),
                                report.bdj_curve(zero.get(clip, [])), m).bd_rate_percent
                         for m in bdj.METRICS]
            except bdj.NoBd as refusal:
                why[row][clip] = str(refusal)
                continue
            logs[row][clip] = math.log1p(statistics.fmean(rates) / 100)
    scored = [r for r in rows if logs[r]]
    common = [c for c in clips if all(c in logs[r] for r in scored)]
    out = {}
    for row in rows:
        if row not in scored:
            out[row] = Bd(None, 0, None, "no BD on any clip: " + "; ".join(
                f"{c}: {w}" for c, w in sorted(why[row].items())) if why[row] else "not coded")
        elif not common:
            out[row] = Bd(None, 0, None, "the common set is empty")
        else:
            mean = math.expm1(statistics.fmean(logs[row][c] for c in common)) * 100
            out[row] = Bd({"j": {"mean": mean}}, len(common), None, None)
    return out


def lower_views(measured: Measured, points: list[SvcPoint], clips: list[str]
                ) -> dict[str, dict[str, Bd]]:
    """{"base_360p" | "view_180p" | "receiver_720p": {point: Bd}}: each SVC point's lower
    operating points against its codec coding that view alone (the simulcast streams of that
    size), and its 720p receiver view against the codec's single-layer 720p."""
    layered_points = [p for p in points if p.kind != "simulcast"]
    simulcast = {(p.codec, p.layers): p.name for p in points if p.kind == "simulcast"}
    return {
        "base_360p": view_bd(measured, {p.name: ("base", simulcast[p.codec, 2], "base")
                                        for p in layered_points if (p.codec, 2) in simulcast},
                             clips),
        "view_180p": view_bd(measured, {p.name: ("lowest", simulcast[p.codec, 3], "lowest")
                                        for p in layered_points
                                        if p.layers == 3 and (p.codec, 3) in simulcast}, clips),
        "receiver_720p": view_bd(measured, {p.name: ("top_view", SINGLE_LAYERS[p.codec], None)
                                            for p in layered_points}, clips)}


def layered(measured: Measured) -> set[str]:
    """The measured points with lower operating points (every SVC point; not the lines)."""
    return {n for (n, _, _), r in measured.results.items() if "base" in r}


def base_share(measured: Measured, name: str) -> float:
    """The mean share of a point's total rate its 360p operating point takes."""
    rows = [r for (n, _, _), r in measured.results.items() if n == name]
    return statistics.fmean(r["base"]["kbps"] / r["kbps"] for r in rows)


#: The results site's SVC data (`site`), written beside the other results records.
SITE_FILE = "svc-site.json"


def site_row(name: str, label: str, point: SvcPoint, figure: Bd, extra: dict) -> dict:
    """One encoder's figures for the results site: BDs of operating point 0 at the total
    rate, or why it has none, and (`extra`) its lower operating points and speed."""
    num = (lambda v: None if v is None else round(v, 2))
    bd = figure.bd or {}
    return {"family": name, "label": label, "ours": point.ours, "kind": point.kind,
            "codec": point.codec.value,
            "mode": point.scalability if point.kind not in ("simulcast", "single", "anchor")
            else None,
            "layers": point.layers,
            "bd": {m: num(bd[m]["mean"]) if m in bd else None
                   for m in ("j", "psnr_yuv", "vmaf_v1", "ms_ssim")},
            "bd_interval": ({m: [num(bd[m]["low"]), num(bd[m]["high"])] for m in bd}
                            if bd else None),
            "iqr": [num(v) for v in figure.iqr] if figure.iqr else None,
            "clips": figure.clips, "no_figure": figure.none_why, **extra}


def build_record(binary: Path) -> dict:
    """{"commit", "version"?} of one of our binaries, as the results site shows it ("version"
    left out where the binary names no release)."""
    info = buildinfo.info_of(Path(binary).resolve())
    version = buildinfo.version_name(info["version"] or "")
    return {"commit": info["commit"], **({"version": version} if version else {})}


def own_builds(default: Path, overrides: dict[str, Path], families: list[str]) -> dict[str, dict]:
    """Each of our points' build by family: the binary it was measured on (`--binary-for`,
    else `--binary`), so a point measured on another build is never credited to the default."""
    return {family: build_record(overrides.get(family, default)) for family in families}


def selected_clips(args: argparse.Namespace) -> list[Clip]:
    """The chart's clips, or `--clips` of them (a pipe-clean or a partial refresh)."""
    clips = chart_clips()
    if getattr(args, "clips", None):
        wanted = args.clips.split(",")
        unknown = set(wanted) - {c.name for c in clips}
        if unknown:
            raise SystemExit(f"--clips: not chart clips: {', '.join(sorted(unknown))}")
        clips = [c for c in clips if c.name in wanted]
    return clips


def site(args: argparse.Namespace) -> None:
    """The results site's SVC record (SITE_FILE in --out): every row's BDs against the zero
    lines (`headline`), its lower operating points and 720p receiver view (`lower_views`),
    and each timing machine's speed (tools/dev/svc_timing.py summaries)."""
    clips = selected_clips(args)
    points = selected_points(args.points)
    measured = measure_all(args, clips, points)
    rows_in = [*LINE_POINTS, *points]
    figures, common, out_of_view = headline(measured, [p.name for p in rows_in])
    lower = lower_views(measured, points, common)
    timing = {machine: json.loads(Path(path).read_text())
              for machine, path in (pair.split("=", 1) for pair in args.timing)}
    names = layered(measured)
    rows = []
    for point in rows_in:
        extra = {key: (round(table[point.name].bd["j"]["mean"], 2)
                       if point.name in table and table[point.name].bd else None)
                 for key, table in lower.items()}
        extra["lower_why"] = {key: table[point.name].none_why for key, table in lower.items()
                              if point.name in table and table[point.name].none_why} or None
        extra["base_share"] = round(base_share(measured, point.name), 3) \
            if point.name in names else None
        extra["speed"] = {machine: (record["points"].get(point.name) or {}).get("fps")
                          for machine, record in timing.items()}
        rows.append(site_row(point.name, point.label, point, figures[point.name], extra))
    # Each of our rows names the build its QUALITY was measured on; the page lists the distinct
    # ones (web/results/svc.js). Its speed comes from the timing summary, which stages one binary
    # per machine (tools/dev/svc_timing.py) and records no build: the page says so.
    builds = own_builds(Path(args.binary), binary_overrides(args.binary_for),
                        [row["family"] for row in rows if row["ours"]])
    for row in rows:
        if row["ours"]:
            row["quality_build"] = builds[row["family"]]
    default = build_record(Path(args.binary))
    record = {
        "date": datetime.date.today().isoformat(),
        # --binary's build: the quality build of every point not given another by --binary-for
        "build": default["commit"],
        "clips": [{"name": c.name, "class": c.content_class, "width": c.width,
                   "height": c.height, "fps": c.fps, "scored": c.name in common,
                   **({"out_of_view": out_of_view[c.name]} if c.name in out_of_view else {})}
                  for c in clips],
        "frames": FRAMES, "ladder_kbps": list(chosen_rungs(args)), "buffer_ms": BUFFER_MS,
        "own_conditions": fairness.own_conditions("cbr"),
        "anchor": ZERO_PSNR, "zero_lines": {"j": ZERO_PSNR, "psnr_yuv": ZERO_PSNR,
                                             "vmaf_v1": ZERO_PSNR, "ms_ssim": ZERO_SSIM},
        "method": METHOD,
        "timing": {m: {k: v for k, v in r.items() if k != "points"} for m, r in timing.items()},
        "rows": rows} | ({"version": default["version"]} if "version" in default else {})
    out = Path(args.out) / SITE_FILE
    out.write_text(json.dumps(record, indent=1) + "\n")
    print(f"wrote {out}: {len(rows)} rows, {len(common)} of {len(clips)} clips in the "
          "common set")


def main(argv: list[str] | None = None) -> None:
    parser = argparse.ArgumentParser(prog="nceval.svc_chart", description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)
    for name in ("measure", "plan", "site", "encode-plan"):
        p = sub.add_parser(name)
        p.add_argument("--binary", required=True, help="our encoder (x86 release build)")
        p.add_argument("--presets-dir", default=str(PRESETS_DIR))
        p.add_argument("--workers", type=int, default=DEFAULT_WORKERS)
        p.add_argument("--binary-for", action="append", default=[], metavar="POINT=PATH",
                       help="measure one of our points on another build")
        p.add_argument("--out", default=str(Path(__file__).resolve().parents[2]
                                            / "docs/results"))
        if name in ("measure", "site"):
            p.add_argument("--prebuilt", help="score our points from the streams in this "
                           "directory where present (encode-plan, run elsewhere)")
        if name == "encode-plan":
            p.add_argument("--points", required=True, help="comma-separated points of ours")
        if name in ("measure", "site"):
            p.add_argument("--clips", help="comma-separated chart clips (default: all)")
            p.add_argument("--rungs", help="comma-separated 720p ladder rungs (default: the "
                           "whole ladder)")
        if name == "measure":
            p.add_argument("--points", help="comma-separated SVC points (default: all)")
            p.add_argument("--part", help="I/N: the I-th of N class-balanced clip parts")
            p.add_argument("--no-lines", action="store_true",
                           help="skip the zero lines and single-layer AV1 / VP9")
        if name in ("plan", "site"):
            p.add_argument("--points", help="comma-separated SVC points (default: all)")
        if name == "site":
            p.add_argument("--timing", action="append", default=[], metavar="MACHINE=FILE",
                           help="a timing machine's summary (tools/dev/svc_timing.py)")
    args = parser.parse_args(argv)
    {"measure": measure, "plan": write_plan, "site": site,
     "encode-plan": encode_plan}[args.command](args)


if __name__ == "__main__":
    main(sys.argv[1:])

#!/usr/bin/env python3
"""Landing conformance check: our streams decode bit-exactly everywhere.

Correctness and evaluation are separate tasks (CLAUDE.md "Testing").
Evaluation (screens, boards, sweeps, charts, tune) only encodes and scores
the encoder's reconstruction; this check is where conformance is proved, on
every change that can alter a stream (tools/dev/land.sh runs it when the
candidate reaches nc-cli, i.e. any encoder, codec, DSP or embedded-preset
change) and on demand:

    tools/ci/landing_conformance.py [--codecs h264,av1] [--workers 8] [--param a.b=1 ...]

`--param` adds encoder parameters to every case: a lever that lands off by
default is checked this way before it lands (the shipped presets alone never
switch it on).

For every shipped preset of every codec (`medium`, its Default, plus the
codec's presets/<codec>/*.toml) it encodes a few short streams of real content that
exercise the risky tools, then requires each to decode bit-exactly, frame
by frame, against the encoder's reconstruction of the pictures shown, with
both standard decoders and our own (nceval.conformance.gate_stream):

    H.264 JM + ffmpeg    HEVC HM + ffmpeg    VVC VVdeC + ffmpeg
    AV1 aomdec + dav1d (ffmpeg)    VP9 vpxdec + ffmpeg    AV2 avmdec + dav2d

    main     CBR at a comfortable rate, one key: the preset's coding tools
    fixedqp  `--qp` (the codec's fixed-QP profile) with a key every KEY_PERIOD frames
    still    a still low-light scene in CBR, keys every STILL_KEY_PERIOD frames,
             with `structure.secondary_min_depth` 0: the first high-quality
             frame after each key predicts from that key as its second
             reference (the unified structure's plan; AV2 named a slot the
             key had not filled there, 2026-11-15); every preset since
             2026-11-21 (VVC Slow's RD partition search mismatched only here)
    stillqp  `still` at a fixed quantizer
    starved  CBR far below the content's rate with a key every KEY_PERIOD
             frames (keys under a starved budget) over a source that
             freezes for FREEZE_FRAMES frames (frame holds)
    layers   three temporal layers in CBR, keys interrupting the mini-GOPs
    layerssecond  `layers` with fixed L1T3 and the second reference on every frame
             (`refs.second` 1), medium, in the codecs that keep it beside temporal
             layers (`CodecBackend::SECOND_REFERENCE_WITH_LAYERS`): T1 and T2 frames
             predict from the base layer's high-quality frame (the `layers` case
             already carries the unified plan where a preset has it on)
    contextchain2, contextchain3  fixed L1T2 / L1T3 with the upper layers'
             entropy-context chain restarting every section (`layers.context_chain`
             1), medium, in the codecs that carry it (AV1): each top-layer picture
             loads the CDFs the previous one saved in a spare slot; every operating
             point (the base layer alone included) decodes as before
    delayed  a frame of delay (`structure.delay_frames`, off in every preset) whose pattern
             the encoder chooses, medium, in the codecs that offer it: CBR, keys every
             PATTERNS_KEY_PERIOD frames, over a freeze
    pairs    a frame of delay, coded in pairs throughout (`structure.pattern` 4), medium, in the codecs that offer it (H.264, HEVC, VVC, AV1, AV2, VP9): CBR, keys every PAIRS_KEY_PERIOD
             frames, over SMALL's freeze, so pairs stop and start again
    pairdrops  `pairs` at DROP_BPP with `--frame-drop` and a short buffer: pictures between
             two anchors are dropped, and what stands in for one shows its anchor
    patterns  a frame of delay in three temporal layers whose pattern (flat, L1T2, L1T3,
             pairs, layered pairs) changes at random (`rate.structure_explore_seed`), medium,
             in the same codecs: CBR, keys every PATTERNS_KEY_PERIOD frames, over a freeze
    delayedkeys  `patterns` with keys scheduled, requested (`--keyframe`) and by a changed
             interval (`--key-interval-change`), medium, in the same codecs: every decoder
             also starts at each key, with nothing before it, and shows the same pictures
             (`key_start_fault`)
    anchors  rare keys with anchors between them (`ltr.anchor_interval`), medium: every
             decoder is also given each key with the stream from a later anchor on, all
             between the two left out, and shows the same pictures (`anchor_start_fault`)
    smallanchors  the same with small anchors (`ltr.anchor_levels` 2), which read the last
             anchor: it is given too
    refresh  intra refresh instead of periodic keys, in CBR (not VP9/AV2)
    refreshloss  `refresh` without frame holds, one coded unit left out: every
             standard decoder that decodes on past a lost reference shows the
             reconstruction from two sweeps after the loss (nceval.refresh_loss)
    refreshlosspairs, refreshlosslayered, refreshlosspatterns  `refreshloss` with a frame of
             delay, in pairs, in layered pairs, and in patterns that change at random, medium
    large    `main` on a few 720-line frames (largest blocks, long vectors)
    farqp    fixed quantizer, one key, on a generated fixed-camera picture over
             1024 wide whose windows flicker (FLICKER): the key stays the held
             second reference, its scaled seed reaches the picture's size in
             both directions, and the difference between two such vectors
             passes what AV1 and VP9 can code (±2048 samples). AV1 Slow wrote
             one in the 2026-11-24 benchmark (ControlledBurn, fixed in
             f5e4eff99); this case mismatches on the build before it
    widefarqp  `farqp` on a picture over 2048 wide: the same seed passes the
             largest vector AV1 and VP9 can code (the AV1 backend aborted on it
             before `CodecBackend::VECTOR_REACH`)
    timed    capture timestamps with skipped captures (a live sender that cannot
             keep up, `--timestamps`), three temporal layers, keys every
             TIMED_KEY_PERIOD nominal frames of capture time (medium preset)
    switch   adaptive resolution (codecs with scaled references): one key, a
             starved rate that switches to half size, then a rate rise so the
             first high-quality frame after the switch codes detail and
             predicts from the one before it, still held at full size (its
             second reference, scaled MC)
    switchpairs, switchlayered, switchpatterns  `switch` with a frame of delay,
             in pairs, in layered pairs (each must have a picture between two
             anchors that predicts from another size), and in patterns that
             change at random; the size must change between mini-GOPs

A spatial preset (presets/<codec>/l2-*.toml, l3-*.toml: two or three layers)
is checked as SVC instead (`--scalability LnTm --preset <speed>`): LnT1 and LnT3 at two rates on three clips, every
operating point of each stream decoded by dav1d, aomdec and ours
(gate_av1_operating_points), or for VP9 the full stream and the base-only
stream after the superframe strip by vpxdec, ffmpeg and ours
(gate_vp9_operating_points). Some streams of both have a frame of delay too
(SVC_DELAYED_RATES).

No picture width is a multiple of 8 (cropping in every codec). A stream
whose bytes already passed both standard decoders (the verified-stream
cache, nceval.gatepolicy; for spatial streams every operating point,
nceval.conformance.gate_operating_points) is only decoded by ours, so an
unchanged encoder costs little. Each run codes into its own directory under the work
directory, deleted when every stream passes; a failure keeps it and prints
the command that reproduces each failing stream. The encoder binary comes
from NC_NANOCODEC_BIN (default target/release).
"""

from __future__ import annotations

import argparse
import csv
import os
import shutil
import subprocess
import sys
import tempfile
import time
from collections.abc import Callable
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from pathlib import Path

import numpy as np

REPO_ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO_ROOT / "eval"))

from nceval.codecs import Codec  # noqa: E402
from nceval.config import Paths, find_tool, load_paths  # noqa: E402
from nceval.conformance import gate_operating_points, gate_stream  # noqa: E402
from nceval.display import switched_format  # noqa: E402
from nceval.encoders.nanocodec import (MEDIUM, preset_cli_args, preset_path,  # noqa: E402
                                       shipped_presets)
from nceval.framepipe import ProcessFailed  # noqa: E402
from nceval.framestats import (  # noqa: E402
    UNCODED_FRAME_TYPES,
    picture_index,
    picture_references,
)
from nceval.metrics import StreamSpec  # noqa: E402
from nceval.point import run_point  # noqa: E402
from nceval.refresh_loss import IVF_HEADER_BYTES, annexb_units, check_recovery  # noqa: E402
from nceval.svcbase import ivf_frames, write_ivf  # noqa: E402
from nceval.yuv import SwitchedFormat, YuvFormat  # noqa: E402

CODECS = (Codec.H264, Codec.HEVC, Codec.VVC, Codec.AV1, Codec.VP9, Codec.AV2)
PRESETS_DIR = REPO_ROOT / "crates/nc-encoder/presets"
#: The PC's per-agent cap (CLAUDE.md "Working in parallel"); on the build box
#: (NC_REMOTE_BOX, land.sh verify) the box's cores.
MAX_WORKERS = (os.cpu_count() or 8) if os.environ.get("NC_REMOTE_BOX") else 8
DEFAULT_WORKERS = 4
FPS = 30
SOURCE_STEP = 2  # every second source frame: more motion per coded frame


@dataclass(frozen=True)
class Shape:
    """A crop of a crowd scene (real motion and texture), frozen on one frame
    from `freeze_start` for `freeze_frames` frames: nothing changes there, so
    the encoder holds frames."""
    width: int
    height: int
    frames: int
    source: str
    source_size: tuple[int, int]
    origin: tuple[int, int]
    freeze_start: int = 0
    freeze_frames: int = 0

    @property
    def fmt(self) -> YuvFormat:
        return YuvFormat(self.width, self.height)

    @property
    def generated(self) -> bool:
        """Whether the clip is made here (`flicker_clip`), not cut from a source."""
        return not self.source


# Not a multiple of 8 in either dimension.
SMALL = Shape(330, 186, 30, "clips/main/crowd_mot17_09.yuv", (1280, 720), (400, 260), 12, 8)
# SMALL's picture for long enough to pass through every temporal pattern.
PATTERNS = Shape(330, 186, 90, "clips/main/crowd_mot17_09.yuv", (1280, 720), (400, 260), 12, 8)
# 720 lines of a 1884-wide clip, 1282 wide.
LARGE = Shape(1282, 720, 6, "clips/main/crowd_mot20_06.yuv", (1884, 720), (300, 0))
# Unaligned in both dimensions, and so is its half size (235x131 rounds up to 236x132).
SWITCH = Shape(470, 262, 41, "clips/main/crowd_mot20_06.yuv", (1884, 720), (300, 200))
# The generated flicker picture (`flicker_clip`): wider than the 1024 samples at
# which two opposed picture-size vectors pass a 2048-sample difference, and
# FLICKER_FRAMES long (the unfixed build's first uncodable difference came at
# frame 24, once the held key was 23 frames back).
FLICKER_FRAMES = 40
FLICKER = Shape(1282, 362, FLICKER_FRAMES, "", (1282, 362), (0, 0))
# The same picture wider than a 2048-sample vector range.
FLICKER_WIDE = Shape(2562, 362, FLICKER_FRAMES, "", (2562, 362), (0, 0))
# Its windows: their size, the column they start at (far vectors to the left
# must reach from here), the share showing noise each frame, and the dark
# border (the padding a far vector predicts from).
FLICKER_WINDOW = (96, 64)
FLICKER_LEFT, FLICKER_TOP = 800, 16
FLICKER_NOISE_PERCENT = 50
FLICKER_BORDER = 8
FLICKER_SEED = 1
FLICKER_DARK, FLICKER_NOISE = 16, (120, 235)
# Direct 1280x720 slices read in place from clips/main/ (no extra YUV files on disk).
SVC_PAN = Shape(1280, 720, 16, "clips/main/pan_jaad_0101.yuv", (1280, 720), (0, 0))
SVC_LOWLIGHT = Shape(1280, 720, 16, "clips/main/lowlight_city_night.yuv", (1280, 720), (0, 0))
SVC_720P5_CROWD = Shape(1280, 720, 19, "clips/main/crowd_mot17_09.yuv", (1280, 720), (0, 0))
SVC_720P5_PAN = Shape(1280, 720, 19, "clips/main/pan_jaad_0101.yuv", (1280, 720), (0, 0))
SVC_720P5_LOWLIGHT = Shape(
    1280, 720, 19, "clips/main/lowlight_city_night.yuv", (1280, 720), (0, 0)
)
# A still scene at full size, read in place: both keys' first high-quality
# frames (8 frames after each, the start-up cadence) are inside it.
STILL = Shape(1280, 720, 24, "clips/main/lowlight_city_night.yuv", (1280, 720), (0, 0))
STILL_KEY_PERIOD = 12
STILL_PARAMS = ("--param", "structure.secondary_min_depth=0")
SPATIAL_SHAPES = {
    "crowd": SMALL,
    "pan": SVC_PAN,
    "lowlight": SVC_LOWLIGHT,
    "crowd720p5": SVC_720P5_CROWD,
    "pan720p5": SVC_720P5_PAN,
    "lowlight720p5": SVC_720P5_LOWLIGHT,
}
KEY_PERIOD = 8  # starved case: three keys inside the freeze-and-motion clip
LAYER_KEY_PERIOD = 10  # not a multiple of the 4-frame mini-GOP
SVC_KEY_PERIOD = 10
SVC_720P5_KEY_PERIOD = 12  # hits TUs 0 and 12; TUs 6 and 18 are inter 720p5 frames
REFRESH_PERIOD = 5
# Timed case: capture intervals, in nominal frames, repeated over the clip (skips of
# one and two frames between delivered ones), and the key period in nominal frames.
TIMED_GAPS = (1, 2, 1, 1, 3, 1, 2)
TIMED_KEY_PERIOD = 8
NOMINAL_MS = 1000 / FPS
# CBR rates in bits per pixel per frame: comfortable, starved, and between.
MAIN_BPP, STARVED_BPP, MID_BPP = 0.3, 0.02, 0.12
# The `pairdrops` case: too few bits for every picture.
DROP_BPP, DROP_BUFFER_MS = 0.002, 300
#: The fixed-QP case's quantizer per codec scale (`--qp`: the fixed-QP profile,
#: `CodecBackend::FIXED_QP_PARAMS`): mid-range, a key every KEY_PERIOD frames.
FIXED_QP = {"qp": 32, "qindex": 160}
QINDEX_CODECS = (Codec.AV1, Codec.VP9, Codec.AV2)
# Spatial SVC with --frame-drop far below the maximum-quantizer floor (about
# 30 kbps at 720p30), so rate control drops S1 and then whole TUs.
SVC_DROP_BPP = 0.0011
SVC_RATE_BPP = {
    "mid": MID_BPP,
    "starved": STARVED_BPP,
    "drop": SVC_DROP_BPP,
    "s1loss": MID_BPP,
    "s2loss": MID_BPP,
    "pairs": MID_BPP,
    "patterns": MID_BPP,
    "pairdrop": SVC_DROP_BPP,
    "pairs1loss": MID_BPP,
}
# With a frame of delay: units sent out of order, in pairs or in patterns drawn at
# every mini-GOP.
SVC_DELAYED_RATES = ("pairs", "patterns", "pairdrop", "pairs1loss")
# Default-off coding tools that no shipped preset switches on yet, each coded at
# the medium preset, fixed QP with a key every KEY_PERIOD frames:
# - VVC's intra multi-type tree (`vvc.intra_mtt`): rectangles chosen by the key RD
#   search, and planned by the key plan's estimate and coded as planned
#   (docs/handoff/vvc.md "Intra multi-type tree");
# - VVC's intra tools LFNST, CCLM and MIP together, and dependent quantisation
#   with its decisions' beam (docs/handoff/vvc.md "Intra tools");
# - AV1's switchable interpolation filters (`av1.interp_switchable`), every
#   candidate searched, and with the cheap gate (docs/handoff/av1.md
#   "Switchable interpolation filters");
# - VVC's AMVR search (`vvc.amvr_search`), whole- and four-sample vectors
#   (docs/handoff/vvc.md "AMVR search").
OFF_TOOL_ARMS = {
    "intramtt": (Codec.VVC, ("vvc.intra_mtt=2", "planner.key_rd_split=1",
                             "planner.key_rd_shapes=1")),
    "intramttplan": (Codec.VVC, ("vvc.intra_mtt=2", "planner.key_shape_ratio=1.1")),
    "intratools": (Codec.VVC, ("vvc.lfnst=1", "vvc.lfnst_min_levels=1", "vvc.cclm=1",
                               "vvc.mip=1")),
    "depquant": (Codec.VVC, ("vvc.dep_quant=1", "vvc.dep_quant_key_scale=1",
                             "vvc.dep_quant_decide=1")),
    "interp": (Codec.AV1, ("av1.interp_switchable=2",)),
    "interpgate": (Codec.AV1, ("av1.interp_switchable=1", "gate.interp_search_max_gain=0.05")),
    "amvr": (Codec.VVC, ("vvc.amvr_search=2",)),
}
# Codecs without intra refresh (docs/handoff/vp9-av2.md).
NO_INTRA_REFRESH = (Codec.VP9, Codec.AV2)
# Codecs with adaptive resolution (scaled references; docs/handoff/adaptive-resolution.md).
ADAPTIVE_RESOLUTION_CODECS = (Codec.AV1,)
# Codecs that keep the second reference beside temporal layers
# (`CodecBackend::SECOND_REFERENCE_WITH_LAYERS`); the others refuse `refs.second`
# 1 there. docs/analysis/second-reference-beside-layers-2026-12-04.md.
SECOND_REFERENCE_WITH_LAYERS_CODECS = (Codec.H264, Codec.HEVC, Codec.AV1, Codec.VP9, Codec.AV2)
# Codecs that can code a picture before the one shown before it (`CodecBackend::OUTPUT_DELAY`).
OUTPUT_DELAY_CODECS = (Codec.H264, Codec.HEVC, Codec.VVC, Codec.AV1, Codec.AV2, Codec.VP9)
# Even, so the input before a key waits for it and is coded in order.
PAIRS_KEY_PERIOD = 10
PATTERNS_KEY_PERIOD = 47
# A new pattern at every decision point; this seed's draws are of all five.
PATTERNS_EXPLORE = ("rate.structure_explore_seed=5", "rate.structure_explore_stay=0",
                    "rate.structure_explore_flat=0.2")
# The `delayedkeys` case's keys: scheduled, requested on consecutive inputs too, and under
# intervals changed to a longer one, to one already passed, and back.
DELAYED_KEYS_PERIOD = 11
DELAYED_KEYS = ("--keyframe", "5", "--keyframe", "6", "--keyframe", "40",
                "--key-interval-change", "25:30", "--key-interval-change", "57:7",
                "--key-interval-change", "72:25")
# The `anchors` case: the furthest a picture that is no anchor reads its key from is the
# LONGEST_STEP pictures of a layered mini-GOP.
ANCHORS_KEY_PERIOD, ANCHOR_INTERVAL, LONGEST_STEP = 48, 10, 4
# The `smallanchors` case: pictures from one anchor of either kind to the next, and the most
# between those that read the key.
SMALL_ANCHOR_INTERVAL, FAR_ANCHOR_INTERVAL = 5, 20
# Pictures from one base-layer picture to the next in layered pairs, the longest pattern.
LAYERED_PAIRS_PERIOD = 4
# `refreshloss` with a frame of delay, by B pattern (`TemporalPattern`'s codes, or drawn).
DELAYED_REFRESH_LOSS = {"refreshlosspairs": ("structure.pattern=4",),
                        "refreshlosslayered": ("structure.pattern=5",),
                        "refreshlosspatterns": PATTERNS_EXPLORE}
# `switch` with a frame of delay, by B pattern. One layer, as fixed B patterns need in AV1.
DELAYED_SWITCH = {"switchpairs": ("layers.count=1", "structure.pattern=4"),
                  "switchlayered": ("layers.count=1", "structure.pattern=5"),
                  "switchpatterns": ("layers.count=3", *PATTERNS_EXPLORE)}
# Codecs carrying the upper layers' entropy-context chain (`CodecBackend::CONTEXT_CHAIN`).
CONTEXT_CHAIN_CODECS = (Codec.AV1,)
# Switch case: the starved rate, and the frame from which a rate rise lets the
# high-quality frame after the switch (the cadence's base frame SWITCH_RISE_FRAME
# + 7 at the start-up period of 8) code detail.
SWITCH_START_BPP, SWITCH_RISE_BPP = 0.005, 0.026
SWITCH_RISE_FRAME = 33
# Policy and cadence settings that make the short case reach that frame: decide
# on a short window, stay at half size, accept the half size on any evidence, and
# give every high-quality frame a clearly finer quantizer and the second reference.
SWITCH_PARAMS = (
    "resolution.window_seconds=0.1",
    "resolution.dwell_seconds=1",
    "resolution.down_floor_ratio=2",
    "structure.secondary_min_depth=0",
    "rate.cadence_startup_base_boost=12",
)


@dataclass(frozen=True)
class Case:
    codec: Codec
    preset: str
    kind: str

    @property
    def shape(self) -> Shape:
        if self.kind.startswith("svc-"):
            clip_tag = self.kind.split("-")[2]
            return SPATIAL_SHAPES[clip_tag]
        if self.kind.startswith("switch"):
            return SWITCH
        return {"large": LARGE, "patterns": PATTERNS, "delayed": PATTERNS,
                "delayedkeys": PATTERNS, "anchors": PATTERNS,
                "smallanchors": PATTERNS, "still": STILL,
                "stillqp": STILL, "farqp": FLICKER,
                "widefarqp": FLICKER_WIDE}.get(self.kind, SMALL)

    @property
    def rate_controlled(self) -> bool:
        """Every case codes in CBR but the fixed-QP one (`--qp`, no rate log)."""
        return self.kind not in ("fixedqp", "stillqp", "farqp", "widefarqp", *OFF_TOOL_ARMS)

    @property
    def is_spatial(self) -> bool:
        return self.kind.startswith("svc-")

    @property
    def name(self) -> str:
        return f"{self.codec.value}-{self.preset}-{self.kind}"

    def spatial_flags(self, kbps: Callable[[float], str]) -> list[str]:
        """The options of a spatial case but its preset's; `kbps`: a rate in bits per
        pixel as the clip's."""
        _, mode, _, rate_tag = self.kind.split("-")
        bpp = SVC_RATE_BPP[rate_tag]
        # Drop cases gate enhancement-first frame dropping
        # (`decide_unit_drop_layers`): top layers first, then skipped TUs.
        drop = ["--frame-drop"] if rate_tag.endswith("drop") else []
        s1_loss_tu = "6:1" if mode == "480p30_720p5" else "4:1"
        loss = (["--simulate-loss", s1_loss_tu] if rate_tag.endswith("s1loss")
                else ["--simulate-loss", "4:2"] if rate_tag == "s2loss"
                else [])
        # Last, over the layers held fixed: a pattern drawn is a choice.
        delay = []
        if rate_tag in SVC_DELAYED_RATES:
            delay = ["--param", "structure.delay_frames=1"]
        if rate_tag == "patterns":
            delay += ["--param", "layers.adaptive=1",
                      *(arg for pair in PATTERNS_EXPLORE for arg in ("--param", pair))]
        if mode == "480p30_720p5":
            return [*self.preset_args("L2T1"), "--bitrate", kbps(bpp), *drop, *loss,
                    "--intra-period", str(SVC_720P5_KEY_PERIOD),
                    "--param", "spatial.base_scale=0.6666667",
                    "--param", "spatial.enhancement_interval=6", *delay]
        if mode == "l3custom":
            return [*self.preset_args("L3T2"), "--bitrate", kbps(bpp), *drop, *loss,
                    "--intra-period", str(SVC_KEY_PERIOD),
                    "--param", "spatial.s0_scale=0.3333333",
                    "--param", "spatial.s1_scale=0.6666667",
                    "--param", "layers.adaptive=0", *delay]
        return [*self.preset_args(mode.upper()), "--bitrate", kbps(bpp), *drop, *loss,
                "--intra-period", str(SVC_KEY_PERIOD),
                "--param", "layers.adaptive=0", *delay]

    def flags(self) -> list[str]:
        shape = self.shape

        def kbps(bits_per_pixel: float) -> str:
            return str(max(1, round(bits_per_pixel * shape.width * shape.height * FPS / 1000)))
        if self.is_spatial:
            return self.spatial_flags(kbps)
        one_key = ["--intra-period", str(shape.frames * 10)]
        flags = {
            "main": ["--bitrate", kbps(MAIN_BPP), *one_key],
            "large": ["--bitrate", kbps(MAIN_BPP), *one_key],
            "starved": ["--bitrate", kbps(STARVED_BPP), "--intra-period", str(KEY_PERIOD)],
            "layers": ["--bitrate", kbps(MID_BPP), "--intra-period", str(LAYER_KEY_PERIOD),
                       "--temporal-layers", "3"],
            "l1t2": ["--bitrate", kbps(MID_BPP), "--intra-period", str(LAYER_KEY_PERIOD),
                     "--scalability", "L1T2", "--param", "layers.adaptive=0"],
            "l1t3": ["--bitrate", kbps(MID_BPP), "--intra-period", str(LAYER_KEY_PERIOD),
                     "--scalability", "L1T3", "--param", "layers.adaptive=0"],
            "layerssecond": ["--bitrate", kbps(MID_BPP), "--intra-period", str(LAYER_KEY_PERIOD),
                             "--temporal-layers", "3", "--param", "layers.adaptive=0",
                             "--param", "refs.second=1"],
            **{f"contextchain{layers}": ["--bitrate", kbps(MID_BPP), "--intra-period",
                                         str(LAYER_KEY_PERIOD), "--temporal-layers", str(layers),
                                         "--param", "layers.adaptive=0",
                                         "--param", "layers.context_chain=1"]
               for layers in (2, 3)},
            "delayed": ["--bitrate", kbps(MID_BPP), "--intra-period", str(PATTERNS_KEY_PERIOD),
                        "--param", "structure.delay_frames=1"],
            "pairs": ["--bitrate", kbps(MID_BPP), "--intra-period", str(PAIRS_KEY_PERIOD),
                      "--param", "structure.delay_frames=1", "--param", "structure.pattern=4"],
            "pairdrops": ["--bitrate", kbps(DROP_BPP), "--intra-period", str(PAIRS_KEY_PERIOD),
                          "--param", "structure.delay_frames=1", "--param", "structure.pattern=4",
                          "--param", "hold.enable=0",
                          "--frame-drop", "--buffer-ms", str(DROP_BUFFER_MS)],
            "patterns": ["--bitrate", kbps(MID_BPP), "--intra-period", str(PATTERNS_KEY_PERIOD),
                         "--param", "layers.count=3", "--param", "structure.delay_frames=1",
                         *(arg for pair in PATTERNS_EXPLORE for arg in ("--param", pair))],
            "delayedkeys": ["--bitrate", kbps(MID_BPP), "--intra-period",
                            str(DELAYED_KEYS_PERIOD), *DELAYED_KEYS, "--param", "layers.count=3",
                            "--param", "structure.delay_frames=1",
                            *(arg for pair in PATTERNS_EXPLORE for arg in ("--param", pair))],
            "anchors": ["--bitrate", kbps(MID_BPP), "--intra-period", str(ANCHORS_KEY_PERIOD),
                        "--param", f"ltr.anchor_interval={ANCHOR_INTERVAL}",
                        "--param", f"ltr.anchor_max_interval={ANCHOR_INTERVAL}"],
            "smallanchors": ["--bitrate", kbps(MID_BPP), "--intra-period", str(ANCHORS_KEY_PERIOD),
                             "--param", f"ltr.anchor_interval={SMALL_ANCHOR_INTERVAL}",
                             "--param", f"ltr.anchor_max_interval={FAR_ANCHOR_INTERVAL}",
                             "--param", "ltr.anchor_levels=2"],
            "refresh": ["--bitrate", kbps(MID_BPP), "--intra-refresh", str(REFRESH_PERIOD)],
            # Every input coded, so each coded unit is one reconstructed picture.
            "refreshloss": ["--bitrate", kbps(MID_BPP), "--intra-refresh", str(REFRESH_PERIOD),
                            "--param", "hold.enable=0"],
            **{kind: ["--bitrate", kbps(MID_BPP), "--intra-refresh", str(REFRESH_PERIOD),
                      "--param", "hold.enable=0", "--param", "structure.delay_frames=1",
                      *(arg for pair in params for arg in ("--param", pair))]
               for kind, params in DELAYED_REFRESH_LOSS.items()},
            "timed": ["--bitrate", kbps(MID_BPP), "--intra-period", str(TIMED_KEY_PERIOD),
                      "--temporal-layers", "3"],
            **{kind: ["--bitrate", kbps(SWITCH_START_BPP), *one_key, "--rate-change",
                      f"{SWITCH_RISE_FRAME}:{kbps(SWITCH_RISE_BPP)}",
                      *(arg for pair in (*SWITCH_PARAMS, *delay) for arg in ("--param", pair))]
               for kind, delay in (("switch", ()), *(
                   (kind, ("structure.delay_frames=1", *params))
                   for kind, params in DELAYED_SWITCH.items()))},
            "fixedqp": ["--qp", str(FIXED_QP["qindex" if self.codec in QINDEX_CODECS else "qp"]),
                        "--intra-period", str(KEY_PERIOD)],
            "farqp": ["--qp", str(FIXED_QP["qindex" if self.codec in QINDEX_CODECS else "qp"]),
                      *one_key],
            "widefarqp": ["--qp",
                          str(FIXED_QP["qindex" if self.codec in QINDEX_CODECS else "qp"]),
                          *one_key],
            "still": ["--bitrate", kbps(STARVED_BPP), "--intra-period", str(STILL_KEY_PERIOD),
                      *STILL_PARAMS],
            "stillqp": ["--qp", str(FIXED_QP["qindex" if self.codec in QINDEX_CODECS else "qp"]),
                        "--intra-period", str(STILL_KEY_PERIOD), *STILL_PARAMS],
            **{kind: ["--qp", str(FIXED_QP["qp"]), "--intra-period", str(KEY_PERIOD),
                      *(arg for pair in params for arg in ("--param", pair))]
               for kind, (_, params) in OFF_TOOL_ARMS.items()},
        }[self.kind]
        return [*preset_cli_args(self.codec, self.preset), *flags]

    def preset_args(self, mode: str) -> tuple[str, ...]:
        """The preset's options in scalability `mode` (a spatial preset's own
        file at that mode; any other preset plus `--scalability mode`)."""
        if spatial_layers(self.codec, self.preset) > 1:
            return preset_cli_args(self.codec, self.preset, mode=mode)
        return ("--scalability", mode, *preset_cli_args(self.codec, self.preset))


def preset_setting(codec: Codec, preset: str, name: str) -> float | None:
    """The value a preset file sets for parameter `name` (its last setting),
    or None where it sets none (medium: the codec's built-in Default)."""
    path = preset_path(PRESETS_DIR, codec, preset)
    if preset == MEDIUM or not path.is_file():
        return None
    value = None
    for line in path.read_text().splitlines():
        setting = line.split("#")[0].replace(" ", "")
        if setting.startswith(f"{name}="):
            value = float(setting.split("=")[1])
    return value


def spatial_layers(codec: Codec, preset: str) -> int:
    """The spatial layer count a preset codes (presets/<codec>/l2-*.toml, l3-*.toml:
    2 or 3; 1 for every other preset). A spatial preset's streams are checked at
    every operating point (the svc- cases), not as single-layer streams."""
    return int(preset_setting(codec, preset, "spatial.layers") or 1)


def cases(codecs: list[Codec]) -> list[Case]:
    kinds = ("main", "starved", "layers", "refresh", "refreshloss", "large", "fixedqp", "still",
             "stillqp", "farqp", "widefarqp")
    base = [Case(codec, preset, kind) for codec in codecs for preset in shipped_presets(codec)
            if spatial_layers(codec, preset) == 1
            for kind in kinds
            if not (kind.startswith("refresh") and codec in NO_INTRA_REFRESH)]
    base += [Case(codec, MEDIUM, kind) for codec in codecs for kind in ("timed", "anchors", "smallanchors")]
    base += [Case(codec, MEDIUM, "layerssecond") for codec in codecs
             if codec in SECOND_REFERENCE_WITH_LAYERS_CODECS]
    base += [Case(codec, MEDIUM, f"contextchain{layers}") for codec in codecs
             if codec in CONTEXT_CHAIN_CODECS for layers in (2, 3)]
    base += [Case(codec, MEDIUM, kind) for codec in codecs if codec in OUTPUT_DELAY_CODECS
             for kind in ("delayed", "pairs", "pairdrops", "patterns", "delayedkeys")]
    base += [Case(codec, MEDIUM, kind) for codec in codecs
             if codec in OUTPUT_DELAY_CODECS and codec not in NO_INTRA_REFRESH
             for kind in DELAYED_REFRESH_LOSS]
    base += [Case(codec, MEDIUM, kind) for kind, (codec, _) in OFF_TOOL_ARMS.items()
             if codec in codecs]
    base += [Case(codec, preset, kind) for codec in codecs
             if codec in ADAPTIVE_RESOLUTION_CODECS
             for preset in shipped_presets(codec) if spatial_layers(codec, preset) == 1
             for kind in ("switch", *DELAYED_SWITCH)]
    # Spatial presets (l2-*, l3-*): LnT1, LnT3, LnT1_KEY, and LnT3_KEY
    # at their own layer count n, every operating point.
    base += [Case(codec, preset, f"svc-l{layers}{mode}-{clip}-{rate}")
             for codec in codecs for preset in shipped_presets(codec)
             if (layers := spatial_layers(codec, preset)) > 1
             for mode in ("t1", "t3", "t1_key", "t3_key")
             for clip in ("crowd", "pan", "lowlight")
             for rate in ("mid", "starved")]
    for svc_codec in (Codec.AV1, Codec.VP9):
        if svc_codec in codecs:
            base += [Case(svc_codec, MEDIUM, "l1t2"),
                     Case(svc_codec, MEDIUM, "l1t3")]
            # (L2T1..L2T3, L3T1..L3T3, L2T1_KEY..L3T3_KEY) x 3 clips x 2 rates +
            # (480p30 + 720p5) x 2 clips x 2 rates, custom 3-layer scales,
            # frame-dropping, and S1 / S2 loss repair cases.
            base += [Case(svc_codec, MEDIUM, f"svc-{mode}-{clip}-{rate}")
                     for mode in ("l2t1", "l2t2", "l2t3",
                                  "l3t1", "l3t2", "l3t3",
                                  "l2t1_key", "l2t2_key", "l2t3_key",
                                  "l3t1_key", "l3t2_key", "l3t3_key")
                     for clip in ("crowd", "pan", "lowlight")
                     for rate in ("mid", "starved")]
            base += [Case(svc_codec, MEDIUM, f"svc-480p30_720p5-{clip}-{rate}")
                     for clip in ("crowd720p5", "pan720p5")
                     for rate in ("mid", "starved")]
            base += [Case(svc_codec, MEDIUM, "svc-l2t2-pan-drop"),
                     Case(svc_codec, MEDIUM, "svc-480p30_720p5-pan720p5-drop"),
                     Case(svc_codec, MEDIUM, "svc-l2t2-crowd-s1loss"),
                     Case(svc_codec, MEDIUM, "svc-480p30_720p5-crowd720p5-s1loss"),
                     Case(svc_codec, MEDIUM, "svc-l3t2-pan-drop"),
                     Case(svc_codec, MEDIUM, "svc-l3t2-crowd-s1loss"),
                     Case(svc_codec, MEDIUM, "svc-l3t2-crowd-s2loss"),
                     Case(svc_codec, MEDIUM, "svc-l2t2_key-pan-drop"),
                     Case(svc_codec, MEDIUM, "svc-l2t2_key-crowd-s1loss"),
                     Case(svc_codec, MEDIUM, "svc-l3t2_key-pan-drop"),
                     Case(svc_codec, MEDIUM, "svc-l3t2_key-crowd-s1loss"),
                     Case(svc_codec, MEDIUM, "svc-l3t2_key-crowd-s2loss"),
                     Case(svc_codec, MEDIUM, "svc-l3custom-pan-mid")]
            base += [Case(svc_codec, MEDIUM, f"svc-{mode}-{clip}-{rate}")
                     for mode in ("l2t1", "l3t1", "l2t1_key", "l3t1_key")
                     for clip, rate in (("crowd", "pairs"), ("pan", "pairdrop"),
                                        ("crowd", "pairs1loss"))]
            base += [Case(svc_codec, MEDIUM, f"svc-{mode}-lowlight-patterns")
                     for mode in ("l2t1", "l3t3", "l2t3_key")]
            base += [Case(svc_codec, MEDIUM, "svc-480p30_720p5-pan720p5-pairs"),
                     Case(svc_codec, MEDIUM, "svc-480p30_720p5-crowd720p5-pairs1loss")]
    return base


def flicker_clip(shape: Shape) -> bytes:
    """A fixed camera on a smooth bright picture inside a dark border; from the
    second frame its right part is a grid of windows, each dark or fresh noise
    anew every frame. The smooth key codes better than any later frame, so it
    stays the held second reference; a window gone dark is predicted best from
    the padding, which a vector scaled by the key's distance reaches on either
    side."""
    rng = np.random.default_rng(FLICKER_SEED)
    width, height = shape.width, shape.height
    xx, yy = np.meshgrid(np.arange(width), np.arange(height))
    still = (140 + 70 * np.sin(xx / 50.0) * np.sin(yy / 40.0)).astype(np.uint8)
    edge = FLICKER_BORDER
    still[:edge] = still[-edge:] = FLICKER_DARK
    still[:, :edge] = still[:, -edge:] = FLICKER_DARK
    window_w, window_h = FLICKER_WINDOW
    chroma = bytes([128]) * (width // 2 * (height // 2) * 2)
    out = bytearray()
    for frame in range(shape.frames):
        luma = still.copy()
        if frame:
            for top in range(FLICKER_TOP, height - window_h - edge, window_h):
                for left in range(FLICKER_LEFT, width - window_w - edge, window_w):
                    noise = rng.integers(0, 100) < FLICKER_NOISE_PERCENT
                    luma[top:top + window_h, left:left + window_w] = (
                        rng.integers(*FLICKER_NOISE, (window_h, window_w), dtype=np.uint8)
                        if noise else FLICKER_DARK)
        out += luma.tobytes() + chroma
    return bytes(out)


def source_clip(shape: Shape, paths: Paths, directory: Path) -> Path:
    """The shape's crop as a small YUV file (cached; a few MB), or the source
    file itself when read uncropped at full frame size."""
    if not shape.generated and ((shape.width, shape.height) == shape.source_size
                                and shape.freeze_frames == 0):
        return paths.data_root / shape.source
    path = directory / f"landing_{shape.width}x{shape.height}_{shape.frames}f.yuv"
    if path.is_file():
        return path
    if shape.generated:
        temporary = path.with_suffix(".partial")
        temporary.write_bytes(flicker_clip(shape))
        temporary.replace(path)
        return path
    sw, sh = shape.source_size
    frame_bytes = sw * sh * 3 // 2
    x0, y0 = shape.origin
    out = bytearray()
    with (paths.data_root / shape.source).open("rb") as source:
        for i in range(shape.frames):
            moving = (i if i < shape.freeze_start else
                      max(shape.freeze_start - 1, i - shape.freeze_frames))
            source.seek(moving * SOURCE_STEP * frame_bytes)
            data = np.frombuffer(source.read(frame_bytes), dtype=np.uint8)
            luma = data[:sw * sh].reshape(sh, sw)
            chroma = data[sw * sh:].reshape(2, sh // 2, sw // 2)
            out += luma[y0:y0 + shape.height, x0:x0 + shape.width].tobytes()
            for plane in chroma:
                out += plane[y0 // 2:(y0 + shape.height) // 2,
                             x0 // 2:(x0 + shape.width) // 2].tobytes()
    temporary = path.with_suffix(".partial")
    temporary.write_bytes(bytes(out))
    temporary.replace(path)
    return path


def timestamps_file(frames: int, directory: Path) -> Path:
    """A capture timestamp file (`--timestamps`, mkvmerge v2) for `frames` delivered
    frames TIMED_GAPS nominal intervals apart."""
    path = directory / f"timed_{frames}f.txt"
    if not path.is_file():
        times, at = [], 0
        for i in range(frames):
            times.append(f"{at * NOMINAL_MS:.3f}")
            at += TIMED_GAPS[i % len(TIMED_GAPS)]
        path.write_text("# timestamp format v2\n" + "\n".join(times) + "\n")
    return path


@dataclass
class Outcome:
    case: Case
    passed: bool
    reason: str = ""
    repro: str = ""
    uncoded: int = 0  # input frames held or dropped (rate log)


def run_case(case: Case, clips: dict[Shape, Path], binary: Path, paths: Paths,
             work: Path, params: tuple[str, ...] = ()) -> Outcome:
    shape, clip = case.shape, clips[case.shape]
    stream = work / f"{case.name}{case.codec.bitstream_suffix}"
    rate_log = work / f"{case.name}.rate.csv" if case.rate_controlled else None
    layer_md5 = work / f"{case.name}.layers.csv" if case.is_spatial else None
    extra = ["--layer-md5", str(layer_md5)] if layer_md5 is not None else []
    extra += [arg for pair in params for arg in ("--param", pair)]
    if case.kind == "timed":
        extra += ["--timestamps", str(timestamps_file(shape.frames, work))]

    def command(recon: str, recon_flag: str = "--display-recon") -> list[str]:
        return [str(binary), "encode", "--codec", case.codec.value, "--input", str(clip),
                "--width", str(shape.width), "--height", str(shape.height), "--fps", str(FPS),
                "--frames", str(shape.frames), *case.flags(),
                *(["--rate-log", str(rate_log)] if rate_log else []), *extra, "--output", str(stream), recon_flag, recon]
    repro = " ".join(command("recon.yuv"))
    if case.kind.startswith("refreshloss"):
        return run_refresh_loss(case, stream, rate_log, work, paths, command)
    spec = StreamSpec(reference=clip, fmt=shape.fmt, frames=shape.frames, fps=FPS, paths=None)
    # A VP9 spatial stream shows every layer's frame (ffmpeg outputs them all,
    # vpxdec a unit's last): the standard decoders check it, whole and at each
    # operating point, in gate_vp9_operating_points; here ours alone.
    vp9_spatial = case.is_spatial and case.codec is Codec.VP9
    try:
        result = run_point(command, stream, case.codec, spec, paths, own_decoder=binary,
                           rate_log=rate_log, layer_md5=layer_md5, standard=not vp9_spatial)
    except ProcessFailed as err:
        return Outcome(case, False, f"encode: {err}", repro)
    uncoded = 0
    choices: list[str] = []
    if rate_log is not None:
        with rate_log.open(newline="") as log:
            rows = list(csv.DictReader(log))
        uncoded = sum(row["type"] in UNCODED_FRAME_TYPES for row in rows)
        choices = [row["structure_choice"] for row in rows if row["structure_choice"]]
    if not result.gate.passed:
        return Outcome(case, False, result.gate.reason, repro)
    if case.kind in DELAYED_SWITCH and (fault := switch_fault(case, rate_log)):
        return Outcome(case, False, fault, repro)
    # What the case is for: an automatic choice stuck on one pattern decodes too.
    if case.kind == "delayed" and len(set(choices)) < 2:
        return Outcome(case, False, f"the pattern never changed: {set(choices)}", repro)
    if case.kind == "delayedkeys" and (fault := key_start_fault(
            case, stream, rate_log, result.gate.frame_hashes, binary, paths)):
        return Outcome(case, False, fault, repro)
    if case.kind in ("anchors", "smallanchors") and (fault := anchor_start_fault(
            case, stream, rate_log, result.gate.frame_hashes, binary, paths)):
        return Outcome(case, False, fault, repro)
    if layer_md5 is not None:
        op_gate = gate_operating_points(case.codec, stream, layer_md5, paths, own_decoder=binary)
        if not op_gate.passed:
            return Outcome(case, False, op_gate.reason, repro)
    if case.kind in ("l1t2", "l1t3"):
        t_layers = 2 if case.kind == "l1t2" else 3
        t_gate = _gate_temporal_substreams(case, stream, rate_log, result.gate.frame_hashes,
                                           t_layers, binary, paths, work)
        if t_gate:
            return Outcome(case, False, t_gate, repro)
    return Outcome(case, True, uncoded=uncoded)


def key_start_fault(case: Case, stream: Path, rate_log: Path, hashes: list[str],
                    binary: Path, paths: Paths) -> str:
    """What is wrong where a decoder starts at a key of `stream`, whose decode as a whole
    gave the per-frame `hashes` ("": nothing): the stream from each key's unit on must
    decode to the same pictures, in every decoder."""
    rows = coded_rows(rate_log)
    keys = [at for at, row in enumerate(rows) if row["type"] == "Key"]
    if len(keys) < len(DELAYED_KEYS) // 2:
        return f"only {len(keys)} keys, so little was checked"
    # Every picture coded before a key is shown before it: as many are left to show.
    return parts_fault(case, stream, len(rows), hashes, [[*range(at, len(rows))] for at in keys[1:]],
                       binary, paths)


def anchor_start_fault(case: Case, stream: Path, rate_log: Path, hashes: list[str],
                       binary: Path, paths: Paths) -> str:
    """What is wrong where a decoder goes from a key of `stream` straight to an anchor after
    it ("": nothing), as `key_start_fault`. An anchor is a picture that reads its key alone,
    from further than any other does; a small one reads the last anchor so (and the key, where
    pictures have a second reference)."""
    rows = coded_rows(rate_log)
    parts, key, anchor = [], 0, 0
    for at, row in enumerate(rows):
        if row["type"] == "Key":
            key = anchor = at
            continue
        reads = set(picture_references(row))
        if reads == {picture_index(rows[key])} and at - key > LONGEST_STEP:
            anchor = at
            parts.append([key, *range(at, len(rows))])
        elif (at - anchor > LONGEST_STEP and picture_index(rows[anchor]) in reads
              and reads <= {picture_index(rows[key]), picture_index(rows[anchor])}):
            parts.append([key, anchor, *range(at, len(rows))])
    if case.kind == "smallanchors" and sum(part[2] > part[1] + 1 for part in parts) < 2:
        return "hardly any small anchors, so little was checked"
    if len(parts) < 2 * (ANCHORS_KEY_PERIOD // ANCHOR_INTERVAL - 1):
        return f"only {len(parts)} anchors, so little was checked"
    return parts_fault(case, stream, len(rows), hashes, parts, binary, paths)


def coded_rows(rate_log: Path) -> list[dict[str, str]]:
    """The rate log's rows of coded pictures."""
    with rate_log.open(newline="") as log:
        return [row for row in csv.DictReader(log) if row["type"] not in UNCODED_FRAME_TYPES]


def parts_fault(case: Case, stream: Path, pictures: int, hashes: list[str],
                parts: list[list[int]], binary: Path, paths: Paths) -> str:
    """What is wrong in the decode of `parts` of `stream`, each the units of the pictures it
    keeps ("": nothing): they must show what they do in the whole stream of `pictures`."""
    if pictures != len(hashes):
        return f"{pictures} pictures coded, {len(hashes)} decoded"
    data = stream.read_bytes()
    ivf = case.codec in QINDEX_CODECS
    units = ivf_frames(data) if ivf else annexb_units(data, case.codec)
    if len(units) != pictures:
        return f"{len(units)} units of {pictures} pictures"
    path = stream.with_name(f"{stream.stem}.part{stream.suffix}")
    for kept in parts:
        name = f"pictures {kept[0]}, {kept[1]}.." if len(kept) > 1 else f"picture {kept[0]}"
        if ivf:
            write_ivf(path, data[:IVF_HEADER_BYTES], [units[at] for at in kept])
        else:
            path.write_bytes(b"".join(units[at] for at in kept))
        gate = gate_stream(path, case.codec, case.shape.fmt, len(kept), paths, own_decoder=binary)
        if not gate.passed:
            return f"{name} alone: {gate.reason}"
        if gate.frame_hashes != [hashes[at] for at in kept]:
            return f"{name} alone: other pictures than in the whole stream"
    path.unlink(missing_ok=True)
    return ""


def switch_fault(case: Case, rate_log: Path) -> str:
    """What is missing or wrong in how a DELAYED_SWITCH case's stream changes size ("":
    nothing): it has to, between mini-GOPs, and in pairs to be predicted across."""
    with rate_log.open(newline="") as log:
        rows = [row for row in csv.DictReader(log) if row["type"] not in UNCODED_FRAME_TYPES]
    sizes = {picture_index(row): (row["width"], row["height"]) for row in rows}
    if len(set(sizes.values())) < 2:
        return "the coded size never changed, so nothing was checked"
    def changes(order: list[int]) -> int:
        return sum(sizes[a] != sizes[b] for a, b in zip(order, order[1:]))
    if changes(sorted(sizes)) != changes(list(sizes)):
        return "the coded size changed within a mini-GOP"
    across = any(max(references) > picture_index(row)
                 and any(sizes[r] != sizes[picture_index(row)] for r in references)
                 for row in rows if (references := picture_references(row)))
    if case.kind != "switchpatterns" and not across:
        return "no picture between two anchors predicts from another size"
    return ""


def run_refresh_loss(case: Case, stream: Path, rate_log: Path, work: Path, paths: Paths,
                     command) -> Outcome:
    """The `refreshloss` case: encode with every coded picture's
    reconstruction, lose one unit, and check the recovery
    (nceval.refresh_loss)."""
    recon = work / f"{case.name}.recon.yuv"
    encode = command(str(recon), "--recon")
    repro = " ".join(encode)
    done = subprocess.run(encode, stdin=subprocess.DEVNULL, capture_output=True, text=True)
    if done.returncode != 0:
        return Outcome(case, False, f"encode: {done.stderr.strip()[-300:]}", repro)
    try:
        with rate_log.open(newline="") as log:
            types = [row["type"] for row in csv.DictReader(log)]
        result = check_recovery(case.codec, stream, (recon, types), case.shape.fmt.frame_size,
                                REFRESH_PERIOD, paths, work,
                                longest_step=LAYERED_PAIRS_PERIOD if case.kind != "refreshloss"
                                else 1)
    finally:
        recon.unlink(missing_ok=True)
    return Outcome(case, result.passed, result.reason, repro)


def _gate_temporal_substreams(case: Case, stream: Path, rate_log: Path,
                              full_hashes: list[str], t_layers: int,
                              binary: Path, paths: Paths, work: Path) -> str:
    """Verify `nanocodec extract --temporal-layers` sub-streams for L1T2/L1T3."""
    listed = subprocess.run(
        [str(binary), "extract", "--codec", case.codec.value,
         "--temporal-layers", str(t_layers), "--list", "--input", str(stream)],
        stdin=subprocess.DEVNULL, capture_output=True, text=True)
    if listed.returncode != 0:
        return f"extract --list failed: {listed.stderr.strip()}"
    pkt_layers = [int(line) for line in listed.stdout.splitlines() if line.strip()]
    if len(pkt_layers) != len(full_hashes):
        return f"extract --list reported {len(pkt_layers)} packets, expected {len(full_hashes)}"
    with rate_log.open(newline="") as log:
        coded_rows = [row for row in csv.DictReader(log) if row["type"] not in UNCODED_FRAME_TYPES]
    fmt = case.shape.fmt
    for max_tl in range(t_layers - 1):
        sub = work / f"{case.name}.max_t{max_tl}{case.codec.bitstream_suffix}"
        extracted = subprocess.run(
            [str(binary), "extract", "--codec", case.codec.value,
             "--temporal-layers", str(t_layers), "--max-layer", str(max_tl),
             "--input", str(stream), "--output", str(sub)],
            stdin=subprocess.DEVNULL, capture_output=True, text=True)
        if extracted.returncode != 0:
            return f"extract --max-layer {max_tl} failed: {extracted.stderr.strip()}"
        kept_hashes = [h for h, tl in zip(full_hashes, pkt_layers) if tl <= max_tl]
        if len(kept_hashes) == len(full_hashes):
            return f"max_t{max_tl}: no picture lies above the layer, so nothing was checked"
        kept_sizes = [(int(r["width"]), int(r["height"]))
                      for r, tl in zip(coded_rows, pkt_layers) if tl <= max_tl]
        sub_sizes: SwitchedFormat | None = None
        if kept_sizes and any(sz != (fmt.width, fmt.height) for sz in kept_sizes):
            sw = switched_format(kept_sizes)
            sub_sizes = sw if isinstance(sw, SwitchedFormat) else SwitchedFormat(sw, ())
        sub_gate = gate_stream(sub, case.codec, fmt, len(kept_hashes), paths,
                               own_decoder=binary, coded_sizes=sub_sizes)
        if not sub_gate.passed:
            return f"max_t{max_tl}: {sub_gate.reason}"
        if sub_gate.frame_hashes != kept_hashes:
            return f"max_t{max_tl}: extracted decode differs from full stream's kept frames"
    return ""


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--codecs", default=",".join(c.value for c in CODECS))
    parser.add_argument("--workers", type=int, default=DEFAULT_WORKERS)
    parser.add_argument("--param", action="append", default=[],
                        help="name=value added to every case (a lever that lands off)")
    parser.add_argument("--list-clips", action="store_true",
                        help="print the source clips the cases read (for a run on another "
                             "machine: land.sh's verify on the build box) and exit")
    args = parser.parse_args(argv)
    if args.list_clips:
        paths = load_paths()
        shapes = dict.fromkeys([SMALL, LARGE, *(c.shape for c in cases(
            [Codec(c) for c in args.codecs.split(",")]))])
        print("\n".join(sorted({str(paths.data_root / s.source) for s in shapes
                                if not s.generated})))
        return 0
    if not 1 <= args.workers <= MAX_WORKERS:
        parser.error(f"--workers must be 1..{MAX_WORKERS}")
    started = time.monotonic()
    paths = load_paths()
    binary = find_tool("nanocodec", paths)
    shared = paths.work / "landing-conformance"  # the source crops, shared by runs
    shared.mkdir(parents=True, exist_ok=True)
    todo = cases([Codec(c) for c in args.codecs.split(",")])
    shapes_needed = dict.fromkeys([SMALL, LARGE, *(c.shape for c in todo)])
    clips = {shape: source_clip(shape, paths, shared) for shape in shapes_needed}
    work = Path(tempfile.mkdtemp(prefix="run-", dir=shared))
    # The large and 720p SVC cases first: the longest jobs, so the pool ends together.
    todo.sort(key=lambda case: case.shape.width < 1280)
    with ThreadPoolExecutor(max_workers=args.workers) as pool:
        outcomes = list(pool.map(lambda case: run_case(case, clips, binary, paths, work,
                                                        tuple(args.param)), todo))
    failures = [o for o in outcomes if not o.passed]
    for failure in failures:
        print(f"FAIL {failure.case.name}: {failure.reason}\n  repro: {failure.repro}")
    if failures:
        print(f"failing streams kept in {work}")
    else:
        shutil.rmtree(work)
    for codec in dict.fromkeys(o.case.codec for o in outcomes):
        mine = [o for o in outcomes if o.case.codec is codec]
        presets = sorted({o.case.preset for o in mine})
        print(f"  {codec.value:<5} {sum(o.passed for o in mine)}/{len(mine)} streams, "
              f"presets {', '.join(presets)}; {sum(o.uncoded for o in mine)} held/dropped frames")
    extra = f" with {' '.join(args.param)}" if args.param else ""
    print(f"landing conformance{extra}: {len(outcomes) - len(failures)}/{len(outcomes)} streams "
          f"bit-exact in every decoder ({binary}, {time.monotonic() - started:.0f} s)")
    return 1 if failures else 0


if __name__ == "__main__":
    raise SystemExit(main())

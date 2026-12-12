"""The bitrate-vs-speed chart's SVG: points (BD-J against the anchor, speed), the Pareto front,
labels placed clear of markers and bars, and the notes under the plot.

Drawing only: every figure it draws is given to it (tools/bench/readme_chart.py builds the
points from the benchmark reports). Moved here unchanged from the pre-BP-3 chart tool
(nceval.chart, removed 2026-12-09 with the reconstruction-scoring path).
"""

from __future__ import annotations

import math
from dataclasses import dataclass, field

from . import plotted

#: The metric-oriented tunes of the x264 and x265 references (`--tune psnr`, `--tune ssim`).
METRIC_TUNES = ("psnr", "ssim")
#: A profiled family's name: `<family>~<profile>` (x264-medium~psnr).
PROFILE_SEPARATOR = "~"
REFERENCES = tuple((r.family, r.label) for r in plotted.REFERENCES)
#: Metric-tuned twins of the x264 and x265 references: each at the metric-oriented
#: --tune its own documentation provides, every other chart setting unchanged
#: (x264 0.165 --tune psnr = --aq-mode 0 --no-psy, ssim =
#: --aq-mode 2 --no-psy; x265 4.2 --tune psnr = --aq-strength 0 --psy-rd 0
#: --psy-rdoq 0, ssim = --aq-mode 2 --psy-rd 0 --psy-rdoq 0). Their defaults favour
#: how the picture looks, which PSNR, VMAF and MS-SSIM cannot judge; our encoders
#: are tuned to the composite these charts report. Like the hardware encoders they
#: never change the chart's clip set; the chart plots, per reference, the tune that
#: scores best for it on BD-J.
#: The other references already run a metric-oriented setting (SVT-AV1 --rtc its PSNR
#: tune, libaom / libvpx --tune psnr with AQ off, openh264 AQ off); their documented
#: alternative (--tune ssim; openh264 adaptive quantisation on) is measured the same
#: way and plotted only where it scores better for the encoder than its charted setting.
METRIC_TUNED_BASES = ("x264-ultrafast", "x264-veryfast", "x264-medium", "x265-ultrafast",
                      "x265-superfast", "x265-medium")
ALTERNATIVE_TUNES = {"libvpx-vp9-cpu7": ("ssim",), "libvpx-vp9-cpu9": ("ssim",),
                     "libaom-av1-cpu8": ("ssim",), "libaom-av1-cpu10": ("ssim",),
                     "openh264-baseline": ("aq",)}
#: A tuned twin is plotted only where it is distinguishably better than its charted
#: setting: its direct paired BD-J against that setting (the same clips and rungs)
#: is negative and its 95% bootstrap interval (clips resampled within class) excludes
#: zero. A plotted twin claims a real improvement; a gain
#: within the noise stays in the table only.
#: How a tuned twin is labelled, by profile.
TUNE_LABELS = {"psnr": "metric-tuned (--tune psnr)", "ssim": "metric-tuned (--tune ssim)",
               "aq": "adaptive quantisation on"}
TUNED = tuple((f"{base}{PROFILE_SEPARATOR}{tune}", f"{label}, {TUNE_LABELS[tune]}")
              for base, label in REFERENCES
              for tune in (METRIC_TUNES if base in METRIC_TUNED_BASES
                           else ALTERNATIVE_TUNES.get(base, ())))
TUNED_FAMILIES = frozenset(name for name, _ in TUNED)
#: Hardware encoders (NVENC): (family, chart label). On the quality axis
#: only: they are scored on the chart's own clip set and rungs, but never change
#: which clips or low rungs the other points use, and their fps (the GPU's wall
#: time) is not CPU speed: a table of their own, and on the PC's (x86) chart only,
#: in their own style and off the Pareto front.
#: The GPU they ran on (the PC's only GPU), named in the legend and the table.
HARDWARE_GPU = "RTX 5090"
#: Short labels: p4 is preset P4 with -tune ll, p7 preset P7 with -tune hq.
HARDWARE = (("nvenc-h264", "NVENC H.264 p4"), ("nvenc-h264-p7hq", "NVENC H.264 p7"),
            ("nvenc-hevc", "NVENC HEVC p4"), ("nvenc-hevc-p7hq", "NVENC HEVC p7"),
            ("nvenc-av1", "NVENC AV1 p4"), ("nvenc-av1-p7hq", "NVENC AV1 p7"))
HARDWARE_FAMILIES = frozenset(name for name, _ in HARDWARE)
#: A point is flagged (insufficient curve overlap: hollow, off the Pareto
#: front) when fewer than this fraction of the clips have a BD-J. A point
#: with a whole content class unscored is "partial" (marked †): its
#: class-balanced BD is over the classes it has.
MIN_SCORED_FRACTION = 0.5
PARTIAL_MARK = "†"
#: A point is "over target" when its average rate exceeds its target by more than this
#: (the same for every encoder: no key-loan deduction, no buffer allowance).
OVER_TARGET_TOLERANCE = 0.10


@dataclass(frozen=True)
class ChainedClip:
    """A clip whose BD vs the anchor goes through one intermediate encoder."""
    clip: str
    intermediate: str
    to_intermediate: float  # BD-J of the point vs the intermediate
    intermediate_to_anchor: float  # the intermediate's direct BD-J vs the anchor
    j: float  # the composed BD-J of the point vs the anchor


@dataclass(frozen=True)
class RegimeBd:
    """One point's BD terms in one rate regime (class-balanced over the clips that
    reach the regime; `clips` counts them)."""
    j: float | None
    psnr_yuv: float | None
    psnr_y: float | None
    vmaf: float | None
    msssim: float | None
    clips: int


@dataclass(frozen=True)
class RateCounts:
    """One point's rate checks over its chart clips, the same rule for every encoder:
    `over_buffer` points peak above ONE_BUFFER, `over_target` points average more than
    OVER_TARGET_TOLERANCE over their target, of `points` measured."""
    over_buffer: int = 0
    over_target: int = 0
    points: int = 0

    def text(self) -> str:
        return (f"{self.over_buffer}/{self.points} pts over 1 buffer, {self.over_target} "
                f"over target +{100 * OVER_TARGET_TOLERANCE:g}%")


@dataclass(frozen=True)
class ChartPoint:
    family: str
    label: str
    ours: bool
    bd_j: float | None
    bd_psnr: float | None
    #: BD-rate on VMAF v1 alone, over the same overlap as bd_j and bd_psnr.
    bd_vmaf: float | None
    iqr: tuple[float, float] | None
    scored: int
    clips: int
    missing_classes: tuple[str, ...]
    rate: RateCounts
    refused: int
    fps: float | None = None
    speed: float | None = None  # relative to the anchor (anchor = 1)
    chained: tuple[ChainedClip, ...] = ()
    #: BD-J over the directly compared clips only (equal to bd_j without chained clips).
    direct_bd_j: float | None = None
    #: BD-rate on MS-SSIM alone, over the same overlap as bd_j.
    bd_msssim: float | None = None
    #: The fps is its default-tuned twin's (a metric-tuned point not yet timed itself).
    fps_borrowed: bool = False
    #: BD-rate on XPSNR-YUV alone, over the `xpsnr_clips` of BD-J's clips where it can
    #: be computed (reported_bd; never part of BD-J).
    bd_xpsnr: float | None = None
    xpsnr_clips: int = 0
    #: BD-rate on luma PSNR alone (reported_bd), beside the 6:1:1 BD-PSNR-YUV.
    bd_psnr_y: float | None = None
    psnr_y_clips: int = 0
    #: Each RATE_REGIMES key's terms.
    regimes: dict[str, RegimeBd] = field(default_factory=dict)

    @property
    def flagged(self) -> bool:
        return self.bd_j is None or self.scored < MIN_SCORED_FRACTION * self.clips

    @property
    def partial(self) -> bool:
        """A whole content class without a BD: the class-balanced mean misses it."""
        return bool(self.missing_classes)


def tuned_base(family: str) -> str:
    """The default-tuned reference a metric-tuned family is the twin of."""
    return family.partition(PROFILE_SEPARATOR)[0]


@dataclass(frozen=True)
class SpeedPlatform:
    """Where the speed axis was timed: output suffix, CSV column, axis title, the core
    named in the chart title, and the speed's unit in each point's tooltip."""
    suffix: str
    column: str
    axis: str
    core: str
    unit: str = "fps"
JETSON = SpeedPlatform("", "fps_jetson", "single-thread encode fps, 720p, one Jetson Orin "
                       "Nano core (log scale; faster →)",
                       "one Arm Cortex-A78AE core (NVIDIA Jetson Orin Nano)")


def pareto(points: list[ChartPoint]) -> list[ChartPoint]:
    """Unflagged timed points no other point beats on both speed and BD-J (a point
    showing its twin's fps, not its own timing, cannot join the front)."""
    usable = [p for p in points if not p.flagged and p.fps is not None and not p.fps_borrowed]
    front, best = [], math.inf
    for point in sorted(usable, key=lambda p: (-p.fps, p.bd_j)):
        if point.bd_j < best:
            front.append(point)
            best = point.bd_j
    return front


def fronts(points: list[ChartPoint]) -> tuple[list[ChartPoint], list[ChartPoint]]:
    """Our Pareto front and the references' own, each over its group's points alone (as the
    results site draws them): where theirs runs below ours, a reference is ahead."""
    return pareto([p for p in points if p.ours]), pareto([p for p in points if not p.ours])


def fmt(value: float | None, spec: str = "+.1f", unit: str = "%") -> str:
    return "n/a" if value is None else f"{value:{spec}}{unit}"


@dataclass(frozen=True)
class Frame:
    """Plot geometry: the data window and the pixel box it maps to."""
    fps_lo: float
    fps_hi: float
    bd_lo: float
    bd_hi: float
    left: int = 70
    top: int = 40
    width: int = 900
    height: int = 700

    def x(self, fps: float) -> float:
        span = math.log(self.fps_hi) - math.log(self.fps_lo)
        return self.left + (math.log(fps) - math.log(self.fps_lo)) / span * self.width

    def y(self, bd: float) -> float:
        return self.top + (self.bd_hi - bd) / (self.bd_hi - self.bd_lo) * self.height
#: Colours (dataviz reference palette, light mode): ours vs reference encoders;
#: marker shape names the reference program, so identity is never colour alone.
OURS_COLOUR, REFERENCE_COLOUR = "#2a78d6", "#eb6834"
INK, MUTED, GRID, SURFACE = "#0b0b0b", "#52514e", "#e4e3df", "#fcfcfb"
MARKER_RADIUS = 6
#: Hardware encoders: their marker colour, the gutter (px) right of the plot that holds
#: their off-scale markers and labels, and the least vertical gap between two labels.
HARDWARE_COLOUR = "#2e8540"
#: A metric-tuned reference's fill (its default-tuned twin's colour, lightened), and the
#: dashes of the line joining the two.
TUNED_FILL, TUNED_DASH = "#f7c4a8", "3 3"
HARDWARE_GUTTER = 200
HARDWARE_LABEL_GAP = 14
#: Height (px) of one more footnote line, and of a second legend row.
NOTE_LINE = 16
LEGEND_ROW = 20
#: Right margin (px) of a chart without hardware encoders that shows tuned twins.
TUNED_RIGHT_MARGIN = 160
#: Plot-window padding around the data: log-fps factor and BD percentage points.
FPS_PAD, BD_PAD = 1.4, 6.0


def is_hardware(p: ChartPoint) -> bool:
    return p.family in HARDWARE_FAMILIES


def marker(p: ChartPoint, cx: float, cy: float) -> str:
    """Circle for ours; square x264, diamond x265, triangle SVT, inverted triangle
    openh264, X libvpx, + libaom, green hexagon a hardware encoder. Flagged points
    are hollow; a metric-tuned reference has its twin's shape, lightly filled."""
    r = MARKER_RADIUS
    if is_hardware(p):
        pts = " ".join(f"{cx + (r + 1) * math.cos(math.pi / 3 * k):.1f},"
                       f"{cy + (r + 1) * math.sin(math.pi / 3 * k):.1f}" for k in range(6))
        fill = SURFACE if p.flagged else HARDWARE_COLOUR
        return f'<polygon points="{pts}" fill="{fill}" stroke="{HARDWARE_COLOUR}" stroke-width="2"/>'

    colour = OURS_COLOUR if p.ours else REFERENCE_COLOUR
    width = 1 if p.family.startswith(("libvpx", "libaom")) else 2
    fill = SURFACE if p.flagged else TUNED_FILL if p.family in TUNED_FAMILIES else colour
    style = f'fill="{fill}" stroke="{colour}" stroke-width="{width}"'
    if p.ours:
        return f'<circle cx="{cx:.1f}" cy="{cy:.1f}" r="{r}" {style}/>'
    if p.family.startswith("x264"):
        return f'<rect x="{cx - r:.1f}" y="{cy - r:.1f}" width="{2 * r}" height="{2 * r}" {style}/>'
    if p.family.startswith("x265"):
        pts = f"{cx},{cy - r - 1} {cx + r + 1},{cy} {cx},{cy + r + 1} {cx - r - 1},{cy}"
        return f'<polygon points="{pts}" {style}/>'
    if p.family.startswith("svtav1"):
        pts = f"{cx},{cy - r - 1} {cx + r + 1},{cy + r} {cx - r - 1},{cy + r}"
        return f'<polygon points="{pts}" {style}/>'
    if p.family.startswith(("libvpx", "libaom")):
        # a thick X for libvpx, a thick + for libaom (outlined like the others)
        arm, half = r + 1, 2.5
        cross = [(-half, -arm), (half, -arm), (half, -half), (arm, -half), (arm, half),
                 (half, half), (half, arm), (-half, arm), (-half, half), (-arm, half),
                 (-arm, -half), (-half, -half)]
        turn = 0.7071 if p.family.startswith("libvpx") else 1.0
        sin = 0.7071 if p.family.startswith("libvpx") else 0.0
        pts = " ".join(f"{cx + x * turn - y * sin:.1f},{cy + x * sin + y * turn:.1f}"
                       for x, y in cross)
        return f'<polygon points="{pts}" {style}/>'
    pts = f"{cx},{cy + r + 1} {cx + r + 1},{cy - r} {cx - r - 1},{cy - r}"
    return f'<polygon points="{pts}" {style}/>'
#: Label positions tried around a marker, nearest first: (dx, dy, text-anchor).
#: Positions from LEADER_FROM on are far enough away to need a leader line.
LABEL_OFFSETS = ((10, 4, "start"), (-10, 4, "end"), (0, -11, "middle"), (0, 20, "middle"),
                 (10, -10, "start"), (10, 18, "start"), (-10, -10, "end"), (-10, 18, "end"),
                 (0, -26, "middle"), (0, 34, "middle"), (16, -24, "start"), (-16, -24, "end"),
                 (16, 32, "start"), (-16, 32, "end"), (0, -40, "middle"), (0, 48, "middle"),
                 (24, -38, "start"), (-24, -38, "end"), (24, 46, "start"), (-24, 46, "end"),
                 (0, -54, "middle"), (0, 62, "middle"), (32, -52, "start"), (-32, -52, "end"),
                 (32, 60, "start"), (-32, 60, "end"), (0, -70, "middle"), (0, 78, "middle"))
LEADER_FROM = 8
CHAR_WIDTH = {False: 6.6, True: 7.3}  # px per character at 12 px, regular / bold
#: A label without a leader must be at least this much nearer its own marker than
#: any other marker (px), so that a reader pairs it with the right point.
LABEL_CLEARANCE = 4.0
#: A tuned twin's short label on the chart (the table keeps its full label).
CHART_TUNE_LABELS = {"psnr": "--tune psnr", "ssim": "--tune ssim", "aq": "AQ on"}


def chart_label(p: ChartPoint) -> str:
    """A point's label on the chart, with its flagged / partial mark. Chained clips
    are marked in the table only: most points have one, and the marks crowd the plot."""
    label = p.label
    if p.family in TUNED_FAMILIES:
        base, _, tune = p.family.partition(PROFILE_SEPARATOR)
        label = f"{dict(REFERENCES)[base]}, {CHART_TUNE_LABELS[tune]}"
    return label + (" (flagged)" if p.flagged else PARTIAL_MARK if p.partial else "")


def box_distance(box: tuple[float, float, float, float], x: float, y: float) -> float:
    """Distance from a point to the nearest edge of a box (0 inside it)."""
    return math.hypot(max(box[0] - x, 0.0, x - box[2]), max(box[1] - y, 0.0, y - box[3]))
Box = tuple[float, float, float, float]


def overlaps(a: Box, b: Box) -> bool:
    return a[0] < b[2] and b[0] < a[2] and a[1] < b[3] and b[1] < a[3]


def marker_box(cx: float, cy: float) -> Box:
    return (cx - 8, cy - 8, cx + 8, cy + 8)


def place_labels(items: list[tuple[ChartPoint, float, float]], bars: list[Box]
                 ) -> dict[str, tuple[float, float, str, bool]]:
    """Greedy label placement: our points first, then top to bottom; each label
    takes the nearest LABEL_OFFSETS spot that overlaps no marker, spread bar
    (boxes in `bars`) or earlier label and, unless it gets a leader line, is unambiguous (nearer its own
    marker than any other by LABEL_CLEARANCE). Returns (x, y, text-anchor,
    needs a leader line) per family.

    Hardware encoders (is_hardware) do not move the CPU encoders' labels from
    where they would be without them, except a label that would lie on a hardware
    marker: only that one is placed again, against everything placed so far. The
    hardware labels come last."""
    cpu = [i for i in items if not is_hardware(i[0])]
    hardware = [i for i in items if is_hardware(i[0])]
    taken = [marker_box(cx, cy) for _, cx, cy in cpu] + list(bars)
    placed: dict[str, tuple[float, float, str, bool]] = {}
    boxes: dict[str, Box] = {}
    for item in sorted(cpu, key=lambda i: (not i[0].ours, i[2])):
        boxes[item[0].family], placed[item[0].family] = _place_label(item, cpu, taken)
        taken.append(boxes[item[0].family])
    hardware_markers = [marker_box(cx, cy) for _, cx, cy in hardware]
    taken += hardware_markers
    for item in sorted(cpu, key=lambda i: (not i[0].ours, i[2])):
        family = item[0].family
        if any(overlaps(boxes[family], m) for m in hardware_markers):
            taken.remove(boxes[family])
            boxes[family], placed[family] = _place_label(item, items, taken,
                                                         avoid=hardware_markers)
            taken.append(boxes[family])
    for item in sorted(hardware, key=lambda i: i[2]):
        box, placed[item[0].family] = _place_label(item, items, taken)
        taken.append(box)
    return placed


def _place_label(item: tuple[ChartPoint, float, float],
                 neighbours: list[tuple[ChartPoint, float, float]], taken: list[Box],
                 avoid: list[Box] = ()) -> tuple[Box, tuple[float, float, str, bool]]:
    """The nearest usable LABEL_OFFSETS spot for one point's label (place_labels),
    unambiguous among `neighbours`: its box and its (x, y, text-anchor, leader).
    Without one it takes the first spot, or with `avoid`, the nearest spot that
    overlaps none of those boxes and the fewest others."""
    p, cx, cy = item
    w, h = CHAR_WIDTH[p.ours] * (len(chart_label(p)) + 1) + 4, 14
    others = [(ox, oy) for q, ox, oy in neighbours if q.family != p.family]

    def box(index: int) -> Box:
        dx, dy, anchor = LABEL_OFFSETS[index]
        x0 = cx + dx - (w if anchor == "end" else w / 2 if anchor == "middle" else 0)
        return (x0, cy + dy - h + 3, x0 + w, cy + dy + 3)

    def usable(index: int) -> bool:
        b = box(index)
        if any(overlaps(b, t) for t in taken):
            return False
        own = box_distance(b, cx, cy)
        return index >= LEADER_FROM or all(
            own + LABEL_CLEARANCE < box_distance(b, ox, oy) for ox, oy in others)

    index = next((i for i in range(len(LABEL_OFFSETS)) if usable(i)), None)
    if index is None:
        index = min(range(len(LABEL_OFFSETS)), key=lambda i: (
            sum(overlaps(box(i), a) for a in avoid),
            sum(overlaps(box(i), t) for t in taken), i)) if avoid else 0
    dx, dy, anchor = LABEL_OFFSETS[index]
    return box(index), (cx + dx, cy + dy, anchor, index >= LEADER_FROM)
#: Spacing (px) of the small boxes that stand for a polyline in label placement.
POLYLINE_STEP = 4.0


def polyline_boxes(vertices: list[tuple[float, float]]) -> list[tuple[float, float, float, float]]:
    """A polyline as small boxes every POLYLINE_STEP px, so that labels avoid it."""
    boxes = []
    for (x0, y0), (x1, y1) in zip(vertices, vertices[1:]):
        steps = max(1, math.ceil(math.hypot(x1 - x0, y1 - y0) / POLYLINE_STEP))
        for i in range(steps + 1):
            x, y = x0 + (x1 - x0) * i / steps, y0 + (y1 - y0) * i / steps
            boxes.append((x - 1, y - 1, x + 1, y + 1))
    return boxes


def log_ticks(lo: float, hi: float) -> list[float]:
    ticks = []
    for decade in range(math.floor(math.log10(lo)), math.ceil(math.log10(hi)) + 1):
        ticks += [m * 10 ** decade for m in (1, 2, 5) if lo <= m * 10 ** decade <= hi]
    return ticks
#: The chart's footnote on what its bars and markers show.
BARS_NOTE = ("Bars: interquartile range of per-clip BD, not a confidence interval. Every point is averaged over the same "
             "clips (see the table for excluded clips). Hollow: flagged.")
#: The build stamp's line height and its width per character (px, at 10 px).
STAMP_LINE, STAMP_CHAR = 12, 5.2


def wrap_stamp(stamp: str, width: float) -> list[str]:
    """The stamp in lines that fit the picture, broken after "; " or ", "."""
    if not stamp:
        return []
    room = int((width - 20) / STAMP_CHAR)
    lines, line = [], ""
    for piece in stamp.replace("; ", ";\0").replace(", ", ",\0").split("\0"):
        candidate = f"{line} {piece}" if line else piece
        if line and len(candidate) > room:
            lines.append(line)
            candidate = piece
        line = candidate
    return lines + [line]


def hardware_chevron(cx: float, cy: float) -> str:
    """A right-pointing chevron: a point whose speed is off the axis's right end."""
    r = MARKER_RADIUS
    pts = (f"{cx - r:.1f},{cy - r:.1f} {cx:.1f},{cy - r:.1f} {cx + r + 2:.1f},{cy:.1f} "
           f"{cx:.1f},{cy + r:.1f} {cx - r:.1f},{cy + r:.1f} {cx + 2 - r / 2:.1f},{cy:.1f}")
    return f'<polygon points="{pts}" fill="{HARDWARE_COLOUR}" stroke="{HARDWARE_COLOUR}"/>'


def off_scale_markers(hardware: list[ChartPoint], frame: Frame) -> list[str]:
    """Hardware encoders faster than the axis's right end: chevrons past the plot's
    edge, each at its own BD-J height, labelled with its fps. Labels that would
    overlap move down, joined to their marker by a leader."""
    edge = frame.left + frame.width
    out = [f'<line x1="{edge}" x2="{edge}" y1="{frame.top}" y2="{frame.top + frame.height}" '
           f'stroke="{MUTED}" stroke-dasharray="2 3"/>',
           f'<text x="{edge + 10}" y="{frame.top - 6}" fill="{HARDWARE_COLOUR}">'
           f'GPU hardware, off scale →</text>']
    floor = -math.inf
    for p in sorted((p for p in hardware if p.bd_j is not None), key=lambda p: -p.bd_j):
        cy = frame.y(p.bd_j)
        ty = max(cy, floor + HARDWARE_LABEL_GAP)
        floor = ty
        fps = f" · {p.fps:.0f} fps" if p.fps else ""
        out.append(f'<g><title>{p.label}: BD-J {p.bd_j:+.1f}%, BD-PSNR {fmt(p.bd_psnr)}, '
                   f'BD-VMAF v1 {fmt(p.bd_vmaf)}{fps} (GPU wall time)</title>'
                   f'{hardware_chevron(edge + 14, cy)}</g>')
        if ty - cy > MARKER_RADIUS:
            out.append(f'<line x1="{edge + 22}" y1="{cy:.1f}" x2="{edge + 27}" '
                       f'y2="{ty - 4:.1f}" stroke="{MUTED}" stroke-width="0.75"/>')
        out.append(f'<text x="{edge + 28}" y="{ty + 4:.1f}" fill="{INK}">{p.label}{fps}</text>')
    return out


def svg_chart(points: list[ChartPoint], fronts: tuple[list[ChartPoint], list[ChartPoint]], subtitle: str,
              platform: SpeedPlatform = JETSON, stamp: str = "",
              heading: str = "Bitrate vs single-threaded encode speed",
              note: str = BARS_NOTE, hardware: list[ChartPoint] = (),
              hardware_footnote: str = "", anchor_label: str = "x264 medium") -> str:
    """The chart. `fronts`: our Pareto front and the references' (fronts()), each a dashed
    line in its group's colour. `hardware` points (GPU encoders, the PC's chart only) are drawn at
    their fps in their own style, or past the right edge when faster than the axis
    (off_scale_markers); the axis is set by `points` alone."""
    timed = [p for p in points if p.fps is not None and p.bd_j is not None]
    bds = [v for p in timed for v in ((p.iqr or (p.bd_j, p.bd_j)) + (p.bd_j,))]
    hardware = [p for p in hardware if p.fps is not None and p.bd_j is not None]
    bds += [p.bd_j for p in hardware]
    frame = Frame(min(p.fps for p in timed) / FPS_PAD, max(p.fps for p in timed) * FPS_PAD,
                  min(bds) - BD_PAD, max(bds) + BD_PAD)
    off_scale = [p for p in hardware if p.fps > frame.fps_hi]
    on_axis = [p for p in hardware if p not in off_scale and p.fps >= frame.fps_lo]
    tuned_shown = any(p.family in TUNED_FAMILIES for p in timed)
    # a tuned twin's longer label beside the fastest point needs room on the right
    W = frame.left + frame.width + (HARDWARE_GUTTER if off_scale else
                                    TUNED_RIGHT_MARGIN if tuned_shown else 30)
    stamp_lines = wrap_stamp(stamp, W)
    H = frame.top + frame.height + 110 + (NOTE_LINE if hardware else 0) + \
        (LEGEND_ROW if tuned_shown else 0) + STAMP_LINE * (len(stamp_lines) - 1)
    out = [f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {W} {H}" width="{W}" '
           f'height="{H}" font-family="system-ui, -apple-system, Segoe UI, sans-serif" '
           f'font-size="12">',
           f'<rect width="{W}" height="{H}" fill="{SURFACE}"/>',
           f'<text x="{frame.left}" y="20" font-size="15" font-weight="600" fill="{INK}">'
           f'{heading}: {platform.core}</text>',
           f'<text x="{frame.left}" y="35" fill="{MUTED}">{subtitle}</text>']
    for tick in range(math.ceil(frame.bd_lo / 10) * 10, math.floor(frame.bd_hi / 10) * 10 + 1, 10):
        y = frame.y(tick)
        out.append(f'<line x1="{frame.left}" x2="{frame.left + frame.width}" y1="{y:.1f}" '
                   f'y2="{y:.1f}" stroke="{MUTED if tick == 0 else GRID}" '
                   f'stroke-width="{1.5 if tick == 0 else 1}"/>')
        out.append(f'<text x="{frame.left - 8}" y="{y + 4:.1f}" text-anchor="end" '
                   f'fill="{MUTED}">{tick:+d}%</text>' if tick else
                   f'<text x="{frame.left - 8}" y="{y + 4:.1f}" text-anchor="end" '
                   f'fill="{MUTED}">0%</text>')
    for tick in log_ticks(frame.fps_lo, frame.fps_hi):
        x = frame.x(tick)
        out.append(f'<line x1="{x:.1f}" x2="{x:.1f}" y1="{frame.top}" '
                   f'y2="{frame.top + frame.height}" stroke="{GRID}"/>')
        out.append(f'<text x="{x:.1f}" y="{frame.top + frame.height + 16}" '
                   f'text-anchor="middle" fill="{MUTED}">{tick:g}</text>')
    out.append(f'<text x="{frame.left + frame.width / 2}" y="{frame.top + frame.height + 36}" '
               f'text-anchor="middle" fill="{INK}">{platform.axis}</text>')
    out.append(f'<text transform="translate(18,{frame.top + frame.height / 2}) rotate(-90)" '
               f'text-anchor="middle" fill="{INK}">BD-rate vs {anchor_label} (J composite; '
               f'lower is better)</text>')
    front_lines = list(zip(fronts, (OURS_COLOUR, REFERENCE_COLOUR), ("our Pareto front", "the references' front")))
    for front, colour, _ in front_lines:
        path = " ".join(f"{frame.x(p.fps):.1f},{frame.y(p.bd_j):.1f}" for p in front)
        out.append(f'<polyline points="{path}" fill="none" stroke="{colour}" '
                   f'stroke-width="1.5" stroke-dasharray="5 4"/>')
    items = [(p, frame.x(p.fps), frame.y(p.bd_j)) for p in timed + on_axis]
    twins = {p.family: p for p in timed}
    for p in timed:  # each metric-tuned reference joined to its default-tuned twin
        twin = twins.get(tuned_base(p.family)) if p.family in TUNED_FAMILIES else None
        if twin is not None:
            out.append(f'<line x1="{frame.x(twin.fps):.1f}" y1="{frame.y(twin.bd_j):.1f}" '
                       f'x2="{frame.x(p.fps):.1f}" y2="{frame.y(p.bd_j):.1f}" '
                       f'stroke="{REFERENCE_COLOUR}" stroke-width="1.2" '
                       f'stroke-dasharray="{TUNED_DASH}"/>')
    for p, cx, _ in items:
        if p.iqr and not is_hardware(p):
            colour = OURS_COLOUR if p.ours else REFERENCE_COLOUR
            out.append(f'<line x1="{cx:.1f}" x2="{cx:.1f}" y1="{frame.y(p.iqr[0]):.1f}" '
                       f'y2="{frame.y(p.iqr[1]):.1f}" stroke="{colour}" stroke-opacity="0.45" '
                       f'stroke-width="2"/>')
    # the spread bars, the anchor's 0% line and the Pareto fronts, which labels must not cross
    zero = frame.y(0)
    bars = [(cx - 1, frame.y(p.iqr[1]), cx + 1, frame.y(p.iqr[0]))
            for p, cx, _ in items if p.iqr and not is_hardware(p)] + [
        (frame.left, zero - 1, frame.left + frame.width, zero + 1)] + [
        box for front in fronts for box in polyline_boxes([(frame.x(p.fps), frame.y(p.bd_j)) for p in front])] + [
        (-1e4, -1e4, 2, 1e4), (W - 2, -1e4, 1e4, 1e4)]  # labels stay inside the picture
    labels = place_labels(items, bars)
    for p, cx, cy in items:
        speed = (" (GPU aggregate throughput, frames in GPU memory)" if is_hardware(p) else
                 f", {p.speed:.2f}× x264 medium" if p.speed else "")
        out.append(f'<g><title>{p.label}: BD-J {p.bd_j:+.1f}%, BD-PSNR {fmt(p.bd_psnr)}, BD-VMAF v1 {fmt(p.bd_vmaf)}, '
                   f'{p.fps:.1f} {platform.unit}{speed}</title>{marker(p, cx, cy)}</g>')
        tx, ty, anchor, leader = labels[p.family]
        if leader:  # from the marker's edge to the label's near side
            end_y = ty - 12 if ty > cy else ty + 3
            start_y = cy + (MARKER_RADIUS + 2) * (1 if end_y > cy else -1)
            out.append(f'<line x1="{cx:.1f}" y1="{start_y:.1f}" x2="{tx:.1f}" '
                       f'y2="{end_y:.1f}" stroke="{MUTED}" stroke-width="0.75"/>')
        weight = ' font-weight="600"' if p.ours else ""
        out.append(f'<text x="{tx:.1f}" y="{ty:.1f}" text-anchor="{anchor}" fill="{INK}"'
                   f'{weight}>{chart_label(p)}</text>')
    if off_scale:
        out += off_scale_markers(off_scale, frame)
    legend_y = frame.top + frame.height + 62
    keys = [(ChartPoint("nanocodec", "nanocodec (ours)", True, 0, 0, 0, None, 0, 0, (), 0, 0),
             "nanocodec (ours)"),
            (ChartPoint("x264", "", False, 0, 0, 0, None, 0, 0, (), 0, 0), "x264"),
            (ChartPoint("x265", "", False, 0, 0, 0, None, 0, 0, (), 0, 0), "x265"),
            (ChartPoint("svtav1", "", False, 0, 0, 0, None, 0, 0, (), 0, 0), "SVT-AV1 rtc"),
            (ChartPoint("openh264", "", False, 0, 0, 0, None, 0, 0, (), 0, 0), "openh264"),
            (ChartPoint("libvpx", "", False, 0, 0, 0, None, 0, 0, (), 0, 0), "libvpx rt"),
            (ChartPoint("libaom", "", False, 0, 0, 0, None, 0, 0, (), 0, 0), "libaom rt")]
    x = frame.left
    for key, text in keys:
        out.append(marker(key, x + 6, legend_y - 4))
        out.append(f'<text x="{x + 18}" y="{legend_y}" fill="{INK}">{text}</text>')
        x += 30 + 7 * len(text)
    for _, colour, text in front_lines:
        out.append(f'<line x1="{x}" x2="{x + 26}" y1="{legend_y - 4}" y2="{legend_y - 4}" '
                   f'stroke="{colour}" stroke-width="1.5" stroke-dasharray="5 4"/>')
        out.append(f'<text x="{x + 32}" y="{legend_y}" fill="{INK}">{text}</text>')
        x += 32 + 7 * len(text) + 12
    if tuned_shown:  # the tuned key and anything after it on a second legend row
        x, legend_y = frame.left, legend_y + LEGEND_ROW
        key = ChartPoint(TUNED[0][0], "", False, 0, 0, 0, None, 0, 0, (), 0, 0)
        out.append(f'<line x1="{x - 4}" x2="{x + 6}" y1="{legend_y - 4}" y2="{legend_y - 4}" '
                   f'stroke="{REFERENCE_COLOUR}" stroke-width="1.2" '
                   f'stroke-dasharray="{TUNED_DASH}"/>')
        out.append(marker(key, x + 6, legend_y - 4))
        text = "reference at its metric-oriented tuning (dashed: to its default)"
        out.append(f'<text x="{x + 18}" y="{legend_y}" fill="{INK}">{text}</text>')
        x += 30 + 7 * len(text)
    if on_axis:
        key = ChartPoint(HARDWARE[0][0], "", False, 0, 0, 0, None, 0, 0, (), 0, 0)
        out.append(marker(key, x + 6, legend_y - 4))
        text = f"NVENC ({HARDWARE_GPU} GPU)"
        out.append(f'<text x="{x + 18}" y="{legend_y}" fill="{INK}">{text}</text>')
        x += 30 + 7 * len(text)
    if off_scale:
        out.append(hardware_chevron(x + 6, legend_y - 4))
        out.append(f'<text x="{x + 18}" y="{legend_y}" fill="{INK}">NVENC ({HARDWARE_GPU} GPU), '
                   f'off scale</text>')
    out.append(f'<text x="{frame.left}" y="{legend_y + 22}" fill="{MUTED}">{note}</text>')
    if hardware:
        out.append(f'<text x="{frame.left}" y="{legend_y + 22 + NOTE_LINE}" fill="{MUTED}">'
                   f'{hardware_footnote}</text>')
    for k, line in enumerate(stamp_lines):  # small and unobtrusive, bottom right
        y = H - 8 - STAMP_LINE * (len(stamp_lines) - 1 - k)
        out.append(f'<text x="{W - 10}" y="{y}" font-size="10" text-anchor="end" '
                   f'fill="{MUTED}">{line}</text>')
    out.append("</svg>")
    return "\n".join(out) + "\n"

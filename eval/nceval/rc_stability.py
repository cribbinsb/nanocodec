"""Rate-control stability checks: docs/rate-control-spec.md, measured on one coded run.

A run is the encoder's `--rate-log` and `--sse-log` plus the source's own content evidence
(scene cuts, flashes, activity shifts measured from the input frames, never from the
encoder's hints). Eight gross checks C1-C8 each list every raw violation; a violation inside
a window where the source changed is listed as EXCUSED, any other one FAILS the run. The
CLI and plots are tools/dev/rc_stability.py.
"""

from __future__ import annotations

import csv
import math
import statistics
from collections import Counter
from dataclasses import dataclass, field
from fractions import Fraction
from functools import cached_property
from pathlib import Path
from typing import Iterable, Iterator

import numpy as np

from .cbr_stats import replay_buffer
from .framepipe import psnr_from_mse
from .metrics import psnr_measurement
from .temporal import periodic_pulse

#: Frames per chunk (crates/nc-encoder/src/chunk.rs CHUNK_FRAMES): chunks start at each key.
CHUNK = 4
#: C2: whole-run rate band, as a fraction of the target (x264 veryfast undershoots to 0.88 on
#: moving content in the calibration; the references overshoot to 1.12, ours is a ceiling).
#: Known artefact: the whole-run ratio counts the bits still legally queued at the end, so a
#: short run that ends with a full queue reads over although the receiver's buffer never
#: overflows (C1). The hard case videos283 VP9 medium flat / adaptive 124k-dip15for1s reads
#: 1.0035 on main ea325ad3c and 1.0176 with the strict-room coarsest re-code (2cf8d5832),
#: which codes the dip cheaper and ends the 10 s run with 114 kbit queued of a 124 kbit
#: buffer (main 109 kbit); C1 passes on both (peak 4.99 vs 5.08 buffers, only the queue
#: inherited at the drop over). Not counting the final queue would leave the bound vacuous
#: (a bucket's drained bits never exceed the channel), so the check stays as it is.
RATE_MAX, RATE_MIN = 1.01, 0.85
#: C2: the overshoot bound applies from the first key's loan horizon (`rate.key_repay_seconds`).
RATE_MIN_SECONDS = 5.0
#: C2: a static window (source activity below STATIC_ACTIVITY) is fully resolved at or above
#: this PSNR-Y or at the finest step (`rate.max_quality_qp` 10 as an H.264 QP; q-index
#: codecs: index <= 40).
RESOLVED_PSNR_DB = 45.0
FINEST_STEP = {"h264": 10, "hevc": 10, "vvc": 10, "av1": 40, "vp9": 40, "av2": 40}
#: C3: a first coding more than this factor over or under its forecast.
MISS_FACTOR = 4.0
#: C4: a non-key frame bigger than this many frames of drain: twice x264's largest in the
#: calibration (5.1); libvpx (16.9) and SVT-AV1 (13.7) pass it only after their own tiny keys
#: on static content. SVT-AV1 codes inter frames up to 2x its small keys, so the key's size is
#: reported, not judged.
FRAME_DRAINS = 10.0
#: C5: a chunk outside [1/R, R] of the trailing median of steady chunks over 2 s (the
#: references reach 3.3-6.0x) ...
CHUNK_RATIO = 8.0
TRAILING_SECONDS = 2.0
#: ... ignoring differences under this many drains (static noise).
FLOOR_DRAINS = 2.0
#: C6: chunk quality this far under the best of the previous LOOKBACK chunks (x264 and libvpx
#: reach 5.0 dB on content changes the source measure misses; SVT-AV1 12.7).
DROP_DB = 6.0
LOOKBACK = 4
#: C7: chunk-start pulse (`periodic_pulse` with chunk starts in the key's role); SVT-AV1's
#: own layers reach 2.2 dB, the flat references 0.2.
PULSE_DB = 2.5
#: C8: after a key, cut or structure switch, back within [M/2, 2M] within this many chunks.
SETTLE_CHUNKS = 4
SETTLE_BAND = 2.0
#: C8: codings per frame.
MAX_CODINGS = 3
#: Source evidence: cut, flash and activity-shift thresholds (luma levels, 4x subsampled).
CUT_HISTOGRAM = 0.5
CUT_ACTIVITY_RATIO, CUT_ACTIVITY_MIN = 4.0, 6.0
FLASH_LUMA = 12.0
SHIFT_RATIO = 1.6
STATIC_ACTIVITY = 1.0
SUBSAMPLE = 4
HISTOGRAM_BINS = 32
PSNR_CAP_DB = 100.0

PASS, FAIL, EXCUSED = "PASS", "FAIL", "EXCUSED"
#: A check that could not measure what it must (a re-coded frame without its first coding's
#: forecast): reported apart, and it fails a compliance run as a FAIL does.
INCOMPLETE = "INCOMPLETE"
CHECKS = {
    "C1": "buffer never over",
    "C2": "rate within [0.85, 1.01] T (resolved static excused)",
    "C3": "first coding within 4x of its forecast",
    "C4": "no non-key frame > 10 drains",
    "C5": "chunk bits within 8x of the trailing 2 s median",
    "C6": "chunk quality <= 6 dB under the recent best",
    "C7": "chunk-start |pulse| <= 2.5 dB",
    "C8": "settles in 4 chunks; codings <= 3",
}


def psnr(sse: float, samples: int) -> float:
    return PSNR_CAP_DB if sse <= 0 else min(PSNR_CAP_DB, 10 * math.log10(255 ** 2 * samples / sse))


@dataclass(frozen=True)
class Frame:
    index: int
    key: bool
    bits: int
    sse_y: float
    sse_u: float | None = None  # chroma SSE where the log has it (our --sse-log)
    sse_v: float | None = None
    first_bits: int | None = None  # the first coding's bits
    predicted: float | None = None  # the forecast that first coding was made against
    qp: float | None = None
    layer: int = 0
    codings: int = 1
    first_forecast_logged: bool = True  # the log carries the first coding's own forecast
    planned_refinement: bool = False  # the encoder's own flag (`planned_refinement` column)
    planned_recovery: bool = False  # the encoder's own flag (`planned_recovery` column)


@dataclass(frozen=True)
class Evidence:
    """Per source frame i (vs i - 1): mean |dY|, histogram distance, mean luma."""
    activity: list[float]
    histogram: list[float]
    luma: list[float]


@dataclass(frozen=True)
class Chunk:
    start: int
    end: int
    key: bool
    bits: int
    psnr: float
    activity: float
    changed: bool  # the source changed here or in the chunk before
    static_resolved: bool
    channel: float  # what the channel carries over the chunk at its frames' targets


@dataclass(frozen=True)
class Violation:
    check: str
    status: str  # FAIL, EXCUSED or INCOMPLETE
    where: str
    detail: str
    value: float


@dataclass
class Run:
    name: str  # clip|codec@preset|structure|kbps
    codec: str
    structure: str
    frames: list[Frame]
    evidence: Evidence
    target_bps: float  # the starting target; `targets` holds a changing one
    fps: float
    samples: int
    violations: list[Violation] = field(default_factory=list)
    #: The target of each frame (bit/s) where it changes mid-stream (`--rate-change`): a
    #: change applies from its frame on, to the drain and to the 1 s buffer's capacity.
    targets: list[float] | None = None
    #: (first frame, end frame) of a declared disturbance (a hard case's rate dip), for
    #: `recovery_frames`
    disturbance: tuple[int, int] | None = None

    def target_at(self, index: int) -> float:
        return self.targets[index] if self.targets is not None else self.target_bps

    def drain_at(self, index: int) -> float:
        """d: the channel's bits per frame at frame `index`'s target."""
        return self.target_at(index) / self.fps

    def channel_bits(self, start: int = 0, end: int | None = None) -> float:
        """What the channel carries over frames [start, end) at their targets."""
        end = len(self.frames) if end is None else end
        return sum(self.drain_at(i) for i in range(start, end))

    @cached_property
    def overruns(self) -> tuple[int, int, float]:
        """(frames over by their own bits, frames over only by queue carried into a target
        drop, peak fullness in buffers) of the 1 s bucket: the benchmark's
        `cbr_stats.replay_buffer` at a constant target (no carried part). With a changing
        target the same convention (add the frame, compare with its capacity, drain at its
        target). Bits queued when the target drops do not vanish: they drain first, and the
        bits coded since the drop are judged against their own 1 s buffer behind them (a
        controller cannot make the queue it inherited go away); a frame over capacity only by
        that carried queue is counted apart."""
        bits = [f.bits for f in self.frames]
        if self.targets is None:
            replay = replay_buffer(bits, self.target_bps, self.fps, 1000.0)
            return replay.overruns, 0, replay.max_fullness
        occupancy, carried, peak, added, inherited = 0.0, 0.0, 0.0, 0, 0
        for i, b in enumerate(bits):
            if i and self.target_at(i) < self.target_at(i - 1):
                carried = occupancy  # queued before the drop
            elif i and self.target_at(i) > self.target_at(i - 1):
                carried = 0.0  # a rise ends the exemption; the occupancy itself stays
            capacity = self.target_at(i)  # a 1 s buffer
            occupancy += b
            peak = max(peak, occupancy / capacity)
            if occupancy - carried > capacity:  # the bits since the drop overrun their buffer
                added += 1
            elif occupancy > capacity:
                inherited += 1
            occupancy = max(0.0, occupancy - self.drain_at(i))
            carried = max(0.0, carried - self.drain_at(i))
        return added, inherited, peak

    @cached_property
    def keys(self) -> list[int]:
        return [f.index for f in self.frames if f.key] or [0]

    @cached_property
    def cuts(self) -> set[int]:
        """Frames where the source cuts or flashes."""
        act, hist, luma = self.evidence.activity, self.evidence.histogram, self.evidence.luma
        out = set()
        for i in range(1, len(act)):
            local = statistics.median(act[max(1, i - 8):i]) if i > 1 else act[i]
            if (hist[i] > CUT_HISTOGRAM or abs(luma[i] - luma[i - 1]) > FLASH_LUMA
                    or (act[i] > CUT_ACTIVITY_RATIO * local and act[i] > CUT_ACTIVITY_MIN)):
                out.add(i)
        return out

    @cached_property
    def chunks(self) -> list[Chunk]:
        """Four frames from each key; a short tail before a key is left out."""
        finest = FINEST_STEP.get(self.codec, -1)
        bounds = []
        for n, key in enumerate(self.keys):
            stop = self.keys[n + 1] if n + 1 < len(self.keys) else len(self.frames)
            bounds += [(s, s + CHUNK) for s in range(key, stop - CHUNK + 1, CHUNK)]
        out, previous_raw, history = [], False, []
        for start, end in bounds:
            frames = self.frames[start:end]
            act = statistics.fmean(self.evidence.activity[max(1, start):end])
            ref = statistics.median(history[-4:]) if history else act
            shifted = (max(act, ref) >= STATIC_ACTIVITY and not 1 / SHIFT_RATIO
                       <= max(act, 0.5) / max(ref, 0.5) <= SHIFT_RATIO)
            raw = shifted or any(i in self.cuts for i in range(start, end))
            quality = psnr(sum(f.sse_y for f in frames), self.samples * CHUNK)
            at_floor = all(f.qp is not None and f.qp <= finest for f in frames)
            out.append(Chunk(start, end, any(f.key for f in frames), sum(f.bits for f in frames),
                             quality, act, raw or previous_raw,
                             act < STATIC_ACTIVITY and (quality >= RESOLVED_PSNR_DB or at_floor),
                             self.channel_bits(start, end)))
            previous_raw = raw
            history.append(act)
        return out

    def chunk_of(self, index: int) -> Chunk | None:
        return next((c for c in self.chunks if c.start <= index < c.end), None)

    def changed_at(self, index: int) -> bool:
        chunk = self.chunk_of(index)
        return chunk.changed if chunk else bool({index, index - 1} & self.cuts)

    def flag(self, check: str, where: str, detail: str, value: float, excused: bool) -> None:
        self.violations.append(Violation(check, EXCUSED if excused else FAIL, where,
                                         detail + (" [source changed]" if excused else ""), value))

    def trailing_window(self, chunk: Chunk) -> list[Chunk]:
        """The steady chunks in the TRAILING_SECONDS before `chunk` since the last source
        change (none when fewer than three)."""
        horizon = chunk.start - TRAILING_SECONDS * self.fps
        prior: list[Chunk] = []
        for c in self.chunks:
            if c.start >= chunk.start:
                break
            if c.changed:
                prior = []
            elif not c.key and c.start >= horizon:
                prior.append(c)
        return prior if len(prior) >= 3 else []

    def trailing_median(self, chunk: Chunk) -> float | Fraction | None:
        """M_j: what `chunk` would spend at the trailing median (`expected_bits`)."""
        return expected_bits(self.trailing_window(chunk), chunk)

    @property
    def psnr_y(self) -> list[float]:
        return [psnr(f.sse_y, self.samples) for f in self.frames]

    def psnr_yuv(self) -> float | None:
        """Sequence PSNR-YUV by the benchmark's own reducer (per-plane, per-frame PSNR
        capped as `framepipe.psnr_from_mse`, then `metrics.psnr_measurement`); None
        without chroma SSE."""
        if any(f.sse_u is None or f.sse_v is None for f in self.frames):
            return None
        chroma = self.samples // 4
        mse = [(f.sse_y / self.samples, f.sse_u / chroma, f.sse_v / chroma)
               for f in self.frames]
        return psnr_measurement(psnr_from_mse(mse)).summary["psnr_yuv"]


def c1_buffer(run: Run) -> None:
    added, inherited, peak = run.overruns
    if added:
        run.flag("C1", "stream", f"peak {peak:.3f} buffers, {added} frames over", peak,
                 excused=False)
    if inherited:
        run.flag("C1", "stream", f"{inherited} frames over capacity only by bits queued before "
                 "the target drop", peak, excused=True)


def outstanding_loan(run: Run) -> float:
    """Bits the overshoot bound excuses: for each key whose loan horizon (RATE_MIN_SECONDS,
    `rate.key_repay_seconds`) does not fit in the run, its bits above one drain (its loan)
    less the net underspend of the frames after it (what is already repaid), never below
    zero nor above the loan. Only the key's own excess: the frames after it still count."""
    horizon = round(RATE_MIN_SECONDS * run.fps)
    total = 0.0
    for k in run.keys:
        if k == 0 or k + horizon <= len(run.frames):
            continue
        loan = max(0.0, run.frames[k].bits - run.drain_at(k))
        repaid = sum(run.drain_at(f.index) - f.bits for f in run.frames[k + 1:])  # net since
        total += min(loan, max(0.0, loan - repaid))
    return total


def c2_rate(run: Run) -> None:
    seconds = len(run.frames) / run.fps
    rate = sum(f.bits for f in run.frames) / run.channel_bits()
    loan = outstanding_loan(run)
    over = (sum(f.bits for f in run.frames) - loan) / run.channel_bits()
    if over > RATE_MAX:
        short = seconds < RATE_MIN_SECONDS
        run.flag("C2", "stream", f"rate {over:.3f} T without {loan:.0f} b of late-key loan "
                 f"(whole run {rate:.3f} T)" + (f" (a {seconds:.1f} s run: under the loan "
                                               "horizon)" if short else ""),
                 over, excused=short)
    if rate < RATE_MIN:
        # undershoot counts only on the chunks that are not fully resolved static content
        open_chunks = [c for c in run.chunks if not c.static_resolved]
        channel = sum(run.channel_bits(c.start, c.end) for c in open_chunks)
        spent = sum(c.bits for c in open_chunks) / channel if channel else 1.0
        run.flag("C2", "stream", f"rate {rate:.3f} T; unresolved chunks {spent:.3f} T",
                 rate, excused=spent >= RATE_MIN)


def codings_share(runs: list[Run]) -> dict[str, float]:
    """Share of frames coded once, twice, three times and four or more times, and the share
    coded more than once (the owner's re-coding figure)."""
    counts = Counter(min(f.codings, 4) for r in runs for f in r.frames)
    total = sum(counts.values()) or 1
    return {"frames": float(sum(counts.values())), "recoded": 1 - counts[1] / total,
            **{f"codings_{n}{'+' if n == 4 else ''}": counts[n] / total for n in (1, 2, 3, 4)}}


def c3_forecast(run: Run) -> None:
    for f in run.frames:
        if f.predicted is None:
            continue
        floor = run.drain_at(f.index) / 4
        if f.codings > 1 and not f.first_forecast_logged:
            # the first coding was discarded and its forecast is not in the log: the kept
            # packet against the kept forecast is only a diagnostic, never a pass
            run.violations.append(Violation(
                "C3", INCOMPLETE, f"frame {f.index}", f"re-coded ({f.codings} codings) without "
                "forecast_first_bits: first coding not measurable", math.nan))
            continue
        actual = f.first_bits if f.first_bits is not None and f.codings > 1 else f.bits
        ratio = max(actual, floor) / max(f.predicted, floor)
        if not 1 / MISS_FACTOR <= ratio <= MISS_FACTOR:
            run.flag("C3", f"frame {f.index}", f"{'key' if f.key else f'T{f.layer}'} first coding "
                     f"{actual} b vs forecast {f.predicted:.0f} b = {ratio:.2f}x "
                     f"({(actual - f.predicted) / run.drain_at(f.index):+.1f} drains)",
                     ratio, excused=run.changed_at(f.index))


def planned_refinement_excused(run: Run, f: Frame, overrun: bool) -> bool:
    """A planned refinement burst on static content (coordinator, 2026-12-05) is excused
    only when the encoder's flag is backed by independent evidence: the source is static
    by the checker's own measure in two complete chunks (the frame's and the one before;
    the frame's and the one after in the first chunk), the first
    coding is within MISS_FACTOR of its own forecast, and the buffer never overran."""
    if not f.planned_refinement or overrun or f.predicted is None:
        return False
    if f.codings > 1 and not f.first_forecast_logged:
        return False
    chunk = run.chunk_of(f.index)
    if chunk is None:
        return False
    at = run.chunks.index(chunk)
    # two complete chunks of source evidence: the one before and the burst's own; a burst
    # in the first chunk (the first-key refinement sits there by design) uses its own and
    # the one after; with fewer than two chunks there is no excuse
    pair = run.chunks[at - 1:at + 1] if at > 0 else run.chunks[at:at + 2]
    if len(pair) < 2 or any(c.activity >= STATIC_ACTIVITY for c in pair):
        return False
    floor = run.drain_at(f.index) / 4
    actual = f.first_bits if f.first_bits is not None and f.codings > 1 else f.bits
    return 1 / MISS_FACTOR <= max(actual, floor) / max(f.predicted, floor) <= MISS_FACTOR


def c4_frame_size(run: Run) -> None:
    key_bits = None
    overrun = run.overruns[0] > 0
    for f in run.frames:
        if f.key:
            key_bits = f.bits
            continue
        drains = f.bits / run.drain_at(f.index)
        if drains > FRAME_DRAINS:
            detail = (f"T{f.layer} {f.bits} b = {drains:.1f} drains, "
                      f"{f.bits / key_bits:.2f}x the key" if key_bits else f"{drains:.1f} drains")
            planned = planned_refinement_excused(run, f, overrun)
            run.flag("C4", f"frame {f.index}",
                     detail + (" [planned refinement on a static source]" if planned else ""),
                     drains, excused=planned or run.changed_at(f.index))


def c5_chunk_bits(run: Run) -> None:
    overrun = run.overruns[0] > 0
    for c in run.chunks:
        if c.key:
            continue
        median = run.trailing_median(c)
        if median is None or abs(c.bits - median) <= FLOOR_DRAINS * run.drain_at(c.start):
            continue
        ratio = c.bits / median if median else math.inf
        if not 1 / CHUNK_RATIO <= ratio <= CHUNK_RATIO:
            residual = planned_residual(run, c, median, overrun) if ratio > 1 else None
            planned = residual is not None and residual <= CHUNK_RATIO * median
            run.flag("C5", f"chunk {c.start}-{c.end - 1}", f"{c.bits} b = {float(ratio):.2f}x "
                     f"the trailing median {float(median):.0f} b"
                     + (" [planned refinement on a static source]" if planned else "")
                     + (f" [{float(residual):.0f} b without its planned refinement]"
                        if residual is not None and not planned else ""),
                     float(ratio), excused=planned or c.changed)


def planned_residual(run: Run, c: Chunk, median: float, overrun: bool) -> float | None:
    """An upward chunk swing without its planned refinement: a planned deep refinement of a
    still scene is by design a one-off swing that repays itself, so each of the chunk's
    frames that passes C4's cross-check (`planned_refinement_excused`) counts as an ordinary
    frame (a quarter of the trailing chunk median) and the rest of the chunk stands as
    coded. None when no frame of the chunk qualifies."""
    allowance = median / CHUNK
    qualifying = [f for f in run.frames[c.start:c.end]
                  if planned_refinement_excused(run, f, overrun)]
    if not qualifying:
        return None
    return c.bits - sum(max(0.0, f.bits - allowance) for f in qualifying)


def c6_quality(run: Run) -> None:
    """Chunk quality against the recent best. Inside a declared disturbance (a hard case's
    starved second, the stimulus itself) chunks are not judged and do not enter the recent
    best, so from the restore frame on chunks are judged against the pre-disturbance level
    (from the first chunk that starts at or after the restore frame: up to CHUNK - 1 frames
    after it)."""
    recent: list[float] = []
    start, end = run.disturbance or (0, 0)
    for c in run.chunks:
        if start <= c.start < end or (c.start < start < c.end):
            continue
        if c.key:
            continue
        if recent and max(recent) - c.psnr > DROP_DB:
            run.flag("C6", f"chunk {c.start}-{c.end - 1}", f"{c.psnr:.2f} dB, "
                     f"{max(recent) - c.psnr:.2f} dB under the recent best", max(recent) - c.psnr,
                     excused=c.changed)
        recent = (recent + [c.psnr])[-LOOKBACK:]


def chunk_pulse(run: Run) -> float | None:
    """`periodic_pulse` with every steady chunk's first frame in the key's role: each
    start's PSNR-Y over the median of the up-to-8 non-start frames before it; the mean of
    their magnitudes, so better and worse starts cannot cancel."""
    starts = {c.start for c in run.chunks}
    mask = [f.key or f.index in starts for f in run.frames]
    psnr_y = run.psnr_y
    jumps = [periodic_pulse(psnr_y, mask, [c.start]) for c in run.chunks
             if not c.key and not c.changed]
    jumps = [abs(j) for j in jumps if j is not None]
    return statistics.fmean(jumps) if jumps else None


def key_pulse(run: Run) -> float | None:
    return periodic_pulse(run.psnr_y, [f.key for f in run.frames], run.keys[1:])


def c7_pulse(run: Run) -> None:
    pulse = chunk_pulse(run)
    if pulse is not None and pulse > PULSE_DB:
        run.flag("C7", "stream", f"chunk-start pulse {pulse:.2f} dB", pulse, excused=False)


def structure_switches(run: Run) -> list[int]:
    """First frames of chunks whose layer pattern differs from the previous chunk's."""
    out, previous = [], None
    for c in run.chunks:
        pattern = None if c.key else tuple(f.layer for f in run.frames[c.start:c.end])
        if previous is not None and pattern is not None and pattern != previous:
            out.append(c.start)
        previous = pattern
    return out


def c8_settle(run: Run) -> None:
    for f in run.frames:
        if f.codings > MAX_CODINGS:
            run.flag("C8", f"frame {f.index}", f"{f.codings} codings", f.codings, excused=False)
    events = sorted(set(run.keys[1:]) | set(structure_switches(run)))
    for event in events:
        at = run.chunk_of(event)
        if at is None:
            continue
        prior = run.trailing_window(at)
        index = run.chunks.index(at)
        if not prior:
            continue  # nothing to compare against
        median = expected_bits(prior, at)
        after = []
        for c in run.chunks[index + 1:index + 1 + 2 * SETTLE_CHUNKS]:
            if c.changed or c.key:
                break  # a later source change or key ends the observation, never undoes it
            after.append(c)
        inside = [within_band(run, c, prior) for c in after]
        if settle_verdict(inside) is False:
            kind = "key" if event in run.keys else "switch"
            run.flag("C8", f"{kind} at frame {event}", f"chunks after it not back within "
                     f"[M/2, 2M] of {float(median):.0f} b within {SETTLE_CHUNKS} chunks",
                     float(inside.count(False)), excused=False)


def expected_bits(prior: list[Chunk], c: Chunk) -> float | Fraction | None:
    """What chunk `c` would spend at the median of `prior`: their median bits where every
    chunk had the same channel budget (a constant target: the plain integer comparison, bit
    for bit); across different budgets (a rate change), their median share of the channel
    times c's channel, in exact arithmetic, so a requested rate change is not a swing."""
    if not prior:
        return None
    if all(p.channel == c.channel for p in prior):
        return statistics.median(p.bits for p in prior)
    share = statistics.median(Fraction(p.bits) / Fraction(p.channel) for p in prior)
    return share * Fraction(c.channel)


def within_band(run: Run, c: Chunk, prior: list[Chunk]) -> bool:
    """The chunk spends within [M/2, 2M] of what it would spend at the median of `prior`,
    or within FLOOR_DRAINS of it."""
    expected = expected_bits(prior, c)
    return (expected / SETTLE_BAND <= c.bits <= SETTLE_BAND * expected
            or abs(c.bits - expected) <= FLOOR_DRAINS * run.drain_at(c.start))


def recovery_frames(run: Run, start: int, end: int) -> int | None:
    """Frames from the end of a disturbance (`end`, e.g. the frame a dipped target is
    restored) until spend is back: the first chunk from there that begins SETTLE_CHUNKS chunks
    in a row within [M/2, 2M] of M, the median of the steady chunks in the TRAILING_SECONDS
    before the disturbance began (`start`), target-normalised. None when it does not come
    back before the run, or a key, ends the observation. Measured in whole chunks: a stream
    back at once reports the distance from `end` to the next chunk start (up to CHUNK - 1)."""
    first = run.chunk_of(start)
    prior = run.trailing_window(first) if first else []
    if not prior:
        return None
    after = [c for c in run.chunks if c.start >= end]
    stop = next((n for n, c in enumerate(after) if c.key), len(after))
    after = after[:stop]
    inside = [within_band(run, c, prior) for c in after]
    for n in range(len(after) - SETTLE_CHUNKS + 1):
        if all(inside[n:n + SETTLE_CHUNKS]):
            return after[n].start - end
    return None


def settle_verdict(inside: list[bool]) -> bool | None:
    """Whether some run of SETTLE_CHUNKS in-band chunks starts within SETTLE_CHUNKS chunks of
    the event: True settled, False missed (every candidate start already has an out-of-band
    chunk in the observed prefix), None not yet decidable (the observation ended early)."""
    undecided = False
    for start in range(SETTLE_CHUNKS + 1):
        window = inside[start:start + SETTLE_CHUNKS]
        if False in window:
            continue
        if len(window) == SETTLE_CHUNKS:
            return True
        undecided = True
    return None if undecided else False


def stats(run: Run) -> dict[str, float]:
    """The raw size of what each check measures, violation or not (the calibration basis)."""
    misses = [max(f.first_bits if f.first_bits is not None and f.codings > 1 else f.bits,
                  run.drain_at(f.index) / 4) / max(f.predicted, run.drain_at(f.index) / 4)
              for f in run.frames
              if f.predicted is not None and (f.codings == 1 or f.first_forecast_logged)]
    ratios, drops, recent = [], [], []
    for c in run.chunks:
        if c.key:
            continue
        median = run.trailing_median(c)
        if not c.changed and median and abs(c.bits - median) > FLOOR_DRAINS * run.drain_at(
                c.start):
            ratios.append(float(max(c.bits / median, median / max(c.bits, 1))))
        if recent and not c.changed:
            drops.append(max(recent) - c.psnr)
        recent = (recent + [c.psnr])[-LOOKBACK:]
    return {"rate": sum(f.bits for f in run.frames) / run.channel_bits(),
            "miss": max((max(m, 1 / m) for m in misses), default=math.nan),
            "drains": max((f.bits / run.drain_at(f.index) for f in run.frames if not f.key),
                          default=0.0),
            "chunk_ratio": max(ratios, default=1.0), "drop_db": max(drops, default=0.0),
            "pulse_db": chunk_pulse(run) or 0.0}


ALL_CHECKS = (c1_buffer, c2_rate, c3_forecast, c4_frame_size, c5_chunk_bits, c6_quality,
              c7_pulse, c8_settle)


def check(run: Run) -> Run:
    run.violations = []
    for one in ALL_CHECKS:
        one(run)
    return run


def failed(run: Run) -> bool:
    return any(v.status in (FAIL, INCOMPLETE) for v in run.violations)


# --- reading logs and sources -------------------------------------------------------------

def read_logs(rate_log: Path, sse_log: Path) -> list[Frame]:
    """Our encoder's frames from its `--rate-log` and `--sse-log` (by column name)."""
    with open(rate_log, newline="") as f:
        rows = list(csv.DictReader(f))
    with open(sse_log, newline="") as f:
        sse = {int(r["frame"]): (float(r["sse_y"]), float(r["sse_u"]), float(r["sse_v"]))
               for r in csv.DictReader(f)}

    def number(row: dict, name: str) -> float | None:
        value = row.get(name)
        return float(value) if value not in (None, "") else None
    frames = []
    recoded_before = 0
    for r in rows:
        index, codings = int(r["frame"]), int(r.get("codings") or 1)
        # A coded repeat keeps the previous frame's attempt count in `codings`
        # (frame_plan.rs): a frame counts as re-coded only when it is not a repeat (the
        # `repeat` column where logged) and the cumulative `recoded_frames` counter moved.
        recoded = int(r.get("recoded_frames") or 0)
        retried = recoded > recoded_before if "recoded_frames" in r else codings > 1
        if r.get("repeat") not in (None, "", "0"):
            retried = False
        recoded_before = recoded
        codings = codings if retried else 1
        # `predicted_bits` is the KEPT coding's forecast (a re-code's goal). A re-coded
        # frame is measured only from the logged values of its first coding's forecast
        # (`forecast_first_bits`) and size (`first_coding_bits`); nothing is derived (some
        # builds' `misprediction_ratio` describes the kept coding), else it is INCOMPLETE.
        first_forecast = number(r, "forecast_first_bits")
        first = number(r, "first_coding_bits")
        logged = first_forecast is not None and first is not None
        if not logged:
            first = None
        frames.append(Frame(index=index, key=r["type"] == "Key", bits=int(r["bytes"]) * 8,
                            sse_y=sse[index][0], sse_u=sse[index][1], sse_v=sse[index][2],
                            first_bits=int(first) if first is not None else None,
                            predicted=(first_forecast if first_forecast is not None
                                       else number(r, "predicted_bits")), qp=number(r, "qp"),
                            layer=int(r.get("temporal_layer") or 0), codings=codings,
                            first_forecast_logged=logged,
                            planned_refinement=r.get("planned_refinement") == "1",
                            planned_recovery=r.get("planned_recovery") == "1"))
    if [f.index for f in frames] != list(range(len(frames))):
        raise ValueError(f"{rate_log}: frame indices are not 0..{len(frames) - 1}")
    return frames


def luma_frames(stream: Iterable[bytes], width: int, height: int) -> Iterator[np.ndarray]:
    for raw in stream:
        yield np.frombuffer(raw, np.uint8, width * height).reshape(height, width)


def evidence(lumas: Iterable[np.ndarray]) -> Evidence:
    """Content evidence from the source's luma planes (8-bit), point-sampled every
    SUBSAMPLE samples on both axes."""
    activity, histogram, luma, previous, previous_hist = [], [], [], None, None
    for plane in lumas:
        small = plane[::SUBSAMPLE, ::SUBSAMPLE].astype(np.int16)
        hist = np.bincount(small.ravel() * HISTOGRAM_BINS // 256, minlength=HISTOGRAM_BINS)
        hist = hist / hist.sum()
        if previous is None:
            activity.append(0.0)
            histogram.append(0.0)
        else:
            activity.append(float(np.abs(small - previous).mean()))
            histogram.append(float(np.abs(hist - previous_hist).sum()))
        luma.append(float(small.mean()))
        previous, previous_hist = small, hist
    return Evidence(activity, histogram, luma)

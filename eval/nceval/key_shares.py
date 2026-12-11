"""Key shares: how much of a stream is key frames, judged at more than one share.

Owner rule (2026-11-22): key-frame distance is dealt with properly in cost
estimates, screening and the decision of how much quality and CPU go into the
key. Nothing is tuned to one assumption: every acceptance screen measures
quality AND CPU at each share in KEY_SHARES (at least 1 key in 150 frames and
1 key in 300), CPU at the same share and in the same rate mode as its quality.
Why: on 2026-11-22 a key RD search was accepted on screens at 1 key in 300
frames and cost +4-7 % CPU on the chart's 1 key in 150 (reverted, 8b77a4e89).

A share is periodic keys, never the first key alone: the first key follows other
rate-control rules (`rate.key_level_finer` acts only on periodic keys; a screen at
150 f / 1 key and 300 f / 1 key found that arm exactly inert, coordinator
2026-11-22). So share N is measured on a window from frame 0 with a key every N
frames, long enough for at least MIN_PERIODIC_KEYS periodic keys after the first
(`window`: 600 f at 150, 900 f at 300). The period is in frames, not seconds, so
a 25 fps clip has the same share as a 30 fps one. The first key is still inside
the window (1 of the 4 keys at 150, 1 of 3 at 300); it is not scored apart.

The long-window fast loop (tools/bench/longwindow.py) and the CPU A/B's `--key-shares`
(tools/dev/aws_cpu_ab.py) measure at these shares.

This module is the one place that defines the shares; docs/PROCEDURES.md
"Key shares" describes the rule.
"""

from __future__ import annotations

from dataclasses import dataclass


#: Frames per key of the shares every acceptance screen measures (owner minimum).
REQUIRED_PERIODS = (150, 300)
KEY_SHARES = REQUIRED_PERIODS
#: Periodic keys (after the first) a share's window holds at least.
MIN_PERIODIC_KEYS = 2
#: The shortest window (the long-window protocol's 600 frames, levels.LONG_FRAMES).
MIN_WINDOW = 600


@dataclass(frozen=True)
class KeyShare:
    """1 key in `period` frames: a window from frame 0 with a key every `period`."""
    period: int

    @property
    def window(self) -> int:
        """Frames coded: MIN_PERIODIC_KEYS periodic keys and the frames after the last."""
        return max(MIN_WINDOW, (MIN_PERIODIC_KEYS + 1) * self.period)

    @property
    def label(self) -> str:
        return f"1/{self.period}"

    def describe(self) -> str:
        return f"1 key in {self.period} f ({self.window} f from frame 0, key every {self.period} f)"


def shares(periods: tuple[int, ...] | list[int] | None = None) -> list[KeyShare]:
    """The shares to measure: `periods` (default KEY_SHARES), which must include the
    owner's minimum REQUIRED_PERIODS."""
    chosen = sorted(set(periods or KEY_SHARES))
    missing = [p for p in REQUIRED_PERIODS if p not in chosen]
    if missing:
        raise ValueError(f"key shares {chosen} leave out the required "
                         f"{', '.join(f'1/{p}' for p in missing)} (owner minimum: "
                         f"{', '.join(f'1/{p}' for p in REQUIRED_PERIODS)})")
    if any(p < 1 for p in chosen):
        raise ValueError(f"key periods must be positive: {chosen}")
    return [KeyShare(p) for p in chosen]


def parse_periods(text: str | None) -> list[KeyShare]:
    """`--key-shares 150,300` (None: KEY_SHARES)."""
    return shares([int(v) for v in text.split(",")] if text else None)



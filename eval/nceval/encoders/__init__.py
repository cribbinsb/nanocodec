"""Encoder adapters and the registry of anchor configurations.

Names in ANCHORS are stable: they are the keys stored in the results
database, so renaming one orphans its history.
"""

from __future__ import annotations

from .anchors import X264, X265, Kvazaar, LibaomRealtime, SvtAv1
from .base import CodingStructure, EncodeJob, EncoderAdapter
from .openh264 import openh264_anchors


def _build_registry() -> dict[str, EncoderAdapter]:
    adapters: list[EncoderAdapter] = [
        *openh264_anchors(),
        X264("superfast"), X264("veryfast"),
        X265("ultrafast"),
        Kvazaar("ultrafast"), Kvazaar("superfast"),
        *(SvtAv1(preset) for preset in (10, 11, 12, 13)),
        *(LibaomRealtime(speed) for speed in (8, 10, 11)),
    ]
    return {adapter.name: adapter for adapter in adapters}


ANCHORS: dict[str, EncoderAdapter] = _build_registry()

__all__ = ["ANCHORS", "CodingStructure", "EncodeJob", "EncoderAdapter"]

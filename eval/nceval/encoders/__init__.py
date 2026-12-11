"""Encoder adapters: how each encoder is run for a job (nceval.encoders.base), our own
(nceval.encoders.nanocodec: presets, CLI arguments) and the reference encoders
(nceval.encoders.anchors, openh264), used by the standards lens (nceval.ctc) and the
conformance tools. The registry of the fixed-QP sweeps was removed with them (2026-12-09).
"""

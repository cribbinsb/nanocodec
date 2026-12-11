"""The held-out folds both learned models of the structure-and-size capture use (the size model,
eval/learned/size_model/refit.py, and the structure choice): whole source groups, by hash, so a
source and every window, codec and rate of it sit on one side, the same side for both models."""

from __future__ import annotations

import hashlib

FOLDS = 5


def fold_of(group: str) -> int:
    """The fold of a source group (a catalogue file, or a camera campaign's directory)."""
    return int(hashlib.sha1(str(group).encode()).hexdigest(), 16) % FOLDS

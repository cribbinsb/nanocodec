"""The nn dataset: labelled encoder decisions for learned models (the only way to read it).

The encoder writes shards (`nanocodec encode --label-dump`); this package plans and runs
the encodes (generate), checks every shard (validate), releases immutable versions with a
manifest (version), splits by whole sources with leakage checks (split), and reports
coverage and the dataset card (coverage). Layout: docs/analysis/nn-dataset-schema.md.

Readers use:

    from nceval import nndata
    shards = nndata.load_version("v0")                    # every shard, schema-checked
    sides = nndata.split_of(shards, seed="nn-lead-1")      # clip -> train / heldout
    weights = nndata.balance_weights(shard)               # per superblock row
"""

from __future__ import annotations

from pathlib import Path

import numpy as np

from .schema import FORMAT_VERSION, SLOTS
from .shard import Shard, ShardError, load
from .splits import HELD_OUT, TRAIN, LeakageError, check_split, split
from .version import ROOT, shard_dirs, verify

#: A superblock counts as easy (trivially coded) when pre-analysis marks at least this
#: share of its 8x8 cells static, or it is in an inter frame whose source did not change
#: by more than EASY_ZERO_SAD per sample against the last frame.
EASY_STATIC_SHARE = 0.9
EASY_ZERO_SAD = 1.0

__all__ = ["FORMAT_VERSION", "HELD_OUT", "SLOTS", "TRAIN", "LeakageError", "Shard",
           "ShardError", "balance_weights", "easy_rows", "load", "load_version", "split_of"]


def load_version(name: str, root: Path = ROOT, check: bool = True) -> list[Shard]:
    """Every shard of released version `name`; with `check`, the manifest must match."""
    directory = root / name
    if check:
        changed = verify(directory)
        if changed:
            raise ShardError(f"{directory}: shards differ from the manifest: {changed[:5]}")
    return [load(path) for path in shard_dirs(directory)]


def split_of(shards: list[Shard], seed: str) -> dict[str, str]:
    """Clip name -> TRAIN / HELD_OUT by whole source groups (nceval.nndata.splits)."""
    clips = [s.meta["job"]["clip_meta"] for s in shards]
    sides = split(clips, seed)
    check_split(clips, sides)
    return sides


def easy_rows(shard: Shard) -> np.ndarray:
    """Per superblock row: whether it is an easy, near-static case (module constants)."""
    sb, frames = shard["sb"], shard["frame"]
    key_of = dict(zip(frames["index"].tolist(), frames["key"].tolist()))
    inter = np.array([not key_of[f] for f in sb["frame"].tolist()], bool)
    return inter & ((sb["static_share"] >= EASY_STATIC_SHARE) | (sb["zero_sad"] <= EASY_ZERO_SAD))


def balance_weights(shard: Shard, easy_weight: float | None = None) -> np.ndarray:
    """Per superblock row: a sampling weight that gives easy and hard rows equal total
    weight (or `easy_weight` per easy row, hard rows 1), so a model is not trained mostly
    on trivial blocks."""
    easy = easy_rows(shard)
    if easy_weight is None:
        n_easy, n_hard = int(easy.sum()), int((~easy).sum())
        easy_weight = n_hard / n_easy if n_easy and n_hard else 1.0
    return np.where(easy, easy_weight, 1.0)

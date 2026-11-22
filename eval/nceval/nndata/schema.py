"""The shard layout (format version 1): every table's columns, dtypes and row shapes.

The encoder writes shards (`nanocodec encode --label-dump`, crates/nc-cli/src/label_dump.rs);
this module is the reader's copy of that layout, and the loader refuses any shard that does
not match it column for column. docs/analysis/nn-dataset-schema.md says what each column means.
"""

from __future__ import annotations

from dataclasses import dataclass

#: The shard format the encoder writes (label_dump.rs FORMAT_VERSION).
FORMAT_VERSION = 1
#: Candidate slots of a node, in the encoder's order (labels.rs CANDIDATE_SLOTS).
SLOTS = ("leaf", "split", "horizontal", "vertical", "horizontal_triple", "vertical_triple")
SLOT_LEAF, SLOT_SPLIT = 0, 1
#: A node below a planned leaf has no planned slot.
SLOT_NONE = 255
PATCH_SIDE = 32
TABLES = ("frame", "sb", "node")


@dataclass(frozen=True)
class Column:
    name: str
    dtype: str
    row_shape: tuple[int, ...] = ()


PAIR, QUAD, PATCH = (2,), (4,), (PATCH_SIDE, PATCH_SIDE)

COLUMNS: dict[str, tuple[Column, ...]] = {
    "frame": (
        Column("index", "<u4"), Column("key", "|u1"), Column("temporal_layer", "|u1"),
        Column("quantizer", "<u4"), Column("lambda", "<f4"), Column("noise_sigma", "<f4"),
        Column("width", "<u4"), Column("height", "<u4"), Column("superblock_log2", "|u1"),
        Column("min_block_log2", "|u1"),
    ),
    "sb": (
        Column("frame", "<u4"), Column("x", "<u4"), Column("y", "<u4"), Column("inside", "|u1"),
        Column("cost", "<f4"), Column("ns", "<u8"), Column("luma_mean", "<f4"),
        Column("luma_variance", "<f4"), Column("gradient", "<f4", PAIR),
        Column("coherence", "<f4"), Column("block_variance", "<f4", PAIR),
        Column("static_share", "<f4"), Column("still", "<f4", PAIR), Column("zero_sad", "<f4"),
        Column("best_sad", "<f4"), Column("motion", "<f4", QUAD),
        Column("search_vector", "<i2", PAIR), Column("residual_energy", "<f4"),
        Column("patch", "|u1", PATCH), Column("residual", "<i2", PATCH),
    ),
    "node": (
        Column("frame", "<u4"), Column("sb", "<u4"), Column("parent", "<i4"), Column("x", "<u4"),
        Column("y", "<u4"), Column("log2", "|u1"), Column("planned", "|u1"),
        Column("chosen", "|u1"), Column("eligible", "|u1"),
        Column("cost", "<f4", (len(SLOTS),)), Column("ns", "<u8", (len(SLOTS),)),
    ),
}

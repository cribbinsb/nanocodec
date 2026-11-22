"""Read one shard of the nn dataset (the only reader), and pack it for keeping.

A shard is one encode with `--label-dump`: `labels.json`, `meta.json` and the tables of
nceval.nndata.schema, either as the encoder wrote them (`<table>/<column>.npy`) or packed
into one compressed `tables.npz` (`pack`). In a released version the source patches
(`sb.patch`) live once per clip, start frame and superblock size in the version's patch
store (`store_patches`), since every rung and rate of a clip codes the same source; the
loader puts them back, so readers always see the full table. Loading checks the format version and every
column's dtype, row shape and row count against the schema, and raises ShardError on any
mismatch: a shard is used whole and as specified, or not at all.
"""

from __future__ import annotations

import json
from dataclasses import dataclass, field
from pathlib import Path

import numpy as np

from .schema import COLUMNS, FORMAT_VERSION, TABLES

LABELS_FILE, META_FILE, PACKED_FILE = "labels.json", "meta.json", "tables.npz"
#: The version's patch store, relative to the version (shards sit two levels below it).
PATCH_STORE = "patches"
#: meta.json key naming the shard's patch file in the store.
PATCH_KEY = "patch_store_file"


class ShardError(ValueError):
    """A shard that does not match the schema."""


@dataclass
class Shard:
    path: Path
    labels: dict
    meta: dict
    tables: dict[str, dict[str, np.ndarray]] = field(default_factory=dict)

    def __getitem__(self, table: str) -> dict[str, np.ndarray]:
        return self.tables[table]

    def rows(self, table: str) -> int:
        return len(next(iter(self.tables[table].values())))


def _read_columns(path: Path, only: set[str] | None = None) -> dict[str, dict[str, np.ndarray]]:
    """The shard's columns (`only`: just these `table.column` keys)."""
    wanted = (lambda key: True) if only is None else (lambda key: key in only)
    packed = path / PACKED_FILE
    if packed.exists():
        with np.load(packed) as data:
            tables: dict[str, dict[str, np.ndarray]] = {t: {} for t in TABLES}
            for key in data.files:
                table, _, column = key.partition(".")
                if table not in tables:
                    raise ShardError(f"{packed}: unknown table in {key!r}")
                if wanted(key):
                    tables[table][column] = data[key]
            return tables
    return {t: {c.name: np.load(path / t / f"{c.name}.npy") for c in COLUMNS[t]
                if wanted(f"{t}.{c.name}") and (path / t / f"{c.name}.npy").exists()}
            for t in TABLES}


def check_columns(path: Path, tables: dict[str, dict[str, np.ndarray]], tools: int) -> None:
    """Every schema column present with its dtype and row shape, one row count per table,
    nothing extra."""
    for table, columns in COLUMNS.items():
        got = tables.get(table, {})
        expected = {c.name for c in columns}
        if set(got) != expected:
            raise ShardError(f"{path}: {table} columns differ: missing "
                             f"{sorted(expected - set(got))}, extra {sorted(set(got) - expected)}")
        counts = {len(got[c.name]) for c in columns}
        if len(counts) != 1:
            raise ShardError(f"{path}: {table} row counts differ: "
                             f"{ {c.name: len(got[c.name]) for c in columns} }")
        for c in columns:
            array = got[c.name]
            if array.dtype.str != c.dtype or array.shape[1:] != c.shape_for(tools):
                raise ShardError(f"{path}: {table}.{c.name} is {array.dtype.str}{array.shape[1:]}, "
                                 f"schema {c.dtype}{c.shape_for(tools)}")


def load(path: Path, only: set[str] | None = None) -> Shard:
    """The shard at `path`, checked against the schema; with `only`, just those
    `table.column` keys (for summaries over many shards: the rest stay unread and
    unchecked)."""
    path = Path(path)
    try:
        labels = json.loads((path / LABELS_FILE).read_text())
    except FileNotFoundError as error:
        raise ShardError(f"{path}: not a shard ({LABELS_FILE} missing)") from error
    if labels.get("format_version") != FORMAT_VERSION:
        raise ShardError(f"{path}: format version {labels.get('format_version')}, "
                         f"this reader reads {FORMAT_VERSION}")
    meta_path = path / META_FILE
    meta = json.loads(meta_path.read_text()) if meta_path.exists() else {}
    tables = _read_columns(path, only)
    tools = labels.get("tools")
    if not isinstance(tools, list) or not tools or tools[0] != "preset":
        raise ShardError(f"{path}: labels.json tools {tools!r}: the preset's slot comes first")
    if only is not None:
        return Shard(path=path, labels=labels, meta=meta, tables=tables)
    if PATCH_KEY in meta:
        tables["sb"]["patch"] = _stored_patches(path, meta[PATCH_KEY], tables["sb"])
    check_columns(path, tables, len(tools))
    return Shard(path=path, labels=labels, meta=meta, tables=tables)


def pack(path: Path) -> Path:
    """Pack an unpacked shard's columns into one compressed `tables.npz` (about 3x
    smaller; first shard 29 -> 8.8 MB) and remove the column files. Checked first."""
    path = Path(path)
    shard = load(path)
    packed = path / PACKED_FILE
    # Written whole, then renamed: a run killed while packing leaves no partial file.
    partial = path / f".{PACKED_FILE}.partial.npz"
    np.savez_compressed(partial, **{f"{t}.{c}": a for t, cols in shard.tables.items()
                                    for c, a in cols.items()})
    partial.rename(packed)
    for table in TABLES:
        for column in COLUMNS[table]:
            (path / table / f"{column.name}.npy").unlink()
        (path / table).rmdir()
    return packed


def _patch_file(path: Path, name: str) -> Path:
    return path.parents[1] / PATCH_STORE / name


def _patch_index(sb: dict[str, np.ndarray], side: int) -> tuple[np.ndarray, ...]:
    return sb["frame"].astype(np.int64), (sb["y"] // side).astype(np.int64), \
        (sb["x"] // side).astype(np.int64)


def _stored_patches(path: Path, name: str, sb: dict[str, np.ndarray]) -> np.ndarray:
    with np.load(_patch_file(path, name)) as store:
        patches, side = store["patches"], int(store["superblock"])
    return patches[_patch_index(sb, side)]


def store_patches(path: Path, store: Path) -> None:
    """Move the packed shard's source patches into the version's `store`: one file per
    clip, start frame, superblock size and coded size, indexed [frame, sb row, sb column].
    A shard whose coded size changes, or whose patches differ from those stored (a rung
    that prefilters or rescales its input), keeps its own."""
    shard = load(path)
    job = shard.meta["job"]
    frames = shard["frame"]
    side = 1 << int(frames["superblock_log2"][0])
    sizes = {(int(w), int(h)) for w, h in zip(frames["width"], frames["height"])}
    if len(sizes) != 1:
        # A stream that changed its coded size (adaptive resolution) codes other source
        # samples under the same superblock keys: its patches stay in the shard.
        return
    (width, height), = sizes
    name = f"{job['clip']}@{job['start_frame']}~sb{side}~{width}x{height}.npz"
    sb = shard["sb"]
    index = _patch_index(sb, side)
    file = store / name
    if file.exists():
        with np.load(file) as old:
            patches, filled = old["patches"], old["filled"]
    else:
        count = int(job["frames"])  # the shard's frames are numbered from 0
        rows, cols = -(-height // side), -(-width // side)
        patches = np.zeros((count, rows, cols, *sb["patch"].shape[1:]), np.uint8)
        filled = np.zeros((count, rows, cols), bool)
    known = filled[index]
    if not np.array_equal(patches[index][known], sb["patch"][known]):
        # The same source position coded other samples (a rung that filters or rescales
        # its input before coding): this shard keeps its own patches.
        return
    patches[index], filled[index] = sb["patch"], True
    store.mkdir(parents=True, exist_ok=True)
    partial = store / f".{name}.partial.npz"
    np.savez_compressed(partial, patches=patches, filled=filled, superblock=np.int64(side))
    partial.rename(file)
    columns = {f"{t}.{c}": a for t, cols in shard.tables.items() for c, a in cols.items()
               if (t, c) != ("sb", "patch")}
    partial = path / f".{PACKED_FILE}.partial.npz"
    np.savez_compressed(partial, **columns)
    partial.rename(path / PACKED_FILE)
    shard.meta[PATCH_KEY] = name
    (path / META_FILE).write_text(json.dumps(shard.meta, indent=1))


def unstore_patches(path: Path) -> None:
    """Undo `store_patches` on one shard: its patches back inline, the store reference
    dropped (a release interrupted after moving it)."""
    shard = load(path)
    if PATCH_KEY not in shard.meta:
        return
    partial = path / f".{PACKED_FILE}.partial.npz"
    np.savez_compressed(partial, **{f"{t}.{c}": a for t, cols in shard.tables.items()
                                    for c, a in cols.items()})
    partial.rename(path / PACKED_FILE)
    del shard.meta[PATCH_KEY]
    (path / META_FILE).write_text(json.dumps(shard.meta, indent=1))

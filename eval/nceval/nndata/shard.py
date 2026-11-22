"""Read one shard of the nn dataset (the only reader), and pack it for keeping.

A shard is one encode with `--label-dump`: `labels.json`, `meta.json` and the tables of
nceval.nndata.schema, either as the encoder wrote them (`<table>/<column>.npy`) or packed
into one compressed `tables.npz` (`pack`). Loading checks the format version and every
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


def _read_columns(path: Path) -> dict[str, dict[str, np.ndarray]]:
    packed = path / PACKED_FILE
    if packed.exists():
        with np.load(packed) as data:
            tables: dict[str, dict[str, np.ndarray]] = {t: {} for t in TABLES}
            for key in data.files:
                table, _, column = key.partition(".")
                if table not in tables:
                    raise ShardError(f"{packed}: unknown table in {key!r}")
                tables[table][column] = data[key]
            return tables
    return {t: {c.name: np.load(path / t / f"{c.name}.npy") for c in COLUMNS[t]
                if (path / t / f"{c.name}.npy").exists()} for t in TABLES}


def check_columns(path: Path, tables: dict[str, dict[str, np.ndarray]]) -> None:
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
            if array.dtype.str != c.dtype or array.shape[1:] != c.row_shape:
                raise ShardError(f"{path}: {table}.{c.name} is {array.dtype.str}{array.shape[1:]}, "
                                 f"schema {c.dtype}{c.row_shape}")


def load(path: Path) -> Shard:
    """The shard at `path`, checked against the schema."""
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
    tables = _read_columns(path)
    check_columns(path, tables)
    return Shard(path=path, labels=labels, meta=meta, tables=tables)


def pack(path: Path) -> Path:
    """Pack an unpacked shard's columns into one compressed `tables.npz` (about 3x
    smaller; first shard 29 -> 8.8 MB) and remove the column files. Checked first."""
    path = Path(path)
    shard = load(path)
    packed = path / PACKED_FILE
    np.savez_compressed(packed, **{f"{t}.{c}": a for t, cols in shard.tables.items()
                                   for c, a in cols.items()})
    for table in TABLES:
        for column in COLUMNS[table]:
            (path / table / f"{column.name}.npy").unlink()
        (path / table).rmdir()
    return packed

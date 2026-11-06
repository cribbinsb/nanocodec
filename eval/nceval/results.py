"""Results database (SQLite).

One row per encode, keyed by everything that defines it, so a rerun of the
same test point replaces its old result instead of duplicating it. Metrics
are stored only for encodes that passed the conformance gate.

    encodes(id, encoder, structure, clip, quantizer, frames, bytes, kbps,
            conformance, conformance_reason, platform, harness_commit, created)
    metrics(encode_id, name, value)
    speed(encoder, structure, clip, quantizer, frames, platform, core,
          runs, ms_per_frame, cpu_ms_per_frame, instructions, cycles,
          harness_commit, created)
"""

from __future__ import annotations

import sqlite3
import threading
import time
from dataclasses import dataclass
from pathlib import Path

SCHEMA = """
CREATE TABLE IF NOT EXISTS encodes (
    id INTEGER PRIMARY KEY,
    encoder TEXT NOT NULL,
    structure TEXT NOT NULL,
    clip TEXT NOT NULL,
    quantizer INTEGER NOT NULL,
    frames INTEGER NOT NULL,
    bytes INTEGER NOT NULL,
    kbps REAL NOT NULL,
    conformance TEXT NOT NULL CHECK (conformance IN ('pass', 'fail')),
    conformance_reason TEXT NOT NULL DEFAULT '',
    platform TEXT NOT NULL,
    harness_commit TEXT NOT NULL,
    created REAL NOT NULL,
    UNIQUE (encoder, structure, clip, quantizer, frames, platform)
);
CREATE TABLE IF NOT EXISTS metrics (
    encode_id INTEGER NOT NULL REFERENCES encodes(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    value REAL NOT NULL,
    PRIMARY KEY (encode_id, name)
);
CREATE TABLE IF NOT EXISTS speed (
    id INTEGER PRIMARY KEY,
    encoder TEXT NOT NULL,
    structure TEXT NOT NULL,
    clip TEXT NOT NULL,
    quantizer INTEGER NOT NULL,
    frames INTEGER NOT NULL,
    platform TEXT NOT NULL,
    core INTEGER NOT NULL,
    runs INTEGER NOT NULL,
    ms_per_frame REAL NOT NULL,      -- median wall time
    cpu_ms_per_frame REAL NOT NULL,  -- median user+sys CPU time
    instructions REAL,               -- median, from perf stat (NULL if unavailable)
    cycles REAL,
    harness_commit TEXT NOT NULL,
    created REAL NOT NULL
);
"""


@dataclass(frozen=True)
class SpeedRecord:
    encoder: str
    structure: str
    clip: str
    quantizer: int
    frames: int
    platform: str
    core: int
    runs: int
    ms_per_frame: float
    cpu_ms_per_frame: float
    instructions: float | None
    cycles: float | None
    harness_commit: str


@dataclass(frozen=True)
class EncodeRecord:
    encoder: str
    structure: str
    clip: str
    quantizer: int
    frames: int
    bytes: int
    kbps: float
    passed: bool
    reason: str
    platform: str
    harness_commit: str


class ResultsDb:
    def __init__(self, path: Path):
        path.parent.mkdir(parents=True, exist_ok=True)
        # The sweep stores results from worker threads: one shared connection,
        # serialised by a lock.
        self.conn = sqlite3.connect(path, check_same_thread=False)
        self.lock = threading.Lock()
        self.conn.execute("PRAGMA foreign_keys = ON")
        self.conn.executescript(SCHEMA)

    def store(self, record: EncodeRecord, metrics: dict[str, float]) -> None:
        if metrics and not record.passed:
            raise ValueError("metrics must not be stored for a stream that failed conformance")
        with self.lock, self.conn:
            self.conn.execute(
                "DELETE FROM encodes WHERE encoder=? AND structure=? AND clip=? AND quantizer=? "
                "AND frames=? AND platform=?",
                (record.encoder, record.structure, record.clip, record.quantizer,
                 record.frames, record.platform))
            cur = self.conn.execute(
                "INSERT INTO encodes (encoder, structure, clip, quantizer, frames, bytes, kbps, "
                "conformance, conformance_reason, platform, harness_commit, created) "
                "VALUES (?,?,?,?,?,?,?,?,?,?,?,?)",
                (record.encoder, record.structure, record.clip, record.quantizer, record.frames,
                 record.bytes, record.kbps, "pass" if record.passed else "fail", record.reason,
                 record.platform, record.harness_commit, time.time()))
            self.conn.executemany(
                "INSERT INTO metrics (encode_id, name, value) VALUES (?,?,?)",
                [(cur.lastrowid, name, value) for name, value in metrics.items()])

    def clear_curve(self, encoder: str, structure: str, clip: str, frames: int,
                    platform: str) -> None:
        """Forget a curve before re-measuring it, so old quantiser points never mix in."""
        with self.lock, self.conn:
            self.conn.execute(
                "DELETE FROM encodes WHERE encoder=? AND structure=? AND clip=? AND frames=? "
                "AND platform=?", (encoder, structure, clip, frames, platform))

    def rd_points(self, encoder: str, structure: str, clip: str, platform: str,
                  metric: str) -> list[tuple[float, float]]:
        """(kbps, metric) for every *passing* encode of one curve, by rate."""
        rows = self.conn.execute(
            "SELECT e.kbps, m.value FROM encodes e JOIN metrics m ON m.encode_id = e.id "
            "WHERE e.encoder=? AND e.structure=? AND e.clip=? AND e.platform=? "
            "AND e.conformance='pass' AND m.name=? ORDER BY e.kbps",
            (encoder, structure, clip, platform, metric)).fetchall()
        return [(float(r), float(q)) for r, q in rows]

    def encoders(self, structure: str, platform: str) -> list[str]:
        rows = self.conn.execute(
            "SELECT DISTINCT encoder FROM encodes WHERE structure=? AND platform=? "
            "ORDER BY encoder", (structure, platform)).fetchall()
        return [r[0] for r in rows]

    def store_speed(self, record: SpeedRecord) -> None:
        with self.lock, self.conn:
            self.conn.execute(
                "INSERT INTO speed (encoder, structure, clip, quantizer, frames, platform, core, "
                "runs, ms_per_frame, cpu_ms_per_frame, instructions, cycles, harness_commit, "
                "created) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
                (record.encoder, record.structure, record.clip, record.quantizer, record.frames,
                 record.platform, record.core, record.runs, record.ms_per_frame,
                 record.cpu_ms_per_frame, record.instructions, record.cycles,
                 record.harness_commit, time.time()))

    def failures(self) -> list[tuple[str, str, int, str]]:
        return self.conn.execute(
            "SELECT encoder, clip, quantizer, conformance_reason FROM encodes "
            "WHERE conformance='fail' ORDER BY encoder, clip, quantizer").fetchall()

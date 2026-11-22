"""Dataset versions: immutable sets of shards with a manifest of content hashes.

A version lives in `~/nanocodec-data/work/nn-data/vN/` (tools/dev/retention.toml keeps it).
`release` copies a run's kept shards into a new version: it refuses an existing version
(a released version is never edited: changes make vN+1), re-validates every shard, and
writes `manifest.json` (each shard's path and the sha256 of each of its files, plus the
version's own hash over them), so a trained model names exactly the data it saw.
`verify` re-hashes a version against its manifest.
"""

from __future__ import annotations

import hashlib
import json
import re
import shutil
from pathlib import Path

from ..retention import ensure_entry_marker
from . import shard as shard_io
from .validate import validate

ROOT = Path.home() / "nanocodec-data/work/nn-data"
MANIFEST = "manifest.json"
VERSION_NAME = re.compile(r"^v\d+$")


class VersionError(ValueError):
    pass


def _sha256(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def shard_dirs(root: Path) -> list[Path]:
    return sorted(p.parent for p in root.rglob(shard_io.LABELS_FILE))


def shard_hashes(directory: Path) -> dict[str, str]:
    return {f.name: _sha256(f) for f in sorted(directory.iterdir()) if f.is_file()}


def manifest_of(root: Path) -> dict:
    shards = {str(d.relative_to(root)): shard_hashes(d) for d in shard_dirs(root)}
    digest = hashlib.sha256(json.dumps(shards, sort_keys=True).encode()).hexdigest()
    return {"version": root.name, "shards": shards, "sha256": digest}


def release(run: Path, name: str, root: Path = ROOT) -> Path:
    """A new version `name` from the kept shards of `run` (its `shards/` directory)."""
    if not VERSION_NAME.match(name):
        raise VersionError(f"version names are vN, not {name!r}")
    target = root / name
    if target.exists():
        raise VersionError(f"{target} exists: a released version is never edited; make the next one")
    sources = shard_dirs(run / "shards")
    if not sources:
        raise VersionError(f"{run}/shards holds no shards")
    for source in sources:
        problems = validate(shard_io.load(source))
        if problems:
            raise VersionError(f"{source}: {problems}")
    ensure_entry_marker(root)
    staging = root / f".{name}.partial"
    shutil.rmtree(staging, ignore_errors=True)
    for source in sources:
        shutil.copytree(source, staging / source.relative_to(run / "shards"))
    (staging / MANIFEST).write_text(json.dumps(manifest_of(staging), indent=1))
    staging.rename(target)
    return target


def verify(directory: Path) -> list[str]:
    """Differences between a version and its manifest (empty: intact)."""
    recorded = json.loads((directory / MANIFEST).read_text())
    current = manifest_of(directory)
    if recorded["sha256"] == current["sha256"]:
        return []
    names = set(recorded["shards"]) | set(current["shards"])
    return [name for name in sorted(names)
            if recorded["shards"].get(name) != current["shards"].get(name)]

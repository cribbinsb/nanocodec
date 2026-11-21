"""What under ~/nanocodec-data is kept, and the one gate every deletion goes through.

The manifest (tools/dev/retention.toml) is the one record of what is needed: each entry
is a path or pattern under the data root, its class, the tool that reads it, what it
costs to regenerate and, for caches, a size cap. Anything it does not cover is crap by
definition, and `tools/dev/retention.py sweep` removes it once it is past the grace
period and nothing is using it (owner, 2026-11-21: "retaining useful stuff and DELETING
CRAP"). The main chart's point store was deleted that day by a clean-up that judged
`work/realuse` by age and name; with the manifest, that deletion is refused.

    guard(path, owner)  the entry that forbids `owner` removing `path`, or None. Every
                        pruning code path calls it before it removes anything.
    status(...)         the unlisted, not-live paths: what a sweep would remove.
    sweep(...)          removes them, one literal path at a time.
    verify_release()    the release's durable stores: present and not empty.

Classes: `durable` (a published result's inputs, or a cache that costs real time or
money to regenerate), `tool` (a tool needs it to run), `cache` (kept, but its owner
evicts inside it under its size cap). An entry's `evicted_by` names the tools that may
remove paths strictly inside it (a cache's own eviction, a chart's replaced versions);
nothing may remove an entry's root, nor any directory that contains one.
"""

from __future__ import annotations

import fnmatch
import functools
import os
import shutil
import subprocess
import time
import tomllib
from dataclasses import dataclass, field
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
MANIFEST_ENV = "NC_RETENTION_MANIFEST"
DATA_ROOT_ENV = "NC_DATA_ROOT"
DEFAULT_MANIFEST = REPO_ROOT / "tools" / "dev" / "retention.toml"
CLASSES = ("durable", "tool", "cache")
#: Anything modified this recently is someone's live work (a release dry run or a
#: training run writes for hours; an agent pauses for its owner): never swept.
DEFAULT_GRACE_HOURS = 24
HOUR = 3600


@dataclass(frozen=True)
class Entry:
    path: str
    cls: str
    reader: str
    regen: str
    evicted_by: tuple[str, ...] = ()
    cap_gb: float | None = None
    release: bool = False
    require_globs: tuple[str, ...] = ()

    @property
    def parts(self) -> tuple[str, ...]:
        return tuple(Path(self.path).parts)


@dataclass(frozen=True)
class Manifest:
    entries: tuple[Entry, ...]
    grace_hours: float = DEFAULT_GRACE_HOURS


@dataclass
class Candidate:
    """An unlisted path under the data root: crap unless it is live."""
    rel: str
    bytes: int
    age_hours: float
    live: str = ""  # why it must stay for now ("" = sweepable)
    notes: list[str] = field(default_factory=list)


def data_root() -> Path:
    return Path(os.environ.get(DATA_ROOT_ENV, Path.home() / "nanocodec-data"))


@functools.cache
def _load(path: Path) -> Manifest:
    raw = tomllib.loads(path.read_text())
    entries = []
    for item in raw["keep"]:
        if item["class"] not in CLASSES:
            raise ValueError(f"{path}: {item['path']}: class {item['class']!r} not in {CLASSES}")
        entries.append(Entry(path=item["path"], cls=item["class"], reader=item["reader"],
                             regen=item["regen"], evicted_by=tuple(item.get("evicted_by", ())),
                             cap_gb=item.get("cap_gb"), release=item.get("release", False),
                             require_globs=tuple(item.get("require_globs", ()))))
    return Manifest(tuple(entries), raw.get("grace_hours", DEFAULT_GRACE_HOURS))


def manifest() -> Manifest:
    return _load(Path(os.environ.get(MANIFEST_ENV, DEFAULT_MANIFEST)))


def _relative(path: Path, root: Path) -> tuple[str, ...] | None:
    """`path`'s parts under `root`, or None when it lies outside (not ours to judge)."""
    try:
        return Path(os.path.abspath(path)).relative_to(os.path.abspath(root)).parts
    except ValueError:
        return None


def _matches(parts: tuple[str, ...], pattern: tuple[str, ...]) -> bool:
    return len(parts) == len(pattern) and all(map(fnmatch.fnmatchcase, parts, pattern))


def covering(path: Path, root: Path | None = None) -> list[tuple[Entry, str]]:
    """Each entry `path` touches, and how: "root" (it is the entry), "inside" (it lies
    within one) or "contains" (removing it would remove the entry)."""
    root = root or data_root()
    parts = _relative(path, root)
    if parts is None:
        return []
    found = []
    for entry in manifest().entries:
        pattern = entry.parts
        if not parts or (len(parts) < len(pattern) and _matches(parts, pattern[:len(parts)])):
            found.append((entry, "contains"))
        elif _matches(parts, pattern):
            found.append((entry, "root"))
        elif len(parts) > len(pattern) and _matches(parts[:len(pattern)], pattern):
            found.append((entry, "inside"))
    return found


def guard(path: Path, owner: str | None = None, root: Path | None = None) -> Entry | None:
    """The entry that forbids `owner` removing `path`, or None when it may go.

    An owner named in an entry's `evicted_by` may remove paths strictly inside it;
    no one may remove an entry's root or a directory that contains one."""
    for entry, how in covering(path, root):
        if how == "inside" and owner is not None and owner in entry.evicted_by:
            continue
        return entry
    return None


def refusal(path: Path, entry: Entry, root: Path | None = None) -> str:
    hows = {how for e, how in covering(path, root) if e == entry}
    what = "contains the kept" if hows == {"contains"} else "is kept by the retention manifest:"
    return (f"refused: {path} {what} {entry.path} ({entry.cls}; read by {entry.reader}; "
            f"regenerating it: {entry.regen})")


# --- status and sweep -----------------------------------------------------------------


def _git_worktrees() -> set[Path]:
    out = subprocess.run(["git", "-C", str(REPO_ROOT), "worktree", "list", "--porcelain"],
                         capture_output=True, text=True).stdout
    return {Path(line.split(" ", 1)[1]) for line in out.splitlines()
            if line.startswith("worktree ")}


def _process_dirs() -> list[Path]:
    """Every process's working directory: a path one of them sits in is in use."""
    found = []
    for pid in os.listdir("/proc"):
        if pid.isdigit():
            try:
                found.append(Path(os.readlink(f"/proc/{pid}/cwd")))
            except OSError:
                pass
    return found


def _walk(path: Path) -> tuple[int, float]:
    """(bytes on disk, newest mtime) of `path` and everything under it, not
    following symlinks or crossing filesystems."""
    try:
        top = path.lstat()
    except FileNotFoundError:
        return 0, 0.0
    total, newest = top.st_blocks * 512, top.st_mtime
    if not path.is_dir() or path.is_symlink():
        return total, newest
    for dirpath, dirs, files in os.walk(path):
        kept = []
        for name in dirs + files:
            try:
                st = os.lstat(os.path.join(dirpath, name))
            except FileNotFoundError:
                continue  # removed by a concurrent process
            newest = max(newest, st.st_mtime)
            if name in files:
                total += st.st_blocks * 512
            elif st.st_dev == top.st_dev:
                kept.append(name)
        dirs[:] = kept
    return total, newest


def candidates(root: Path | None = None) -> list[Path]:
    """The unlisted paths under `root`: every child of a directory that contains a kept
    entry, which is neither an entry nor inside one (those directories are descended)."""
    root = root or data_root()
    found = []
    pending = [root]
    while pending:
        directory = pending.pop()
        for child in sorted(directory.iterdir()):
            hows = {how for _, how in covering(child, root)}
            if "root" in hows or "inside" in hows:
                continue
            if "contains" in hows and child.is_dir() and not child.is_symlink():
                pending.append(child)
            else:
                found.append(child)
    return sorted(found)


def status(root: Path | None = None, now: float | None = None) -> list[Candidate]:
    """Each unlisted path with its size and, when it must stay for now, why."""
    root = root or data_root()
    now = time.time() if now is None else now
    grace = manifest().grace_hours
    worktrees = _git_worktrees()
    cwds = _process_dirs()
    names = {p.name for p in worktrees}
    out = []
    for path in candidates(root):
        size, newest = _walk(path)
        found = Candidate(str(path.relative_to(root)), size, (now - newest) / HOUR)
        if path in worktrees:
            found.live = "a git worktree: review it, then `git worktree remove`"
        elif (path / ".git").exists():
            found.live = "a git checkout: review its local changes, then remove it by hand"
        elif found.age_hours < grace:
            found.live = f"modified {found.age_hours:.0f} h ago (grace {grace:.0f} h)"
        elif any(c == path or path in c.parents for c in cwds):
            found.live = "a running process works in it"
        elif path.parent.name == "targets" and path.name in names:
            found.live = "the target directory of a live worktree"
        out.append(found)
    return out


def sweep(apply: bool, root: Path | None = None, now: float | None = None,
          say=print) -> int:
    """Remove the sweepable candidates (or, without `apply`, list them); returns bytes."""
    root = root or data_root()
    freed = 0
    for found in status(root, now):
        if found.live:
            continue
        path = root / found.rel
        if guard(path, root=root) is not None:  # the manifest changed under us
            continue
        freed += found.bytes
        if apply:
            shutil.rmtree(path) if path.is_dir() and not path.is_symlink() else path.unlink()
            say(f"removed {found.bytes / 1e9:7.2f} GB  {path}")
        else:
            say(f"would remove {found.bytes / 1e9:7.2f} GB  {path}")
    say(f"{'freed' if apply else 'sweepable'}: {freed / 1e9:.1f} GB")
    return freed


# --- release pre-flight ---------------------------------------------------------------


def verify_release(root: Path | None = None) -> list[str]:
    """One line per missing or empty durable store a release needs (empty: all there)."""
    root = root or data_root()
    problems = []
    for entry in (e for e in manifest().entries if e.release):
        matches = [p for p in root.glob(entry.path)] if any(c in entry.path for c in "*?[") \
            else [root / entry.path]
        present = [p for p in matches if p.exists() and (p.is_file() or any(p.iterdir()))]
        if not present:
            problems.append(f"missing or empty: {entry.path} ({entry.reader}); "
                            f"regenerating it: {entry.regen}")
            continue
        for pattern in entry.require_globs:
            if not any(next(p.glob(pattern), None) for p in present if p.is_dir()):
                problems.append(f"{entry.path} has nothing matching {pattern} "
                                f"({entry.reader}); regenerating it: {entry.regen}")
    return problems

"""The preset names of stored own-encoder commands, across the ladder's renames.

A stored command names its rung as the encoder it was planned for did: `--preset slower` of a
2026-12 history day is the rung AV1 calls `veryslow` since 2026-12-24. A reader that runs such a
command with another build (tools/bench/curvecheck.py's baseline points, tools/bench/fastfront.py's
template day) must ask that build for the same RUNG, by the name that build has for it, and must
label the point with one name whichever builds it compares: today's.

The renames are nceval.encoders.nanocodec.RUNG_RENAMES, the one table; a rename added there is
followed here. Whether a build is from before a rename is read from its commit's presets
directory, as RungRename.predates reads it from a frozen build's. A rung a build does not have
(retired since, or added later) is an error, never another rung's encode."""

from __future__ import annotations

import fnmatch
import re
import subprocess
from functools import lru_cache
from pathlib import Path

from nceval.encoders.nanocodec import (MEDIUM, OLD_FLAT_SUFFIX, OLD_PRESETS_PATH, PRESETS_PATH,
                                       RUNG_RENAMES, RungRename, renamed_stem)

REPO = Path(__file__).resolve().parents[2]
PRESET_FLAG = "--preset"
#: `nanocodec-<codec>@<rung>`, then the reader's own tags.
FAMILY = re.compile(r"^nanocodec-([a-z0-9]+)@([a-z]+)(.*)$")


class UnknownRung(ValueError):
    """A stored command's rung has no name in the build that should code it."""


def _git(*args: str) -> str:
    done = subprocess.run(["git", "-C", str(REPO), *args], capture_output=True, text=True)
    if done.returncode:
        raise ValueError(f"git {' '.join(args)}: {done.stderr.strip()}")
    return done.stdout


@lru_cache(maxsize=None)
def preset_files(commit: str) -> dict[str, str]:
    """{path under the presets directory: path in the tree} of the encoder at `commit`."""
    paths = _git("ls-tree", "-r", "--name-only", commit, "--", PRESETS_PATH,
                 OLD_PRESETS_PATH).splitlines()
    root = PRESETS_PATH if any(p.startswith(f"{PRESETS_PATH}/") for p in paths) \
        else OLD_PRESETS_PATH
    files = {p.removeprefix(f"{root}/"): p for p in paths if p.startswith(f"{root}/")}
    if not files:
        raise ValueError(f"commit {commit!r} has no preset files: cannot tell what its rungs "
                         "were called")
    return files


@lru_cache(maxsize=None)
def _predates(commit: str, rename: RungRename) -> bool:
    files = preset_files(commit)
    marked = fnmatch.filter(files, rename.marker.replace("**", "*"))
    return not any(rename.text is None or rename.text in _git("show", f"{commit}:{files[name]}")
                   for name in marked)


def renames_since(codec: str, commit: str) -> list[RungRename]:
    """The renames of `codec`'s rungs the encoder at `commit` is from before, oldest first."""
    return [r for r in RUNG_RENAMES if r.codec in (None, codec) and _predates(commit, r)]


def today_stem(codec: str, stem: str, commit: str) -> str | None:
    """Today's name of the rung the encoder at `commit` calls `stem` (its flat
    `<codec>-<suffix>` name too), or None for a rung retired since."""
    flat = stem.removeprefix(f"{codec}-")
    if flat != stem:
        stem = {old: new for new, old in OLD_FLAT_SUFFIX.items()}.get(flat, flat)
    return renamed_stem(codec, stem, renames_since(codec, commit))


def build_stem(codec: str, today: str, commit: str) -> str:
    """The `--preset` name the encoder at `commit` has for today's rung `today`."""
    stem = today
    for rename in reversed(renames_since(codec, commit)):
        if stem == rename.new:
            stem = rename.old
        elif stem == rename.old:
            raise UnknownRung(f"the encoder at {commit[:12]} has no {codec} rung {today!r}")
    if stem == MEDIUM:
        return stem
    files = preset_files(commit)
    if f"{codec}/{stem}.toml" in files:
        return stem
    flat = f"{codec}-{OLD_FLAT_SUFFIX.get(stem, stem)}"
    if f"{flat}.toml" in files:
        return flat
    raise UnknownRung(f"the encoder at {commit[:12]} has no {codec} rung {today!r}")


def _preset_at(argv: list[str]) -> int | None:
    return argv.index(PRESET_FLAG) + 1 if PRESET_FLAG in argv else None


def current_argv(codec: str, argv: list[str], planned_for: str,
                 build: str | None) -> tuple[list[str], bool]:
    """`argv`, stored for the encoder at `planned_for`, as the encoder at `build` must run it to
    code the same rung, and whether it was changed. `build` None is a binary of unknown origin:
    it runs a rung whose name never moved, any other is refused."""
    at = _preset_at(argv)
    if at is None or build == planned_for:
        return argv, False
    recorded = argv[at]
    today = today_stem(codec, recorded, planned_for)
    if today is None:
        raise UnknownRung(f"{codec} {recorded!r} of {planned_for[:12]} was retired since")
    if build is None:
        if today != recorded:
            raise UnknownRung(f"{codec} {recorded!r} of {planned_for[:12]} is {today!r} today, "
                              "and this binary's commit is not known: give a commit")
        return argv, False
    name = build_stem(codec, today, build)
    return argv[:at] + [name] + argv[at + 1:], name != recorded


def today_family(family: str, argv: list[str], commit: str) -> str | None:
    """A stored job's family (`nanocodec-<codec>@<rung>` and the reader's tags) by today's name of
    the rung its command runs on the encoder at `commit`; None for a rung retired since."""
    codec, stem, tags = FAMILY.match(family).groups()
    at = _preset_at(argv)
    today = today_stem(codec, argv[at] if at is not None else MEDIUM, commit)
    return None if today is None else f"nanocodec-{codec}@{today}{tags}"

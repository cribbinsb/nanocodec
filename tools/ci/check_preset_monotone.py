#!/usr/bin/env python3
"""Refuse a preset change that leaves a parameter non-monotone along a codec's speed ladder.

    python3 tools/ci/check_preset_monotone.py [--base REF] [--all]
        (land.sh runs it with --base <integration head> on every landing)

Owner rule (2026-11-29, CLAUDE.md "Monotone ladder"): a feature's on/off pattern across a
codec's presets is monotone along the speed ladder (veryfast ... veryslow). A checkerboard
has a real cost and suggests noise or overfitting, so one may stand only with a stated,
measured reason.

Each rung's effective value of a parameter is the engine default, then the codec's
`DEFAULT_PARAMS` (medium is exactly this), then `presets/slowest.toml` on the codec's
slowest rung, then the rung's own `presets/<codec>/<rung>.toml` (nc_encoder::presets). Only
parameters some rung pins differently from another are looked at; a pattern is monotone
when its values never rise after falling (or fall after rising) from the fastest rung to
the slowest. Spatial-layer files (`l2-*`, `l3-*`) are modes, not rungs, and are not read.

With `--base`, a non-monotone pattern refuses the landing only when the candidate changed
it (a new checkerboard, or an old one altered without becoming monotone) and nothing
justifies it. The justification is the text `Non-monotone:` naming the parameter in a
commit message of `REF..HEAD`, or a `# Non-monotone:` comment in the comment block directly
above the pin in a preset file; either should cite the measured interaction (both chips,
|score difference| above about 0.3). Old checkerboards the candidate leaves alone are listed
as a count, for the clean-up. `--all` lists every non-monotone pattern and refuses on any.
"""

from __future__ import annotations

import argparse
import fnmatch
import os
import re
import subprocess
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
#: The speed ladder, fastest first (nc_encoder::presets::Speed::LADDER).
LADDER = ("ultrafast", "veryfast", "faster", "fast", "medium", "slow", "slower", "veryslow")
CODECS = ("h264", "hevc", "av1", "vp9", "av2", "vvc")
PRESETS = "crates/nc-encoder/presets"
SLOWEST_BUNDLE = f"{PRESETS}/slowest.toml"
JUSTIFY = "Non-monotone:"

GROUP = re.compile(r'param_group!\s*\{.*?struct\s+\w+\s*\(\s*"([\w.]+)"\s*\)\s*\{(.*?)\n\s*\}\s*\n\}',
                   re.S)
FIELD = re.compile(r"^\s*(\w+)\s*:\s*([^,\[]+?)\s*,\s*\[", re.M)
DEFAULTS_BLOCK = re.compile(r"const DEFAULT_PARAMS:[^=]*=\s*&\[(.*?)\n\s*\];", re.S)
DEFAULT_ENTRY = re.compile(r'\(\s*"([\w.]+)"\s*,\s*([^)]+?)\s*\)')
PIN = re.compile(r"^\s*([\w.]+)\s*=\s*([^#\s]+)")


class Tree:
    """The files of one revision: the work tree (ref None) or a git ref."""

    def __init__(self, ref: str | None) -> None:
        self.ref = ref

    def read(self, path: str) -> str | None:
        if self.ref is None:
            file = REPO / path
            return file.read_text() if file.exists() else None
        shown = subprocess.run(["git", "-C", str(REPO), "show", f"{self.ref}:{path}"],
                               capture_output=True, text=True)
        return shown.stdout if shown.returncode == 0 else None

    def files(self, pattern: str) -> list[str]:
        """The repository paths matching the git-style `pattern` (`*` crosses `/`): a ref's
        from git, the work tree's from `work_tree_listing`."""
        if self.ref is None:
            return work_tree_listing(pattern)
        listed = subprocess.run(["git", "-C", str(REPO), "ls-files", "--with-tree", self.ref,
                                 pattern], capture_output=True, text=True, check=True)
        return listed.stdout.split()


#: Directories a work-tree walk leaves out: build output (cargo's `target/`, also inside
#: crates such as fuzz) and hidden ones (.git, editor state), none of them tracked.
WALK_SKIPPED = {"target", "__pycache__", "node_modules"}


def work_tree_listing(pattern: str, root: Path = REPO) -> list[str]:
    """The tracked files matching `pattern`: `git ls-files` in a checkout (`.git` a directory,
    or a file in a linked worktree; a git error there fails), so an ignored or stray file
    never counts; a walk only in a tree without `.git` (the build box's job tree, where
    land.sh's verifier runs tools/ci/check.sh: a copy of the tracked files)."""
    if (root / ".git").exists():
        listed = subprocess.run(["git", "-C", str(root), "ls-files", pattern],
                                capture_output=True, text=True, check=True)
        return sorted(listed.stdout.split())
    return work_tree_files(pattern, root)


def work_tree_files(pattern: str, root: Path = REPO) -> list[str]:
    """The files under `root` whose path relative to it matches the git-style `pattern`,
    sorted; the walk starts at the pattern's directory before its first wildcard."""
    start = pattern[: min((pattern.find(c) for c in "*?[" if c in pattern), default=len(pattern))]
    top = root / start[: start.rfind("/") + 1]
    found = []
    for directory, subdirs, names in os.walk(top):
        subdirs[:] = [d for d in subdirs if d not in WALK_SKIPPED and not d.startswith(".")]
        for name in names:
            path = Path(directory, name).relative_to(root).as_posix()
            if fnmatch.fnmatchcase(path, pattern):
                found.append(path)
    return sorted(found)


def number(text: str) -> float | str:
    """A literal default as a number; any other expression stays as its text (compared only
    for equality, never ordered)."""
    literal = text.strip().replace("_", "").removesuffix("f32")
    try:
        return float(literal)
    except ValueError:
        return text.strip()


def engine_defaults(tree: Tree) -> dict[str, float | str]:
    """Every registered parameter's declared default (param_group! fields)."""
    found: dict[str, float | str] = {}
    for path in tree.files("crates/*.rs"):
        text = tree.read(path) or ""
        if "param_group!" not in text:
            continue
        for prefix, body in GROUP.findall(text):
            for field, default in FIELD.findall(body):
                found[f"{prefix}.{field}"] = number(default)
    return found


def codec_defaults(tree: Tree, codec: str) -> dict[str, float | str]:
    text = tree.read(f"crates/nc-{codec}/src/backend.rs") or ""
    block = DEFAULTS_BLOCK.search(text)
    return {name: number(value) for name, value in DEFAULT_ENTRY.findall(block.group(1))} \
        if block else {}


def pins(text: str) -> dict[str, tuple[float | str, bool]]:
    """A preset file's pins, each with whether its comment block carries a justification."""
    found: dict[str, tuple[float | str, bool]] = {}
    block: list[str] = []
    for line in text.splitlines():
        stripped = line.strip()
        if not stripped:
            block = []
        elif stripped.startswith("#"):
            block.append(stripped)
        elif match := PIN.match(line):
            found[match.group(1)] = (number(match.group(2)),
                                     any(JUSTIFY in c for c in block))
    return found


def rungs(tree: Tree, codec: str) -> list[str]:
    present = {Path(p).stem for p in tree.files(f"{PRESETS}/{codec}/*.toml")}
    return [r for r in LADDER if r == "medium" or r in present]


def patterns(tree: Tree) -> dict[tuple[str, str], tuple[tuple, bool]]:
    """(codec, parameter) -> (its value on each of the codec's rungs, justified in a file),
    for the parameters whose value differs between rungs."""
    engine = engine_defaults(tree)
    bundle = pins(tree.read(SLOWEST_BUNDLE) or "")
    out: dict[tuple[str, str], tuple[tuple, bool]] = {}
    for codec in CODECS:
        ladder = rungs(tree, codec)
        medium = {**engine, **codec_defaults(tree, codec)}
        files = {r: pins(tree.read(f"{PRESETS}/{codec}/{r}.toml") or "") for r in ladder
                 if r != "medium"}
        if ladder[-1] != "medium":
            files[ladder[-1]] = {**bundle, **files[ladder[-1]]}
        for name in sorted({n for pinned in files.values() for n in pinned}):
            values = tuple(files.get(r, {}).get(name, (medium.get(name, "?"), False))[0]
                           for r in ladder)
            if len(set(values)) > 1:
                justified = any(files.get(r, {}).get(name, (0, False))[1] for r in ladder)
                out[(codec, name)] = (tuple(zip(ladder, values)), justified)
    return out


def monotone(values: tuple) -> bool:
    """Never rises after falling nor falls after rising; non-numeric values must form one
    contiguous run each (a value that comes back after another is a checkerboard)."""
    if all(isinstance(v, float) for v in values):
        steps = [b - a for a, b in zip(values, values[1:]) if b != a]
        return all(s > 0 for s in steps) or all(s < 0 for s in steps)
    runs = [v for i, v in enumerate(values) if i == 0 or values[i - 1] != v]
    return len(runs) == len(set(runs))


def untouched(pattern: tuple, before: tuple | None) -> bool:
    """Every rung of `pattern` had its value before: a rung the change removes from the
    ladder leaves the others' pattern an old one."""
    return before is not None and set(pattern) <= set(before)


def commit_text(base: str) -> str:
    return subprocess.run(["git", "-C", str(REPO), "log", "--format=%B", f"{base}..HEAD"],
                          capture_output=True, text=True, check=True).stdout


def justified_in_commits(text: str, name: str) -> bool:
    return any(JUSTIFY in line and name in line for line in text.splitlines()) or any(
        JUSTIFY in para and name in para for para in text.split("\n\n"))


def show(key: tuple[str, str], pattern: tuple) -> str:
    return f"{key[0]} {key[1]}: " + "  ".join(f"{r} {v:g}" if isinstance(v, float) else
                                                f"{r} {v}" for r, v in pattern)


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--base", help="the integration head: refuse only what this change makes")
    ap.add_argument("--all", action="store_true", help="list and refuse every checkerboard")
    a = ap.parse_args(argv)
    head = patterns(Tree(None))
    bad = {k: v for k, v in head.items() if not monotone(tuple(x for _, x in v[0]))}
    if a.all or not a.base:
        for key, (pattern, justified) in sorted(bad.items()):
            print(("justified  " if justified else "") + show(key, pattern))
        print(f"{len(bad)} non-monotone pattern(s), {sum(1 for v in bad.values() if v[1])} "
              f"justified in their preset files")
        return 1 if a.all and any(not j for _, j in bad.values()) else 0
    base = patterns(Tree(a.base))
    message = commit_text(a.base)
    refused = [k for k, (pattern, justified) in bad.items()
               if not untouched(pattern, base.get(k, (None,))[0]) and not justified
               and not justified_in_commits(message, k[1])]
    left = len(bad) - len(refused)
    for key in refused:
        print(f"!!! non-monotone along the ladder: {show(key, bad[key][0])}")
    if refused:
        print(f"refused: {len(refused)} parameter(s) this change leaves non-monotone along a "
              f"codec's speed ladder (CLAUDE.md 'Monotone ladder'). Make the pattern monotone, "
              f"or justify it with '{JUSTIFY} <parameter> ...' (the measured interaction, both "
              f"chips, |score difference| > ~0.3) in the commit message or a comment above the "
              f"pin")
        return 1
    print(f"preset ladder monotone for this change ({left} older non-monotone pattern(s) "
          f"untouched: python3 tools/ci/check_preset_monotone.py --all)")
    return 0


if __name__ == "__main__":
    sys.exit(main())

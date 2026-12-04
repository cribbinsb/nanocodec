"""The effective value of every shared engine parameter at every shipped rung of every codec.

Imported by tools/ci/check_uniform_settings.py (the landing check) and
tools/dev/settings_table.py (docs/analysis/settings-matrix.md). It follows the resolution of
nc_encoder (presets.rs, frame_role.rs, effort_class.rs, encoder/construct.rs):

  engine default (param_group! fields outside the codec crates)
  -> the codec's DEFAULT_PARAMS (crates/nc-<codec>/src/backend.rs; medium is exactly this)
  -> presets/slowest.toml on the codec's slowest rung
  -> the rung's presets/<codec>/<rung>.toml.

A role-prefixed setting (`nonbase.X`, `key.X`, `light.X`) is its own row: the highest layer
that names it wins, else the rung's base value of X (the overlay leaves X as it is). The
`fixed_qp.` prefix and the fixed-QP profile apply only to coding without rate control, which
no benchmark rung uses, so they are not tabulated. Spatial-layer files (`l2-*`, `l3-*`) are
modes, not rungs (as in check_preset_monotone.py).

Each value carries its source (file, line) and the comment that justifies it: the contiguous
comment lines directly above the pin plus a trailing comment on its line. A machine-readable
reason is `Codec reason: <syntax/tool difference>` or `Measured: <rung, numbers, date,
ledger id>` in that comment (CLAUDE.md "Uniform settings").
"""

from __future__ import annotations

import datetime
import functools
import re
import sys
from dataclasses import dataclass
from pathlib import Path

import check_backend_defaults as backend_defaults
import check_preset_monotone as monotone

REPO = monotone.REPO
LADDER = monotone.LADDER
CODECS = monotone.CODECS
PRESETS = monotone.PRESETS
SLOWEST_BUNDLE = monotone.SLOWEST_BUNDLE
ROLES = ("nonbase.", "key.", "light.")
SKIPPED_PREFIXES = ("fixed_qp.",)
#: `Unscreened:` marks a pin that keeps a codec's streams as they were after a missing hook
#: was implemented, until the hook's "on" arm is screened (owner, 2026-12-04, the hook work's
#: stream rule): documented and temporary, listed as such by `--list`. It counts only in the
#: full form UNSCREENED: a real date, an item the `CodecBackend` trait itself declares, and
#: the idea-ledger record (its `idea` slug) that tracks the screen; a bare or partial tag
#: explains nothing. The idea records live in the checked-in ledger and the machine's spool
#: (nceval.levers): where the spool is absent (the build box's job tree), the tracking item
#: is checked for form only; land.sh's pre-landing run of this check, on the PC, resolves it.
REASON_TAGS = ("Codec reason:", "Measured:", "Unscreened:")
UNSCREENED = re.compile(
    r"Unscreened: (?P<date>\d{4}-\d{2}-\d{2}) hook `(?P<hook>\w+)` implemented, effect not yet "
    r"measured; tracking: (?P<item>[a-z0-9][a-z0-9.-]*[a-z0-9])\b"
)
TRAIT_FILE = REPO / "crates" / "nc-encoder" / "src" / "backend.rs"


@functools.cache
def tracked_ideas() -> frozenset[str] | None:
    """The `idea` slugs of the lever ledger's idea records (the checked-in ledger and this
    machine's spool), or None where the spool is absent: there only the form is checked."""
    sys.path.insert(0, str(REPO / "eval"))
    from nceval import levers, levers_ideas

    spool = levers.spool_path()
    if not spool.is_file():
        return None
    return frozenset(idea["idea"] for path in (levers.LEDGER, spool)
                     for idea in levers_ideas.read_ideas(path))


#: `unscreened_complete`'s default: the ledger's ideas, read when first needed.
LEDGER_IDEAS = object()


def unscreened_complete(text: str, trait_source: str | None = None,
                        ideas: frozenset[str] | None | object = LEDGER_IDEAS) -> bool:
    """Whether the `Unscreened:` tag at the start of `text` is in its full form: a valid
    date, an item the `CodecBackend` trait (`trait_source`, default the trait file) itself
    declares, and a tracking item that is an idea record of `ideas` (default the ledger's;
    None: its form only)."""
    match = UNSCREENED.match(" ".join(text.split()))
    if match is None:
        return False
    try:
        datetime.date.fromisoformat(match["date"])
    except ValueError:
        return False
    trait = TRAIT_FILE.read_text() if trait_source is None else trait_source
    if match["hook"] not in backend_defaults.declared_items(trait):
        return False
    known = tracked_ideas() if ideas is LEDGER_IDEAS else ideas
    return known is None or match["item"] in known
#: Codec crates: their param_group!s are codec syntax (`h264.*`, `av1.*`, ...), not shared.
CODEC_CRATES = tuple(f"crates/nc-{c}/" for c in CODECS)
CONST = re.compile(r"\bconst\s+(\w+)\s*:\s*[\w\s]+=\s*([-+]?[\d_.]+)(?:f32|f64|u32|i32|usize)?"
                   r"(?:\s*/\s*([\d_.]+))?\s*;")
CONST_NAME = re.compile(r"(?:[\w:]+::)?(\w+)(?:\s+as\s+f32)?$")
DEFAULT_ENTRY = re.compile(r'\(\s*"([\w.]+)"\s*,\s*([^)]+?)\s*\)\s*,?\s*(//.*)?$')
#: Significant digits two values must share to count as equal (f32 parameters).
DIGITS = 6


@dataclass(frozen=True)
class Source:
    """Where a value comes from and the comment that sits on it."""

    value: float | str
    origin: str  # "engine", or "path:line"
    comment: str = ""  # the comment lines directly above the pin and on its line
    #: The comments of the pin's paragraph (up to a blank line above it) in a preset file;
    #: in DEFAULT_PARAMS, where every entry has its own comment, the same as `comment`.
    context: str = ""

    @property
    def reason(self) -> str | None:
        """The machine-readable reason in the comment, if any (`Codec reason:` first)."""
        for tag in REASON_TAGS:
            at = self.comment.find(tag)
            if at >= 0:
                reason = self.comment[at:].strip()
                if tag == "Unscreened:" and not unscreened_complete(reason):
                    return None
                return reason
        return None

    @property
    def layer(self) -> str:
        if self.origin == "engine":
            return "engine"
        path = self.origin.split(":")[0]
        if path == SLOWEST_BUNDLE:
            return "slowest"
        return "defaults" if path.endswith(".rs") else "preset"


def same(a: float | str, b: float | str) -> bool:
    if isinstance(a, float) and isinstance(b, float):
        return f"{a:.{DIGITS}g}" == f"{b:.{DIGITS}g}"
    return a == b


def key(value: float | str) -> str:
    return f"{value:.{DIGITS}g}" if isinstance(value, float) else str(value)


def constants(tree: monotone.Tree) -> dict[str, float]:
    """Every literal `const NAME: T = number;` (or `a / b`) in the crates, for defaults written as a
    named constant (a name defined twice with different values is left unresolved)."""
    found: dict[str, float] = {}
    clash: set[str] = set()
    for path in tree.files("crates/*.rs"):
        for name, literal, divisor in CONST.findall(tree.read(path) or ""):
            value = float(literal.replace("_", "")) / float(divisor.replace("_", "") or 1)
            if name in found and found[name] != value:
                clash.add(name)
            found[name] = value
    return {n: v for n, v in found.items() if n not in clash}


def resolve(value: float | str, consts: dict[str, float]) -> float | str:
    if isinstance(value, float):
        return value
    named = CONST_NAME.match(value.strip())
    return consts.get(named.group(1), value) if named else value


def engine_defaults(tree: monotone.Tree, consts: dict[str, float]) -> dict[str, Source]:
    """The shared parameters: param_group! fields declared outside the codec crates."""
    found: dict[str, Source] = {}
    for path in tree.files("crates/*.rs"):
        if path.startswith(CODEC_CRATES):
            continue
        text = tree.read(path) or ""
        if "param_group!" not in text:
            continue
        for prefix, body in monotone.GROUP.findall(text):
            for field, default in monotone.FIELD.findall(body):
                found[f"{prefix}.{field}"] = Source(resolve(monotone.number(default), consts),
                                                    "engine")
    return found


def comment_above(lines: list[str], index: int, marker: str) -> str:
    """The contiguous comment lines directly above `lines[index]` (`marker` starts them)."""
    block: list[str] = []
    i = index - 1
    while i >= 0 and lines[i].strip().startswith(marker):
        block.append(lines[i].strip().lstrip(marker).strip())
        i -= 1
    return " ".join(reversed(block))


def paragraph_comment(lines: list[str], index: int, marker: str) -> str:
    """Every comment line from the blank line above `lines[index]` down to it: a header
    comment over a group of pins (for reading, never for the reason tags)."""
    block: list[str] = []
    i = index - 1
    while i >= 0 and lines[i].strip():
        if lines[i].strip().startswith(marker):
            block.append(lines[i].strip().lstrip(marker).strip())
        i -= 1
    return " ".join(reversed(block))


def toml_layer(text: str, path: str) -> dict[str, Source]:
    lines = text.splitlines()
    found: dict[str, Source] = {}
    for i, line in enumerate(lines):
        match = monotone.PIN.match(line)
        if not match or line.strip().startswith("#"):
            continue
        trailing = line.split("#", 1)[1].strip() if "#" in line else ""
        found[match.group(1)] = Source(
            monotone.number(match.group(2)), f"{path}:{i + 1}",
            " ".join(filter(None, [comment_above(lines, i, "#"), trailing])),
            " ".join(filter(None, [paragraph_comment(lines, i, "#"), trailing])))
    return found


def defaults_layer(text: str, path: str, consts: dict[str, float]) -> dict[str, Source]:
    """A codec's DEFAULT_PARAMS entries (one `("name", value),` per line)."""
    lines = text.splitlines()
    start = next((i for i, l in enumerate(lines) if "const DEFAULT_PARAMS" in l
                  and "= &[" in l), None)
    found: dict[str, Source] = {}
    if start is None:
        return found
    for i in range(start + 1, len(lines)):
        stripped = lines[i].strip()
        if stripped.startswith("];"):
            break
        match = DEFAULT_ENTRY.search(stripped)
        if match and stripped.startswith("("):
            trailing = (match.group(3) or "").lstrip("/").strip()
            found[match.group(1)] = Source(
                resolve(monotone.number(match.group(2)), consts), f"{path}:{i + 1}",
                *[" ".join(filter(None, [comment_above(lines, i, "//"), trailing]))] * 2)
    return found


@dataclass
class Model:
    """Every shared row's sources per (codec, rung), with the rung lists."""

    engine: dict[str, Source]
    rungs: dict[str, list[str]]
    values: dict[str, dict[tuple[str, str], Source]]  # row -> (codec, rung) -> source

    def row(self, name: str, codec: str) -> list[tuple[str, Source]]:
        return [(r, self.values[name][(codec, r)]) for r in self.rungs[codec]]

    def slowest(self, codec: str) -> str:
        return self.rungs[codec][-1]


def shared(name: str, engine: dict[str, Source]) -> str | None:
    """The base name of a shared row (role prefix stripped), or None."""
    if name.startswith(SKIPPED_PREFIXES):
        return None
    base = next((name[len(r):] for r in ROLES if name.startswith(r)), name)
    return base if base in engine else None


def build(tree: monotone.Tree | None = None) -> Model:
    tree = tree or monotone.Tree(None)
    consts = constants(tree)
    engine = engine_defaults(tree, consts)
    bundle = toml_layer(tree.read(SLOWEST_BUNDLE) or "", SLOWEST_BUNDLE)
    layers: dict[tuple[str, str], list[dict[str, Source]]] = {}
    rungs: dict[str, list[str]] = {}
    for codec in CODECS:
        path = f"crates/nc-{codec}/src/backend.rs"
        defaults = defaults_layer(tree.read(path) or "", path, consts)
        rungs[codec] = monotone.rungs(tree, codec)
        for rung in rungs[codec]:
            stack: list[dict[str, Source]] = []
            if rung != "medium":
                file = f"{PRESETS}/{codec}/{rung}.toml"
                stack.append(toml_layer(tree.read(file) or "", file))
                if rung == rungs[codec][-1]:
                    stack.append(bundle)
            stack.append(defaults)
            layers[(codec, rung)] = stack
    names = set(engine) | {n for stack in layers.values() for layer in stack for n in layer
                           if shared(n, engine)}
    values: dict[str, dict[tuple[str, str], Source]] = {}
    for name in sorted(names):
        base = shared(name, engine)
        values[name] = {}
        for place, stack in layers.items():
            found = next((layer[name] for layer in stack if name in layer), None)
            if found is None and base != name:
                found = next((layer[base] for layer in stack if base in layer), engine[base])
            values[name][place] = found or engine[name]
    return Model(engine, rungs, values)

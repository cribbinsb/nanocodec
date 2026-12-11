"""Read an exported structure table (structure_model_weights.rs) back, and score and choose with it
exactly as the encoder does (structure_model.rs), so the trainer judges a table by the policy its
binary runs.

The table writes each option as `OptionTrees(&[quality trees], &[cost trees])`, one tree per line
(`&[Node(...), ...],`), parsed line by line (2026-12-11: a regex over the whole block read one
quality tree and counted the other 119 as cost). Arithmetic is binary32 throughout, as in Rust:
thresholds and leaves are f32 literals, inputs are f32, a tree compares `value < threshold` in f32
(NaN takes the node's default way), an option's trees are summed in order in f32, and its score is
`quality + (k x time per instruction) x cost` in f32 (Astra review 2026-12-11, finding 3: float64
thresholds took the other branch at equality). A table's policy is its own: the time per
instruction it carries, and the margins and flat-only list only where it carries them (finding 4;
only e28412c52's table did, and only its binary read them).
"""

from __future__ import annotations

import re
from dataclasses import dataclass, field
from pathlib import Path

import numpy as np

#: structure_model.rs LEAF: the input index a leaf carries.
LEAF = 255
NODE = re.compile(r"Node\((\d+), ([-0-9.e+]+), (\d+), (\d+), (true|false), ([-0-9.e+]+)\)")
#: The table's codec order: structure_features::NAMES's `sf_codec_*` inputs.
CODEC_ORDER = ("h264", "hevc", "av1", "vp9", "av2", "vvc")
#: The first `sf_codec_*` input (structure_features.rs CODEC_FIRST: inputs follow the codec
#: one-hot since 2026-12-11), read from structure_features::NAMES.
_FEATURES = (Path(__file__).resolve().parents[2]
             / "crates/nc-encoder/src/rate_control/default_controller/structure_features.rs").read_text()
CODEC_FIRST = re.findall(r'"(sf_[a-z0-9_]+)"', _FEATURES[_FEATURES.index("pub(super) const NAMES"):]
                         ).index("sf_codec_h264")
#: structure_model.rs RUNGS order of `rate.preset_speed` (FLAT_ONLY's second index).
RUNGS = ("veryfast", "faster", "fast", "medium", "slow", "slower", "veryslow")
F32 = np.float32


@dataclass
class Tree:
    """One tree as arrays: input index (LEAF at a leaf), f32 threshold, yes and no children, the
    NaN way, f32 leaf value."""
    feature: np.ndarray
    threshold: np.ndarray
    yes: np.ndarray
    no: np.ndarray
    nan_yes: np.ndarray
    leaf: np.ndarray

    @classmethod
    def from_line(cls, line: str) -> "Tree":
        nodes = NODE.findall(line)
        return cls(np.array([int(n[0]) for n in nodes]), np.array([F32(n[1]) for n in nodes], F32),
                   np.array([int(n[2]) for n in nodes]), np.array([int(n[3]) for n in nodes]),
                   np.array([n[4] == "true" for n in nodes]), np.array([F32(n[5]) for n in nodes], F32))

    def values(self, x: np.ndarray) -> np.ndarray:
        """The tree at every row of the f32 inputs `x` (structure_model.rs leaf_value)."""
        node = np.zeros(len(x), int)
        rows = np.arange(len(x))
        while True:
            live = self.feature[node] != LEAF
            if not live.any():
                return self.leaf[node]
            value = x[rows, np.where(live, self.feature[node], 0)]
            yes = np.where(np.isnan(value), self.nan_yes[node], value < self.threshold[node])
            node = np.where(live, np.where(yes, self.yes[node], self.no[node]), node)


@dataclass
class Policy:
    """A table and the selection its binary runs."""
    name: str
    options: list[tuple[list[Tree], list[Tree]]]
    time_per_instruction: np.ndarray
    time_any_codec: F32
    #: Per option x codec (None: the binary reads no margins).
    margin: np.ndarray | None = None
    #: (codec index, rung index) pairs offering the encoder's flat choice only.
    flat_only: set = field(default_factory=set)

    def scores(self, x: np.ndarray, k: np.ndarray) -> np.ndarray:
        """Per row and option the f32 score (quality + k x time per instruction x cost, plus the
        option's margin where the policy has margins), as `OptionTrees::score` (+ `margin`)."""
        codec = self.codec_of(x)
        tpi = np.where(codec >= 0, self.time_per_instruction[np.maximum(codec, 0)], self.time_any_codec)
        weight = (k.astype(F32) * tpi).astype(F32)
        out = np.zeros((len(x), len(self.options)), F32)
        for j, (quality, cost) in enumerate(self.options):
            out[:, j] = sum_trees(quality, x) + weight * sum_trees(cost, x)
            if self.margin is not None:
                out[:, j] += np.where(codec >= 0, self.margin[j, np.maximum(codec, 0)], self.margin[j].max())
        return out

    def choose(self, x: np.ndarray, k: np.ndarray, menu: np.ndarray, rung: np.ndarray,
               allowed: int | None = None) -> np.ndarray:
        """Per row the chosen option index, as `StructureModel::choose`: the least score among the
        options the boundary offers (`menu`) and the binary admits, the first on a tie (Rust's
        `min_by`); -1 where none is admitted (no learned choice: the encoder's own). `allowed` is an
        explicit `rate.structure_model_options` mask: it replaces the default admission, so a
        flat-only list (which only the default reads) does not apply; without it a flat-only codec x
        rung admits F alone."""
        admitted = menu.copy()
        if allowed:
            admitted &= np.array([allowed >> j & 1 == 1 for j in range(menu.shape[1])])
        elif self.flat_only:
            codec = self.codec_of(x)
            flat = np.array([(c, r) in self.flat_only for c, r in zip(codec, rung)])
            admitted[flat, 1:] = False
        choice = np.argmin(np.where(admitted, self.scores(x, k), np.inf), axis=1)
        return np.where(admitted.any(axis=1), choice, -1)

    @staticmethod
    def codec_of(x: np.ndarray) -> np.ndarray:
        """The codec index the `sf_codec_*` one-hot inputs name, -1 for none."""
        hot = x[:, CODEC_FIRST:CODEC_FIRST + len(CODEC_ORDER)] > 0.5
        return np.where(hot.any(axis=1), hot.argmax(axis=1), -1)


def sum_trees(trees: list[Tree], x: np.ndarray) -> np.ndarray:
    """The trees' values summed in order in f32 (Rust's `sum::<f32>()`)."""
    total = np.zeros(len(x), F32)
    for tree in trees:
        total = (total + tree.values(x)).astype(F32)
    return total


def read_table(source: str | Path) -> list[tuple[list[Tree], list[Tree]]]:
    """Every option of every tree set, in table order (set 0's first): its quality and cost trees."""
    text = Path(source).read_text() if isinstance(source, Path) else source
    body = text[text.index("pub(super) const SETS"):].split("\n];\n")[0]
    options, lists, current = [], [], None
    for line in body.splitlines():
        token = line.strip()
        if token == "OptionTrees(":
            lists = []
        elif token == "&[":
            current = []
            lists.append(current)
        elif token.startswith("&[Node("):
            current.append(Tree.from_line(token))
        elif token == "),":
            if len(lists) != 2:
                raise ValueError(f"an OptionTrees with {len(lists)} tree lists, not 2")
            options.append((lists[0], lists[1]))
    return options


def _const(text: str, name: str) -> str | None:
    found = re.search(rf"pub\(super\) const {name}: [^=]+= (.*?);\n", text, re.S)
    return found.group(1) if found else None


def read_policy(source: str | Path, name: str, n_options: int = 6) -> Policy:
    """A table's own policy: its first set's trees, its time per instruction, and its margins and
    flat-only list where it carries them."""
    text = Path(source).read_text() if isinstance(source, Path) else source
    # a table without a time per instruction (before de20933e6) was scored by a binary that applied
    # none: quality + k x cost, the same in binary32 as a factor of exactly 1
    tpi_text = _const(text, "TIME_PER_INSTRUCTION")
    tpi = (np.array([F32(v) for v in re.findall(r"[-0-9.e]+", tpi_text)], F32) if tpi_text
           else np.ones(len(CODEC_ORDER), F32))
    any_codec = F32(_const(text, "TIME_PER_INSTRUCTION_ANY_CODEC") or 1.0)
    margin_text, flat_text = _const(text, "MARGIN"), _const(text, "FLAT_ONLY")
    margin = None
    if margin_text:
        margin = np.array([[F32(v) for v in row.split(",") if v.strip()]
                           for row in re.findall(r"\[([^\[\]]+)\]", margin_text)], F32)
    flat = {(int(c), int(r)) for c, r in re.findall(r"\((\d+), (\d+)\)", flat_text or "")}
    return Policy(name, read_table(text)[:n_options], tpi, any_codec, margin, flat)

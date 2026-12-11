#!/usr/bin/env python3
"""Refuse an unexplained difference in a shared engine parameter between codecs or presets.

    python3 tools/ci/check_uniform_settings.py          (land.sh runs it on every landing)
    python3 tools/ci/check_uniform_settings.py --list   (every difference and its state)

Owner rule (2026-12-04): "Any difference needs to be understood and documented if real, else
assumed to be a bug or noise, and fixed." CLAUDE.md "Uniform settings", "Shared first" and
"Monotone ladder". The effective values come from tools/ci/uniform_settings_model.py (engine
default -> codec DEFAULT_PARAMS -> slowest.toml -> rung file; role rows `nonbase.`, `key.`,
`light.`). Three kinds of difference are found:

  codecs    a shared parameter takes different values in different codecs at the same rung.
            At each rung the reference is the value most codecs take (a tie goes to the
            engine default); the codecs off it are the deviators.
  ladder    a codec's values along its speed ladder are non-monotone (rise then fall).
  identity  shared code (nc-encoder, nc-analysis) selects behaviour by codec identity
            (`Codec::Av1` ...), outside tests: a per-codec switch the parameters cannot see.

A difference is explained when the pin that makes it carries `Codec reason: <syntax or tool
difference>`, `Measured: <rung, numbers, date, ledger id>` or `Unscreened: <date> hook
`<CodecBackend item>` implemented, effect not yet measured; tracking: <idea-ledger id>` (a pin
keeping today's streams after a missing codec hook was implemented, until its screen: owner,
2026-12-04; a bare or partial tag explains nothing; the item must be declared by the trait
itself and the id must be an idea record of the ledger, which is looked up where this machine
has the ledger's spool and checked for form only where it has not: the build box) in the comment lines directly
above it or on its line (a codecs deviator's own pin; or, where the deviator takes the engine
default unpinned, every reference codec's pin; for a ladder, any pin on that codec's ladder).
A difference that comes only from presets/slowest.toml (the shared slowest-rung bundle, on
each codec's slowest rung) is explained by that file. Identity switches with a codec reason
are listed in IDENTITY_REASONS below.

Every other difference must be listed in tools/ci/uniform_settings_allowlist.txt, the class-C
record of 2026-12-04, which may only SHRINK: the check fails when a difference is not listed
(or a codecs entry gains a deviator, or an identity count grows), and when a listed one no
longer exists as listed (delete or narrow its line in the same change).
"""

from __future__ import annotations

import argparse
import re
import sys
from collections import Counter
from dataclasses import dataclass
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import check_file_size  # noqa: E402  (its non-test line reader)
import uniform_settings_model as model  # noqa: E402

ALLOWLIST = Path(__file__).resolve().parent / "uniform_settings_allowlist.txt"
SHARED_CODE = ("crates/nc-encoder/src", "crates/nc-analysis/src")
CODEC_IDENTITY = re.compile(r"\bCodec::(?:H264|Hevc|Vvc|Av1|Vp9|Av2)\b")

#: Shared files whose codec-identity lines have a codec reason (CLAUDE.md class A: native QP
#: ranges, legal shapes, transform layouts, entropy costs, reference availability), with the
#: number of such non-test lines. A count change needs this table updated with its reason.
IDENTITY_REASONS = {
    "crates/nc-encoder/src/encoder/construct.rs": (
        3, "Codec reason: native quantizer range (qindex 0..255 with 0 lossless in AV1, VP9 "
           "and AV2; QP 0..51 in H.264/HEVC, 0..63 in VVC)"),
    "crates/nc-encoder/src/encoder_info.rs": (
        6, "Codec reason: the codec's display name in the encoder-info message"),
    "crates/nc-encoder/src/presets.rs": (
        12, "Codec reason: the codec's preset directory name (file lookup only), and the "
            "learned structure choice's codec input `rate.preset_codec` (the fitted table's "
            "one-hot input position, not a per-codec setting)"),
    "crates/nc-encoder/src/rate_control/size_model/learned.rs": (
        11, "Codec reason: the learned size model's codec one-hot input position (the fitted "
            "network's inputs, not a per-codec setting), and its lambda-headroom elasticity, "
            "measured per codec (`headroom_elasticity`)"),
}


@dataclass(frozen=True, order=True)
class Difference:
    kind: str     # "codecs", "ladder" or "identity"
    name: str     # parameter row, or file for identity
    where: str    # rung (codecs), codec (ladder), "" (identity)
    detail: str   # deviating codecs, comma-separated (codecs); count (identity); "" (ladder)

    @property
    def key(self) -> tuple[str, str, str]:
        return (self.kind, self.name, self.where)

    def line(self) -> str:
        return " ".join(x for x in (self.kind, self.name, self.where, self.detail) if x)


def reference(values: dict[str, model.Source], engine: model.Source) -> str:
    """The value most codecs take (as a key); a tie goes to the engine default, then the
    smallest."""
    counts = Counter(model.key(s.value) for s in values.values())
    best = max(counts.values())
    tied = sorted(k for k, n in counts.items() if n == best)
    return model.key(engine.value) if model.key(engine.value) in tied else tied[0]


def codec_differences(m: model.Model, name: str) -> list[tuple[Difference, bool]]:
    """(difference, explained) per rung where codecs differ."""
    engine = m.engine[model.shared(name, m.engine)]
    out = []
    for rung in model.LADDER:
        here = {c: m.values[name][(c, rung)] for c in model.CODECS if rung in m.rungs[c]}
        if len({model.key(s.value) for s in here.values()}) < 2:
            continue
        ref = reference(here, engine)
        off = sorted(c for c, s in here.items() if model.key(s.value) != ref)
        on = [s for c, s in here.items() if c not in off]

        def explained(codec: str) -> bool:
            source = here[codec]
            if source.reason or source.layer == "slowest":
                return True
            if source.layer == "engine":
                return all(s.reason or s.layer == "slowest" for s in on)
            return False

        unexplained = [c for c in off if not explained(c)]
        out.append((Difference("codecs", name, rung, ",".join(unexplained or off)),
                    not unexplained))
    return out


def ladder_differences(m: model.Model, name: str) -> list[tuple[Difference, bool]]:
    out = []
    for codec in model.CODECS:
        row = m.row(name, codec)
        values = tuple(s.value for _, s in row)
        if len({model.key(v) for v in values}) < 2 or monotone_values(values):
            continue
        explained = any(s.reason for _, s in row if s.layer != "engine")
        out.append((Difference("ladder", name, codec, ""), explained))
    return out


def monotone_values(values: tuple) -> bool:
    rounded = tuple(float(model.key(v)) if isinstance(v, float) else v for v in values)
    return model.monotone.monotone(rounded)


def identity_differences(repo: Path) -> list[tuple[Difference, bool]]:
    out = []
    for root in SHARED_CODE:
        for path in sorted((repo / root).rglob("*.rs")):
            rel = str(path.relative_to(repo))
            # Test modules: `tests.rs`, `*_tests.rs` (a `#[cfg(test)] mod`), `tests/`.
            if path.name.endswith("tests.rs") or "/tests/" in rel:
                continue
            count = sum(1 for _, text in check_file_size.non_test_lines(path)
                        if CODEC_IDENTITY.search(text) and not text.strip().startswith("//"))
            if count:
                listed = IDENTITY_REASONS.get(rel)
                out.append((Difference("identity", rel, "", str(count)),
                            listed is not None and listed[0] == count))
    return out


def differences(m: model.Model | None = None,
                repo: Path = model.REPO) -> list[tuple[Difference, bool]]:
    m = m or model.build()
    found: list[tuple[Difference, bool]] = []
    for name in m.values:
        found += codec_differences(m, name) + ladder_differences(m, name)
    return sorted(found + identity_differences(repo))


def read_allowlist(path: Path = ALLOWLIST) -> dict[tuple[str, str, str], Difference]:
    listed = {}
    for raw in path.read_text().splitlines() if path.exists() else []:
        line = raw.split("#", 1)[0].strip()
        if not line:
            continue
        parts = line.split()
        kind, name = parts[0], parts[1]
        where = parts[2] if kind in ("codecs", "ladder") else ""
        detail = parts[3] if kind == "codecs" else (parts[2] if kind == "identity" else "")
        listed[(kind, name, where)] = Difference(kind, name, where, detail)
    return listed


def problems(found: list[tuple[Difference, bool]],
             listed: dict[tuple[str, str, str], Difference]) -> list[str]:
    out = []
    open_ = {d.key: d for d, explained in found if not explained}
    for key, diff in sorted(open_.items()):
        entry = listed.get(key)
        if entry is None:
            out.append(f"new unexplained difference: {diff.line()}  (make it uniform, or give "
                       f"the pin a 'Codec reason:' / 'Measured:' comment)")
        elif diff.kind == "codecs" and not set(diff.detail.split(",")) <= set(
                entry.detail.split(",")):
            out.append(f"difference grew: {diff.line()} (allowlisted: {entry.detail})")
        elif diff.kind == "identity" and int(diff.detail) > int(entry.detail):
            out.append(f"more codec-identity lines: {diff.line()} (allowlisted: {entry.detail})")
        elif diff.detail != entry.detail:
            out.append(f"difference shrank: {diff.line()}; narrow its allowlist line "
                       f"(was: {entry.line()})")
    for key, entry in sorted(listed.items()):
        if key not in open_:
            out.append(f"no longer an unexplained difference: {entry.line()}; delete its line "
                       f"from {ALLOWLIST.name} (the list only shrinks)")
    return out


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--list", action="store_true", help="print every difference and its state")
    ap.add_argument("--write-allowlist", action="store_true",
                    help="(first adoption only) print today's unexplained set as allowlist lines")
    a = ap.parse_args(argv)
    found = differences()
    if a.write_allowlist:
        for diff, explained in found:
            if not explained:
                print(diff.line())
        return 0
    if a.list:
        for diff, explained in found:
            print(("explained   " if explained else "unexplained ") + diff.line())
    bad = problems(found, read_allowlist())
    for line in bad:
        print(f"check_uniform_settings: {line}", file=sys.stderr)
    open_count = sum(1 for _, e in found if not e)
    print(f"{len(found)} difference(s): {len(found) - open_count} explained, {open_count} "
          f"allowlisted as unexplained" + (f"; {len(bad)} problem(s)" if bad else ""))
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())

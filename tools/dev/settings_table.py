#!/usr/bin/env python3
"""Generate docs/analysis/settings-matrix.md: every shared engine parameter's effective value at
every shipped rung of every codec, with each non-uniform one classified.

    python3 tools/dev/settings_table.py            (rewrites docs/analysis/settings-matrix.md)
    python3 tools/dev/settings_table.py --stdout

The values are tools/ci/uniform_settings_model.py's (the model the landing check
tools/ci/check_uniform_settings.py enforces); the differences are that check's. Each
non-uniform row is classified from the comments on the pins that make it differ (owner,
2026-12-04: "Any difference needs to be understood and documented if real, else assumed to be
a bug or noise, and fixed"):

  A  codec reason: a `Codec reason:` tag, or (heuristic, marked A?) a comment naming a syntax
     or tool difference (inert, cannot signal, exact-filter / bilinear ranking ...).
  B  measured: a `Measured:` tag, or a comment citing figures with a date. B(noise) when its
     first interval crosses 0, or every score it cites is under 0.3: noise by the owner's rule,
     so counted as C.
  C  unexplained: "not screened", "pinned before", "tuned", or no figures.

A row takes the worst class of its differences (C, then noise, B, A). The A?/B labels are
heuristics over comment text, kept beside the quoted comment so a reader can check them; the
landing check accepts only the explicit tags. Ledger: the ideas in the levers ledger whose
text names the parameter, and the codecs they cover.
"""

from __future__ import annotations

import argparse
import re
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "tools" / "ci"))
sys.path.insert(0, str(REPO / "eval"))
import check_uniform_settings as check  # noqa: E402
import uniform_settings_model as model  # noqa: E402

OUT = REPO / "docs" / "analysis" / "settings-matrix.md"
QUOTE_CHARS = 420
CODEC_WORDS = re.compile(
    r"Codec reason:|\binert\b|cannot (?:signal|carry|code)|syntax|§|exact-filter|bilinear|"
    r"P_Skip|cu_skip_flag|qindex|has no (?:such|second|compound)|codes? no |not coded|"
    r"refused where|the stream cannot", re.I)
DATE = re.compile(r"\b20\d\d-\d\d-\d\d\b|\b1[12]-[0-3]\d\b")
FIGURE = re.compile(r"[-+]\d+\.\d+|[-+]?\d+(?:\.\d+)?\s*%|\bscore\b|\bdJ\b")
INTERVAL = re.compile(r"\[\s*([-+]?\d+(?:\.\d+)?)\s*,\s*([-+]?\d+(?:\.\d+)?)\s*\]")
SCORE = re.compile(r"score\s+([-+]?\d+(?:\.\d+)?)", re.I)
NOISE = 0.3
ORDER = {"C": 0, "B(noise)": 1, "B": 2, "A?": 3, "A": 4}
TAG = {"preset": "*", "slowest": "^", "defaults": "c", "engine": ""}


def classify(source: model.Source) -> str:
    if source.reason:
        return "A" if source.reason.startswith("Codec reason:") else "B"
    comment = source.context
    measured = bool(DATE.search(comment) and FIGURE.search(comment))
    if measured:
        interval = INTERVAL.search(comment)
        scores = [abs(float(s)) for s in SCORE.findall(comment)]
        if interval and float(interval.group(1)) < 0 < float(interval.group(2)):
            return "B(noise)"
        if not interval and scores and max(scores) < NOISE:
            return "B(noise)"
        return "B"
    return "A?" if CODEC_WORDS.search(comment) else "C"


def sources_of(m: model.Model, diff: check.Difference) -> list[model.Source]:
    """The pins that make a difference: a codecs row's deviators, a ladder's non-engine pins."""
    if diff.kind == "codecs":
        return [m.values[diff.name][(c, diff.where)] for c in diff.detail.split(",")]
    return [s for _, s in m.row(diff.name, diff.where)]


def diff_class(m: model.Model, diff: check.Difference) -> tuple[str, list[model.Source]]:
    pins = [s for s in sources_of(m, diff) if s.layer != "engine"]
    if not pins:
        return "C", []
    classes = [classify(s) for s in pins]
    return min(classes, key=ORDER.get), pins


def ledger(name: str, ideas: list[dict]) -> tuple[int, list[str]]:
    from nceval import levers_ideas
    field = name.split(".")[-1]
    hits = [i for i in ideas if levers_ideas.matches(i, [field], None, None)]
    codecs = sorted({c for i in hits for c in (i["codecs"] or [])})
    return len(hits), codecs


def cell(m: model.Model, name: str, codec: str, rung: str, marks: set) -> str:
    if rung not in m.rungs[codec]:
        return "-"
    source = m.values[name][(codec, rung)]
    text = model.key(source.value)
    base = model.shared(name, m.engine)
    inherits = name != base and source == m.values[base][(codec, rung)] and source.layer != "engine"
    tag = "b" if inherits else TAG[source.layer]
    return f"{text}{tag}{''.join(sorted(marks))}"


def section(m: model.Model, name: str, diffs: list[tuple[check.Difference, bool]],
            row_class: str, evidence: list[tuple[str, model.Source]],
            ideas: list[dict]) -> list[str]:
    off = {(c, d.where) for d, _ in diffs if d.kind == "codecs" for c in d.detail.split(",")}
    broken = {d.where for d, _ in diffs if d.kind == "ladder"}
    hits, covered = ledger(name, ideas)
    lines = [f"### {name}  (engine {model.key(m.engine[model.shared(name, m.engine)].value)}; "
             f"class {row_class})", "",
             "| rung | " + " | ".join(model.CODECS) + " |",
             "|---|" + "---|" * len(model.CODECS)]
    for rung in model.LADDER:
        marks = {c: ({"!"} if (c, rung) in off else set()) | ({"~"} if c in broken else set())
                 for c in model.CODECS}
        lines.append(f"| {rung} | " + " | ".join(cell(m, name, c, rung, marks[c])
                                                   for c in model.CODECS) + " |")
    lines.append("")
    seen = set()
    for label, source in evidence:
        if source.origin in seen:
            continue
        seen.add(source.origin)
        text = source.context
        quote = text[:QUOTE_CHARS] + ("..." if len(text) > QUOTE_CHARS else "")
        lines.append(f"- {label} `{source.origin}`: {quote or '(no comment)'}")
    lines.append(f"- ledger: {hits} idea(s) name `{name.split('.')[-1]}`"
                 + (f", codecs {', '.join(covered)}" if covered else ""))
    lines.append("")
    return lines


def render() -> str:
    m = model.build()
    found = check.differences(m)
    by_row: dict[str, list[tuple[check.Difference, bool]]] = {}
    for diff, explained in found:
        if diff.kind != "identity":
            by_row.setdefault(diff.name, []).append((diff, explained))
    uniform = [n for n in m.values if len({model.key(s.value) for s in m.values[n].values()}) == 1]
    ladder_only = len(m.values) - len(uniform) - len(by_row)
    classes: dict[str, str] = {}
    evidence: dict[str, list[tuple[str, model.Source]]] = {}
    for name, diffs in by_row.items():
        labelled = []
        worst = "A"
        for diff, _ in diffs:
            label, pins = diff_class(m, diff)
            worst = min(worst, label, key=ORDER.get)
            labelled += [(label, p) for p in pins]
        classes[name] = worst
        evidence[name] = labelled
    count = {k: sum(1 for v in classes.values() if v == k) for k in ORDER}
    identity = [(d, e) for d, e in found if d.kind == "identity"]
    out = [
        "# Shared engine settings across codecs and presets (generated)", "",
        "Generated by `python3 tools/dev/settings_table.py` from the sources (engine default ->",
        "codec `DEFAULT_PARAMS` -> `presets/slowest.toml` on the slowest rung -> the rung file;",
        "role rows `nonbase.` / `key.` / `light.` fall back to the base value). Do not edit by",
        "hand. The landing check is `tools/ci/check_uniform_settings.py`; its allowlist of",
        "unexplained differences (`tools/ci/uniform_settings_allowlist.txt`) may only shrink.",
        "The worklist is `docs/analysis/uniform-settings-worklist-2026-12-04.md`.", "",
        "## Counts", "",
        f"- shared rows: {len(m.values)} ({len(m.engine)} registered shared parameters, "
        f"{len(m.values) - len(m.engine)} role rows)",
        f"- uniform (one value at every rung of every codec): {len(uniform)}",
        f"- differ only along the ladder, the same in every codec and monotone: {ladder_only}",
        f"- non-uniform (differ between codecs at a rung, or non-monotone): {len(by_row)}",
        f"- class A (codec reason, tagged): {count['A']}; A? (comment names a syntax or tool "
        f"difference, untagged, to confirm): {count['A?']}",
        f"- class B (measured, outside noise): {count['B']}; B(noise) (cited figure inside "
        f"noise, counts as C): {count['B(noise)']}",
        f"- class C (unexplained): {count['C']}",
        f"- differences: {len(found)} ({sum(1 for _, e in found if e)} explained by a tag or "
        f"the slowest-rung bundle)",
        f"- codec identity in shared code: "
        + "; ".join(f"`{d.name}` {d.detail} line(s) "
                    f"{'(codec reason)' if e else '(UNEXPLAINED)'}" for d, e in identity), "",
        "Legend: `*` the rung file pins it; `^` slowest.toml; `c` codec `DEFAULT_PARAMS`; `b` a",
        "role row taking the base value; no tag the engine default; `-` rung not offered. `!`",
        "off the value most codecs take at that rung; `~` the codec's ladder is non-monotone.", "",
        "## Index", "", "| row | class | rungs where codecs differ | non-monotone in |",
        "|---|---|---|---|"]
    for name in sorted(by_row, key=lambda n: (ORDER[classes[n]], n)):
        diffs = by_row[name]
        rungs = ", ".join(d.where for d, _ in diffs if d.kind == "codecs")
        codecs = ", ".join(d.where for d, _ in diffs if d.kind == "ladder")
        out.append(f"| `{name}` | {classes[name]} | {rungs or '-'} | {codecs or '-'} |")
    out += ["", "## Non-uniform rows", ""]
    from nceval import levers_ideas
    ideas = levers_ideas.load_ideas()
    for name in sorted(by_row):
        out += section(m, name, by_row[name], classes[name], evidence[name], ideas)
    out += ["## Uniform rows", "", ", ".join(f"`{n}`" for n in sorted(uniform)), ""]
    return "\n".join(out)


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--stdout", action="store_true")
    a = ap.parse_args(argv)
    text = render()
    if a.stdout:
        print(text)
    else:
        OUT.write_text(text)
        print(f"wrote {OUT.relative_to(REPO)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())

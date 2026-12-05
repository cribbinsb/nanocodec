#!/usr/bin/env python3
"""Benchmark evidence: land.sh lands a stream-changing change only with a passing curve check
on the benchmark history clips, recorded for its exact identity.

    python3 tools/dev/land_benchmark_evidence.py record --json OUT [--json OUT2 ...]
    python3 tools/dev/land_benchmark_evidence.py check [--head SHA] [--generated SHA
                                                        --generated-copy OUTPUT=SOURCE...]
    python3 tools/dev/land_benchmark_evidence.py override --reason TEXT [--head SHA] ...
    python3 tools/dev/land_benchmark_evidence.py codecs [--head SHA] ...

(each takes --target, default $NC_LAND_TARGET or main)

Why (owner, 2026-12-05): twice in two weeks a change looked good on the dev pool's AVERAGE
and was badly worse on the benchmark history clips (+14..+18 % on drone clips inside a pool
mean of -1.15 %). Promises to "check the benchmark clips" did not hold; this gate does.

**Which codecs** (`codecs`): the paths changed by the change's commits, leaving out commits
whose message has an `Exact:` line (land_priced.py's: streams identical): a codec crate
(crates/nc-<codec>/) or its presets (crates/nc-encoder/presets/<codec>/) need that codec; the
shared engine (nc-encoder, nc-analysis, nc-dsp, nc-common) needs all six. Tests, benches,
examples, fuzz targets and Markdown in those crates, and everything outside them, are exempt.

**The evidence** is `python3 -m nceval.curvecheck run --commit HEAD --main <merge base>
--codec C --baseline 2026-12-02 --all --json OUT`, once per codec (free, ~5 min each).
**record** reads each OUT, requires it paired against main (its `main` build) and complete
(no family with unjudged clips or missing main points), its candidate build the branch's HEAD
and its main build an ancestor of the merge base (both from the build cache's directory
names, `builds/<sha8>/`), and stores per codec each clip's paired candidate-minus-main %
under `<data root>/run/benchmark-evidence/<identity>.json`, keyed by review_record.py's change
identity: any edit to any commit, its message included, invalidates it.

**check** passes when every codec the change needs has a recorded run for this exact
identity (same target, base an ancestor of the landing base, same commit identities) and the
TAIL RULE holds per codec: no clip worse than TAIL_ONE_PCT paired at any family (preset and
window), no clip worse than TAIL_MULTI_PCT at TAIL_MULTI_FAMILIES or more families, and the
mean paired delta not above MEAN_LIMIT_PCT. A failure names each clip with its numbers.

**The owner's override** is land.sh's `--owner-override 'REASON'`, confirmed at a terminal by
review_record.py's override in the same land.sh run; `override` here logs the reason, what
`check` would have said and every `Accepted-outlier: <clip> <codec> <reason>` line of the
change's messages to benchmark-evidence/overrides.log. Those lines are refused without the
override: an accepted outlier is the owner's call, never an agent's.
"""

from __future__ import annotations

import argparse
import datetime
import getpass
import hashlib
import json
import os
import re
import subprocess
import sys
from pathlib import Path

import review_record  # this directory (the script's own, first on sys.path)
from land_priced import EXACT_PREFIX

#: A clip worse than this (paired %, candidate minus main) at any one family refuses.
TAIL_ONE_PCT = 10.0
#: A clip worse than this at TAIL_MULTI_FAMILIES or more families refuses.
TAIL_MULTI_PCT = 5.0
TAIL_MULTI_FAMILIES = 2
#: A codec's mean paired delta over all its paired clips above this refuses.
MEAN_LIMIT_PCT = 0.5

CODECS = ("h264", "hevc", "av1", "vp9", "av2", "vvc")
#: Crates every codec's streams go through.
SHARED_CRATES = ("nc-encoder", "nc-analysis", "nc-dsp", "nc-common")
PRESET_DIR = re.compile(r"^crates/nc-encoder/presets/([^/]+)/")
CRATE_PATH = re.compile(r"^crates/(nc-[^/]+)/")
#: Paths inside a stream crate that cannot change a stream.
NON_STREAM = re.compile(r"^crates/[^/]+/(tests|benches|examples|fuzz)/|\.md$")
#: The family name curvecheck writes: nanocodec-<codec>@<preset>[~window].
FAMILY_CODEC = re.compile(r"^nanocodec-([a-z0-9]+)@")
#: A build cache directory (tools/dev/build_cache.py: builds/<first 8 hex of the commit>/).
CACHE_SHORT = re.compile(r"^[0-9a-f]{8}$")
OUTLIER_PREFIX = "Accepted-outlier:"
OVERRIDE_LOG = "overrides.log"
SHOWN = review_record.SHOWN_DIGITS


def evidence_dir() -> Path:
    return review_record.data_root() / "run" / "benchmark-evidence"


def record_path(identity: str) -> Path:
    return evidence_dir() / f"{identity}.json"


def message(commit: str) -> str:
    return review_record.text("log", "-1", "--format=%B", commit)


def is_exact(text: str) -> bool:
    return any(line.strip().startswith(EXACT_PREFIX) and line.strip()[len(EXACT_PREFIX):].strip()
               for line in text.splitlines())


def path_codecs(path: str) -> set[str]:
    """The codecs whose streams a change to `path` can alter."""
    if NON_STREAM.search(path):
        return set()
    preset = PRESET_DIR.match(path)
    if preset:
        return {preset[1]} & set(CODECS)
    crate = CRATE_PATH.match(path)
    if not crate:
        return set()
    if crate[1] in SHARED_CRATES:
        return set(CODECS)
    codec = crate[1].removeprefix("nc-")
    return {codec} if codec in CODECS else set()


def needed_codecs(change: review_record.Change) -> list[str]:
    """The codecs the change's non-Exact commits can alter, in CODECS order."""
    needed: set[str] = set()
    for commit in change.commits:
        if is_exact(message(commit)):
            continue
        for path in review_record.text("diff", "--name-only", "--no-renames", f"{commit}^1",
                                       commit).splitlines():
            needed |= path_codecs(path)
    return [c for c in CODECS if c in needed]


def outlier_lines(change: review_record.Change) -> list[str]:
    return [line.strip() for commit in change.commits for line in message(commit).splitlines()
            if line.strip().startswith(OUTLIER_PREFIX)]


def cache_commit(binary: str | None) -> str | None:
    """The commit a build cache binary (`.../<sha8>/nanocodec`) was built from, or None."""
    if not binary:
        return None
    short = Path(binary).parent.name
    if not CACHE_SHORT.match(short):
        return None
    found = subprocess.run(["git", "rev-parse", "--verify", "--quiet", f"{short}^{{commit}}"],
                           capture_output=True, text=True)
    return found.stdout.strip() if found.returncode == 0 else None


def read_run(path: Path, change: review_record.Change) -> tuple[str, dict]:
    """(codec, the stored evidence) of one curvecheck JSON, or SystemExit saying why not."""
    run = json.loads(path.read_text())
    families = run.get("families") or {}
    matches = [FAMILY_CODEC.match(f) for f in families]
    codecs = {m[1] for m in matches if m}
    if len(codecs) != 1 or not all(matches) or not codecs <= set(CODECS):
        raise SystemExit(f"refused: {path} must hold one codec's families "
                         f"(nanocodec-<codec>@<preset>), found {sorted(codecs) or 'none'}")
    [codec] = codecs
    if not run.get("main"):
        raise SystemExit(f"refused: {path} was not paired against main: run it with --main")
    cand = cache_commit(run.get("candidate"))
    if cand != change.head:
        raise SystemExit(f"refused: {path}'s candidate build ({run.get('candidate')}) is not "
                         f"this branch's HEAD {change.head[:SHOWN]}: run it with --commit "
                         f"{change.head}")
    main = cache_commit(run.get("main"))
    if main is None or not review_record.is_ancestor(main, change.base):
        raise SystemExit(f"refused: {path}'s main build ({run.get('main')}) is not a cached "
                         f"build of an ancestor of the merge base {change.base[:SHOWN]}: run it "
                         f"with --main {change.base}")
    incomplete = [f"{name} ({', '.join(fam.get('not_judged', []) + fam.get('main_missing', []))})"
                  for name, fam in families.items()
                  if fam.get("not_judged") or fam.get("main_missing") or not fam.get("clips")]
    if incomplete:
        raise SystemExit(f"refused: {path} is incomplete (unjudged clips or missing main "
                         f"points): {'; '.join(incomplete)}: let curvecheck finish its "
                         "follow-ups, then record it")
    paired = {name: {clip: row.get("paired") for clip, row in fam["clips"].items()}
              for name, fam in families.items()}
    return codec, {"json": str(path.resolve()),
                   "json_sha256": hashlib.sha256(path.read_bytes()).hexdigest(),
                   "candidate": run.get("candidate"), "main": run.get("main"),
                   "main_commit": main, "baseline": run.get("baseline"), "paired": paired}


def record(target: str, paths: list[Path]) -> Path:
    change = review_record.identity(target)
    if not change.identity:
        raise SystemExit(f"refused: the branch has no commit over {target}")
    out = record_path(change.identity)
    found = json.loads(out.read_text()) if out.exists() else {}
    codecs = found.get("codecs", {}) if found.get("identity") == change.identity else {}
    for path in paths:
        codec, evidence = read_run(path, change)
        codecs[codec] = evidence
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps({
        "identity": change.identity, "target": target, "base": change.base,
        "head": change.head, "commit_identities": change.commit_identities, "codecs": codecs,
        "date": datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="seconds")},
        indent=1) + "\n")
    return out


def tail_failures(codec: str, paired: dict[str, dict[str, float | None]]) -> list[str]:
    """The tail rule's breaches for one codec, each naming the clip and its numbers."""
    by_clip: dict[str, list[tuple[str, float]]] = {}
    for family, clips in paired.items():
        for clip, delta in clips.items():
            if delta is not None:
                by_clip.setdefault(clip, []).append((family, delta))
    failures = []
    for clip, rows in sorted(by_clip.items()):
        shown = ", ".join(f"{f} {d:+.2f} %" for f, d in sorted(rows, key=lambda r: -r[1]))
        if any(d > TAIL_ONE_PCT for _, d in rows):
            failures.append(f"{codec} {clip}: worse than +{TAIL_ONE_PCT:g} % at a family "
                            f"({shown})")
        elif sum(d > TAIL_MULTI_PCT for _, d in rows) >= TAIL_MULTI_FAMILIES:
            failures.append(f"{codec} {clip}: worse than +{TAIL_MULTI_PCT:g} % at "
                            f"{TAIL_MULTI_FAMILIES}+ families ({shown})")
    deltas = [d for rows in by_clip.values() for _, d in rows]
    if not deltas:
        failures.append(f"{codec}: no paired clip at all: the run decided nothing")
    elif (mean := sum(deltas) / len(deltas)) > MEAN_LIMIT_PCT:
        failures.append(f"{codec}: mean paired delta {mean:+.2f} % over {len(deltas)} clip "
                        f"points, above +{MEAN_LIMIT_PCT:g} %")
    return failures


def refusal(found: dict | None, change: review_record.Change, target: str,
            needed: list[str]) -> list[str]:
    """Why the record `found` does not let `change` land, one line each (empty: it passes)."""
    if found is None:
        return [f"no benchmark evidence is recorded for this exact change (needs "
                f"{', '.join(needed)})"]
    if found.get("identity") != change.identity or found.get("target") != target:
        return ["its evidence record names another change or target"]
    if not review_record.is_ancestor(found.get("base", ""), change.base):
        return [f"its measured base {found.get('base', '')[:SHOWN]} is not an ancestor of the "
                f"landing base {change.base[:SHOWN]}"]
    if found.get("commit_identities") != change.commit_identities:
        return ["its measured commit list differs from the candidate's"]
    codecs = found.get("codecs", {})
    missing = [c for c in needed if c not in codecs]
    why = [f"no benchmark evidence for {', '.join(missing)}"] if missing else []
    for codec in needed:
        if codec in codecs:
            why += tail_failures(codec, codecs[codec].get("paired", {}))
    return why


def evaluate(target: str, head: str, generated: str | None,
             copies: list[str]) -> tuple[review_record.Change, list[str], list[str]]:
    """(the change, the codecs it needs, why it may not land: empty when it may)."""
    change = review_record.identity(target, head, generated, copies)
    needed = needed_codecs(change) if change.identity else []
    if not needed:
        return change, needed, []
    path = record_path(change.identity)
    return change, needed, refusal(json.loads(path.read_text()) if path.exists() else None,
                                   change, target, needed)


def how_to(target: str, change: review_record.Change, needed: list[str]) -> str:
    runs = "\n".join(f"  python3 -m nceval.curvecheck run --commit {change.head} --main "
                     f"{change.base} --codec {c} --baseline 2026-12-02 --all --json "
                     f"{evidence_dir()}/runs/{change.head[:SHOWN]}-{c}.json" for c in needed)
    jsons = " ".join(f"--json {evidence_dir()}/runs/{change.head[:SHOWN]}-{c}.json"
                     for c in needed)
    return (f"Owner rule (2026-12-05): a stream-changing change lands only with a paired curve "
            f"check on the benchmark history clips for every codec it can alter "
            f"({', '.join(needed)}), recorded for its exact content (any later edit, message "
            f"included, needs a new run). Measure (from eval/, free, ~5 min a codec):\n{runs}\n"
            f"then record:\n  python3 tools/dev/land_benchmark_evidence.py record {jsons}\n"
            f"Tail rule: no clip above +{TAIL_ONE_PCT:g} % at any family, none above "
            f"+{TAIL_MULTI_PCT:g} % at {TAIL_MULTI_FAMILIES}+ families, codec mean at most "
            f"+{MEAN_LIMIT_PCT:g} %. A streams-identical change says `{EXACT_PREFIX} <how>`.\n"
            f"Owner only, at a terminal: land.sh --owner-override 'REASON' (logged; "
            f"`{OUTLIER_PREFIX} <clip> <codec> <reason>` lines only with it).")


def check(target: str, head: str = "HEAD", generated: str | None = None,
          copies: list[str] | None = None) -> str | None:
    change, needed, why = evaluate(target, head, generated, copies or [])
    if change.identity and outlier_lines(change):
        why = [f"the messages carry `{OUTLIER_PREFIX}` lines, which only the owner's override "
               "may (land.sh --owner-override 'REASON')"] + why
    if not why:
        return None
    return (f"REFUSED (benchmark evidence, identity {change.identity[:16]}, head "
            f"{change.head[:SHOWN]}):\n" + "\n".join(f"  {w}" for w in why) + "\n"
            + how_to(target, change, needed))


def override(target: str, reason: str, head: str = "HEAD", generated: str | None = None,
             copies: list[str] | None = None) -> str:
    """Log the owner's bypass (land.sh calls it only after review_record.py's override was
    confirmed at a terminal in the same run): the reason, what check said, the outliers."""
    if not reason.strip():
        raise SystemExit("refused: an override needs a reason")
    change, needed, why = evaluate(target, head, generated, copies or [])
    line = json.dumps({
        "date": datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="seconds"),
        "user": getpass.getuser(), "head": change.head, "identity": change.identity,
        "reason": reason, "codecs": needed, "refusal": why,
        "accepted_outliers": outlier_lines(change) if change.identity else []})
    log = evidence_dir() / OVERRIDE_LOG
    log.parent.mkdir(parents=True, exist_ok=True)
    with open(log, "a") as f:
        f.write(line + "\n")
    return f"OWNER OVERRIDE of the benchmark evidence rule, logged in {log}: {line}"


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = ap.add_subparsers(dest="step", required=True)
    for name in ("codecs", "record", "check", "override"):
        p = sub.add_parser(name)
        p.add_argument("--target", default=os.environ.get("NC_LAND_TARGET", "main"))
        if name == "record":
            p.add_argument("--json", type=Path, action="append", required=True,
                           help="a curvecheck run's --json output (repeatable, one per codec)")
        else:
            p.add_argument("--head", default="HEAD", help="the exact commit judged")
            p.add_argument("--generated", help="the commit land.sh made on top (the head)")
            p.add_argument("--generated-copy", action="append", default=[],
                           metavar="OUTPUT=SOURCE")
        if name == "override":
            p.add_argument("--reason", required=True)
    a = ap.parse_args()
    if a.step == "record":
        print(record(a.target, a.json))
        return 0
    common = (a.target, a.head, a.generated, a.generated_copy)
    if a.step == "codecs":
        print(" ".join(evaluate(*common)[1]))
    elif a.step == "check":
        why = check(*common)
        if why:
            print(f"land: {why}", file=sys.stderr)
            return 1
    else:
        print(override(a.target, a.reason, a.head, a.generated, a.generated_copy))
    return 0


if __name__ == "__main__":
    sys.exit(main())

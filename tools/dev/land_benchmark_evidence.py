#!/usr/bin/env python3
"""Benchmark evidence: land.sh lands a stream-changing change only with a complete, paired
curve check on the benchmark history clips that passes the tail rule, recorded for its exact
identity, or with an identity proof for an `Exact:` change.

    python3 tools/dev/land_benchmark_evidence.py record --json OUT [--json OUT2 ...]
    python3 tools/dev/land_benchmark_evidence.py record-exact
    python3 tools/dev/land_benchmark_evidence.py check [--head SHA] [--generated SHA
                                                        --generated-copy OUTPUT=SOURCE...]
    python3 tools/dev/land_benchmark_evidence.py override --reason TEXT [--head SHA] ...
    python3 tools/dev/land_benchmark_evidence.py codecs [--head SHA] ...
    python3 tools/dev/land_benchmark_evidence.py selftest --json OUT

(each takes --target, default $NC_LAND_TARGET or main)

Why (owner, 2026-12-05): twice in two weeks a change looked good on the dev pool's AVERAGE
and was badly worse on the benchmark history clips (+14..+18 % on drone clips inside a pool
mean of -1.15 %). Promises to "check the benchmark clips" did not hold; this gate does.

**Which codecs** (`codecs`): from the paths the change's commits touch. A codec crate
(crates/nc-<codec>/) or its preset directory needs that codec; every other crate the CLI
links (nc-encoder, nc-analysis, nc-dsp, nc-common, nc-cli, nc-rtp, nanocodec, and any crate
not known here), a preset file outside a codec directory, a root build input (Cargo.toml,
Cargo.lock, rust-toolchain.toml, .cargo/, presets/: chart_refresh.BUILD_INPUTS) and the
a change to the benchmark's encoder command (docs/benchmark-fairness.toml: the argv itself, not
its comments) is refused outright (curvecheck codes both arms with the stored commands, so it
cannot measure one; the owner's override only). A change to the evidence's own tools
(EVIDENCE_TOOLS) is refused together with a change needing evidence. Exempt:
tests, benches, examples, fuzz targets and Markdown inside crates; crates the benchmark's
binary does not link (NO_STREAM_CRATES); everything else (tooling, docs, eval configs: none
is read by the published encoder command).

**Exact changes:** a commit with an `Exact:` line still needs proof for its codecs: either
the curve check below, or `record-exact`, which runs tools/dev/preset_identity.py on the
merge base and HEAD for those codecs (every shipped preset, CBR and fixed QP) and records the
change only when every stream is identical. (Its configurations are the shipped presets and
its rates; an option outside them is not proven.)

**The evidence** per codec is the command `check` prints (from eval/; each side the build
cache's exact build of its commit, `binary_for.sh --exact`): `python3 -m nceval.curvecheck run
--commit <HEAD build> --main <BASE build> --codec C --baseline APPROVED_BASELINE --all --json
OUT`. **record** accepts it only when: its selection is the
complete one (every clip, every preset, both key schedules) and its families, clips and
windows are exactly the plan `curvecheck.py expected` rebuilds from the approved baseline;
its candidate and main commits are exactly this HEAD and merge base and each binary's SHA-256
is the build cache's build of that commit (builds/<sha8>/, its COMMIT marker); every
clip-family observation has its candidate-minus-main figures per coded rung (`paired_points`).
It stores them under `<data root>/run/benchmark-evidence/<identity>.json` (locked, atomic),
keyed by review_record.py's change identity: any edit to any commit, message included,
invalidates it.

**check** passes when every codec the change needs has evidence (or, for Exact-only codecs,
an identity proof) for this exact identity and target, measured on the landing base itself or
on a base from which main moved only in paths that cannot change streams and in none of
what the evidence is planned or judged with (EVIDENCE_TOOLS, the fairness record); and the TAIL RULE
holds per codec on what is PROVEN (tail_failures: every coded rung, each pair an interval
judged by its upper bound; unresolved or malformed refuses): no rung's paired J above
TAIL_ONE_PCT, no clip above TAIL_MULTI_PCT in TAIL_MULTI_FAMILIES or more families (preset and
key schedule), no single metric above TAIL_METRIC_POINT_PCT at one rung, and the mean over
clip-family observations at most MEAN_LIMIT_PCT. A refusal names each clip with its numbers.

**selftest --json OUT**: a real result's coded rungs paired with themselves through
curvecheck's `paired_points` as identical streams (same build): every pair is exactly 0, the
result must cover the plan, and the guard must pass. `curvecheck run --commit M --main M` is the
end-to-end version (coded twice).

**The owner's override** is land.sh's `--owner-override 'REASON'`, confirmed at a terminal by
review_record.py's override in the same land.sh run; `override` here logs the reason, what
`check` would have said and every `Accepted-outlier: <clip> <codec> <reason>` line to
benchmark-evidence/overrides.log. Those lines are refused without the override.
"""

from __future__ import annotations

import argparse
import datetime
import fcntl
import getpass
import hashlib
import json
import math
import os
import re
import subprocess
import sys
import tomllib
from pathlib import Path

import review_record  # this directory (the script's own, first on sys.path)
from land_priced import EXACT_PREFIX

#: The metrics curvecheck pairs (nceval.bdj.METRICS; J is their mean).
METRICS = ("psnr_yuv", "vmaf_v1", "ms_ssim")

#: A clip worse than this (paired J, percentage points vs main at the same rung) at its worst
#: coded rung in any one family refuses.
TAIL_ONE_PCT = 10.0
#: A clip worse than this in TAIL_MULTI_FAMILIES or more families refuses.
TAIL_MULTI_PCT = 5.0
TAIL_MULTI_FAMILIES = 2
#: One metric (PSNR-YUV, VMAF v1 or MS-SSIM) at one rate point worse than this refuses. Same
#: builds code identical streams, so main-vs-main is exactly 0 (selftest); this bounds a
#: single-metric collapse the J mean hides. 2026-12-05 chunk1 H.264 (a real regression): its
#: worst single-metric points were +23 to +24 %, its worst J points +21 %.
TAIL_METRIC_POINT_PCT = 15.0
#: A codec's mean paired J over all its paired rate points above this refuses.
MEAN_LIMIT_PCT = 0.5
#: The history day the evidence is measured against (the curve check's --baseline).
APPROVED_BASELINE = "2026-12-02"

CODECS = ("h264", "hevc", "av1", "vp9", "av2", "vvc")
#: Crates the benchmark's CLI binary does not link (crates/nc-cli/Cargo.toml).
NO_STREAM_CRATES = ("nc-checkasm", "nc-capi", "nc-web")
#: Root build inputs (tools/dev/chart_refresh.py BUILD_INPUTS, crates aside) and the
#: benchmark's own command record: they change every codec's binary or command.
ALL_CODEC_PATHS = re.compile(
    r"^(Cargo\.toml|Cargo\.lock|rust-toolchain\.toml|\.cargo/|presets/)")
#: The benchmark record: our encoder's command (its `nanocodec` entry's cbr and qp argv and
#: the phase values that fill them). curvecheck codes both arms with the stored baseline's
#: commands, so a change to that command cannot be measured by it (command_refusal).
FAIRNESS_RECORD = "docs/benchmark-fairness.toml"
OURS_TOOL = "nanocodec"
#: What the evidence itself is read with: a change to one of them, together with a change
#: that needs evidence, would judge itself with its own planner or identity check
#: (planner_refusal): land them apart.
EVIDENCE_TOOLS = ("tools/bench/curvecheck.py", "tools/bench/report.py",
                  "eval/clipset/fast-subset.json", "eval/nceval/bdj.py", "eval/nceval/pchip.py",
                  "tools/dev/preset_identity.py", "tools/dev/preset_identity_cache.py")
PRESETS = "crates/nc-encoder/presets/"
CRATE_PATH = re.compile(r"^crates/([^/]+)/")
#: Paths inside a crate that cannot change a stream.
NON_STREAM = re.compile(r"^crates/[^/]+/(tests|benches|examples|fuzz)/|\.md$")
#: The family name curvecheck writes: nanocodec-<codec>@<preset>[~k600].
FAMILY_CODEC = re.compile(r"^nanocodec-([a-z0-9]+)@")
#: The complete selection a landing run uses (curvecheck's `selection`).
COMPLETE_SELECTION = {"preset": None, "all": True, "single_key": True}
OUTLIER_PREFIX = "Accepted-outlier:"
OVERRIDE_LOG = "overrides.log"
SHOWN = review_record.SHOWN_DIGITS
SHORT = 8  # build cache directory names (tools/dev/build_cache.py SHORT)


def evidence_dir() -> Path:
    return review_record.data_root() / "run" / "benchmark-evidence"


def builds_root() -> Path:
    return review_record.data_root() / "charts" / "builds"


def tool(env: str, relative: str) -> Path:
    """A repository tool, from the worktree this runs in (`env` overrides it for tests)."""
    if os.environ.get(env):
        return Path(os.environ[env])
    return Path(review_record.text("rev-parse", "--show-toplevel")) / relative


def record_path(identity: str) -> Path:
    return evidence_dir() / f"{identity}.json"


def message(commit: str) -> str:
    return review_record.text("log", "-1", "--format=%B", commit)


def is_exact(text: str) -> bool:
    return any(line.strip().startswith(EXACT_PREFIX) and line.strip()[len(EXACT_PREFIX):].strip()
               for line in text.splitlines())


def path_codecs(path: str) -> set[str]:
    """The codecs whose streams a change to `path` can alter."""
    if ALL_CODEC_PATHS.match(path):
        return set(CODECS)
    if NON_STREAM.search(path):
        return set()
    if path.startswith(PRESETS):
        codec = path[len(PRESETS):].split("/", 1)[0]
        return {codec} if codec in CODECS else set(CODECS)
    crate = CRATE_PATH.match(path)
    if not crate or crate[1] in NO_STREAM_CRATES:
        return set()
    codec = crate[1].removeprefix("nc-")
    return {codec} if codec in CODECS else set(CODECS)


def changed_codecs(old: str, new: str) -> set[str]:
    return {c for path in review_record.text("diff", "--name-only", "--no-renames", old,
                                             new).splitlines() for c in path_codecs(path)}


def needed_codecs(change: review_record.Change) -> tuple[list[str], list[str]]:
    """(codecs needing the curve check, codecs touched only by Exact commits: curve check
    or identity proof), each in CODECS order."""
    measured: set[str] = set()
    exact: set[str] = set()
    for commit in change.commits:
        codecs = changed_codecs(f"{commit}^1", commit)
        (exact if is_exact(message(commit)) else measured).update(codecs)
    return [c for c in CODECS if c in measured], [c for c in CODECS if c in exact - measured]


def outlier_lines(change: review_record.Change) -> list[str]:
    return [line.strip() for commit in change.commits for line in message(commit).splitlines()
            if line.strip().startswith(OUTLIER_PREFIX)]


def sha256(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def cached_build_sha(commit: str) -> str | None:
    """The SHA-256 of the build cache's binary of `commit` (its COMMIT marker naming it)."""
    directory = builds_root() / commit[:SHORT]
    marker, binary = directory / "COMMIT", directory / "nanocodec"
    if not marker.is_file() or not binary.is_file() or \
            not commit.startswith(marker.read_text().strip()):
        return None
    return sha256(binary)


def expected_keys(codec: str) -> dict[str, dict[str, list[int]]]:
    found = subprocess.run([sys.executable, str(tool("NC_CURVECHECK_TOOL",
                                                     "tools/bench/curvecheck.py")),
                            "expected", "--codec", codec, "--baseline", APPROVED_BASELINE],
                           capture_output=True, text=True)
    if found.returncode:
        raise SystemExit(f"refused: the history plan of {codec} could not be rebuilt "
                         f"(curvecheck.py expected): {found.stderr.strip()[-400:]}")
    return json.loads(found.stdout)


def coverage(run: dict, expected: dict[str, dict[str, list[int]]]) -> list[str]:
    """Why the run's families, clips and windows are not exactly the expected plan."""
    families = run.get("families") or {}
    why = []
    if set(families) != set(expected):
        missing = sorted(set(expected) - set(families))
        extra = sorted(set(families) - set(expected))
        why.append(f"families differ from the history plan: missing {missing}, extra {extra}")
    for family in sorted(set(families) & set(expected)):
        clips = families[family].get("clips") or {}
        if set(clips) != set(expected[family]):
            why.append(f"{family}: clips differ from the plan: missing "
                       f"{sorted(set(expected[family]) - set(clips))}, extra "
                       f"{sorted(set(clips) - set(expected[family]))}")
            continue
        for clip, windows in expected[family].items():
            for point in clips[clip].get("points") or [{}]:
                if sorted(int(w) for w in point.get("windows", {})) != sorted(windows):
                    why.append(f"{family} {clip}: windows {sorted(point.get('windows', {}))} "
                               f"at rung {point.get('rung')}, the plan's {windows}")
    return why


def pairing_problems(run: dict) -> list[str]:
    """Rows whose paired figures are not exactly one per coded rung, or malformed (an
    inverted interval, a figure outside its bounds, a missing metric)."""
    why = []
    for family, fam in (run.get("families") or {}).items():
        for clip, row in (fam.get("clips") or {}).items():
            rungs = [p.get("rung") for p in row.get("points") or []]
            pairs = [q.get("rung") for q in row.get("paired_points") or []]
            if sorted(rungs) != sorted(pairs) or len(set(pairs)) != len(pairs):
                why.append(f"{family} {clip}: paired rungs {pairs}, coded rungs {rungs}")
            for q in row.get("paired_points") or []:
                metrics = q.get("metrics") or {}
                if bounds(q) is None or any(bounds(metrics.get(m)) is None for m in METRICS):
                    why.append(f"{family} {clip} rung {q.get('rung')}: malformed paired figure")
    return why


def run_codec(run: dict, where: str) -> str:
    matches = [FAMILY_CODEC.match(f) for f in run.get("families") or {}]
    codecs = {m[1] for m in matches if m}
    if len(codecs) != 1 or not all(matches) or not codecs <= set(CODECS):
        raise SystemExit(f"refused: {where} must hold one codec's families "
                         f"(nanocodec-<codec>@<preset>), found {sorted(codecs) or 'none'}")
    return codecs.pop()


def paired_table(run: dict) -> dict[str, dict[str, list[dict]]]:
    return {family: {clip: list(row.get("paired_points") or [])
                     for clip, row in fam.get("clips", {}).items()}
            for family, fam in (run.get("families") or {}).items()}


def read_run(path: Path, change: review_record.Change) -> tuple[str, dict]:
    """(codec, the stored evidence) of one curvecheck JSON, or SystemExit saying why not."""
    run = json.loads(path.read_text())
    codec = run_codec(run, str(path))
    redo = f"run the command land.sh printed (curvecheck run --commit {change.head} --main " \
           f"{change.base} --codec {codec} --baseline {APPROVED_BASELINE} --all)"
    selection = run.get("selection") or {}
    if any(selection.get(k) != v for k, v in COMPLETE_SELECTION.items()) or \
            selection.get("codec") != [codec] or run.get("baseline") != APPROVED_BASELINE:
        raise SystemExit(f"refused: {path} is not the complete run (selection {selection}, "
                         f"baseline {run.get('baseline')}): {redo}")
    for side, commit in (("candidate", change.head), ("main", change.base)):
        if run.get(f"{side}_commit") != commit:
            raise SystemExit(f"refused: {path}'s {side} commit is {run.get(f'{side}_commit')}, "
                             f"not {commit}: {redo}")
        built = cached_build_sha(commit)
        if built is None or built != run.get(f"{side}_sha256"):
            raise SystemExit(f"refused: {path}'s {side} binary ({run.get(f'{side}_binary')}) is "
                             f"not the build cache's build of {commit[:SHOWN]} "
                             f"({builds_root()}/{commit[:SHORT]}): {redo}")
    why = coverage(run, expected_keys(codec)) + pairing_problems(run)
    if why:
        raise SystemExit(f"refused: {path} does not cover the history plan or pairs it wrongly:\n  "
                         + "\n  ".join(why[:20]) + f"\n{redo}")
    return codec, {"json": str(path.resolve()), "json_sha256": sha256(path),
                   "candidate_sha256": run.get("candidate_sha256"),
                   "main_sha256": run.get("main_sha256"), "baseline": run.get("baseline"),
                   "paired": paired_table(run)}


def update_record(change: review_record.Change, target: str, update) -> Path:
    """Apply `update(record)` to the change's record under a lock, written atomically (codec
    runs recorded in parallel never overwrite each other)."""
    out = record_path(change.identity)
    out.parent.mkdir(parents=True, exist_ok=True)
    with open(out.parent / ".lock", "w") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        found = json.loads(out.read_text()) if out.exists() else {}
        if found.get("identity") != change.identity or found.get("base") != change.base:
            found = {}
        found.update({"identity": change.identity, "target": target, "base": change.base,
                      "head": change.head, "commit_identities": change.commit_identities})
        found.setdefault("codecs", {})
        found.setdefault("exact", {})
        update(found)
        found["date"] = datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="seconds")
        temp = out.with_suffix(f".tmp{os.getpid()}")
        temp.write_text(json.dumps(found, indent=1) + "\n")
        temp.replace(out)
    return out


def current_change(target: str) -> review_record.Change:
    change = review_record.identity(target)
    if not change.identity:
        raise SystemExit(f"refused: the branch has no commit over {target}")
    return change


def record(target: str, paths: list[Path]) -> Path:
    change = current_change(target)
    runs = dict(read_run(path, change) for path in paths)
    return update_record(change, target, lambda r: r["codecs"].update(runs))


def record_exact(target: str) -> Path:
    """Run preset_identity.py on the merge base and HEAD for the codecs the change can alter;
    record the change as exact only when every stream is identical."""
    change = current_change(target)
    measured, exact = needed_codecs(change)
    codecs = measured + exact
    if not codecs:
        raise SystemExit("refused: this change alters no codec's streams: nothing to prove")
    done = subprocess.run([sys.executable, str(tool("NC_PRESET_IDENTITY_TOOL",
                                                    "tools/dev/preset_identity.py")),
                           change.base, change.head, "--codecs", ",".join(codecs)],
                          capture_output=True, text=True)
    sys.stdout.write(done.stdout[-4000:])
    if done.returncode:
        raise SystemExit(f"refused: preset_identity.py found differing streams (exit "
                         f"{done.returncode}): this change is not exact; measure it")
    proof = {"codecs": codecs, "output_sha256": hashlib.sha256(done.stdout.encode()).hexdigest()}
    return update_record(change, target, lambda r: r.update(exact=proof))


def finite(value) -> bool:
    return isinstance(value, (int, float)) and not isinstance(value, bool) and math.isfinite(value)


def bounds(figure) -> tuple[float | None, float | None] | None:
    """(proven low, proven high) of one paired figure {"j", "low", "high"} (None: unbounded
    that way); None when the figure is malformed (a missing key, a non-finite number)."""
    if not isinstance(figure, dict) or any(k not in figure for k in ("j", "low", "high")):
        return None
    if any(figure[k] is not None and not finite(figure[k]) for k in ("j", "low", "high")):
        return None
    low, high, j = figure["low"], figure["high"], figure["j"]
    if low is not None and high is not None and low > high:
        return None  # an inverted interval
    if j is not None:
        if (low is not None and j < low) or (high is not None and j > high):
            return None  # a figure outside its own bounds
        return j, j
    return low, high


def judged(what: str, low: float | None, high: float | None, limit: float) -> str | None:
    """Why `what` (an interval) is not proven at most `limit`, or None."""
    if high is not None and high <= limit:
        return None
    if low is not None and low == high:
        return (f"{what} {low:+.2f} % (interpolated between main's own points), above "
                f"+{limit:g} %")
    if low is not None and low > limit:
        return f"{what} proven worse than +{limit:g} % (at least {low:+.2f} %)"
    shown = f"[{'-inf' if low is None else f'{low:+.2f}'}, " \
            f"{'+inf' if high is None else f'{high:+.2f}'}] %"
    return f"{what} not proven within +{limit:g} % ({shown}): unresolved"


def tail_failures(codec: str, paired: dict[str, dict[str, list[dict]]]) -> list[str]:
    """The tail rule's breaches for one codec, each naming the clip and its numbers. Every
    coded rung counts (a follow-up adds evidence, never replaces the drawn rung's); a paired
    figure is the interval curvecheck proved, so a rule passes only on what is proven: a
    figure is judged by its upper bound, a proven breach is named as such, and a figure
    without the bound a rule needs is unresolved, which refuses (fail closed). The mean is
    over clip-family observations (each the mean of its rungs' upper bounds), so a clip with
    a follow-up rung weighs as one with a single rung."""
    failures, worst_by_clip, observations = [], {}, []
    for family, clips in sorted(paired.items()):
        for clip, rows in sorted(clips.items()):
            where = f"{codec} {clip} {family}"
            if not rows:
                failures.append(f"{where}: no paired figure: unevidenced")
                continue
            highs, worst = [], None
            for row in rows:
                rung = row.get("rung") if isinstance(row, dict) else None
                j = bounds(row)
                metrics = row.get("metrics") if isinstance(row, dict) else None
                per_metric = {m: bounds((metrics or {}).get(m)) for m in METRICS}
                if j is None or not isinstance(rung, int) or None in per_metric.values():
                    failures.append(f"{where} rung {rung}: malformed paired figure: unevidenced")
                    highs.append(None)
                    continue
                for why in (judged(f"{where} rung {rung} J", *j, TAIL_ONE_PCT),
                            *(judged(f"{where} rung {rung} {m}", *b, TAIL_METRIC_POINT_PCT)
                              for m, b in per_metric.items())):
                    if why:
                        failures.append(why)
                highs.append(j[1])
                if j[1] is not None:
                    worst = j[1] if worst is None else max(worst, j[1])
            if None not in highs:
                observations.append(sum(highs) / len(highs))
            if worst is not None:
                worst_by_clip.setdefault(clip, []).append((family, worst))
    for clip, rows in sorted(worst_by_clip.items()):
        over = [(f, d) for f, d in rows if d > TAIL_MULTI_PCT]
        if len(over) >= TAIL_MULTI_FAMILIES:
            shown = ", ".join(f"{f} {d:+.2f} %" for f, d in sorted(over, key=lambda r: -r[1]))
            failures.append(f"{codec} {clip}: not proven within +{TAIL_MULTI_PCT:g} % in "
                            f"{len(over)} families (upper bounds: {shown})")
    if not observations:
        failures.append(f"{codec}: no resolved paired observation at all")
    elif len(observations) == sum(len(c) for c in paired.values()) and \
            (mean := sum(observations) / len(observations)) > MEAN_LIMIT_PCT:
        failures.append(f"{codec}: mean paired J (upper bound) {mean:+.2f} % over "
                        f"{len(observations)} clip-family observations, above "
                        f"+{MEAN_LIMIT_PCT:g} %")
    return failures


def command_refusal(change: review_record.Change) -> str | None:
    """Why the change's edit to the benchmark record's encoder command cannot be evidenced,
    or None (no edit, or comments and other encoders only)."""
    if not review_record.text("diff", "--name-only", change.base, change.head, "--",
                              FAIRNESS_RECORD):
        return None

    def command(rev: str) -> object:
        try:
            record = tomllib.loads(review_record.text("show", f"{rev}:{FAIRNESS_RECORD}"))
        except (subprocess.CalledProcessError, tomllib.TOMLDecodeError):
            return None
        ours = [e for e in record.get("encoder", []) if str(e.get("tool", "")).split()[:1]
                == [OURS_TOOL]]
        return [{k: e.get(k) for k in ("cbr", "qp")} for e in ours], record.get("phase")
    if command(change.base) == command(change.head):
        return None
    return (f"it changes our encoder's benchmark command ({FAIRNESS_RECORD}): curvecheck codes "
            "both arms with the stored commands, so no curve check can measure it; land it "
            "with the owner's override")


def planner_refusal(change: review_record.Change) -> str | None:
    touched = review_record.text("diff", "--name-only", change.base, change.head, "--",
                                 *EVIDENCE_TOOLS)
    if not touched:
        return None
    return (f"it changes the evidence's own tools ({', '.join(touched.split())}) together with "
            "stream-capable code, so its evidence would be judged by its own planner or "
            "identity check: land the tool change on its own first")


def base_refusal(found: dict, change: review_record.Change) -> str | None:
    """Why the record's measured base does not stand for the landing base: it must be it, or
    an ancestor from which main changed no path that can alter any codec's streams."""
    measured = found.get("base", "")
    if measured == change.base:
        return None
    if not review_record.is_ancestor(measured, change.base):
        return f"its measured base {measured[:SHOWN]} is not an ancestor of the landing base"
    judging = review_record.text("diff", "--name-only", measured, change.base, "--",
                                 *EVIDENCE_TOOLS, FAIRNESS_RECORD)
    if judging:
        return (f"main changed what the evidence is planned or judged with since it was "
                f"measured ({', '.join(judging.split())}): measure again on the landing base")
    moved = changed_codecs(measured, change.base)
    if moved:
        return (f"main moved since it was measured ({measured[:SHOWN]}..{change.base[:SHOWN]}) "
                f"in paths that alter {', '.join(c for c in CODECS if c in moved)}: "
                "measure again on the landing base")
    return None


def refusal(found: dict | None, change: review_record.Change, target: str,
            measured: list[str], exact: list[str]) -> list[str]:
    """Why the record `found` does not let `change` land, one line each (empty: it passes)."""
    needed = measured + exact
    if found is None:
        return [f"no benchmark evidence is recorded for this exact change (needs "
                f"{', '.join(needed)})"]
    if found.get("identity") != change.identity or found.get("target") != target:
        return ["its evidence record names another change or target"]
    if found.get("commit_identities") != change.commit_identities:
        return ["its measured commit list differs from the candidate's"]
    moved = base_refusal(found, change)
    if moved:
        return [moved]
    codecs, proven = found.get("codecs", {}), set(found.get("exact", {}).get("codecs", []))
    missing = [c for c in measured if c not in codecs] + \
        [c for c in exact if c not in codecs and c not in proven]
    why = [f"no benchmark evidence for {', '.join(missing)}"] if missing else []
    for codec in needed:
        if codec in codecs:
            why += tail_failures(codec, codecs[codec].get("paired", {}))
    return why


def evaluate(target: str, head: str, generated: str | None, copies: list[str]
             ) -> tuple[review_record.Change, list[str], list[str], list[str]]:
    """(the change, codecs to measure, Exact-only codecs, why it may not land: empty when it
    may)."""
    change = review_record.identity(target, head, generated, copies)
    if not change.identity:
        return change, [], [], []
    measured, exact = needed_codecs(change)
    why = [w for w in (command_refusal(change),) if w]
    if not measured + exact:
        return change, measured, exact, why
    why += [w for w in (planner_refusal(change),) if w]
    path = record_path(change.identity)
    return change, measured, exact, why + refusal(
        json.loads(path.read_text()) if path.exists() else None, change, target, measured, exact)


def run_json(change: review_record.Change, codec: str) -> Path:
    return evidence_dir() / "runs" / f"{change.head[:SHOWN]}-{codec}.json"


def measure_command(change: review_record.Change, codec: str) -> str:
    """The curve check that makes `codec`'s evidence: what `check` prints (run from eval/)."""
    # each commit's OWN build (--exact): a canonical donor build would not be the build of
    # that commit the record requires (cached_build_sha)
    def build(commit: str) -> str:
        return f'"$(../tools/dev/binary_for.sh --exact {commit})/nanocodec"'
    return (f"python3 -m nceval.curvecheck run --commit {build(change.head)} --main "
            f"{build(change.base)} --codec {codec} --baseline {APPROVED_BASELINE} --all "
            f"--json {run_json(change, codec)}")


def how_to(change: review_record.Change, measured: list[str], exact: list[str]) -> str:
    needed = measured + exact
    runs = "\n".join(f"  (cd eval && {measure_command(change, c)})" for c in needed)
    jsons = " ".join(f"--json {run_json(change, c)}" for c in needed)
    exact_note = (f"\nThe Exact-only codecs ({', '.join(exact)}) may instead be proven "
                  "identical: python3 tools/dev/land_benchmark_evidence.py record-exact"
                  if exact else "")
    return (f"Owner rule (2026-12-05): a stream-changing change lands only with a complete, "
            f"paired curve check on the benchmark history clips for every codec it can alter "
            f"({', '.join(needed)}), recorded for its exact content (any later edit, message "
            f"included, needs a new run). Measure (free, ~5 min a codec, on the build box):\n"
            f"{runs}\nthen record:\n  python3 tools/dev/land_benchmark_evidence.py record "
            f"{jsons}{exact_note}\n"
            f"Tail rule: every clip paired; none above +{TAIL_ONE_PCT:g} % in any family, none "
            f"above +{TAIL_MULTI_PCT:g} % in {TAIL_MULTI_FAMILIES}+ families, no metric point "
            f"above +{TAIL_METRIC_POINT_PCT:g} %, codec mean at most +{MEAN_LIMIT_PCT:g} %.\n"
            f"Owner only, at a terminal: land.sh --owner-override 'REASON' (logged; "
            f"`{OUTLIER_PREFIX} <clip> <codec> <reason>` lines only with it).")


def check(target: str, head: str = "HEAD", generated: str | None = None,
          copies: list[str] | None = None) -> str | None:
    change, measured, exact, why = evaluate(target, head, generated, copies or [])
    if change.identity and outlier_lines(change):
        why = [f"the messages carry `{OUTLIER_PREFIX}` lines, which only the owner's override "
               "may (land.sh --owner-override 'REASON')"] + why
    if not why:
        return None
    return (f"REFUSED (benchmark evidence, identity {change.identity[:16]}, head "
            f"{change.head[:SHOWN]}):\n" + "\n".join(f"  {w}" for w in why) + "\n"
            + how_to(change, measured, exact))


def selftest(path: Path) -> list[str]:
    """A result's own coded rungs paired with themselves through curvecheck's `paired_points`
    as the same build's identical streams (its identity path): every pair must be exactly 0,
    the result must cover the plan and the guard must pass. (The figures of a real pair need
    both builds' coded points: `curvecheck run --commit M --main M` codes them.)"""
    sys.path.insert(0, str(tool("NC_CURVECHECK_TOOL", "tools/bench/curvecheck.py").parent))
    import curvecheck
    run = json.loads(path.read_text())
    codec = run_codec(run, str(path))
    why = coverage(run, expected_keys(codec))
    same: dict[str, dict[str, list[dict]]] = {}
    for family, fam in (run.get("families") or {}).items():
        for clip, row in fam.get("clips", {}).items():
            rungs = [p["rung"] for p in row.get("points") or []]
            same.setdefault(family, {})[clip] = curvecheck.paired_points(
                {}, {}, (family, None, clip), [], rungs, set(rungs))
    return why + tail_failures(codec, same)


def override(target: str, reason: str, head: str = "HEAD", generated: str | None = None,
             copies: list[str] | None = None) -> str:
    """Log the owner's bypass (land.sh calls it only after review_record.py's override was
    confirmed at a terminal in the same run): the reason, what check said, the outliers."""
    if not reason.strip():
        raise SystemExit("refused: an override needs a reason")
    change, measured, exact, why = evaluate(target, head, generated, copies or [])
    line = json.dumps({
        "date": datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="seconds"),
        "user": getpass.getuser(), "head": change.head, "identity": change.identity,
        "reason": reason, "codecs": measured + exact, "refusal": why,
        "accepted_outliers": outlier_lines(change) if change.identity else []})
    log = evidence_dir() / OVERRIDE_LOG
    log.parent.mkdir(parents=True, exist_ok=True)
    with open(log, "a") as f:
        f.write(line + "\n")
    return f"OWNER OVERRIDE of the benchmark evidence rule, logged in {log}: {line}"


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = ap.add_subparsers(dest="step", required=True)
    for name in ("codecs", "record", "record-exact", "check", "override", "selftest"):
        p = sub.add_parser(name)
        p.add_argument("--target", default=os.environ.get("NC_LAND_TARGET", "main"))
        if name in ("record", "selftest"):
            p.add_argument("--json", type=Path, action="append", required=True,
                           help="a curvecheck run's --json output (repeatable, one per codec)")
        elif name != "record-exact":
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
    if a.step == "record-exact":
        print(record_exact(a.target))
        return 0
    if a.step == "selftest":
        why = [w for path in a.json for w in selftest(path)]
        print("\n".join(why) if why else "selftest: PASS (identical builds pass the guard)")
        return 1 if why else 0
    common = (a.target, a.head, a.generated, a.generated_copy)
    if a.step == "codecs":
        _, measured, exact, _ = evaluate(*common)
        print(" ".join(measured + exact))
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

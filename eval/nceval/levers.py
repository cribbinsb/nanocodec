"""The lever ledger: every measured change, its J gain and CPU cost, in one place.

One row per measured change (a parameter set or a code change against a base),
so a preset at any CPU charge k can be derived by replaying the data instead
of re-running it (owner, 2026-11-15):

    python3 -m nceval.levers replay --codec hevc --k 0.03 [--base medium]
    python3 -m nceval.levers table  --codec hevc [--base medium]
    python3 -m nceval.levers coverage
    python3 -m nceval.levers sync          # new idea records into the repo ledger
    python3 -m nceval.levers ideas search TEXT   # what was tried, how it ended
                                                 # (nceval.levers_ideas; `ideas add`)

Storage. The ledger is `eval/results/levers.jsonl` in the repo (append-only,
merge=union). Measurements run in many worktrees, most never landed, so the
tools append to the machine-wide spool `$NC_DATA_ROOT/results/levers.jsonl`
(NC_LEVERS_SPOOL overrides; tests point it at a temporary file); `sync`
copies its new idea records, and only those, into the repo ledger. Readers take the union.

The spool is the ledger of record. The repo keeps what was tried and how it ended, so a clone
knows it too; measurement rows (about 1 KB each, thousands a week) stay in the spool (owner,
2026-12-22), so the repo copy has none after 2026-11-21. Count and audit from the spool, or from both through `read_rows` on
each, never from the repo copy alone.

Writers: the dev screens (nceval.quick through tools/bench/devscreen.py; `record`), the
fast front and the standards lens (`nceval.ctc compare --ledger BASE`) append when they finish.
The screens, tune studies, fixed-QP A/Bs and timing-session cost rows written before
2026-12-09 stay in the ledger as they were; their tools were removed with the
reconstruction-scoring path.

Row schema (absent values are null; percentages are candidate vs base):

    id          sha256[:16] of the dedup key: codec, base, base_params, rate,
                overrides, change, level, draw, commit
    codec       h264 | hevc | av1 | vp9 | av2 | vvc
    base        the preset measured against (medium, fast, ...; "custom" when
                the anchor's settings match no preset)
    base_params anchor --param pairs beyond the base preset {name: value}
    base_values the anchor's value of every overridden parameter (staleness)
    rate        cbr | cqp | lens (the AOM CTC LD lens of nceval.ctc: 12 public
                sequences, six quantizers)
    overrides   the candidate's change {name: value}; {} for a code change
    change      text label ("code a1b2c3d->e4f5a6b", a sweep label, ...)
    level       L1 | L2 | L3 | final-check | tune-f1 | tune-f2 | tune-ladder |
                sensitivity | fixedqp | lens | cost | screen:<stage> | cqp:<stage> |
                doc:<as stated>
    draw        rotation key or clip set; n clips; frames per clip
    j lo hi     J_real quality delta (percent, CPU term NOT included) and its
                interval (90 %, nceval.interval). Lens rows: the change in the
                lens's J against x264 medium (candidate minus base, BD points)
    weighted    lens rows: the change in the AOM Weighted BD-rate against x264
                medium (candidate minus base, BD points)
    psnr vmaf msssim  per-metric BD-rate (percent): PSNR-YUV, VMAF v1, MS-SSIM
    xpsnr       BD-rate on XPSNR-YUV (percent), where the run measured it
                (final-check, results); reported only, never part of j
    guards      guard messages, [] when none tripped, null if not measured
    x86_pct x86_how jetson_pct jetson_how   the CPU change and how it was measured
    k verdict   the CPU charge the run decided at and its decision
    commit date source kind   binary commit, YYYY-MM-DD, origin file, and
                live | backfill | doc

CPU is joined on read: a row without CPU takes it from a cost row of the same
codec, base and overrides (`resolved`), with x86_how naming that row.
"""

from __future__ import annotations

import argparse
import fcntl
import hashlib
import json
import os
import subprocess
import sys
from datetime import datetime, timezone
from pathlib import Path

from .config import load_paths
from .encoders.nanocodec import preset_values
from .interval import ADOPT_MIN_GAIN_PCT

REPO_ROOT = Path(__file__).resolve().parents[2]
#: Prints the landed-commit cache's build directory of a commit (built on the build box if missing).
BINARY_FOR = REPO_ROOT / "tools" / "dev" / "binary_for.sh"
LEDGER = REPO_ROOT / "eval" / "results" / "levers.jsonl"
#: x86_how of a screen row whose CPU was not charged (kept, so the ledger shows it).
CPU_MISSING = "missing: no CPU charge (quality only)"
SPOOL_ENV = "NC_LEVERS_SPOOL"
FIELDS = ("id", "codec", "base", "base_params", "base_values", "rate", "overrides", "change",
          "level", "draw", "n", "frames", "j", "lo", "hi", "psnr", "vmaf", "msssim", "xpsnr",
          "weighted", "guards",
          "x86_pct", "x86_how", "jetson_pct", "jetson_how", "k", "verdict", "commit", "date",
          "source", "kind")
KEY_FIELDS = ("codec", "base", "base_params", "rate", "overrides", "change", "level", "draw",
              "commit")
MEDIUM = "medium"
#: The level of a CPU-only row that does not name the encodes it timed.
COST_LEVEL = "cost"
#: Percent values are kept to 1e-4 (a thousandth of the smallest decision margin).
MEASURED = ("j", "lo", "hi", "psnr", "vmaf", "msssim", "xpsnr", "weighted", "x86_pct",
            "jetson_pct")
MEASURE_DECIMALS = 4
#: Evidence order when one change has several rows: the first level present wins.
EVIDENCE = ("L3", "final-check", "L2", "tune-ladder", "tune-f2", "L1", "sensitivity",
            "tune-f1", "fixedqp", "lens")
#: ARM and x86 CPU changes count equally (owner, 2026-11-21: no target is special).
JETSON_WEIGHT = 1.0
#: A CPU change smaller than this (percent) counts as free: its break-even k is noise.
CPU_NOISE_PCT = 0.05
#: Values closer than this are the same setting (float round trips in JSON/TOML).
VALUE_TOLERANCE = 1e-9
#: The kind of an idea record (nceval.levers_ideas), kept in the same files.
IDEA_KIND = "idea"


def spool_path() -> Path:
    override = os.environ.get(SPOOL_ENV)
    return Path(override) if override else load_paths().data_root / "results" / "levers.jsonl"


def today() -> str:
    return datetime.now(timezone.utc).strftime("%Y-%m-%d")


def row_id(row: dict) -> str:
    key = json.dumps([row.get(f) for f in KEY_FIELDS], sort_keys=True, default=str)
    return hashlib.sha256(key.encode()).hexdigest()[:16]


def make_row(**fields) -> dict:
    unknown = set(fields) - set(FIELDS)
    if unknown:
        raise ValueError(f"unknown ledger fields: {sorted(unknown)}")
    row = {f: fields.get(f) for f in FIELDS}
    row["base"] = preset_stem(row["base"], row["codec"] or "")
    row["base_params"] = dict(sorted((row["base_params"] or {}).items()))
    row["overrides"] = dict(sorted((row["overrides"] or {}).items()))
    row["date"] = row["date"] or today()
    row["id"] = row_id(row)
    return row


def compact(row: dict) -> dict:
    """The stored form: null fields left out, measured values to MEASURE_DECIMALS."""
    out = {}
    for name, value in row.items():
        if value is None:
            continue
        out[name] = round(value, MEASURE_DECIMALS) if name in MEASURED and \
            isinstance(value, float) else value
    return out


def read_rows(path: Path) -> list[dict]:
    """The measurement rows of one ledger file (idea records are nceval.levers_ideas')."""
    if not path.is_file():
        return []
    rows = []
    for line in path.read_text().splitlines():
        if line.strip():
            stored = json.loads(line)
            if stored.get("kind") != IDEA_KIND:
                rows.append({f: stored.get(f) for f in FIELDS})
    return rows


class LedgerCollision(ValueError):
    """Rows whose id the ledger holds with a different measurement: never dropped silently."""


#: What a row's measurement is, for telling a re-record from a collision (`append`).
MEASUREMENT_FIELDS = (*MEASURED, "n", "verdict")


def measurement(row: dict) -> tuple:
    stored = compact(row)
    return tuple(stored.get(f) for f in MEASUREMENT_FIELDS)


def append(rows: list[dict], path: Path | None = None) -> int:
    """Append rows whose id the file lacks (under a lock); returns how many were new. A row
    whose id is there with the same measurement is a re-record (a resumed judge) and is kept
    once; one with a different measurement is a collision: the other rows are written, then
    LedgerCollision names it (the first row stays; 2026-12-03: two fast loops of one seed
    shared an id and the second was dropped without a word)."""
    path = path or spool_path()
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("a+") as out:
        fcntl.flock(out, fcntl.LOCK_EX)
        out.seek(0)
        seen = {}
        for line in out:
            if line.strip():
                stored = json.loads(line)
                seen[stored["id"]] = measurement(stored)
        new, collisions = [], []
        for row in rows:
            if row["id"] not in seen:
                seen[row["id"]] = measurement(row)
                new.append(row)
            elif seen[row["id"]] != measurement(row):
                collisions.append(row["id"])
        out.seek(0, os.SEEK_END)
        for row in new:
            out.write(json.dumps(compact(row), separators=(",", ":")) + "\n")
    if collisions:
        raise LedgerCollision(f"{len(collisions)} row(s) not recorded: the ledger {path} "
                              f"holds their id with a different measurement (the first is "
                              f"kept): {', '.join(collisions)}")
    return len(new)


#: Where the run measuring the rows was scored (aws_measure sets it for GPU-scored runs);
#: appended to each row's `source`, beside the CPU path's own "(aws ..., CPU metrics)".
SCORED_ON_ENV = "NC_SCORED_ON"


def costed(row: dict) -> bool:
    """Whether a row carries its cost, or a written reason it needs none (owner, 2026-11-28:
    every ledger row has quality and a cost entry, or says why no cost is needed, e.g.
    x86_how "exact: streams identical"). CPU_MISSING is not a reason."""
    how = row.get("x86_how")
    return row.get("x86_pct") is not None or (bool(how) and how != CPU_MISSING)


def unpriced_path() -> Path:
    """Where `record` keeps the rows it refuses (beside the spool): kept, never the ledger."""
    return spool_path().with_name("levers-unpriced.jsonl")


def record(rows: list[dict], what: str) -> None:
    """Live append from a measuring tool: never fails the run, but says so loudly. A row
    with neither a cost nor a reason for none (`costed`) is refused: it goes to
    `unpriced_path()`, not the ledger, so its quality is kept for re-pricing."""
    scored = os.environ.get(SCORED_ON_ENV)
    if scored:
        rows = [{**row, "source": f"{row.get('source') or what}; scored on {scored}"}
                for row in rows]
    refused = [row for row in rows if not costed(row)]
    rows = [row for row in rows if costed(row)]
    if refused:
        try:
            append(refused, unpriced_path())
        except (OSError, ValueError) as error:
            print(f"!!! levers: could not keep the refused rows: {error}", file=sys.stderr)
        print(f"\n!!! levers: {len(refused)} row(s) of {what} REFUSED: no cost and no reason "
              f"for none (kept in {unpriced_path()} for re-pricing)\n", file=sys.stderr,
              flush=True)
    try:
        added = append(rows)
        print(f"levers: {added} new row(s) of {what} in {spool_path()}", flush=True)
    except (OSError, ValueError) as error:
        print(f"\n!!! levers: could not record {what}: {error}\n", file=sys.stderr, flush=True)


def load() -> list[dict]:
    """The union of the repo ledger and the spool, deduplicated by id."""
    rows: dict[str, dict] = {}
    for path in (LEDGER, spool_path()):
        for row in read_rows(path):
            rows.setdefault(row["id"], row)
    return list(rows.values())


# --- turning tool results into rows -------------------------------------------------------

def pairs_to_dict(pairs) -> dict[str, float]:
    """--param pairs (["a=1", ...]) or a {name: value} mapping, as {name: float}."""
    if isinstance(pairs, dict):
        return {k: float(v) for k, v in pairs.items()}
    out = {}
    for pair in pairs or []:
        name, _, value = str(pair).partition("=")
        out[name] = float(value)
    return out


def diff(test: dict[str, float], anchor: dict[str, float]) -> dict[str, float]:
    return {k: v for k, v in test.items() if k not in anchor or not same(anchor[k], v)}


def same(a: float | None, b: float | None) -> bool:
    return a is not None and b is not None and abs(a - b) <= VALUE_TOLERANCE * max(1, abs(a))


_DEFAULTS: dict[tuple[str, str], dict[str, float] | None] = {}


def codec_defaults(binary: Path | str | None, codec: str) -> dict[str, float] | None:
    """`nanocodec params --codec` defaults of a binary (None if it is gone)."""
    if not binary or not Path(binary).is_file():
        return None
    key = (str(Path(binary).resolve()), codec)
    if key not in _DEFAULTS:
        try:
            out = subprocess.run([str(binary), "params", "--codec", codec], capture_output=True,
                                 text=True, check=True, timeout=60).stdout
            _DEFAULTS[key] = {line.split("  ")[0]: float(line.split("  ")[1])
                              for line in out.splitlines()
                              if line.strip() and not line.startswith("#")}
        except (OSError, subprocess.SubprocessError, ValueError, IndexError):
            _DEFAULTS[key] = None
    return _DEFAULTS[key]


def lens_row(codec: str, base: str, base_params: dict[str, float], overrides: dict[str, float],
             change: str, condition: str, n: int, weighted: float | None, j: float | None,
             commit: str | None, source: str, kind: str = "live",
             date: str | None = None) -> dict:
    """One standards-lens comparison: `weighted` and `j` are candidate minus base, in BD
    points against x264 medium (nceval.ctc compare)."""
    return make_row(codec=codec, base=base, base_params=base_params, rate="lens",
                    overrides=diff(overrides, base_params), change=change, level="lens",
                    draw=condition, n=n, weighted=weighted, j=j, commit=commit, date=date,
                    source=source, kind=kind)


def preset_stem(name: str | None, codec: str) -> str:
    """A study's preset name (default, av1-fast, h264-fastest, ...) as a ladder stem."""
    if not name or name in ("default", MEDIUM, "Default"):
        return MEDIUM
    stem = name.removeprefix(f"{codec}-")
    return {"fastest": "veryfast", "svc": "l2-medium", "svc-fast": "l2-fast"}.get(stem, stem)


# --- reading: CPU join, staleness, replay -------------------------------------------------

def change_key(row: dict) -> tuple:
    return (row["codec"], row["base"], json.dumps(row["base_params"], sort_keys=True),
            json.dumps(row["overrides"], sort_keys=True),
            row["change"] if not row["overrides"] else None)


def combined_cpu(row: dict) -> float | None:
    x86, jet = row.get("x86_pct"), row.get("jetson_pct")
    if jet is None:
        return x86
    if x86 is None:
        return jet
    return (JETSON_WEIGHT * jet + x86) / (JETSON_WEIGHT + 1)


def encodes_key(row: dict) -> tuple | None:
    """What a row's numbers were measured on: rate mode, clips (the draw or condition, at
    the level's clips), frames and key structure (the level names the long-window and
    key-share protocols). None when the row does not say (no draw): it lends or takes
    no CPU."""
    if row.get("draw") is None or row.get("level") in (None, COST_LEVEL):
        return None
    return (row["rate"], row["draw"], row["level"], row.get("frames"))


def resolved(rows: list[dict]) -> list[dict]:
    """J rows with CPU joined from another row of the same change measured on the SAME
    encodes (owner, 2026-11-23: never combine measurements of different things): same
    rate mode, draw, level and frames (`encodes_key`), nearest date. A J row whose
    encodes no CPU row timed keeps its CPU missing; until 2026-11-23 any CPU of the same
    overrides was joined, whatever rate mode, clips or frames measured it."""
    costs: dict[tuple, list[dict]] = {}
    for row in rows:
        if row.get("x86_pct") is not None and row["overrides"] and "joined" not in str(
                row.get("x86_how")) and encodes_key(row) is not None:
            costs.setdefault((change_key(row), encodes_key(row)), []).append(row)
    out = []
    for row in rows:
        key = (change_key(row), encodes_key(row))
        if row["j"] is not None and combined_cpu(row) is None and key in costs:
            match = min(costs[key], key=lambda c: abs(
                datetime.fromisoformat(c["date"]) - datetime.fromisoformat(row["date"])))
            row = {**row, "x86_pct": match["x86_pct"],
                   "x86_how": f"joined: {match['x86_how']} ({match['source']})"}
        out.append(row)
    return out


def current_values(codec: str, base: str, binary: Path | None) -> dict[str, float] | None:
    """The current base's value of every parameter: the binary's defaults + the preset."""
    defaults = codec_defaults(binary, codec) if binary else None
    if defaults is None:
        return None
    try:
        preset = preset_values(REPO_ROOT / "crates/nc-encoder/presets", codec, base)
    except (OSError, ValueError, KeyError):
        return None
    return {**defaults, **preset}


def base_status(row: dict, current: dict[str, float] | None) -> str:
    """current | in-base (already adopted) | stale (the base moved) | unknown."""
    if not row["overrides"]:
        return "code" if row.get("change", "") and str(row["change"]).startswith(("code", "build")) \
            else "unknown"
    if current is None:
        return "unknown"
    if all(same(current.get(n.removeprefix("nonbase.")), v) for n, v in row["overrides"].items()):
        return "in-base"
    if row["base_params"] and any(not same(current.get(n), v) for n, v in row["base_params"].items()):
        return "stale"
    known = row.get("base_values")
    if not known:
        return "unknown"
    return "current" if all(same(current.get(n.removeprefix("nonbase.")), v)
                            for n, v in known.items()) else "stale"


def charged(row: dict, k: float) -> tuple[float | None, float | None, float | None]:
    """(J, lo, hi) + k * dCPU; None where unmeasured."""
    cpu = combined_cpu(row) or 0.0
    add = lambda v: None if v is None else v + k * cpu
    return add(row["j"]), add(row["lo"]), add(row["hi"])


def decide(row: dict, k: float) -> str:
    j, lo, hi = charged(row, k)
    if j is None:
        return "no-j"
    if combined_cpu(row) is None and k:
        return "no-cpu"
    if lo is None or hi is None:
        return "lead" if j < -ADOPT_MIN_GAIN_PCT else "trail" if j > ADOPT_MIN_GAIN_PCT else "flat"
    # As nceval.interval decides L3: adopt only when the whole interval is below 0.
    if j < -ADOPT_MIN_GAIN_PCT and hi < 0:
        return "better"
    return "worse" if lo > 0 else "ambiguous"


def strongest(rows: list[dict]) -> dict:
    rank = lambda r: next((i for i, level in enumerate(EVIDENCE) if r["level"] == level),
                          len(EVIDENCE))
    return min(rows, key=lambda r: (rank(r), -(r.get("n") or 0), r["date"]))


def quality(row: dict) -> float | None:
    """The row's quality change: J, or for a lens row stated in Weighted only, Weighted."""
    return row["j"] if row["j"] is not None or row["rate"] != "lens" else row.get("weighted")


def label(row: dict) -> str:
    if row["overrides"]:
        return " ".join(f"{k}={v:g}" for k, v in row["overrides"].items())
    return str(row["change"])


def selected(args: argparse.Namespace) -> tuple[list[dict], dict | None]:
    rows = [r for r in resolved(load()) if r["codec"] == args.codec and quality(r) is not None
            and (args.base == "all" or r["base"] == args.base)
            and (args.rate == "all" or r["rate"] == args.rate)]
    binary = current_binary(args)
    current = current_values(args.codec, args.base, binary) if args.base != "all" else None
    if current is None and args.base != "all":
        print("(no current defaults: base status unknown; pass --binary)", file=sys.stderr)
    return rows, current


def current_binary(args: argparse.Namespace) -> Path | None:
    if args.binary and args.binary != "none":
        if Path(args.binary).is_file():
            return Path(args.binary)
        built = subprocess.run([str(BINARY_FOR), args.binary], capture_output=True, text=True,
                               check=True).stdout.strip().splitlines()[-1]
        return Path(built) / "nanocodec"
    return None


def replay(args: argparse.Namespace) -> None:
    rows, current = selected(args)
    groups: dict[tuple, list[dict]] = {}
    for row in rows:
        groups.setdefault(change_key(row), []).append(row)
    listing = []
    for group in groups.values():
        best = strongest(group)
        status = base_status(best, current)
        if status == "stale" and not args.stale:
            continue
        j, lo, hi = charged(best, args.k)
        listing.append((j, decide(best, args.k), status, best, len(group)))
    listing.sort(key=lambda item: item[0])
    print(f"{args.codec} base {args.base}, k {args.k:g}: {len(listing)} changes "
          f"(J + k*dCPU, percent; stale rows {'shown' if args.stale else 'hidden'})")
    print(f"{'verdict':9s} {'J+kC':>7s} {'J':>7s} {'dCPU':>7s} {'level':12s} {'n':>3s} "
          f"{'base':8s} {'rows':>4s}  change")
    for j, verdict, status, row, count in listing:
        if args.only and verdict not in args.only.split(","):
            continue
        cpu = combined_cpu(row)
        fmt = lambda v: "    n/a" if v is None else f"{v:+7.2f}"
        print(f"{verdict:9s} {fmt(j)} {fmt(row['j'])} {fmt(cpu)} {row['level'][:12]:12s} "
              f"{row.get('n') or 0:3d} {status:8s} {count:4d}  {label(row)[:110]}")


def table(args: argparse.Namespace) -> None:
    """Each change's gradient: ΔJ, ΔCPU and its break-even k (-ΔJ/ΔCPU)."""
    rows, current = selected(args)
    groups: dict[tuple, list[dict]] = {}
    for row in rows:
        if combined_cpu(row) is not None:
            groups.setdefault(change_key(row), []).append(row)
    lines = []
    for group in groups.values():
        best = strongest(group)
        j, cpu = quality(best), combined_cpu(best)
        if abs(cpu) < CPU_NOISE_PCT:
            quadrant, breakeven = ("free gain" if j < 0 else "free loss"), None
        elif (j < 0) == (cpu < 0):
            quadrant, breakeven = ("win-win" if j < 0 else "lose-lose"), None
        else:
            quadrant, breakeven = ("quality arm" if j < 0 else "speed arm"), -j / cpu
        lines.append((quadrant, breakeven, best, base_status(best, current), j))
    order = {"win-win": 0, "free gain": 1, "quality arm": 2, "speed arm": 3, "free loss": 4,
             "lose-lose": 5}
    # Quality arms pay off while k < break-even (largest first); speed arms while k >
    # break-even (smallest first).
    lines.sort(key=lambda x: (order[x[0]], -x[1] if x[0] == "quality arm"
                              else x[1] if x[0] == "speed arm" else x[4]))
    print(f"{args.codec} base {args.base}: {len(lines)} changes with J and CPU. Quality arms "
          f"pay while k < k*, speed arms while k > k*.")
    lens = args.rate == "lens"
    if lens:
        print("lens rows: J and Weighted are BD points against x264 medium, candidate minus "
              "base (k* from J, or Weighted where J is not stated); W/C is Weighted points "
              "per 1 % of time.")
    print(f"{'quadrant':11s} {'k*':>7s} {'J':>7s} {'dCPU':>7s} "
          + (f"{'W':>7s} {'W/C':>7s} " if lens else "")
          + f"{'level':12s} {'n':>3s} {'base':8s}  change")
    for quadrant, breakeven, row, status, _ in lines:
        fmt = lambda v: "    n/a" if v is None else f"{v:+7.2f}"
        cpu = combined_cpu(row)
        weighted = row.get("weighted")
        per_cpu = None if weighted is None or abs(cpu) < CPU_NOISE_PCT else weighted / cpu
        print(f"{quadrant:11s} {fmt(breakeven)} {fmt(row['j'])} {fmt(cpu)} "
              + (f"{fmt(weighted)} {fmt(per_cpu)} " if lens else "")
              + f"{row['level'][:12]:12s} {row.get('n') or 0:3d} {status:8s}  {label(row)[:100]}")


def coverage(_: argparse.Namespace) -> None:
    from . import levers_ideas
    rows = resolved(load())
    print(f"{len(rows)} rows ({LEDGER} + {spool_path()})")
    codecs = sorted({r["codec"] for r in rows})
    print(f"{'codec':6s} {'rows':>6s} {'J':>6s} {'CPU':>6s} {'J+CPU':>6s} {'no J':>6s} "
          f"{'no CPU':>6s} {'doc':>5s} {'changes':>8s}")
    for codec in codecs:
        mine = [r for r in rows if r["codec"] == codec]
        has_j = [r for r in mine if r["j"] is not None]
        has_cpu = [r for r in mine if combined_cpu(r) is not None]
        both = [r for r in has_j if combined_cpu(r) is not None]
        print(f"{codec:6s} {len(mine):6d} {len(has_j):6d} {len(has_cpu):6d} {len(both):6d} "
              f"{len(mine) - len(has_j):6d} {len(mine) - len(has_cpu):6d} "
              f"{sum(r['kind'] == 'doc' for r in mine):5d} "
              f"{len({change_key(r) for r in mine}):8d}")
    levels: dict[str, int] = {}
    for row in rows:
        levels[row["level"].split(":")[0]] = levels.get(row["level"].split(":")[0], 0) + 1
    print("levels: " + ", ".join(f"{k} {v}" for k, v in sorted(levels.items(), key=lambda x: -x[1])))
    print(f"ideas: {len(levers_ideas.load_ideas())} (python3 -m nceval.levers ideas)")


def sync(_: argparse.Namespace) -> None:
    """Copy the spool's new idea records into the repo ledger; measurement rows stay local."""
    from .levers_ideas import read_ideas
    ideas = append(read_ideas(spool_path()), LEDGER)
    print(f"{ideas} idea record(s) from {spool_path()} into {LEDGER}")


def main(argv: list[str] | None = None) -> None:
    parser = argparse.ArgumentParser(prog="python3 -m nceval.levers",
                                     description=__doc__.splitlines()[0])
    from . import levers_ideas
    sub = parser.add_subparsers(dest="command", required=True)
    for name in ("replay", "table"):
        p = sub.add_parser(name)
        p.add_argument("--codec", required=True)
        p.add_argument("--base", default=MEDIUM, help="preset stem the rows were measured "
                       "against (default medium, i.e. Default); 'all' for every base")
        p.add_argument("--rate", default="cbr", choices=("cbr", "cqp", "lens", "all"))
        p.add_argument("--binary", default="HEAD",
                       help="current build (a path, or a commit built once into "
                       "builds/; default HEAD) whose defaults and presets decide which rows' "
                       "bases are stale; 'none' skips the check")
    replay_parser = sub.choices["replay"]
    replay_parser.add_argument("--k", type=float, required=True, help="CPU charge per 1%% CPU")
    replay_parser.add_argument("--stale", action="store_true", help="also list stale rows")
    replay_parser.add_argument("--only", help="verdicts to list, e.g. better,lead")
    sub.add_parser("coverage")
    sub.add_parser("sync")
    levers_ideas.register(sub)
    args = parser.parse_args(argv)
    if args.command == "ideas":
        levers_ideas.run(args)
        return
    {"replay": replay, "table": table, "coverage": coverage, "sync": sync}[args.command](args)


if __name__ == "__main__":
    main()

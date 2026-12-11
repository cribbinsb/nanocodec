"""The offline re-fit runner: tuned parameters re-fitted from whole-pool captures, on one half
of the active dev set (dev-A), reported on the other (docs/analysis/offline-refit-inventory-2026-12-03.md,
docs/PROCEDURES.md "Re-fit"; CLI `tools/dev/refit.py`).

Owner, 2026-12-03: "anything like this we can 'optimize' with stats captured from a 'huge set'
is WAY better than the current approach ... In an ideal world we would have a set of stuff we
can cheaply 're-optimize' offline when we make significant changes".

A *target* (`Target`) is one family of parameters with an observable ground truth. It declares
the parameters it sets (names in the param registry), the dataset it reads (`Dataset`: a
directory under `nceval.datasets.ROOT`, the commit that made it, the repo paths whose change
makes it stale, its capture command and cost), the ground truth, the objective, the functional
form and its constraints (uniform across codecs unless declared, monotone across rungs), and
its *validation*: how well its offline objective predicts real whole-pool outcomes. The model
side is a `Model`: `load` (per-clip data), `fit(fit-half) -> points`, `evaluate(values, half)
-> metrics`, the shipped settings it is compared with, and `emit` (the parameter lines a fit
implies). Declared targets without a model are stubs: they say what their fit still needs.

The rules this module enforces:

- **Split:** the dev set's families hashed into two halves by a seed (`split`; the same hash as
  `nceval.tune_spsa.half_of`: sha256 of `seed:family`), fit on FIT, reported on FIT and CHECK.
  The clips are the active dev set (dev-A) (`devclips.dev_set_entries`, which refuses sealed and
  held-out clips), so TEST and adv12 are never read.
- **Validation gate:** a target whose validation was measured and is poor (`Validation.min_r`)
  is refused: no fit is printed as a proposal and `emit` writes nothing for it. A target whose
  validation is missing fits, flagged; its emitted lines say the pool A/B they lead to is the
  first validation.
- **Never applied:** `emit` writes a parameter file and the commands that screen it; nothing
  here changes a preset or a default.
"""

from __future__ import annotations

import hashlib
import json
import math
import subprocess
from dataclasses import dataclass
from pathlib import Path
from typing import Callable

from .retention import ensure_entry_marker

REPO = Path(__file__).resolve().parents[2]
#: Where fits are kept (one JSON per target; tools/dev/retention.toml "refit").
RESULTS = Path.home() / "nanocodec-data" / "refit"
#: The two halves: the fit is made on FIT and reported on both.
FIT, CHECK = "fit", "check"
#: Validation states.
OK, MISSING, POOR = "ok", "missing", "poor"
#: Commits listed when a dataset is stale.
STALE_SHOWN = 3


# --- split ----------------------------------------------------------------------------------

def half_of(family: str, seed: str) -> str:
    """FIT or CHECK for a clip family: sha256 of `seed:family`, even first byte FIT
    (`nceval.tune_spsa.half_of`'s hash, so one seed gives the two tools the same halves)."""
    digest = hashlib.sha256(f"{seed}:{family}".encode()).digest()
    return FIT if digest[0] % 2 == 0 else CHECK


def split(clips: list[dict], seed: str) -> dict[str, list[dict]]:
    """The clip entries of each half, by family (every clip of a family on one side)."""
    out: dict[str, list[dict]] = {FIT: [], CHECK: []}
    for clip in clips:
        out[half_of(clip["family"], seed)].append(clip)
    return out


# --- datasets -------------------------------------------------------------------------------

@dataclass(frozen=True)
class Dataset:
    """A capture a target reads (a directory under `nceval.datasets.ROOT`)."""

    name: str
    path: Path
    #: The commit whose build made it.
    made_at: str
    #: Repo paths whose change after `made_at` can change what it records (stale check).
    inputs: tuple[str, ...]
    #: How it is made, and what that costs.
    capture: str
    cost: str
    #: (glob, count): the files a complete capture holds.
    expect: tuple[str, int] | None = None


def git_commits(base: str, head: str, paths: tuple[str, ...]) -> list[str] | None:
    """`git log --oneline base..head -- paths` (None when either commit is unknown here)."""
    done = subprocess.run(["git", "log", "--oneline", f"{base}..{head}", "--", *paths],
                          cwd=REPO, capture_output=True, text=True)
    return done.stdout.splitlines() if done.returncode == 0 else None


def dataset_status(ds: Dataset, commit: str) -> dict:
    """Whether `ds` exists, is complete (README and its files), and is current for `commit`
    (no commit after `made_at` touches its inputs)."""
    out = {"name": ds.name, "path": str(ds.path), "exists": ds.path.is_dir()}
    if not out["exists"]:
        return {**out, "state": "missing", "detail": f"capture: {ds.capture} ({ds.cost})"}
    gaps = [] if (ds.path / "README.md").exists() else ["no README.md"]
    if ds.expect:
        pattern, count = ds.expect
        have = len(list(ds.path.glob(pattern)))
        if have < count:
            gaps.append(f"{have} of {count} {pattern}")
    changed = git_commits(ds.made_at, commit, ds.inputs)
    out["stale_commits"] = changed
    if gaps:
        return {**out, "state": "incomplete", "detail": "; ".join(gaps)}
    if changed is None:
        return {**out, "state": "unknown", "detail": f"{ds.made_at} or {commit} not in git"}
    if changed:
        shown = "; ".join(changed[:STALE_SHOWN])
        return {**out, "state": "stale",
                "detail": f"{len(changed)} commits since {ds.made_at} touch its inputs: {shown}"}
    return {**out, "state": "current", "detail": f"made at {ds.made_at}"}


# --- targets --------------------------------------------------------------------------------

@dataclass(frozen=True)
class Validation:
    """How well a target's offline objective predicts real whole-pool outcomes."""

    #: What is compared with what (e.g. the model's per-clip dJ against a pool_ab run's).
    how: str
    #: The per-clip Pearson r below which the objective is called poor.
    min_r: float = 0.7
    #: Computes {"r": ..., "detail": ...} from the dataset (None: not measurable from it).
    measure: Callable[["Target", object], dict] | None = None


@dataclass(frozen=True)
class Model:
    """A target's fit: per-clip data, the fit, the evaluation and the lines it implies."""

    #: (target, args, clip entries) -> {clip: data}
    load: Callable
    #: (target, {clip: data}) -> [{"label": ..., "values": {...}, ...}]
    fit: Callable
    #: (values, {clip: data}) -> {"objective": x, "cost": y, "per_clip": {clip: (x, y)}}
    evaluate: Callable
    #: [{"label": "h264 medium", "values": {...}}]: today's settings to place beside the fit.
    shipped: list[dict]
    #: The objective's and the cost's names, as printed.
    objective: str
    cost: str
    #: (result) -> [(codec, preset, {param: value}, note)] or a reason nothing is emitted.
    emit: Callable
    #: Expected wall minutes of load + fit + evaluation on this PC (the printed plan).
    minutes: float


@dataclass(frozen=True)
class Target:
    name: str
    summary: str
    #: Names in the param registry (or `file:CONSTANT` for an unregistered one).
    parameters: tuple[str, ...]
    #: Dataset names (the first is the one the ground truth comes from).
    datasets: tuple[str, ...]
    ground_truth: str
    objective: str
    form: str
    #: Uniformity and monotonicity, as this target applies them.
    uniform: str
    monotone: str
    validation: Validation
    #: None for a stub; `needs` then says what its fit still requires.
    model: Model | None = None
    needs: str = ""


def validation_status(target: Target, data: object | None) -> dict:
    """OK, MISSING or POOR, with the figures (`Validation.measure` on loaded data)."""
    v = target.validation
    if v.measure is None or data is None:
        return {"state": MISSING, "how": v.how,
                "detail": "not measured: " + v.how}
    measured = v.measure(target, data)
    r = measured.get("r", math.nan)
    state = OK if math.isfinite(r) and r >= v.min_r else POOR
    return {"state": state, "how": v.how, "min_r": v.min_r, **measured}


# --- results --------------------------------------------------------------------------------

def result_path(name: str, root: Path = RESULTS) -> Path:
    return root / f"{name}.json"


def save_result(result: dict, root: Path = RESULTS) -> Path:
    root.mkdir(parents=True, exist_ok=True)
    ensure_entry_marker(root)
    path = result_path(result["target"], root)
    tmp = path.with_suffix(".tmp")
    tmp.write_text(json.dumps(result, indent=1, default=float) + "\n")
    tmp.replace(path)
    return path


def load_results(root: Path = RESULTS) -> list[dict]:
    return [json.loads(p.read_text()) for p in sorted(root.glob("*.json"))]


# --- fit ------------------------------------------------------------------------------------

def evaluate_halves(model: Model, values: dict, halves: dict[str, dict]) -> dict:
    """`model.evaluate` on each half."""
    return {half: model.evaluate(values, data) for half, data in halves.items()}


def run_fit(target: Target, args, clips: list[dict], seed: str, commit: str) -> dict:
    """Load, validate, fit on FIT, evaluate shipped and fitted points on both halves."""
    model = target.model
    status = {name: dataset_status(DATASETS[name], commit) for name in target.datasets}
    data = model.load(target, args, clips)
    validation = validation_status(target, data)
    result = {"target": target.name, "commit": commit, "seed": seed,
              "datasets": status, "validation": validation,
              "parameters": list(target.parameters)}
    if validation["state"] == POOR and not args.diagnostic:
        return {**result, "refused": "validation poor: " + validation.get("detail", "")}
    by_clip = {c["name"]: c for c in clips}
    halves = {FIT: {}, CHECK: {}}
    for name, value in data.items():
        halves[half_of(by_clip[name]["family"], seed)][name] = value
    result["clips"] = {half: sorted(d) for half, d in halves.items()}
    points = [{**p, "kind": "shipped"} for p in model.shipped]
    points += [{**p, "kind": "fitted"} for p in model.fit(target, halves[FIT])]
    for point in points:
        point["metrics"] = evaluate_halves(model, point["values"], halves)
    result["points"] = points
    result["classes"] = {c["name"]: c.get("content_class") or "(none)" for c in clips}
    if validation["state"] == POOR:
        result["refused"] = "validation poor (shown with --diagnostic, never emitted)"
    return result


def class_breakdown(per_clip: dict, classes: dict) -> dict[str, tuple[float, float, int]]:
    """Per content class: mean objective, mean cost, clips."""
    out: dict[str, list] = {}
    for clip, (obj, cost) in per_clip.items():
        out.setdefault(classes.get(clip, "(none)"), []).append((obj, cost))
    return {c: (sum(o for o, _ in v) / len(v), sum(k for _, k in v) / len(v), len(v))
            for c, v in sorted(out.items())}


def format_fit(result: dict, model: Model, worst: int = 5) -> list[str]:
    """The fit's printout: datasets, validation, each point on both halves, then the first
    fitted point against the first shipped one per content class and its worst clips."""
    lines = [f"target {result['target']} (commit {result['commit']}, split seed "
             f"{result['seed']})"]
    for s in result["datasets"].values():
        lines.append(f"  dataset {s['name']}: {s['state']} ({s.get('detail', '')})")
    v = result["validation"]
    lines.append(f"  validation: {v['state']} ({v.get('detail', '')})")
    if "refused" in result and "points" not in result:
        lines.append(f"  REFUSED: {result['refused']}")
        return lines
    n = {h: len(c) for h, c in result["clips"].items()}
    lines.append(f"  clips: fit {n[FIT]}, check {n[CHECK]}; objective = {model.objective}; "
                 f"cost = {model.cost}")
    lines.append(f"  {'point':<38}{'fit obj':>9}{'fit cost':>10}{'check obj':>11}"
                 f"{'check cost':>12}  values")
    for p in result["points"]:
        m = p["metrics"]
        vals = ", ".join(f"{k.split('.')[-1]}={v:g}" for k, v in p["values"].items())
        lines.append(f"  {p['kind'][:3]} {p['label']:<34}{m[FIT]['objective']:>9.3f}"
                     f"{m[FIT]['cost']:>10.2f}{m[CHECK]['objective']:>11.3f}"
                     f"{m[CHECK]['cost']:>12.2f}  {vals}")
    for p in result["points"]:
        if p.get("note"):
            lines.append(f"  note ({p['label']}): {p['note']}")
    fitted = [p for p in result["points"] if p["kind"] == "fitted"]
    base = next((p for p in result["points"] if p.get("reference")), None)
    if fitted and base:
        f, b = fitted[0], base
        lines.append(f"  per content class, check half: {f['label']} against {b['label']} "
                     f"(objective, cost)")
        fc = class_breakdown(f["metrics"][CHECK]["per_clip"], result["classes"])
        bc = class_breakdown(b["metrics"][CHECK]["per_clip"], result["classes"])
        for c, (obj, cost, k) in fc.items():
            lines.append(f"    {c:<14}{k:>4} clips  {bc[c][0]:>8.3f} -> {obj:>8.3f}   "
                         f"{bc[c][1]:>8.2f} -> {cost:>8.2f}")
        deltas = sorted(((f["metrics"][CHECK]["per_clip"][c][0] - o, c) for c, (o, _) in
                         b["metrics"][CHECK]["per_clip"].items()), reverse=True)[:worst]
        lines.append("  worst check clips (objective change): " + ", ".join(
            f"{c} {d:+.3f}" for d, c in deltas))
    if "refused" in result:
        lines.append(f"  REFUSED: {result['refused']}")
    return lines


# --- report and emit ------------------------------------------------------------------------

def report_lines(results: list[dict]) -> list[str]:
    """One row per fitted target and point: both halves, validation and dataset states."""
    lines = [f"{'target':<22}{'point':<38}{'fit obj':>9}{'check obj':>11}{'fit cost':>10}"
             f"{'check cost':>12}  validation / datasets"]
    for r in results:
        states = ", ".join(f"{s['name']} {s['state']}" for s in r["datasets"].values())
        tail = f"{r['validation']['state']} / {states}"
        if "points" not in r:
            lines.append(f"{r['target']:<22}{'(refused)':<38}{'':>42}  {tail}")
            continue
        for p in r["points"]:
            m = p["metrics"]
            lines.append(f"{r['target']:<22}{p['kind'][:3] + ' ' + p['label']:<38}"
                         f"{m[FIT]['objective']:>9.3f}{m[CHECK]['objective']:>11.3f}"
                         f"{m[FIT]['cost']:>10.2f}{m[CHECK]['cost']:>12.2f}  {tail}")
    return lines


def emit_lines(results: list[dict], allow_stale: bool) -> list[str]:
    """A parameter file of every emittable fit, with the commands that screen it: comments
    say each line's target, rung, validation state and dataset state. Refusals are listed."""
    out = ["# nanocodec offline re-fit proposal (tools/dev/refit.py emit). NOT applied:",
           "# screen it first (docs/PROCEDURES.md \"Re-fit\"): one pool_ab whole-pool A/B,",
           "# then the adoption screen at the monotone-ladder rungs.", ""]
    for r in results:
        target = TARGETS.get(r["target"])
        reasons = []
        if r["validation"]["state"] == POOR or "refused" in r:
            reasons.append(r.get("refused", "validation poor"))
        stale = [s["name"] for s in r["datasets"].values() if s["state"] != "current"]
        if stale and not allow_stale:
            reasons.append(f"datasets not current ({', '.join(stale)}): re-capture, or "
                           "--allow-stale")
        if target is None or target.model is None:
            reasons.append("no model")
        if reasons:
            out.append(f"# {r['target']}: nothing emitted: {'; '.join(reasons)}")
            continue
        lines = target.model.emit(r)
        if isinstance(lines, str):
            out.append(f"# {r['target']}: nothing emitted: {lines}")
            continue
        for codec, preset, values, note in lines:
            out.append(f"# {r['target']} -> {codec} {preset}: validation "
                       f"{r['validation']['state']}"
                       + (" (this pool_ab is its first validation)"
                          if r["validation"]["state"] == MISSING else "")
                       + (f"; datasets {', '.join(stale)} NOT current" if stale else ""))
            out.append(f"# {note}")
            out += [f"{k}={v:.6g}" for k, v in values.items()]
            params = " ".join(f"--param {k}={v:.6g}" for k, v in values.items())
            out.append(f"# python3 tools/dev/pool_ab.py run --codec {codec} --preset {preset} "
                       f"{params}")
            out.append(f"# python3 -m nceval.quick --codec {codec} --preset {preset} "
                       f"{params}")
            out.append("")
    return out


# The registry is filled by nceval.refit_targets (it imports the models, which import this
# module): read it through `registry()`.
DATASETS: dict[str, Dataset] = {}
TARGETS: dict[str, Target] = {}


def register(datasets_: list[Dataset], targets: list[Target]) -> None:
    for ds in datasets_:
        DATASETS[ds.name] = ds
    for t in targets:
        unknown = [d for d in t.datasets if d not in DATASETS]
        if unknown:
            raise ValueError(f"target {t.name}: unknown datasets {unknown}")
        TARGETS[t.name] = t


def registry() -> tuple[dict[str, Dataset], dict[str, Target]]:
    from . import refit_targets  # noqa: F401  (fills the registry)
    return DATASETS, TARGETS

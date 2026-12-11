"""One dev clip source (owner, 2026-12-10: "switch the dev clips to the right ones"): every dev
tool that draws, judges, fits or labels takes its clips from the representative dev sets
(nceval.devsets), through nceval.devclips. The graded pool is no dev source any more.

Three guards:
  - the graded pool's loaders (`load_pool`, `load_graded_pool`, `graded_dev_pool`) exist nowhere;
  - outside nceval.devsets, no tool or nceval module loads a clip set file itself
    (`load_clipset`, `main_clips`, `natural_val`) or imports nceval.pool, except the files listed
    here with the reason they are not a dev judgement;
  - devclips' entry points draw only what devsets gives them, and refuse anything else.
"""
import ast
from pathlib import Path
from types import SimpleNamespace

import pytest

from nceval import devclips, devsets

ROOT = Path(__file__).resolve().parents[2]
SCANNED = ("tools", "eval/nceval", "eval/learned")
THIS = "eval/tests/test_one_dev_clip_source.py"
#: The deleted graded-pool loaders.
GONE = frozenset({"load_pool", "load_graded_pool", "graded_dev_pool"})
#: What loads a clip set file directly.
CLIP_SET_LOADERS = frozenset({"load_clipset", "main_clips", "natural_val"})
#: Files that may load clip set files or import nceval.pool, and why none is a dev judgement.
ALLOWED = {
    "eval/nceval/clips.py": "defines the clip set loader",
    "eval/nceval/devsets.py": "the dev sets themselves",
    "eval/nceval/nndata/splits.py": "reads sealed sets only to keep their families out",
    "eval/nceval/interval.py": "the interval's class strata (nceval.pool.STRATA)",
    "eval/nceval/svc_chart.py": "the results site's SVC chart (a published chart on main VAL)",
    "tools/dev/svc_timing.py": "the SVC chart's timing (the chart's own clips)",
    "tools/dev/compare_av1_svt.py": "a diagnostic stream comparison on named clips",
    "tools/dev/frame_cost.py": "per-frame instruction profile of one named clip (diagnosis)",
    "tools/dev/new_codec_cbr_smoke.py": "a new codec's CBR smoke test (correctness, no judgement)",
}


def python_files():
    for top in SCANNED:
        for path in sorted((ROOT / top).rglob("*.py")):
            rel = path.relative_to(ROOT).as_posix()
            if "/target/" not in rel:
                yield rel, ast.parse(path.read_text(), rel)


def names_used(tree) -> set[str]:
    out = set()
    for node in ast.walk(tree):
        if isinstance(node, ast.Name):
            out.add(node.id)
        elif isinstance(node, ast.Attribute):
            out.add(node.attr)
        elif isinstance(node, ast.alias):
            out.add(node.name.rsplit(".", 1)[-1])
        elif isinstance(node, ast.FunctionDef):
            out.add(node.name)
    return out


def imports_pool(tree) -> bool:
    for node in ast.walk(tree):
        if isinstance(node, ast.ImportFrom):
            module = node.module or ""
            if module in ("nceval.pool", "pool") and node.level <= 1 or \
                    (module in ("nceval", "") and any(a.name == "pool" for a in node.names)):
                return True
        if isinstance(node, ast.Import) and any(a.name == "nceval.pool" for a in node.names):
            return True
    return False


def test_the_graded_pool_loaders_are_gone():
    found = [(rel, sorted(names_used(tree) & GONE)) for rel, tree in python_files()
             if names_used(tree) & GONE]
    assert not found, found


def test_no_dev_tool_loads_clips_but_through_the_dev_sets():
    found = []
    for rel, tree in python_files():
        if rel in ALLOWED:
            continue
        loaders = names_used(tree) & CLIP_SET_LOADERS
        if loaders or imports_pool(tree):
            found.append((rel, sorted(loaders) or ["imports nceval.pool"]))
    assert not found, (f"{found}: a dev tool takes its clips from nceval.devclips (the dev sets), "
                       f"or is listed in ALLOWED with why it is not a dev judgement")


def test_every_allowed_file_still_needs_its_exception():
    trees = dict(python_files())
    stale = [rel for rel in ALLOWED if rel not in trees or not (
        names_used(trees[rel]) & CLIP_SET_LOADERS or imports_pool(trees[rel])
        or rel in ("eval/nceval/devsets.py",))]
    assert not stale, stale


def test_devclips_entry_points_draw_only_the_dev_sets(monkeypatch):
    fake = [SimpleNamespace(name=f"c{i}", family=f"f{i}", content_class="static", dataset="ours",
                            width=640, height=360, fps=30.0, source_kbps=9000.0, frames=150,
                            grade=None) for i in range(4)]
    asked = []

    def clips(which=devsets.ACTIVE):
        asked.append(which)
        return fake
    monkeypatch.setattr(devsets, "clips", clips)
    monkeypatch.setattr(devsets, "admitted", lambda which=None: frozenset(c.name for c in fake))
    assert {c.name for c in devclips.load_dev_set()} == {c.name for c in fake}
    assert {e["name"] for e in devclips.dev_set_entries()} == {c.name for c in fake}
    assert len(devclips.day_sample(3, "2026-12-10")) == 3
    assert devclips.load_dev_set(devsets.CONFIRMATION) == fake
    assert asked[0] == devsets.ACTIVE and devsets.CONFIRMATION in asked
    monkeypatch.setattr(devsets, "admitted", lambda which=None: frozenset())
    with pytest.raises(SystemExit, match="not dev-set clips"):
        devclips.day_sample(3, "2026-12-10")


def test_trainers_refuse_clips_that_are_not_dev_a(monkeypatch):
    monkeypatch.setattr(devsets, "admitted", lambda which=None: frozenset({"twin"}))
    devsets.require_active(["twin", "twin-dup4", "twin-dup4n1p5", "twin-w600"], "labels")
    with pytest.raises(SystemExit, match="not dev-A clips"):
        devsets.require_active(["twin", "pool_bodycam_antare_pub_garden"], "labels")

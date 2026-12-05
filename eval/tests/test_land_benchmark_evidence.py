"""tools/dev/land_benchmark_evidence.py through land.sh on test_land's toy repository: a
stream-changing change lands only with a recorded, passing paired curve check on the
benchmark history clips for its exact identity; Exact: and docs-only changes are exempt; the
owner's override is logged. The curvecheck JSON is a fixture in the shape of a real run
(~/nanocodec-data/scratch/chunk1/curvecheck/h264.json): no encodes."""

from __future__ import annotations

import json
import subprocess
import sys
from pathlib import Path

from test_land import LAND_TIMEOUT_SECONDS, REPO, git, land, toy  # noqa: F401  (toy: fixture)

sys.path.insert(0, str(REPO / "tools" / "dev"))
import land_benchmark_evidence as evidence  # noqa: E402

TOOL = "tools/dev/land_benchmark_evidence.py"
CLIPS = ("ho_wm_drone_drone_video_of_j_neda_manor_july_2021", "ho_epic_kitchens_p11_107",
         "ho_wm_texture_yellowstone_lower_falls_20190716_085646_")
FAMILIES = ("fast", "fast~k600", "medium")


def change(toy, name: str, path: str, message: str | None = None) -> Path:
    """A branch `name` whose one commit writes `path` (directories made)."""
    tmp, repo, env = toy
    tree = tmp / name
    git(repo, "worktree", "add", "-q", "-b", name, str(tree), "integ")
    (tree / path).parent.mkdir(parents=True, exist_ok=True)
    (tree / path).write_text(f"{name}\n")
    git(tree, "add", "-A")
    subprocess.run(["git", "commit", "-qm", message or name], cwd=tree, env=env, check=True)
    return tree


def curvecheck_json(tree: Path, codec: str = "h264", worse: dict | None = None) -> Path:
    """A paired curvecheck run on `tree`'s HEAD against its merge base: every clip -0.5 %
    paired except `worse` ({(family, clip): paired %})."""
    worse = worse or {}
    head, base = git(tree, "rev-parse", "HEAD"), git(tree, "merge-base", "integ", "HEAD")
    families = {}
    for preset in FAMILIES:
        family = f"nanocodec-{codec}@{preset}"
        clips = {clip: {"verdict": "within", "j": 1.0, "low": 1.0, "high": 1.0, "rung": 500,
                        "main": {"verdict": "within", "j": 1.5, "low": 1.5, "high": 1.5,
                                 "rung": 500, "missing": False},
                        "paired": worse.get((preset, clip), -0.5)} for clip in CLIPS}
        families[family] = {"verdict": "PASS", "over_limit": [], "not_judged": [],
                            "main_missing": [], "decided": len(clips), "clips": clips}
    out = tree.parent / f"curvecheck-{tree.name}-{codec}.json"
    out.write_text(json.dumps({
        "verdict": "PASS", "limit_pct": 4.0, "families": families,
        "candidate": f"/builds/{head[:8]}/nanocodec", "main": f"/builds/{base[:8]}/nanocodec",
        "baseline": "2026-12-02"}))
    return out


def tool(toy, tree: Path, *args: str) -> subprocess.CompletedProcess:
    _, _, env = toy
    return subprocess.run(["python3", TOOL, *args], cwd=tree, env=env, text=True,
                          capture_output=True)


def record(toy, tree: Path, *runs: Path) -> None:
    done = tool(toy, tree, "record", *(a for r in runs for a in ("--json", str(r))))
    assert done.returncode == 0, done.stderr


def landed(toy) -> str:
    _, repo, _ = toy
    return git(repo, "log", "-1", "--format=%s", "integ")


def test_a_stream_change_without_evidence_is_refused_with_the_commands(toy):
    tree = change(toy, "nogo", "crates/nc-h264/src/lib.rs")
    [result] = land(toy, [tree])
    assert result.returncode != 0
    assert "no benchmark evidence is recorded for this exact change (needs h264)" in result.stdout
    assert "nceval.curvecheck run --commit" in result.stdout and "--codec h264" in result.stdout
    assert "land_benchmark_evidence.py record --json" in result.stdout
    assert landed(toy) == "base"


def test_a_passing_record_lands(toy):
    tree = change(toy, "good", "crates/nc-encoder/presets/h264/fast.toml",
                  "good\n\nPriced: cpu-summary.json")
    record(toy, tree, curvecheck_json(tree))
    [result] = land(toy, [tree])
    assert result.returncode == 0, result.stdout
    assert landed(toy) == "good"


def test_one_clip_at_plus_12_is_refused_naming_it(toy):
    clip = CLIPS[0]
    tree = change(toy, "tail", "crates/nc-h264/src/lib.rs")
    record(toy, tree, curvecheck_json(tree, worse={("fast", clip): 12.0}))
    [result] = land(toy, [tree])
    assert result.returncode != 0
    assert f"h264 {clip}: worse than +10 % at a family" in result.stdout
    assert "nanocodec-h264@fast +12.00 %" in result.stdout
    assert landed(toy) == "base"


def test_a_shared_crate_needs_every_codec(toy):
    tree = change(toy, "shared", "crates/nc-dsp/src/lib.rs")
    assert tool(toy, tree, "codecs", "--target", "integ").stdout.split() == list(evidence.CODECS)
    record(toy, tree, curvecheck_json(tree, "h264"))
    [result] = land(toy, [tree])
    assert result.returncode != 0
    assert "no benchmark evidence for hevc, av1, vp9, av2, vvc" in result.stdout


def test_an_edit_after_recording_is_refused(toy):
    _, _, env = toy
    tree = change(toy, "edited", "crates/nc-h264/src/lib.rs")
    record(toy, tree, curvecheck_json(tree))
    subprocess.run(["git", "commit", "-q", "--amend", "-m", "edited, reworded"], cwd=tree,
                   env=env, check=True)
    [result] = land(toy, [tree])  # reviewed again: only the evidence is stale
    assert result.returncode != 0
    assert "no benchmark evidence is recorded for this exact change" in result.stdout
    assert landed(toy) == "base"


def test_exact_and_docs_only_changes_are_exempt(toy):
    exact = change(toy, "exact", "crates/nc-h264/src/lib.rs",
                   "faster loop\n\nExact: preset_identity, all presets identical")
    docs = change(toy, "docs", "docs/notes.md")
    crate_tests = change(toy, "crate-tests", "crates/nc-hevc/tests/syntax.rs")
    results = land(toy, [exact, docs, crate_tests])
    assert [r.returncode for r in results] == [0, 0, 0], [r.stdout for r in results]


def test_an_accepted_outlier_needs_the_owner_override(toy):
    tree = change(toy, "outlier", "crates/nc-h264/src/lib.rs",
                  f"x\n\nAccepted-outlier: {CLIPS[0]} h264 owner said so")
    record(toy, tree, curvecheck_json(tree))
    [result] = land(toy, [tree])
    assert result.returncode != 0 and "only the owner's override may" in result.stdout


def test_the_owner_override_is_logged_with_the_refusal_and_outliers(toy):
    tmp, _, env = toy
    clip = CLIPS[0]
    tree = change(toy, "overridden", "crates/nc-h264/src/lib.rs",
                  f"x\n\nAccepted-outlier: {clip} h264 drone tail accepted")
    record(toy, tree, curvecheck_json(tree, worse={("fast", clip): 15.0}))
    identity = subprocess.run(["python3", "tools/dev/review_record.py", "id"], cwd=tree,
                              env=env, capture_output=True, text=True, check=True).stdout.strip()
    owner = subprocess.run(["script", "-qec", "bash tools/dev/land.sh --owner-override "
                            "'drone tail, owner'", "/dev/null"], cwd=tree, env=env, text=True,
                           input=identity[:12] + "\n", capture_output=True,
                           timeout=LAND_TIMEOUT_SECONDS)
    assert owner.returncode == 0, owner.stdout
    [line] = (tmp / "data/run/benchmark-evidence/overrides.log").read_text().splitlines()
    logged = json.loads(line)
    assert logged["reason"] == "drone tail, owner" and logged["identity"] == identity
    assert logged["accepted_outliers"] == [f"Accepted-outlier: {clip} h264 drone tail accepted"]
    assert any(clip in why for why in logged["refusal"])
    assert landed(toy) == "x"


def test_the_tail_rule():
    clip = "drone"
    two_families = {"a": {clip: 6.0, "k": -1.0}, "b": {clip: 5.5, "k": -1.0},
                    "c": {clip: -9.0, "k": -1.0}}
    assert [f.split(":")[0] for f in evidence.tail_failures("av1", two_families)] == \
        ["av1 drone"]
    one_family = {"a": {clip: 6.0, "k": -5.0}, "b": {clip: 4.0, "k": -5.0}}
    assert evidence.tail_failures("av1", one_family) == []
    mean = {"a": {"x": 0.8, "y": 0.4, "z": None}}
    assert evidence.tail_failures("av1", mean) == \
        ["av1: mean paired delta +0.60 % over 2 clip points, above +0.5 %"]

"""tools/dev/land_benchmark_evidence.py through land.sh on test_land's toy repository: a
stream-changing change lands only with a complete, paired curve check on the benchmark
history clips that passes the tail rule, recorded for its exact identity on its landing base;
an Exact: change needs an identity proof; docs-only changes are exempt; the owner's override is
logged. The curvecheck JSON is a fixture in the shape curvecheck.py writes (its own
provenance and writer are used for the printed command's test); the history plan comes from
a stub of `curvecheck.py expected`. Real-data tests use today's saved H.264 result when
present. No encodes."""

from __future__ import annotations

import hashlib
import json
import shlex
import subprocess
import sys
from pathlib import Path

import pytest

from test_land import LAND_TIMEOUT_SECONDS, REPO, git, land, toy  # noqa: F401  (toy: fixture)

sys.path.insert(0, str(REPO / "tools" / "dev"))
import land_benchmark_evidence as evidence  # noqa: E402

TOOL = "tools/dev/land_benchmark_evidence.py"
CLIPS = ("ho_wm_drone_drone_video_of_j_neda_manor_july_2021", "ho_epic_kitchens_p11_107",
         "ho_wm_texture_yellowstone_lower_falls_20190716_085646_")
PRESETS = ("fast", "fast~k600", "medium")
WINDOWS = [150, 600]
REAL_H264 = Path.home() / "nanocodec-data/scratch/chunk1/curvecheck/h264.json"


@pytest.fixture
def gate(toy):
    """The toy with the gate's tools stubbed: the history plan (PRESETS x CLIPS x WINDOWS
    for any codec) and preset_identity (exit status from the file `identity-exit`)."""
    tmp, repo, env = toy
    plan = tmp / "curvecheck-stub.py"
    plan.write_text(
        "import json, sys\n"
        "codec = sys.argv[sys.argv.index('--codec') + 1]\n"
        f"print(json.dumps({{f'nanocodec-{{codec}}@{{p}}': {{c: {WINDOWS} for c in {CLIPS}}}"
        f" for p in {PRESETS}}}))\n")
    identity = tmp / "identity-stub.py"
    identity.write_text("import pathlib, sys\nprint('preset_identity:', sys.argv[1:])\n"
                        f"sys.exit(int(pathlib.Path('{tmp}/identity-exit').read_text()))\n")
    env.update(NC_CURVECHECK_TOOL=str(plan), NC_PRESET_IDENTITY_TOOL=str(identity))
    return toy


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


def cached_build(toy, commit: str) -> Path:
    """The build cache's build of `commit` (tools/dev/build_cache.py's layout)."""
    tmp, _, _ = toy
    directory = tmp / "data/charts/builds" / commit[:8]
    directory.mkdir(parents=True, exist_ok=True)
    (directory / "COMMIT").write_text(commit[:8])
    (directory / "nanocodec").write_text(f"the encoder built from {commit}\n")
    return directory / "nanocodec"


def families(codec: str, worse: dict, unpaired: tuple = (), metric: dict | None = None) -> dict:
    """Every planned family and clip with paired points: -0.5 % J except `worse` ({(preset,
    clip): J}), no pair for `unpaired` ((preset, clip)), `metric` ({(preset, clip): psnr %})."""
    metric = metric or {}
    out = {}
    for preset in PRESETS:
        clips = {}
        for clip in CLIPS:
            j = None if (preset, clip) in unpaired else worse.get((preset, clip), -0.5)
            psnr = metric.get((preset, clip), j)
            clips[clip] = {
                "verdict": "within", "j": 1.0, "rung": 500,
                "points": [{"rung": 500, "windows": {str(w): {} for w in WINDOWS}}],
                "main": {"verdict": "within", "j": 1.5, "rung": 500, "missing": False},
                "paired_points": [{"rung": 500, "j": j, "identical": False,
                                   "metrics": {"psnr_yuv": psnr, "vmaf_v1": j, "ms_ssim": j}}]}
        out[f"nanocodec-{codec}@{preset}"] = {"verdict": "PASS", "over_limit": [],
                                              "not_judged": [], "main_missing": [],
                                              "clips": clips}
    return out


def curvecheck_json(toy, tree: Path, codec: str = "h264", worse: dict | None = None,
                    **shape) -> Path:
    """A complete paired curvecheck result of `tree`'s HEAD against its merge base, both
    measured with the build cache's builds."""
    head, base = git(tree, "rev-parse", "HEAD"), git(tree, "merge-base", "integ", "HEAD")
    sides = {side: cached_build(toy, commit) for side, commit in (("candidate", head),
                                                                   ("main", base))}
    out = tree.parent / f"curvecheck-{tree.name}-{codec}.json"
    out.write_text(json.dumps({
        "verdict": "PASS", "baseline": evidence.APPROVED_BASELINE,
        "families": families(codec, worse or {}, **shape),
        "selection": {"codec": [codec], "preset": None, "all": True, "clips": 12,
                      "single_key": True},
        **{f"{side}_{k}": v for side, path in sides.items() for k, v in (
            ("binary", str(path)), ("sha256", hashlib.sha256(path.read_bytes()).hexdigest()))},
        "candidate_commit": head, "main_commit": base}))
    return out


def tool(toy, tree: Path, *args: str) -> subprocess.CompletedProcess:
    _, _, env = toy
    return subprocess.run(["python3", TOOL, *args], cwd=tree, env=env, text=True,
                          capture_output=True)


def record(toy, tree: Path, *runs: Path) -> subprocess.CompletedProcess:
    done = tool(toy, tree, "record", *(a for r in runs for a in ("--json", str(r))))
    assert done.returncode == 0, done.stderr
    return done


def landed(toy) -> str:
    _, repo, _ = toy
    return git(repo, "log", "-1", "--format=%s", "integ")


def commit_on_integ(toy, path: str) -> None:
    _, repo, env = toy
    (repo / path).parent.mkdir(parents=True, exist_ok=True)
    (repo / path).write_text("upstream\n")
    git(repo, "add", "-A")
    subprocess.run(["git", "commit", "-qm", f"upstream {path}"], cwd=repo, env=env, check=True)


def test_a_stream_change_without_evidence_is_refused_with_the_commands(gate):
    tree = change(gate, "nogo", "crates/nc-h264/src/lib.rs")
    [result] = land(gate, [tree])
    assert result.returncode != 0
    assert "no benchmark evidence is recorded for this exact change (needs h264)" in result.stdout
    assert "nceval.curvecheck run --commit" in result.stdout and "--codec h264" in result.stdout
    assert "--all" in result.stdout and f"--baseline {evidence.APPROVED_BASELINE}" in result.stdout
    assert landed(gate) == "base"


def test_the_printed_command_yields_a_result_the_recorder_takes(gate, monkeypatch):
    """Astra 2026-12-05, 3: the printed command's own arguments, parsed by curvecheck's
    parser, through curvecheck's provenance and writer (only the encodes are left out), then
    the printed record command, run literally."""
    sys.path.insert(0, str(REPO / "tools" / "bench"))
    import curvecheck
    tmp, _, env = gate
    tree = change(gate, "printed", "crates/nc-h264/src/lib.rs")
    [result] = land(gate, [tree])
    printed = [line.strip() for line in result.stdout.splitlines()]
    measure = next(line for line in printed if "nceval.curvecheck run" in line)
    record_line = next(line for line in printed if line.startswith(
        "python3 tools/dev/land_benchmark_evidence.py record "))
    argv = shlex.split(measure.split("&& ", 1)[1].rstrip(")"))
    a = curvecheck.parser().parse_args(argv[argv.index("run"):])
    monkeypatch.chdir(tree)
    binaries = {"cand": cached_build(gate, git(tree, "rev-parse", a.commit)),
                "main": cached_build(gate, git(tree, "rev-parse", a.main))}
    builds = {tag: hashlib.sha256(b.read_bytes()).hexdigest() for tag, b in binaries.items()}
    made = {**curvecheck.provenance(a, binaries, builds), "baseline": a.baseline,
            "families": families(a.codec[0], {})}
    assert not a.json.parent.exists()  # a fresh installation: the writer makes it
    curvecheck.write_json(a.json, made)
    done = subprocess.run(shlex.split(record_line), cwd=tree, env=env, text=True,
                          capture_output=True)
    assert done.returncode == 0, done.stderr
    [again] = land(gate, [tree])
    assert again.returncode == 0, again.stdout


def test_a_passing_record_lands(gate):
    tree = change(gate, "good", "crates/nc-encoder/presets/h264/fast.toml",
                  "good\n\nPriced: cpu-summary.json")
    record(gate, tree, curvecheck_json(gate, tree))
    [result] = land(gate, [tree])
    assert result.returncode == 0, result.stdout
    assert landed(gate) == "good"


def test_one_clip_at_plus_12_is_refused_naming_it(gate):
    clip = CLIPS[0]
    tree = change(gate, "tail", "crates/nc-h264/src/lib.rs")
    record(gate, tree, curvecheck_json(gate, tree, worse={("fast", clip): 12.0}))
    [result] = land(gate, [tree])
    assert result.returncode != 0
    assert f"h264 {clip}: worse than +10 % in a family" in result.stdout
    assert "nanocodec-h264@fast@500 +12.00 %" in result.stdout
    assert landed(gate) == "base"


def test_an_unpaired_clip_is_a_failure_not_a_skip(gate):
    clip = CLIPS[1]
    tree = change(gate, "unpaired", "crates/nc-h264/src/lib.rs")
    record(gate, tree, curvecheck_json(gate, tree, unpaired=(("medium", clip),)))
    [result] = land(gate, [tree])
    assert result.returncode != 0
    assert f"h264 {clip}: no finite paired figure in nanocodec-h264@medium" in result.stdout


def test_one_metric_at_one_rate_point_is_refused(gate):
    clip = CLIPS[2]
    tree = change(gate, "metric", "crates/nc-h264/src/lib.rs")
    record(gate, tree, curvecheck_json(gate, tree, metric={("fast~k600", clip): 16.0}))
    [result] = land(gate, [tree])
    assert result.returncode != 0
    assert f"h264 {clip}: psnr_yuv +16.00 % at nanocodec-h264@fast~k600 rung 500" in result.stdout


def test_a_partial_draw_or_foreign_build_is_not_recorded(gate):
    tree = change(gate, "partial", "crates/nc-h264/src/lib.rs")
    run = curvecheck_json(gate, tree)
    full = json.loads(run.read_text())
    for name, edit in (
            ("one preset", {"families": {"nanocodec-h264@fast": full["families"][
                "nanocodec-h264@fast"]}}),
            ("12-clip draw", {"selection": {**full["selection"], "all": False}}),
            ("other baseline", {"baseline": "2026-12-01"}),
            ("older main", {"main_commit": git(tree, "rev-parse", "HEAD")}),
            ("other binary", {"candidate_sha256": "0" * 64})):
        run.write_text(json.dumps({**full, **edit}))
        done = tool(gate, tree, "record", "--json", str(run))
        assert done.returncode != 0 and "refused" in done.stderr, name


def test_a_shared_crate_the_cli_or_a_build_input_needs_every_codec(gate):
    for name, path in (("shared", "crates/nc-dsp/src/lib.rs"),
                       ("cli", "crates/nc-cli/src/main.rs"), ("lock", "Cargo.lock"),
                       ("fair", "docs/benchmark-fairness.toml"),
                       ("newpresets", "crates/nc-encoder/presets/shared/x.toml")):
        tree = change(gate, name, path)
        assert tool(gate, tree, "codecs", "--target", "integ").stdout.split() == \
            list(evidence.CODECS), name


def test_an_edit_after_recording_is_refused(gate):
    _, _, env = gate
    tree = change(gate, "edited", "crates/nc-h264/src/lib.rs")
    record(gate, tree, curvecheck_json(gate, tree))
    subprocess.run(["git", "commit", "-q", "--amend", "-m", "edited, reworded"], cwd=tree,
                   env=env, check=True)
    [result] = land(gate, [tree])  # reviewed again: only the evidence is stale
    assert result.returncode != 0
    assert "no benchmark evidence is recorded for this exact change" in result.stdout


def test_main_moving_in_stream_paths_needs_a_new_measurement(gate):
    docs = change(gate, "after-docs", "crates/nc-h264/src/lib.rs")
    record(gate, docs, curvecheck_json(gate, docs))
    commit_on_integ(gate, "docs/upstream.md")
    [result] = land(gate, [docs])
    assert result.returncode == 0, result.stdout
    moved = change(gate, "after-code", "crates/nc-h264/src/other.rs")
    record(gate, moved, curvecheck_json(gate, moved))
    commit_on_integ(gate, "crates/nc-dsp/src/upstream.rs")
    [result] = land(gate, [moved])
    assert result.returncode != 0 and "main moved since it was measured" in result.stdout


def test_exact_needs_the_identity_proof_and_docs_are_exempt(gate):
    tmp, _, _ = gate
    exact = change(gate, "exact", "crates/nc-h264/src/lib.rs",
                   "faster loop\n\nExact: preset_identity, all presets identical")
    [bare] = land(gate, [exact])
    assert bare.returncode != 0 and "record-exact" in bare.stdout
    (tmp / "identity-exit").write_text("1")
    assert tool(gate, exact, "record-exact", "--target", "integ").returncode != 0
    (tmp / "identity-exit").write_text("0")
    proved = tool(gate, exact, "record-exact", "--target", "integ")
    assert proved.returncode == 0 and "--codecs', 'h264'" in proved.stdout, proved.stderr
    docs = change(gate, "docs", "docs/notes.md")
    crate_tests = change(gate, "crate-tests", "crates/nc-hevc/tests/syntax.rs")
    results = land(gate, [exact, docs, crate_tests])
    assert [r.returncode for r in results] == [0, 0, 0], [r.stdout for r in results]


def test_an_accepted_outlier_needs_the_owner_override(gate):
    tree = change(gate, "outlier", "crates/nc-h264/src/lib.rs",
                  f"x\n\nAccepted-outlier: {CLIPS[0]} h264 owner said so")
    record(gate, tree, curvecheck_json(gate, tree))
    [result] = land(gate, [tree])
    assert result.returncode != 0 and "only the owner's override may" in result.stdout


def test_the_owner_override_is_logged_with_the_refusal_and_outliers(gate):
    tmp, _, env = gate
    clip = CLIPS[0]
    tree = change(gate, "overridden", "crates/nc-h264/src/lib.rs",
                  f"x\n\nAccepted-outlier: {clip} h264 drone tail accepted")
    record(gate, tree, curvecheck_json(gate, tree, worse={("fast", clip): 15.0}))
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
    assert landed(gate) == "x"


def test_the_tail_rule():
    point = lambda j: [{"rung": 500, "j": j, "metrics": {}}]  # noqa: E731
    two = {"a": {"drone": point(6.0), "k": point(-5.0)}, "b": {"drone": point(5.5),
                                                               "k": point(-5.0)}}
    assert [f.split(":")[0] for f in evidence.tail_failures("av1", two)] == ["av1 drone"]
    one = {"a": {"drone": point(6.0), "k": point(-5.0)}, "b": {"drone": point(4.0),
                                                               "k": point(-5.0)}}
    assert evidence.tail_failures("av1", one) == []
    mean = {"a": {"x": point(0.8), "y": point(0.4)}}
    assert evidence.tail_failures("av1", mean) == \
        ["av1: mean paired J +0.60 % over 2 rate points, above +0.5 %"]
    nan = {"a": {"x": point(float("nan"))}}
    assert "unevidenced" in evidence.tail_failures("av1", nan)[0]


@pytest.mark.skipif(not REAL_H264.exists(), reason="today's saved H.264 curve check")
def test_the_real_full_result_covers_the_plan_and_its_one_preset_subset_does_not():
    """Astra 2026-12-05, 1: the plan rebuilt from the approved baseline (curvecheck.py
    expected, the real one) against today's saved complete H.264 result and its Fast-only
    subset (which, before, passed the tail rule on the same data)."""
    full = json.loads(REAL_H264.read_text())
    expected = evidence.expected_keys("h264")
    assert evidence.coverage(full, expected) == []
    subset = {**full, "families": {"nanocodec-h264@fast": full["families"][
        "nanocodec-h264@fast"]}}
    assert evidence.coverage(subset, expected)[0].startswith("families differ")


@pytest.mark.skipif(not REAL_H264.exists(), reason="today's saved H.264 curve check")
def test_selftest_identical_builds_pass_on_a_real_result():
    done = subprocess.run(["python3", str(REPO / TOOL), "selftest", "--json", str(REAL_H264)],
                          capture_output=True, text=True)
    assert done.returncode == 0 and "selftest: PASS" in done.stdout, done.stdout

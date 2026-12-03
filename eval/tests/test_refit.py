"""nceval.refit: the family split, dataset states, the validation gate (a poor target is
refused and never emitted), and the MV-oracle model's arithmetic (unit conversion, vector bits,
the grid's cumulative sums against the direct evaluation, the front)."""
import subprocess
from argparse import Namespace
from pathlib import Path

import numpy as np

from nceval import refit, refit_mv, tune_spsa

REPO = Path(__file__).resolve().parents[2]


def test_the_split_is_the_spsa_hash_and_keeps_each_family_on_one_side():
    for family in ("mot20-06", "bdd-pan", "vidyo", "x"):
        spsa = tune_spsa.half_of(family, "s")
        assert refit.half_of(family, "s") == (refit.FIT if spsa == tune_spsa.STEER
                                              else refit.CHECK)
    clips = [{"name": f"{f}-{i}", "family": f} for f in "abcdefgh" for i in range(3)]
    halves = refit.split(clips, "seed")
    for clip in clips:
        same = [c for c in clips if c["family"] == clip["family"]]
        side = refit.FIT if clip in halves[refit.FIT] else refit.CHECK
        assert all(c in halves[side] for c in same)
    assert refit.split(clips, "seed") == halves


def head() -> str:
    return subprocess.run(["git", "rev-parse", "HEAD"], cwd=REPO, capture_output=True,
                          text=True, check=True).stdout.strip()


def test_dataset_states(tmp_path):
    commit = head()
    ds = lambda path, **kw: refit.Dataset("d", path, commit, ("eval",), "cmd", "1 min", **kw)
    assert refit.dataset_status(ds(tmp_path / "none"), commit)["state"] == "missing"
    assert refit.dataset_status(ds(tmp_path), commit)["state"] == "incomplete"
    (tmp_path / "README.md").write_text("x")
    assert refit.dataset_status(ds(tmp_path), commit)["state"] == "current"
    assert refit.dataset_status(ds(tmp_path, expect=("*.npz", 2)), commit)["state"] \
        == "incomplete"
    older = refit.Dataset("d", tmp_path, f"{commit}~30", ("eval",), "cmd", "1 min")
    assert refit.dataset_status(older, commit)["state"] in ("stale", "current")


def model(evaluate=None) -> refit.Model:
    evaluate = evaluate or (lambda values, data: {
        "objective": values["p"], "cost": 1.0, "per_clip": {c: (values["p"], 1.0)
                                                           for c in data}})
    return refit.Model(load=lambda t, a, clips: {c["name"]: 0 for c in clips},
                       fit=lambda t, data: [{"label": "f", "values": {"p": 2.0}}],
                       evaluate=evaluate,
                       shipped=[{"label": "s", "reference": True, "values": {"p": 1.0}}],
                       objective="o", cost="c",
                       emit=lambda r: [("h264", "medium", {"p": 2.0}, "n")], minutes=0)


def target(r: float | None) -> refit.Target:
    measure = None if r is None else (lambda t, data: {"r": r, "detail": f"r {r}"})
    return refit.Target("t", "s", ("p",), ("d",), "g", "o", "f", "u", "m",
                        refit.Validation("how", 0.7, measure), model())


def fit(r, tmp_path, monkeypatch):
    (tmp_path / "README.md").write_text("x")
    monkeypatch.setitem(refit.DATASETS, "d",
                        refit.Dataset("d", tmp_path, head(), ("eval",), "c", "1"))
    clips = [{"name": f"c{i}", "family": f"f{i}", "content_class": "crowd"} for i in range(8)]
    t = target(r)
    monkeypatch.setitem(refit.TARGETS, "t", t)
    return refit.run_fit(t, Namespace(diagnostic=False), clips, "seed", head())


def test_a_poor_validation_is_refused_and_never_emitted(tmp_path, monkeypatch):
    result = fit(0.3, tmp_path, monkeypatch)
    assert result["validation"]["state"] == refit.POOR and "points" not in result
    assert "REFUSED" in "\n".join(refit.format_fit(result, target(0.3).model))
    lines = refit.emit_lines([result], allow_stale=True)
    assert not any(line.startswith("p=") for line in lines)


def test_a_missing_validation_fits_flagged_and_emits_with_its_screen(tmp_path, monkeypatch):
    result = fit(None, tmp_path, monkeypatch)
    assert result["validation"]["state"] == refit.MISSING
    kinds = {p["kind"] for p in result["points"]}
    assert kinds == {"shipped", "fitted"}
    assert result["points"][1]["metrics"][refit.CHECK]["objective"] == 2.0
    lines = refit.emit_lines([result], allow_stale=False)
    assert "p=2" in lines
    assert any("first validation" in line for line in lines)
    assert any("pool_ab.py run" in line for line in lines)
    text = "\n".join(refit.format_fit(result, target(None).model))
    assert "per content class" in text and "worst check clips" in text


def test_an_ok_validation_passes(tmp_path, monkeypatch):
    assert fit(0.9, tmp_path, monkeypatch)["validation"]["state"] == refit.OK


def test_stale_datasets_emit_only_when_allowed(tmp_path, monkeypatch):
    result = fit(None, tmp_path, monkeypatch)
    result["datasets"]["d"]["state"] = "stale"
    assert "p=2" not in refit.emit_lines([result], allow_stale=False)
    assert "p=2" in refit.emit_lines([result], allow_stale=True)


def test_the_registry_is_consistent():
    sets, targets = refit.registry()
    assert {"analysis-zero-gates", "skip-accept", "propagation-forecast",
            "structure-limits", "lambda-calibration", "planner-cost-model"} <= set(targets)
    for t in targets.values():
        assert set(t.datasets) <= set(sets)
        assert t.model is not None or t.needs, t.name
        assert t.parameters and t.validation.how


def test_gate_units_round_trip_and_match_the_old_gates():
    for luma, level in ((1.0, 0.5), (4 / 3, 5 / 6), (2.0, 1.5), (0.0, 0.0), (0.5, 0.25)):
        assert np.isclose(refit_mv.level_of_luma(luma), level)
        assert np.isclose(refit_mv.luma_of_level(level), luma)


def test_vector_bits_are_h264_mvd_bins():
    bins = refit_mv.mvd_bins(np.array([0, 1, -1, 8, 9, 17, 100]))
    # 1 for zero; |d| + 2 below 9; 9 + 2 log2((|d| - 9) / 8 + 1) + 4 + 1 above
    assert bins.tolist() == [1, 3, 3, 10, 14, 16, 20]
    assert refit_mv.vector_bits(np.array([[1, 0]]), np.array([[0, 0]]))[0] == 6 + 1


def synthetic(n: int = 400, seed: int = 0) -> dict:
    rng = np.random.default_rng(seed)
    oracle = rng.uniform(100, 200, n)
    return {"gated": rng.uniform(0, 6, n), "fixed": rng.random(n) < 0.1, "oracle": oracle,
            "zero": oracle + rng.uniform(0, 400, n), "window": oracle + rng.uniform(0, 100, n),
            "window_high": oracle + rng.uniform(0, 50, n),
            "hierarchical": oracle + rng.uniform(0, 30, n),
            "refined": oracle[:, None] + rng.uniform(0, 30, (n, len(refit_mv.RADII)))}


def test_the_grid_matches_the_direct_evaluation():
    data = {"a": synthetic(seed=1), "b": synthetic(seed=2)}
    pairs, objective, cost = refit_mv.gate_grid(data, "window")
    for i in (0, 7, len(pairs) // 2, len(pairs) - 1):
        direct = refit_mv.evaluate_gates(refit_mv.gate_values(*pairs[i]), data)
        assert np.isclose(direct["objective"], objective[i])
        assert np.isclose(direct["cost"], cost[i])
    idx = refit_mv.front(objective, cost)
    assert np.all(np.diff(cost[idx]) >= 0) and np.all(np.diff(objective[idx]) < 0)


def test_closed_gates_search_everything_and_open_gates_nothing():
    data = {"a": synthetic()}
    closed = refit_mv.evaluate_gates(refit_mv.gate_values(0, 0), data)
    d = data["a"]
    free = ~d["fixed"]
    assert np.isclose(closed["cost"], refit_mv.POSITIONS_HIERARCHICAL * free.mean())
    wide = refit_mv.evaluate_gates(refit_mv.gate_values(100, 100), data)
    assert wide["cost"] == 0

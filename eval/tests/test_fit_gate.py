"""tools/dev/fit_gate.py: the loss accounting of a gate (trials run, J lost, misses, score), the
sampled rows' weights, the dump reader and the fit's report."""
import json
import sys
from pathlib import Path
from types import SimpleNamespace

import numpy as np

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "tools" / "dev"))
import fit_gate  # noqa: E402

INTRA = fit_gate.DECISIONS["intra"]


def rows(**overrides):
    """Four 16x16 trials: two pay (loss 10 and 30), two do not; full-decision J 100 each."""
    base = {
        "log2": np.full(4, 4, dtype=np.uint8),
        "loss": np.array([10.0, 0.0, 30.0, 0.0]),
        "inter_cost": np.array([110.0, 100.0, 130.0, 100.0]),
        "residual": np.array([5000.0, 100.0, 300.0, 20000.0]),
        "source_energy": np.array([1000.0, 5000.0, 50.0, 30000.0]),
        "source_mae": np.array([400, 1100, 90, 2500], dtype=np.uint32),
        "inter_sad": np.array([1000, 150, 250, 2000], dtype=np.uint32),
        "lambda": np.full(4, 10.0),
        "gate_open": np.array([1, 0, 0, 1], dtype=np.uint8),
        "weight": np.ones(4),
    }
    base.update(overrides)
    return base


def test_a_gate_loses_the_loss_of_the_wins_it_skips_as_a_share_of_the_full_j():
    r = rows()
    got = fit_gate.evaluate(r, r["gate_open"].astype(bool), INTRA, trial_cpu_pct=2.0, k=0.5)
    assert got["run_pct"] == 50.0
    assert got["j_lost_pct"] == 30.0 / 400 * 100  # the 30 skipped, of 4 x 100
    assert got["miss_pct"] == 50.0
    assert got["score"] == got["j_lost_pct"] + 0.5 * 2.0 * 0.5


def test_trying_everywhere_loses_nothing_and_never_trying_loses_every_win():
    r = rows()
    everywhere = fit_gate.evaluate(r, np.ones(4, dtype=bool), INTRA, 1.0, 1.0)
    assert everywhere["j_lost_pct"] == 0.0 and everywhere["run_pct"] == 100.0
    never = fit_gate.evaluate(r, np.zeros(4, dtype=bool), INTRA, 1.0, 1.0)
    assert never["j_lost_pct"] == 40.0 / 400 * 100 and never["miss_pct"] == 100.0


def test_weights_count_sampled_rows_back():
    r = rows(weight=np.array([1.0, 10.0, 1.0, 10.0]))
    got = fit_gate.evaluate(r, np.array([True, False, True, False]), INTRA, 0.0, 0.0)
    assert got["run_pct"] == 2 / 22 * 100


def test_the_forms_follow_their_rules():
    r = rows()
    forms = {f.name: f for f in INTRA.forms}
    assert list(forms["absolute"].tries(r, 16)) == [True, False, False, True]
    assert list(forms["relative"].tries(r, 1)) == [True, False, True, False]
    # TMN: intra where A < SAD - 500 per 16x16.
    assert list(forms["tmn"].tries(r, 500)) == [True, False, False, False]
    assert list(forms["tmn"].tries(r, 0)) == [True, False, True, False]


def test_sampling_keeps_every_win_and_weights_the_rest():
    r = {k: np.repeat(v, 250) for k, v in rows().items()}
    kept = fit_gate.sampled(r, INTRA, 0.1, seed=1)
    assert (kept["loss"] > 0).sum() == 500
    assert set(np.unique(kept["weight"])) <= {1.0, 10.0}
    assert abs(kept["weight"].sum() - 1000) < 150


def write_dump(path: Path) -> None:
    """A label dump's frame and leaf columns: frame 1 (layer 1, QP 30) with two leaves, the
    second a static skip without a trial."""
    (path / "frame").mkdir(parents=True)
    (path / "leaf").mkdir()
    np.save(path / "frame" / "index.npy", np.array([0, 1], dtype=np.uint32))
    np.save(path / "frame" / "temporal_layer.npy", np.array([0, 1], dtype=np.uint8))
    np.save(path / "frame" / "quantizer.npy", np.array([28, 30], dtype=np.uint32))
    leaf = {"frame": np.array([1, 1], dtype=np.uint32),
            "log2": np.array([[4, 4], [4, 4]], dtype=np.uint8),
            "qp_offset": np.array([-2, 0], dtype=np.int16),
            "has_intra_trial": np.array([1, 0], dtype=np.uint8)}
    for column in INTRA.columns.values():
        leaf.setdefault(column, np.array([7, 0], dtype=np.float32))
    for name, values in leaf.items():
        np.save(path / "leaf" / f"{name}.npy", values)


def test_the_dump_reader_keeps_trial_rows_with_their_layer_and_quantizer(tmp_path):
    write_dump(tmp_path)
    got = fit_gate.load_rows(tmp_path, INTRA)
    assert got["log2"].tolist() == [4]
    assert got["layer"].tolist() == [1] and got["qp"].tolist() == [28]
    assert got["loss"].tolist() == [7.0]


def test_the_fit_reports_every_form_and_the_best_score(tmp_path):
    np.savez(tmp_path / "c-veryfast-forced-300.npz", **rows(), layer=np.ones(4),
             qp=np.full(4, 30), clip="c", preset="veryfast", layers="forced", rung=300, kbps=300)
    out = tmp_path / "report.json"
    a = SimpleNamespace(decision="intra", directory=tmp_path, k=0.5, trial_cpu_pct=2.0,
                        by=None, select=[], show=3, json=out)
    report = fit_gate.fit(a)
    lines = report["groups"]["all"]["lines"]
    assert lines[0]["form"] == "recorded gate"
    assert {line["form"] for line in lines[1:]} == {f.name for f in INTRA.forms}
    assert report["groups"]["all"]["best"]["score"] == min(line["score"] for line in lines)
    assert json.loads(out.read_text())["decision"] == "intra"

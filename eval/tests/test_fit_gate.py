"""tools/dev/fit_gate.py: the loss accounting of a gate (trials run, J lost, misses, score), the
sampled rows' weights, the dump reader and the fit's report."""
import json
import sys
from pathlib import Path
from types import SimpleNamespace

import numpy as np
import pytest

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


# --- the static decision (tools/dev/fit_gate_static.py) ------------------------------------

import fit_gate_static  # noqa: E402
from pytest import approx  # noqa: E402


def static_raw():
    """Four 16x16 inter leaves at lambda 10: a static skip, a zero-vector skip CU, a coded
    leaf the copy would have cost 50 more J, and a moving leaf."""
    sads = np.array([[40, 20, 6, 20, 10, 3], [80, 30, 8, 30, 12, 4],
                     [120, 40, 10, 40, 16, 5], [4000, 1500, 400, 900, 400, 120]], np.uint32)
    return {
        "sides": np.full((4, 2), 4, np.uint8), "mode": np.array([4, 1, 1, 1], np.uint8),
        "skip": np.array([0, 1, 0, 0], np.uint8),
        "mv": np.array([[0, 0], [0, 0], [0, 0], [8, 0]], np.int16),
        "frame": np.array([1, 1, 1, 1], np.uint32), "qp_offset": np.zeros(4, np.int16),
        "static_block": np.array([1, 1, 1, 0], np.uint8), "sads": sads,
        "limits": np.tile(np.array([10, 5, 16], np.uint32), (4, 1)),
        "low": np.zeros((4, 6), np.uint32), "dead_zones": np.full((4, 2), 2.5, np.float32),
        "step": np.full(4, 8.0, np.float32), "lambda": np.full(4, 10.0, np.float32),
        "copy_error": np.array([100, 200, 300, 9000], np.float32),
        "coded_error": np.array([np.nan, 200, 200, 500], np.float32),
        "coded_bits": np.array([np.nan, 1, 6, 80], np.float32),
        "analysis_sad": np.array([40, 80, 120, 4000], np.uint32),
        "superblock": np.array([0, 0, 1, 1], np.uint32),
        "search": np.array([0, 0, 0, 3], np.uint8),
    }


def static_rows():
    rows = fit_gate_static.derive(static_raw())
    rows["weight"] = np.ones(4)
    return rows


def test_a_static_leafs_loss_is_the_copys_j_over_the_coded_j_and_zero_for_zero_skips():
    rows = static_rows()
    # coded: 200 + 10 * 6 = 260; the copy: 300 + 10.
    assert rows["loss"].tolist() == [0.0, 0.0, 50.0, 9000 + 10 - (500 + 800)]
    assert rows["zero_skip"].tolist() == [True, True, False, False]
    # A static skip's J is its copy's error and one lambda.
    assert rows["coded_j"].tolist() == [110.0, 210.0, 260.0, 1300.0]


def test_a_false_accepts_loss_is_a_share_of_every_leafs_j_not_of_the_decided_leaves():
    rows = static_rows()
    got = fit_gate_static.replay(rows, 1.0, 1.0, "static")
    assert got["offered_pct"] == 75.0
    assert got["accept_pct"] == approx(100.0) and got["false_accept_pct"] == approx(100 / 3)
    assert got["j_lost_pct"] == approx(50 / (110 + 210 + 260 + 1300) * 100)
    # At 0.8 the third leaf (worst 4x4 SAD 10 over a bound of 8) is no longer accepted.
    tighter = fit_gate_static.replay(rows, 0.8, 1.0, "static")
    assert tighter["j_lost_pct"] == 0.0 and tighter["accept_pct"] == approx(200 / 3)
    # At 0.5 the static skip and the skip CU (SADs 6 and 8 over a bound of 5) are rejected
    # though the full path skips them.
    assert fit_gate_static.replay(rows, 0.5, 1.0, "static")["false_reject_pct"] == approx(200 / 3)


def test_the_gates_settle_what_the_cell_sad_implies_and_the_middle_runs_the_test():
    rows = static_rows()
    rows["luma_cell"] = np.array([8, 30, 41, 1500], np.uint32)
    rows["chroma_cell"] = np.array([4, 12, 16, 400], np.uint32)
    got = fit_gate_static.replay(rows, 1.0, 1.0, "static")
    # Bound 10: a cell within it passes luma; over four bounds is rejected unread.
    assert (got["gate_accept_pct"], got["middle_pct"], got["gate_reject_pct"]) \
        == approx((100 / 3, 100 / 3, 100 / 3))


def test_the_accepted_area_is_split_by_what_the_full_path_coded():
    got = fit_gate_static.replay(static_rows(), 8.0, 4.0, "all")
    # Three equal leaves accepted: a static skip and a skip CU, and a coded zero vector.
    assert (got["as_zero_skip_pct"], got["as_zero_coded_pct"], got["as_moving_coded_pct"]) \
        == approx((200 / 3, 100 / 3, 0.0))
    assert got["as_moving_skip_pct"] == 0.0 and got["lost_zero_coded_pct"] > 0.0


def test_offering_every_leaf_tests_the_moving_ones_too():
    rows = static_rows()
    assert fit_gate_static.replay(rows, 8.0, 4.0, "all")["offered_pct"] == 100.0
    assert fit_gate_static.replay(rows, 1.0, 1.0, "all")["accept_pct"] == 75.0


def test_the_fitted_bound_skips_most_within_the_loss_allowed_and_the_summary_checks(tmp_path):
    rows = static_rows()
    rows.update(codec=np.full(4, "av1"), preset=np.full(4, "veryfast"),
                clip=np.full(4, "c"), layer=np.zeros(4, np.uint8))
    a = SimpleNamespace(by=None, level_ir=None, offer="static", max_loss_pct=0.05, gate=1.0,
                        coded_as=False, frames=False,
                        all_lines=False, summary=tmp_path / "kept.json", check=None)
    report = fit_gate_static.fit(rows, a)
    best = report["groups"]["av1 veryfast"]["fitted"]
    assert best["j_lost_pct"] == 0.0 and best["accept_pct"] == approx(100 / 3)
    a.summary, a.check = None, tmp_path / "kept.json"
    fit_gate_static.fit(rows, a)  # reproduces its own summary
    kept = json.loads(a.check.read_text())
    kept["groups"]["av1 veryfast"]["accept_pct"] += 1
    a.check.write_text(json.dumps(kept))
    try:
        fit_gate_static.fit(rows, a)
    except SystemExit as error:
        assert "accept_pct" in str(error)
    else:
        raise AssertionError("a changed replay passed the check")


def test_the_superblock_unit_skips_a_superblock_only_when_every_leaf_passes():
    rows = static_rows()
    rows["group"] = fit_gate_static.superblock_groups(rows)
    rows["whole"] = fit_gate_static.whole_superblocks(rows)
    # Superblock 0 (two leaves that pass) is skipped; superblock 1 holds the moving leaf,
    # so its coded zero-vector leaf, which a leaf test accepts, is not skipped either.
    got = fit_gate_static.replay(rows, 1.0, 1.0, "all", unit="superblock")
    assert got["accept_frame_pct"] == approx(50.0) and got["j_lost_pct"] == 0.0
    assert fit_gate_static.replay(rows, 1.0, 1.0, "all")["accept_frame_pct"] == approx(75.0)


def test_the_bypassed_offer_adds_the_leaves_of_superblocks_the_search_bypassed():
    rows = static_rows()
    rows["static_block"] = np.array([True, False, False, False])
    assert fit_gate_static.replay(rows, 1.0, 1.0, "static")["offered_pct"] == approx(25.0)
    assert fit_gate_static.replay(rows, 1.0, 1.0, "bypassed")["offered_pct"] == approx(75.0)


# --- the scene rule (tools/dev/fit_gate_scene.py) --------------------------------------------

def _scene_dump(root, static, sad_prev, level, quarters, limit, distance):
    """A two-frame dump (a key, then one frame of four blocks) with the scene cells."""
    (root / "frame").mkdir(parents=True)
    (root / "cell").mkdir()
    np.save(root / "frame" / "index.npy", np.array([0, 1], np.uint32))
    np.save(root / "frame" / "scene.npy", np.array([[0, 0], [limit, distance]], np.uint32))
    np.save(root / "frame" / "temporal_layer.npy", np.array([0, 1], np.uint8))
    np.save(root / "frame" / "noise_sigma.npy", np.array([0, 1], np.float32))
    n = len(level)
    np.save(root / "cell" / "frame.npy", np.full(n, 1, np.uint32))
    np.save(root / "cell" / "position.npy",
            np.array([[i, 0] for i in range(n)], np.uint16))
    np.save(root / "cell" / "level_sad.npy", np.array(level, np.uint16))
    np.save(root / "cell" / "level_quarters.npy", np.array(quarters, np.uint16))
    np.save(root / "cell" / "sad_prev.npy", np.array(sad_prev, np.uint16))
    np.save(root / "cell" / "is_static.npy", np.array(static, np.uint8))
    np.save(root / "cell" / "sum_sq_dev.npy", np.zeros(n, np.uint32))
    return root


def test_scene_join_keeps_the_label_of_source_analysis_and_the_recon_measurements(tmp_path):
    import fit_gate_scene
    level, quarters = [4, 10, 20, 40], [[1, 1, 1, 1], [7, 1, 1, 1], [5, 5, 5, 5], [10] * 4]
    src = _scene_dump(tmp_path / "s", [1, 1, 0, 0], [30, 60, 100, 300], level, quarters, 64, 2)
    rec = _scene_dump(tmp_path / "r", [0, 0, 0, 0], [90, 95, 200, 400], level, quarters, 70, 2)
    rows = fit_gate_scene.joined(src, rec, 1.0, 0)
    assert rows["label"].tolist() == [True, True, False, False]
    assert rows["flag"].tolist() == [False] * 4
    assert rows["s_src"].tolist() == [30, 60, 100, 300]
    assert rows["s_rec"].tolist() == [90, 95, 200, 400]
    assert rows["limit"].tolist() == [70] * 4 and rows["distance"].tolist() == [2] * 4
    assert rows["quarter_max"].tolist() == [1, 7, 5, 10]
    # s*L <= T at 5.66: blocks 0 and 1; the quarter bound at 0.5 drops block 1 (5.66*7 > 35)
    assert fit_gate_scene.RULES["scale"][1](rows, 5.66).tolist() == [True, True, False, False]
    assert fit_gate_scene.RULES["quarter"][1](rows, (5.66, 0.5)).tolist() == \
        [True, False, False, False]
    # 8L <= T (block 0), or 5.66L <= T with the reconstruction's SAD within 1.2 T (none)
    assert fit_gate_scene.RULES["recon"][1](rows, (5.66, 1.2)).tolist() == \
        [True, False, False, False]
    # the hidden part at c = 1, sigma 1: noise's level SAD 9.024 (over rounding's 8), so
    # 4L + 4 min(L, 9.024)
    assert np.allclose(fit_gate_scene.luma_sad(rows["level"], rows["sigma"], 1.0),
                       [32, 76.096, 116.096, 196.096])
    assert np.allclose(fit_gate_scene.luma_sad(rows["level"], rows["sigma"], 0.0),
                       [32, 72, 112, 192])
    assert fit_gate_scene.RULES["hidden"][1](rows, 1.0).tolist() == [True, False, False, False]
    rows["clip"] = np.full(4, "pool_meva_x")
    e = fit_gate_scene.errors(rows, np.array([True, False, True, False]))
    assert (e["label"], e["rule"], e["false"], e["missed"]) == (0.5, 0.5, 0.25, 0.25)


def test_scene_join_refuses_frames_at_different_distances(tmp_path):
    import fit_gate_scene
    src = _scene_dump(tmp_path / "s", [1], [3], [4], [[1, 1, 1, 1]], 64, 1)
    rec = _scene_dump(tmp_path / "r", [1], [3], [4], [[1, 1, 1, 1]], 64, 2)
    with pytest.raises(SystemExit, match="no frame"):
        fit_gate_scene.joined(src, rec, 1.0, 0)


def test_scene_hint_scale_matches_the_sums_of_square_roots():
    import fit_gate_scene
    rows = {"s_src": np.array([64, 144], np.uint16), "level": np.array([4, 9], np.uint16),
            "distance": np.array([1, 1], np.uint8)}
    assert fit_gate_scene.hint_scales(rows) == {"1": 16.0}


def test_the_band_test_accepts_over_the_bounds_only_where_the_low_frequencies_are_small():
    rows = static_rows()
    # At scale 0.5 nothing passes the SAD bounds (worst 4x4 SADs 6, 8, 10 over 5). The band
    # to 2 bounds takes the leaves whose low frequencies are within one dead zone (2.5: sums
    # up to 5), which the fixture's zeros all are; a leaf with a large DC is left out.
    assert fit_gate_static.replay(rows, 0.5, 1.0, "static")["accept_frame_pct"] == 0.0
    band = (2.0, 1.0, "low")
    assert fit_gate_static.replay(rows, 0.5, 1.0, "static", band=band)["accept_frame_pct"] \
        == approx(75.0)
    rows["luma_dc"] = np.array([0, 6, 0, 0], np.uint32)
    assert fit_gate_static.replay(rows, 0.5, 1.0, "static", band=band)["accept_frame_pct"] \
        == approx(50.0)


def test_records_load_one_shared_string_a_row_and_skip_unselected_files(tmp_path):
    for codec in ("hevc", "h264"):
        np.savez(tmp_path / f"{codec}.npz", weight=np.ones(3), loss=np.zeros(3), codec=codec,
                 clip="a_clip_with_a_long_name", preset="faster", layers="shipped", rung=800)
    rows = fit_gate.load_records(tmp_path, {"codec": "hevc"})
    assert rows["weight"].size == 3 and set(rows["codec"]) == {"hevc"}
    # An object column is a pointer a row, not a fixed-width copy of the name.
    assert rows["clip"].dtype == object and rows["clip"].itemsize == 8
    assert fit_gate.load_records(tmp_path)["weight"].size == 6
    assert list(fit_gate_static.group_masks(fit_gate.load_records(tmp_path), ["codec", "rung"])) \
        == ["h264 800", "hevc 800"]

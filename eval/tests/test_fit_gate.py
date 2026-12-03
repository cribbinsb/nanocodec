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
        # The codec's skip vector: none, zero, a fractional one, the moving leaf's own
        # vector (a copy in every plane: the evidence at it is recorded).
        "skip_mv": np.array([[-32768, -32768], [0, 0], [2, 0], [8, 0]], np.int16),
        "analysis_mv": np.array([[0, 0], [0, 0], [0, 0], [8, 0]], np.int16),
        "skip_sads": np.array([[0] * 6, [0] * 6, [0] * 6, [60, 20, 6, 20, 10, 3]], np.uint32),
        "skip_low": np.zeros((4, 6), np.uint32),
        "skip_copy_error": np.array([np.nan, np.nan, np.nan, 520], np.float32),
        # A row of four 16x16 leaves, left to right.
        "x": np.array([0, 16, 32, 48], np.uint32), "y": np.zeros(4, np.uint32),
        "analysis_best": np.array([40, 80, 50, 60], np.uint32),
        "skip_predicted": np.zeros(4, np.uint8),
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


def test_the_skip_vector_rule_refuses_or_tests_at_the_codecs_skip_vector():
    rows = static_rows()
    accepted = lambda r: fit_gate_static.levels(r, 1.0, 1.0, "static")[1]
    # At the zero vector the moving leaf is neither offered nor within the bounds; the
    # leaf with a fractional skip vector is tested at zero, and passes.
    assert list(accepted(rows)) == [True, True, True, False]
    assert list(accepted(fit_gate_static.retargeted(rows, "zero"))) == [True, True, True, False]
    refuse = fit_gate_static.retargeted(rows, "refuse")
    assert list(refuse["offer_rule"]) == [0, 0, -1, -1]
    # Tested at its skip vector, which the analysis vector agrees with, the moving leaf is
    # offered and passes: the displaced copy's J (520 + 10) against its coded J (1300).
    at = fit_gate_static.retargeted(rows, "at")
    assert list(at["offer_rule"]) == [0, 0, -1, 1]
    assert list(accepted(at)) == [True, True, False, True]
    assert at["loss"][3] == approx(530 - 1300)
    assert rows["loss"][3] == approx(9010 - 1300)
    # A leaf whose skip vector is fractional is not offered at any scale.
    assert not fit_gate_static.levels(at, 8.0, 2.0, "all")[0][2]
    assert "a copy in every plane 25.0" in fit_gate_static.skip_vector_shares(rows)
    # The moving leaf's analysis SAD is 60 over sixteen 4x4 blocks of bound 10: within one
    # bound a block it stays offered, within a third of one it does not.
    strict = fit_gate_static.retargeted(rows, "at", analysis_reject=0.3)
    assert list(strict["offer_rule"]) == [0, 0, -1, -1]
    assert list(fit_gate_static.retargeted(rows, "at", analysis_reject=1.0)["offer_rule"]) == [
        0, 0, -1, 1]


def test_the_skip_context_is_a_neighbour_coded_with_no_residual_and_predicts_its_sad():
    rows = static_rows()
    # Leaves 0 and 1 are skips (SAD 60 and 110 over 256 samples); leaf 2 is coded; so leaf 1
    # and leaf 2 have a skip to their left and leaf 3 does not.
    assert list(rows["ctx_neighbour"]) == [False, True, True, False]
    assert rows["pred_sad"][1] == approx(60 / 256)
    assert rows["pred_sad"][2] == approx(110 / 256)
    assert not rows["ctx_colocated"].any()
    # The context offers leaf 2 where the static flag did not have to; the SAD accept takes
    # a leaf whose SAD is under its neighbour's skip SAD whatever its 4x4 SADs are.
    rows["static_block"][:] = False
    offered = lambda r: fit_gate_static.levels(r, 1.0, 1.0, "static")[0]
    assert not offered(rows).any()
    by_context = fit_gate_static.retargeted(rows, "zero", "skip")
    assert list(offered(by_context)) == [False, True, True, False]
    easy = fit_gate_static.retargeted(rows, "zero", "skip", sad_accept=True)
    easy["luma_block"] = np.full(4, 10_000)
    easy["sad_accept"] = np.array([False, False, True, False])
    assert list(fit_gate_static.levels(easy, 1.0, 1.0, "static")[1]) == [False, False, True, False]


def test_a_materially_better_analysis_match_takes_the_leaf_off_the_test():
    rows = static_rows()
    # Leaf 2's zero-vector luma SAD is 120 and the analysis search found 50 elsewhere.
    kept = fit_gate_static.retargeted(rows, "zero", better=3.0)
    assert list(kept["offer_rule"]) == [0, 0, 0, -1]
    dropped = fit_gate_static.retargeted(rows, "zero", better=2.0)
    assert list(dropped["offer_rule"]) == [0, 0, -1, -1]
    assert list(fit_gate_static.levels(dropped, 1.0, 1.0, "static")[1]) == [True, True, False, False]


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


def test_coverage_splits_the_area_by_leaf_size_and_by_what_was_coded_there():
    rows = static_rows()
    rows["layer"] = np.zeros(4, np.uint8)
    got = fit_gate_static.coverage(rows, [])["0"]
    # A static skip, a zero-vector skip CU, and two leaves coded with a residual (the
    # moving one at its skip vector, but not residual-free).
    assert got["16"]["area_pct"] == 100.0
    assert got["all"]["skip test"] == 25.0
    assert got["all"]["skip at candidate (zero)"] == 25.0
    assert got["all"]["skip at candidate (moving)"] == 0.0
    assert got["all"]["coded inter"] == 50.0


def test_a_leaf_is_asked_at_its_skip_candidate_with_that_candidates_evidence():
    asked = fit_gate_static.at_candidate(static_rows())
    # Leaf 2's fractional candidate has no recorded evidence: it is left out.
    assert list(asked["x"]) == [0, 16, 48]
    # The moving leaf carries the SAD and loss at its skip vector, not at zero.
    assert asked["luma_sad"][2] == 60
    assert list(asked["skipped"]) == [True, True, False]
    assert asked["candidate_loss"][2] == approx(520 + 10 - (500 + 80 * 10))


def test_the_skip_rule_decides_each_block_at_its_first_level():
    rows = static_rows()
    rule = fit_gate_static.parse_rule
    everything = fit_gate_static.skip_rule(rows, [], rule("gate=all"))["all"]
    # No search SAD is under its candidate's, no SAD is over a level: the Hadamard (all
    # zero here) accepts every block whose cells are over one bound.
    assert everything["accept_pct"] == approx(100.0)
    assert everything["levels"]["Hadamard"] == approx(100.0)
    rows["analysis_best"] = np.array([40, 80, 50, 50], np.uint32)
    better = fit_gate_static.skip_rule(rows, [], rule("gate=all"))["all"]
    assert better["levels"]["search found better"] == approx(100 / 3)
    assert better["accept_pct"] == approx(200 / 3)
    # A margin of a tenth of a bound a 4x4 block (16 over the unit) forgives a SAD 10 over.
    assert fit_gate_static.skip_rule(rows, [], rule("gate=all,margin=0.1"))["all"][
        "accept_pct"] == approx(100.0)
    # Total SADs of 40 and 80 over sixteen bounds of 10: 0.25 and 0.5 a 4x4 block.
    tight = fit_gate_static.skip_rule(rows, [], rule("gate=all,better=none,total=0.3"))["all"]
    assert tight["levels"]["total SAD rejects"] == approx(200 / 3)
    # 4x4 SADs within the bounds accept without the Hadamard.
    sads = fit_gate_static.skip_rule(rows, [], rule("gate=all,better=none,block_accept=1"))["all"]
    assert sads["levels"]["SADs accept luma"] == approx(100.0)


def test_the_cost_comparison_forgives_a_sad_within_the_search_vectors_rate():
    rows = static_rows()
    rows["analysis_best"] = np.array([40, 80, 50, 50], np.uint32)
    rule = fit_gate_static.parse_rule
    # The moving leaf's SAD (60) is 10 over the search's (50) at the same vector: two
    # one-bit components at the square root of lambda 10 (6.3) do not cover it.
    strict = fit_gate_static.skip_rule(rows, [], rule("gate=all,better=cost"))["all"]
    assert strict["levels"]["search found better"] == approx(100 / 3)
    rows["lambda"] = np.full(4, 100.0)
    assert fit_gate_static.skip_rule(rows, [], rule("gate=all,better=cost"))["all"][
        "levels"]["search found better"] == 0.0


def test_an_analysis_sad_that_implies_the_error_rejects_before_anything_is_read():
    rows = static_rows()
    rule = fit_gate_static.parse_rule
    # SADs of 40, 80 and 60 over 256 samples imply errors of 6.25, 25 and 14; one lambda
    # of 10 a unit allows 10.
    got = fit_gate_static.skip_rule(rows, [], rule("gate=all,better=none,error=1"))["all"]
    assert got["levels"]["analysis SAD implies the error"] == approx(200 / 3)


def test_the_skip_rule_refuses_an_unknown_level():
    import pytest
    with pytest.raises(SystemExit):
        fit_gate_static.parse_rule("gate=all,cells=3")

"""The structure choice's labels (eval/learned/structure_labels.py; Astra review 2026-12-11):
an option is compared with F at its exact rung and rate, whatever order the score file holds
(finding 1); a source, its augmented variants and assets sharing a catalogue group sit in one fold
unit (finding 2); a decision counts once by its logged picture, missing inputs or not (finding 6),
and a label pairs with the first decision at or after the forced start (finding 5)."""

import csv
import gzip
import io
import json
import random
import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(ROOT / "eval" / "learned"), str(ROOT / "eval" / "learned" / "size_model")]
import structure_labels as L  # noqa: E402

NAMES = ["sf_a", "sf_b"]


def record(source, option, rung, kbps, quality, instructions, part="A", suffix=""):
    return {"id": f"{source}__h264__fast__{option}__r{rung}{suffix}", "part": part, "source": source,
            "codec": "h264", "preset": "fast", "option": option, "rung": rung, "kbps": kbps,
            "instructions": instructions,
            "pooled": {"psnr_y": quality, "psnr_u": quality, "psnr_v": quality, "vmaf_v1": 2 * quality,
                       "ms_ssim": 1 - 10 ** (-quality / 20)}}


def log_text(rows):
    """A rate log: (input, offer, coded repeat, controller state) per row."""
    out = io.StringIO()
    w = csv.DictWriter(out, fieldnames=["frame", "structure_offered", "repeat", "controller_state"])
    w.writeheader()
    for frame, offered, repeat, state in rows:
        w.writerow({"frame": frame, "structure_offered": offered, "repeat": repeat, "controller_state": state})
    return out.getvalue()


def old_state(picture, a):
    return f"sf_picture={picture};sf_choice=0;sf_a={a};sf_b=NaN"


#: The production timing of a log before 2026-12-11: the decision at input t is reported on row
#: t + 1 (the state snapshot at the next advance) beside that input's own offer. Picture 4's
#: decision saw input 4's offer (both layer patterns), not input 5's (flat only); it is reported
#: again on rows 6 and 7 with a missing input. Input 8 follows a coded repeat at 7 (the same
#: cadence place offered again): its decision is ambiguous.
OLD_ROWS = [(0, "flat+cadence;L1T2;L1T3", 0, old_state(-1, 0.0)), (4, "flat;L1T2;L1T3", 0, old_state(-1, 0.0)),
            (5, "flat", 0, old_state(4, 0.5)), (6, "", 0, old_state(4, 0.5)), (7, "flat;L1T2", 1, old_state(4, 0.5)),
            (8, "flat;L1T2", 0, old_state(4, 0.5)), (9, "flat", 0, old_state(8, 0.7))]

@pytest.fixture
def capture(tmp_path):
    sources = {
        "s": {"set": "dev-A", "kind": "ours", "group": "/data/cam/homes_00399.mp4", "w": 64, "h": 64,
              "input": {"dev": "a", "name": "s"}},
        "s~m": {"set": "extra", "kind": "ours", "group": "/data/cam/homes_00399.mp4", "w": 64, "h": 64,
                "input": {"base": "s", "mirror": True}},
        "x_lite": {"set": "extra", "kind": "tracking", "group": "tracking/otw", "w": 64, "h": 64,
                   "input": {"path": "/data/otw/homes_00399_lite.mp4"}},
        "x_other": {"set": "extra", "kind": "tracking", "group": "tracking/otw", "w": 64, "h": 64,
                    "input": {"path": "/data/otw/street_7.mp4"}},
    }
    (tmp_path / "jobs.json").write_text(json.dumps({"sources": sources, "jobs": []}))
    recs = [record("s", "shipped", 300, 100, 30.0, 1000), record("s", "shipped", 800, 260, 36.0, 1100),
            record("s", "F", 800, 260, 35.0, 1000), record("s", "L3", 800, 255, 36.0, 900),
            record("s", "F", 300, 100, 29.0, 800, part="E"), record("s", "T2", 300, 98, 29.5, 760, part="E"),
            record("s", "L3", 800, 270, 30.0, 2000, part="E", suffix="x104"),
            record("s", "F", 800, 270, 35.2, 1050, part="E", suffix="x104"),
            record("s", "F", 800, 270, 35.1, 1000, suffix="n")]
    random.Random(7).shuffle(recs)
    (tmp_path / "scores.jsonl").write_text("".join(json.dumps(r) + "\n" for r in recs))
    logs = tmp_path / "logs"
    logs.mkdir()
    for rung in (300, 800):
        with gzip.open(logs / f"s__h264__fast__shipped__r{rung}.csv.gz", "wt") as f:
            f.write(log_text(OLD_ROWS))
    return tmp_path


def by_rung(cs):
    return {c["rung"]: c for c in cs}


def test_options_join_f_at_their_own_rung_and_rate_in_any_file_order(capture):
    first, info = L.settings(capture, {"h264@fast": 3})
    lines = (capture / "scores.jsonl").read_text().splitlines()
    for seed in range(5):
        random.Random(seed).shuffle(lines)
        (capture / "scores.jsonl").write_text("\n".join(lines) + "\n")
        again, _ = L.settings(capture, {"h264@fast": 3})
        assert [(c["rung"], c["dq"], c["dc"]) for c in again] == [(c["rung"], c["dq"], c["dc"]) for c in first]
    cs = by_rung(first)
    assert set(cs) == {300, 800}
    assert set(cs[800]["dq"]) == {"L3"} and set(cs[300]["dq"]) == {"T2"}
    assert cs[800]["dc"]["L3"] == pytest.approx(100 * (900 / 1000 - 1))  # against F, not the anchor
    assert cs[300]["dc"]["T2"] == pytest.approx(100 * (760 / 800 - 1))
    assert info["left_out"]["rate-perturbed settings (no anchor log at their rate)"] == 1
    assert len(info["nulls"]) == 1


def test_variants_and_shared_groups_are_one_fold_unit():
    sources = json.loads(json.dumps({
        "s": {"group": "/data/cam/homes_00399.mp4", "input": {"dev": "a"}},
        "s~m": {"group": "/data/cam/homes_00399.mp4", "input": {"base": "s"}},
        "x_lite": {"group": "tracking/otw", "input": {"path": "/data/otw/homes_00399_lite.mp4"}},
        "x_other": {"group": "tracking/otw", "input": {"path": "/data/otw/street_7.mp4"}},
        "y": {"group": "/data/elsewhere/y.mp4", "input": {"dev": "b"}}}))
    units = L.fold_units(sources)
    assert units["s"] == units["s~m"] == units["x_lite"] == units["x_other"]  # one asset, one group
    assert units["y"] != units["s"]
    assert L.asset_of("x_lite", sources) == L.asset_of("s~m", sources) == "homes_00399"


def test_an_old_log_reads_the_decision_inputs_offer_and_marks_a_reoffer_ambiguous(capture):
    ds = L.decisions(capture / "logs" / "s__h264__fast__shipped__r800.csv.gz", NAMES)
    assert [d["picture"] for d in ds] == [4, 8]
    assert ds[0]["menu"].tolist() == [True] * 6  # input 4's offer, not row 5's flat-only one
    assert ds[0]["usable"] and ds[0]["k"] is None
    assert not ds[1]["usable"]  # its input follows the coded repeat at 7


def test_a_latched_log_is_read_as_logged_with_its_own_slope(tmp_path):
    # Decision 0 at picture 4, held and reported again with picture 9's inputs (a re-offer):
    # still decision 0. Decision 1 admits fewer options than offered (an explicit override).
    state = "sf_decision={};sf_picture={};sf_choice={};sf_offered={};sf_admitted={};sf_k=0.21;sf_a={};sf_b=NaN"
    rows = [(4, "flat;L1T2;L1T3", 0, "sf_decision=-1;sf_picture=-1;sf_choice=-1"),
            (5, "flat", 0, state.format(0, 4, 4, 63, 63, 0.5)), (9, "flat", 0, state.format(0, 9, 4, 63, 63, 0.9)),
            (13, "flat", 0, state.format(1, 12, 1, 51, 3, 0.7))]
    log = tmp_path / "log.csv"
    log.write_text(log_text(rows))
    ds = L.decisions(log, NAMES)
    assert [(d["picture"], d["winner"]) for d in ds] == [(4, 4), (12, 1)]
    assert ds[0]["x"][0] == pytest.approx(0.5) and ds[1]["k"] == pytest.approx(0.21)
    assert ds[1]["menu"].tolist() == [True, True, False, False, True, True]
    assert ds[1]["admitted"].tolist() == [True, True, False, False, False, False]


def test_a_label_pairs_with_the_initial_decision_and_each_unit_weighs_one(capture):
    cs, _ = L.settings(capture, {"h264@fast": 3})
    d, used = L.rows(cs, NAMES, {})
    assert used["rows"] == 2 and used["decisions_after_forced_start"] == 4
    assert d["picture"].tolist() == [4, 4]
    assert d.groupby("unit")["weight"].sum().tolist() == [1.0]
    d_all, _ = L.rows(cs, NAMES, {}, all_decisions=True)
    assert d_all["picture"].tolist() == [4, 4]  # picture 8 is not usable


def test_a_latched_decision_without_a_winner_is_kept_and_stays_the_initial_one(tmp_path):
    # Astra review 3: decision 0 at picture 4 admitted nothing (no winner), decision 1 at picture 8
    # chose F. Both are decisions; the setting's initial row is picture 4's, never picture 8's.
    state = "sf_decision={};sf_picture={};sf_choice={};sf_offered=63;sf_admitted={};sf_k={};sf_a={};sf_b=NaN"
    rows = [(4, "flat;L1T2;L1T3", 0, "sf_decision=-1;sf_picture=-1;sf_choice=-1"),
            (5, "flat", 0, state.format(0, 4, -1, 0, 0.0, 0.5)), (9, "flat", 0, state.format(1, 8, 0, 63, 0.0, 0.7))]
    log = tmp_path / "log.csv"
    log.write_text(log_text(rows))
    ds = L.decisions(log, NAMES)
    assert [(d["picture"], d["winner"]) for d in ds] == [(4, -1), (8, 0)]
    setting = {"unit": "u", "layered": True, "codec": "h264", "preset": "veryfast", "dq": {"L3": 1.0}, "dc": {"L3": 2.0},
               "log": log}
    d, _ = L.rows([setting], NAMES, {("h264", "veryfast"): 0.257})
    assert d["picture"].tolist() == [4] and d["winner"].tolist() == [-1]
    # the objective's slope and the decision's own (0 here) are separate columns
    assert d["k"].tolist() == [0.257] and d["k_decision"].tolist() == [0.0]
    assert not d[[f"a:{o}" for o in L.OPTIONS]].to_numpy().any()
    assert d[[f"m:{o}" for o in L.OPTIONS]].to_numpy().all()


def test_an_export_without_new_family_evidence_is_not_validated():
    assert L.export_evidence({})[1] is False
    row = {L.EVIDENCE_ROW: {L.EVIDENCE_POLICY: {"matched": {"mean": -0.4, "lo": -0.9, "hi": -0.1, "units": 40}}}}
    assert L.export_evidence(row)[1] is True
    row[L.EVIDENCE_ROW][L.EVIDENCE_POLICY]["matched"]["hi"] = 0.3
    assert L.export_evidence(row)[1] is False

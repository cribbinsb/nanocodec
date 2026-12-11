"""A held-out structure-choice run never silently reads the set fitted on every family
(tools/dev/structure_arms.py `fold_set`, `check_fold_sets`)."""
import sys
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "dev"))
import structure_arms  # noqa: E402


def test_an_unmapped_family_is_an_error_not_set_0():
    assert structure_arms.fold_set(None, "any") == "0"
    assert structure_arms.fold_set({"a": 3}, "a") == "3"
    for folds, family in (({"a": 3}, "b"), ({}, "a"), ({"a": 0}, "a"), ({"a": "2"}, "a"),
                          ({"a": True}, "a"), ({"a": -1}, "a")):
        with pytest.raises(SystemExit):
            structure_arms.fold_set(folds, family)


def test_an_empty_fold_map_is_an_error_not_an_absent_one(tmp_path):
    assert structure_arms.fold_map(None) is None
    (tmp_path / "empty.json").write_text("{}")
    with pytest.raises(SystemExit):
        structure_arms.fold_map(tmp_path / "empty.json")


def job(*params: str, recorded: str | None = "3") -> dict:
    argv = ["bin", *(a for p in params for a in ("--param", p))]
    return {"id": "run/clip", "argv": argv,
            **({"structure_set": recorded} if recorded is not None else {})}


def test_the_judge_rejects_an_encode_that_read_another_set():
    structure_arms.check_fold_sets([job("rate.structure_model_fold=3")])
    structure_arms.check_fold_sets([job(recorded=None)])
    for bad in (job(), job("rate.structure_model_fold=0"),
                job("rate.structure_model_fold=0", recorded="0")):
        with pytest.raises(SystemExit):
            structure_arms.check_fold_sets([bad])


def test_an_arm_named_flat_must_force_flat():
    structure_arms.check_flat_arms({"FLAT": ["rate.structure_force=1"], "T2": ["x=1"]}, {})
    structure_arms.check_flat_arms({"A": ["layers.count=1"]}, {"A": "flat"})
    for arms, groups in (({"FLAT": []}, {}), ({"A": ["x=1"]}, {"A": "flat"})):
        with pytest.raises(SystemExit):
            structure_arms.check_flat_arms(arms, groups)


def test_a_resumed_run_codes_again_what_lost_its_stream(tmp_path, monkeypatch):
    run = tmp_path / "run"
    series = run / "series" / structure_arms.localscreen.SERIES
    (series / "streams").mkdir(parents=True)
    binary = tmp_path / "nanocodec"
    binary.write_bytes(b"build")
    monkeypatch.setattr(structure_arms.devscreen.fleet, "sha256", lambda path: "sha")
    import json
    (run / "jobs.json").write_text(json.dumps(
        [{"binary_source": str(run / "bin" / "nanocodec-x"), "binary_sha256": "sha"}]))
    records = [{"id": f"run/fam|clip{i}|cbr300"} for i in range(3)]
    (series / "encodes.jsonl").write_text("".join(json.dumps(r) + "\n" for r in records))
    (series / "scores.jsonl").write_text(json.dumps({"id": "run/fam|clip0|cbr300"}) + "\n")
    (series / "streams" / "run_fam_clip1_cbr300.ivf").write_bytes(b"")
    structure_arms.prepare_resume(run, binary)
    kept = [json.loads(line)["id"] for line in (series / "encodes.jsonl").read_text().splitlines()]
    assert kept == ["run/fam|clip0|cbr300", "run/fam|clip1|cbr300"]
    assert (run / "bin" / "nanocodec-x").read_bytes() == b"build"

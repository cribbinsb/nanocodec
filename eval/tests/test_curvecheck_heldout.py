"""The curve check's three held-out datasets: the VC-1K and AOM-CTC selection (disjoint from the
dev sets, sealed, out of sample, stratified) and the per-dataset paired report."""
import argparse
import json
import re
import sys
from pathlib import Path

import pytest

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "tools" / "bench"))
sys.path.insert(0, str(REPO / "eval" / "clipset"))
import curvecheck  # noqa: E402
import heldout_select  # noqa: E402
from nceval import benchwindows, devsets  # noqa: E402

CLIPSET = REPO / "eval" / "clipset"
HELD = json.loads(curvecheck.HELDOUT.read_text())["datasets"]
MANIFESTS = {"vc1k": "vc1k_2026-11-18-bp4.manifest.json", "aomctc": "aomctc_bp3.manifest.json"}
needs_bench = pytest.mark.skipif(
    not (curvecheck.BENCH / "bp4-vc1k-ours-c8i" / "jobs.json").exists(),
    reason="the BP-4 runs are absent")


def rated_rows(key: str) -> dict[str, dict]:
    return {c["name"]: c for c in
            json.loads((CLIPSET / MANIFESTS[key]).read_text())["clips"]}


# --- the selection ---------------------------------------------------------------------------

@needs_bench
def test_the_file_is_what_the_rule_draws():
    assert json.loads(curvecheck.HELDOUT.read_text()) == heldout_select.draw()


def test_every_clip_is_rated_and_out_of_sample():
    tuned = heldout_select.in_sample()
    for key in MANIFESTS:
        rows = rated_rows(key)
        for c in HELD[key]["clips"]:
            assert c["name"] in rows and c["name"] not in tuned


def test_no_clip_is_in_a_dev_set_and_the_seal_refuses_each():
    """Compared only, never fitted on: the window seal (rated recordings and sequences sealed
    whole) refuses every one, so no dev tool can code, fit or select on them."""
    admitted = devsets.admitted()
    for key in MANIFESTS:
        rows = rated_rows(key)
        for c in HELD[key]["clips"]:
            assert c["name"] not in admitted
            assert benchwindows.problems(rows[c["name"]]), c["name"]
            assert any(assets & benchwindows.rated_sequences()
                       for assets, _ in benchwindows.identities(rows[c["name"]]))


def test_vc1k_covers_every_motion_and_light_cell_with_a_long_clip():
    clips = HELD["vc1k"]["clips"]
    assert len(clips) == heldout_select.VC1K_COUNT
    cells = {c["class"] for c in clips}
    assert cells == {f"{m}/{light}" for m in ("slow", "medium", "fast")
                     for light in ("dark", "low", "medium", "good")}
    assert sum(c["frames"] >= heldout_select.LONG_FRAMES for c in clips) == \
        heldout_select.LONG_VC1K
    traits = [heldout_select.vc1k_traits(c["name"]) for c in clips]
    for i in range(3):  # device, environment and orientation each present both ways
        assert len({t[i] for t in traits}) == 2


def test_ctc_is_out_of_sample_a2_over_both_rate_bands_and_every_ti_tertile():
    clips = HELD["aomctc"]["clips"]
    assert len(clips) == heldout_select.CTC_COUNT
    assert {c["class"].split("/")[0] for c in clips} == {"A2"}
    assert {c["class"].split("/")[1] for c in clips} == {"25-30", "50-60"}
    assert {c["class"].split("/")[2] for c in clips} == {"ti-low", "ti-mid", "ti-high"}
    assert any(re.search("10bit", c["name"]) for c in clips)


# --- the per-dataset report ------------------------------------------------------------------

FAM, KEY = "nanocodec-h264@fast", curvecheck.KEYED
PLANES = ("psnr_y", "psnr_u", "psnr_v")
LADDER = (300, 500, 800, 1200)


def point(kbps, db, rung=500):
    pooled = {**{p: db for p in PLANES}, "vmaf_v1": 2 * db,
              "ms_ssim": 1 - 10 ** (-(db / 2) / 10)}
    return {"kbps_coded": kbps, "pooled": pooled, "rung": rung, "family": "f", "id": f"{kbps}"}


CURVE = [point(r, db, r) for r, db in zip(LADDER, (30.0, 32.0, 34.0, 36.0))]
DATASET = {"o1": "ours", "o2": "ours", "v1": "vc1k", "v2": "vc1k", "t1": "ctc"}


def manifest():
    return {"picks": {(FAM, KEY): {c: 500 for c in DATASET}},
            "ladders": {(FAM, KEY, c): list(LADDER) for c in DATASET},
            "windows": {(FAM, KEY, c): [150] for c in DATASET},
            "datasets": dict(DATASET)}


def base():  # stored curves exist for "ours" only
    return {(FAM, KEY, c, 150): CURVE for c, d in DATASET.items() if d == "ours"}


def side(rate):
    """Every clip: one point at 500 kbps quality 32 dB scaled to `rate`, and main's
    bracketing points (main gets the whole curve)."""
    return {(FAM, KEY, c, 150): [point(rate, 32.0)] for c in DATASET}


def main_side():
    return {(FAM, KEY, c, 150): list(CURVE) for c in DATASET}


def test_each_dataset_has_its_paired_mean_and_the_overall_beside_it():
    out = curvecheck.judge(base(), side(550), manifest(), 4.0, main_side())
    f = out["families"][FAM]
    assert set(f["datasets"]) == {"ours", "vc1k", "ctc", "all"}
    for d, n in (("ours", 2), ("vc1k", 2), ("ctc", 1), ("all", 5)):
        s = f["datasets"][d]
        assert s["clips"] == s["paired_clips"] == n
        assert s["paired"][0] == pytest.approx(10.0, abs=1e-6)  # 550 over main's 500
    assert f["datasets"]["ours"]["baseline_curves"]
    assert not f["datasets"]["vc1k"]["baseline_curves"]
    assert f["datasets"]["vc1k"]["curve_mean"] is None
    assert f["clips"]["v1"]["verdict"] == curvecheck.PAIRED_ONLY
    assert out["verdict"] == curvecheck.FAIL  # the ours clips are +10 % from their curve
    text = curvecheck.describe({**out, "candidate": "c", "baseline": "b", "date": "d",
                                "clips": 5})
    assert "VC-1K" in text and "AOM-CTC" in text
    assert "no baseline-day curves: paired vs main only" in text


def test_a_paired_only_clip_without_main_is_not_judged():
    out = curvecheck.judge(base(), side(500), manifest(), 4.0)
    f = out["families"][FAM]
    assert out["verdict"] == curvecheck.INCOMPLETE
    assert {"v1", "v2", "t1"} <= set(f["not_judged"])


def test_a_missing_main_point_of_a_paired_only_clip_is_incomplete():
    main = {k: v for k, v in main_side().items() if k[2] != "t1"}
    out = curvecheck.judge(base(), side(500), manifest(), 4.0, main)
    assert out["verdict"] == curvecheck.INCOMPLETE
    assert "t1" in out["families"][FAM]["main_missing"]


def test_paired_only_clips_never_fail_on_the_curve_limit():
    """No stored curve, no limit: a worse VC-1K pair is reported, never a FAIL by itself."""
    cand = side(500)
    for c in ("v1", "v2", "t1"):
        cand[(FAM, KEY, c, 150)] = [point(700, 32.0)]
    out = curvecheck.judge(base(), cand, manifest(), 4.0, main_side())
    assert out["verdict"] == curvecheck.PASS
    assert out["families"][FAM]["datasets"]["vc1k"]["paired"][0] == pytest.approx(40.0, abs=1e-6)


def args(**over):
    a = {"codec": ["h264"], "preset": ["fast"], "clips": 12, "all": True, "date": "2026-12-10",
         "single_key": True, "dataset": "all"}
    return argparse.Namespace(**{**a, **over})


needs_history = pytest.mark.skipif(
    not (curvecheck.BENCH / "bp4-fasthist-2026-12-01-c8i").exists() or
    not (curvecheck.BENCH / "bp4-vc1k-ours-c8i").exists(), reason="the stored runs are absent")


@needs_history
def test_the_plan_draws_each_dataset_apart_and_the_selector_narrows_it():
    whole = curvecheck.plan("2026-12-01", args())
    counts = {d: sum(v == d for v in whole["datasets"].values()) for d in curvecheck.DATASETS}
    assert counts == {"ours": 30, "vc1k": len(HELD["vc1k"]["clips"]),
                      "ctc": len(HELD["aomctc"]["clips"])}
    only = curvecheck.plan("2026-12-01", args(dataset="ctc"))
    assert set(only["datasets"].values()) == {"ctc"}
    drawn = curvecheck.plan("2026-12-01", args(all=False, clips=5))
    assert all(sum(v == d for v in drawn["datasets"].values()) == 5 for d in curvecheck.DATASETS)


@needs_history
def test_every_held_out_job_carries_the_benchmark_conditions():
    templates = curvecheck.templates_of("2026-12-01")
    held = [job for (family, _k, clip, _r), (_run, job) in templates.items()
            if clip in {c["name"] for k in HELD for c in HELD[k]["clips"]}]
    assert held
    for job in held:
        curvecheck.check_conditions(job)


def test_vc1k_and_ctc_without_main_are_refused():
    with pytest.raises(SystemExit) as stop:
        curvecheck.main(["run", "--commit", "x", "--codec", "h264", "--dataset", "vc1k",
                         "--baseline", "2026-12-01", "--dry-run"])
    assert stop.value.code == curvecheck.EMPTY_EXIT

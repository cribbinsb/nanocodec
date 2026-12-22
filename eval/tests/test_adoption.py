"""The adoption rule (nceval.adoption) and the sequential screen that applies it
(tools/bench/devscreen.py): null and clear-effect decisions, futility, the key-size
allowance, the worst-clip flag, the draw, and the two stages."""
import argparse
import json
import sys
from pathlib import Path
from types import SimpleNamespace

import numpy as np

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "tools" / "bench"))
sys.path.insert(0, str(REPO / "eval"))
import devscreen  # noqa: E402
import hardcheck  # noqa: E402
from nceval import adoption, devclips, quick  # noqa: E402

K = 0.2


def chips_of(dj: list[float], dcpu: dict[str, list[float]] | None = None) -> dict:
    """devscreen's chip figures for per-clip dJ (shared by the chips) and per-chip dCPU."""
    dcpu = dcpu or {"c8i": [0.0] * len(dj), "c8g": [0.0] * len(dj)}
    out = {}
    for series, cpu in dcpu.items():
        per_clip = {f"clip{i}": {"dj_pct": j, "dcpu_pct": c} for i, (j, c) in
                    enumerate(zip(dj, cpu))}
        out[series] = {"per_clip": per_clip,
                       "score": float(np.mean(dj) + K * np.mean(cpu))}
    return out


def normal(mean: float, sd: float, n: int, seed: int = 3) -> list[float]:
    """n values with exactly this mean and sample SD (no sampling luck in a unit test)."""
    x = np.random.default_rng(seed).normal(size=n)
    return list(mean + sd * (x - x.mean()) / x.std(ddof=1))


def test_a_harmful_change_stops_early_and_is_not_adopted():
    stage1 = adoption.decide(chips_of(normal(0.6, 1.0, 16)), K, final=False)
    assert stage1.verdict == adoption.DOES_NOT and not stage1.continues
    final = adoption.decide(chips_of(normal(0.2, 1.0, 64)), K, final=True)
    assert final.verdict == adoption.DOES_NOT


def test_an_uncertain_start_goes_on_and_a_clear_gain_is_adopted():
    assert adoption.decide(chips_of(normal(0.05, 1.0, 16)), K, final=False).continues
    final = adoption.decide(chips_of(normal(-1.0, 1.0, 64)), K, final=True)
    assert final.verdict == adoption.IMPROVES and final.chance > 0.99


def test_a_likely_gain_needs_no_proof():
    """The refined fast path at H.264 faster, 2026-12-22: mean -0.41, error 0.45 over 64
    clips, refused by the old rule because its 95 % bound was above 0."""
    final = adoption.decide(chips_of(normal(-0.41, 0.45 * 8, 64)), K, final=True)
    assert final.verdict == adoption.IMPROVES
    assert final.mean < final.posterior < 0  # drawn towards the prior
    assert 0.6 < final.chance < 0.9 and "chance" in final.reason


def test_the_prior_decides_where_the_clips_do_not():
    clips = chips_of(normal(0.05, 2.0, 64))
    expected = adoption.Prior(-0.3, 0.2, "it removes work and the same change paid elsewhere")
    assert adoption.decide(clips, K, final=True).verdict == adoption.DOES_NOT
    assert adoption.decide(clips, K, final=True, prior=expected).verdict == adoption.IMPROVES
    clear = chips_of(normal(0.8, 1.0, 64))  # clear evidence overrides the same belief
    assert adoption.decide(clear, K, final=True, prior=expected).verdict == adoption.DOES_NOT


def test_other_presets_results_make_a_prior_weaker_than_themselves():
    arm = {"k": K, "chips": chips_of(normal(-0.6, 1.2, 64))}
    prior = adoption.prior_from([arm], "veryfast.json")
    assert -0.6 < prior.mean < 0 and adoption.PAST_CHANGES.sd > prior.sd > 0.15
    assert "veryfast.json" in prior.why
    # two presets on the same clips are not twice the evidence
    assert adoption.prior_from([arm, arm], "both").sd == prior.sd


def test_the_clip_that_carries_the_mean_is_named():
    final = adoption.decide(chips_of([-20.0] + [0.1] * 63), K, final=True)
    name, without = final.influential
    assert name == "clip0" and abs(without - 0.1) < 1e-9 and "without clip0" in final.reason


def test_each_chip_must_improve_too():
    dj = normal(-1.0, 0.5, 64)
    dear = {"c8i": [0.0] * 64, "c8g": [8.0] * 64}  # +8 % CPU on c8g alone: k*8 = 1.6 > 1
    final = adoption.decide(chips_of(dj, dear), K, final=True)
    assert final.chip_means["c8g"] > 0 and final.verdict == adoption.DOES_NOT


def test_a_key_size_change_is_kept_up_to_the_allowance():
    scores = normal(0.1, 0.3, 64)
    assert adoption.decide(chips_of(scores), K, final=True).verdict == adoption.DOES_NOT
    kept = adoption.decide(chips_of(scores), K, final=True,
                           allowance=adoption.KEY_SIZE_ALLOWANCE)
    assert kept.verdict == adoption.IMPROVES
    assert adoption.decide(chips_of(normal(0.6, 0.3, 16)), K, final=False,
                           allowance=adoption.KEY_SIZE_ALLOWANCE).verdict == adoption.DOES_NOT


def test_a_unification_is_kept_up_to_its_allowance():
    scores = normal(0.15, 0.3, 64)  # slightly worse: a special case removed at a small cost
    assert adoption.decide(chips_of(scores), K, final=True).verdict == adoption.DOES_NOT
    kept = adoption.decide(chips_of(scores), K, final=True,
                           allowance=adoption.allowance_for({"unify": True}))
    assert kept.verdict == adoption.IMPROVES and kept.allowance == adoption.SIMPLICITY_VALUE
    assert adoption.decide(chips_of(normal(0.5, 0.3, 64)), K, final=True,
                           allowance=adoption.SIMPLICITY_VALUE).verdict == adoption.DOES_NOT


def test_a_stage_record_names_its_allowance():
    assert adoption.allowance_for({"key_size": False}) == 0.0  # a record from before --unify
    assert adoption.allowance_for({"key_size": True, "unify": False}) == \
        adoption.KEY_SIZE_ALLOWANCE
    assert adoption.allowance_for({"key_size": False, "unify": True}) == \
        adoption.SIMPLICITY_VALUE
    assert adoption.allowance_for({"special_case": True}) == -adoption.SIMPLICITY_VALUE


def test_a_new_special_case_must_gain_what_simplicity_is_worth():
    clips = chips_of(normal(-0.2, 0.6, 64))
    assert adoption.decide(clips, K, final=True).verdict == adoption.IMPROVES
    assert adoption.decide(clips, K, final=True, allowance=adoption.allowance_for(
        {"special_case": True})).verdict == adoption.DOES_NOT


def test_a_catastrophic_clip_is_flagged_by_name_but_does_not_decide():
    dj = normal(-2.0, 0.5, 64)
    dj[7] = 12.0  # one clip much worse (2026-11-29: texture and drone clips lost 23-39 %)
    final = adoption.decide(chips_of(dj), K, final=True, classes={"clip7": "texture"})
    assert [(f["clip"], f["class"]) for f in final.flags] == [("clip7", "texture")]
    assert final.verdict == adoption.IMPROVES  # a flag asks for a look; it never blocks


def test_the_rule_refuses_harm_and_keeps_small_gains():
    harm = adoption.operating_characteristics(0.2, 1.0, reps=4000)
    assert harm["accept"] < 0.1
    gain = adoption.operating_characteristics(-0.2, 1.0, reps=4000)
    assert gain["accept"] > 0.85


# --- the draw --------------------------------------------------------------------------

def fake_pool() -> list:
    clips = []
    for content_class, families in {"crowd": 30, "static": 25, "videocall": 20, "drone": 3,
                                    "texture": 4}.items():
        for f in range(families):
            for member in range(2):  # two clips per family
                clips.append(SimpleNamespace(
                    name=f"{content_class}_{f}_{member}", family=f"{content_class}-{f}",
                    content_class=content_class, dataset="ours", width=1280, height=720,
                    fps=30.0, source_kbps=9000.0, frames=600 if member else 150, grade="A"))
    return clips


def patch_draw(monkeypatch):
    monkeypatch.setattr(devclips, "enough_rungs", lambda clip: True)
    monkeypatch.setattr(devclips, "check_unsealed", lambda clips: None)
    monkeypatch.setattr(devscreen, "prepared_frames", lambda: {})


def test_the_draw_is_one_clip_per_family_in_the_benchmarks_class_mix(monkeypatch):
    patch_draw(monkeypatch)
    first, rest = devscreen.draw(fake_pool(), "2026-11-29")
    assert (len(first), len(rest)) == adoption.STAGES
    drawn = first + rest
    assert len({c["family"] for c in drawn}) == len(drawn)
    counts = {c: sum(d["content_class"] == c for d in drawn) for c in ("crowd", "static")}
    # the benchmark's weights (nceval.devsets.BENCHMARK_GROUPS), not the set's own mix: drone
    # and texture keep their 3 and 4 families, the other 57 go 12 : 15 : 15
    assert counts == {"crowd": 16, "static": 21}
    assert sum(c["content_class"] == "crowd" for c in first) == 4  # each stage in the mix (16 x 16/64)
    assert all(c["frames_available"] == devclips.LONG for c in drawn)  # a family's longest


def test_the_draw_rotates_and_a_confirmation_draws_other_families(monkeypatch):
    patch_draw(monkeypatch)
    pool = fake_pool()
    today = devscreen.draw(pool, "2026-11-29")
    assert devscreen.draw(pool, "2026-11-29") == today
    assert devscreen.draw(pool, "2026-11-30") != today
    used = {c["family"] for stage in today for c in stage}
    fresh = devscreen.draw(pool, "2026-11-29", used, stages=(10, 4))
    assert not used & {c["family"] for stage in fresh for c in stage}


def test_class_quotas_share_by_largest_remainder_within_what_a_class_has():
    weights = {"a": 13, "b": 12, "c": 11, "d": 2}
    assert devclips.class_quotas(weights, weights, 16) == {"a": 5, "b": 5, "c": 5, "d": 1}
    assert devclips.class_quotas({"a": 2, "b": 50}, {"a": 50, "b": 50}, 10) == {"a": 2, "b": 8}


# --- the two stages ----------------------------------------------------------------------

BASE, CAND = "nanocodec-av1@fast", "nanocodec-av1@fast~cand"
RUNGS = (300, 500, 800, 1200)


def points_for(clips: dict[str, float]) -> dict:
    """{id: point} with the candidate `gain` dB better on each clip, equal CPU."""
    out = {}
    for clip, gain in clips.items():
        for i, rung in enumerate(RUNGS):
            for family, quality in ((BASE, 30.0 + 3 * i), (CAND, 30.0 + 3 * i + gain)):
                pooled = {"psnr_y": quality, "psnr_u": quality + 5, "psnr_v": quality + 5,
                          "vmaf_v1": 2 * quality, "ms_ssim": 1 - 1 / quality}
                pid = f"{family}|{clip}|cbr{rung}"
                out[pid] = {"id": pid, "family": family, "input": clip, "rung": rung,
                            "fps": "30/1", "frames": 150, "windows": [150], "w": 64, "h": 64,
                            "frame_bytes": [rung * 1000 // 8 // 30] * 150, "pooled": pooled,
                            "cpu_s": 1.0, "anchor_extra": False}
    return out


def fake_runs(tmp_path: Path, name: str, clips: list[str], stage: dict) -> dict[str, Path]:
    runs = {}
    for series in devscreen.SERIES:
        run = tmp_path / f"{name}-{series}"
        run.mkdir()
        (run / "jobs.json").write_text(json.dumps([{"input": c, "class": "crowd"}
                                                   for c in clips]))
        (run / devscreen.ARM_FILE).write_text(json.dumps({"sequential": stage}))
        runs[series] = run
    return runs


def run_sequential(tmp_path, monkeypatch, gains: list[float]) -> tuple[dict, list]:
    """An adoption screen of one arm whose clips gain `gains` dB (16, then 48)."""
    first = {f"s1_{i}": g for i, g in enumerate(gains[:16])}
    second = {f"s2_{i}": g for i, g in enumerate(gains[16:])}
    stage = {"stage": 1, "seed": "t", "key_size": False, "families": [], "next": []}
    runs1 = fake_runs(tmp_path, "arm", list(first), stage)
    runs2 = fake_runs(tmp_path, "arm-s2", list(second), {**stage, "stage": 2})
    submitted = []
    monkeypatch.setattr(devscreen, "stage2_runs",
                        lambda *a: submitted.append("stage 2") or runs2)
    monkeypatch.setattr(devscreen, "gather", lambda a, arm, runs, builds, pool, k: (
        {s: points_for(first if runs is runs1 else second) for s in devscreen.SERIES}, {},
        False))
    monkeypatch.setattr(devscreen.front_k, "resolve", lambda codec, preset, k: (K, "test"))
    a = argparse.Namespace(codec="av1", k=None, base_commit_canonical=None)
    result = devscreen.judge_sequential(a, devscreen.Arm("fast", ("a.b=1",)), "c0ffee", runs1,
                                        {}, {})
    return result, submitted


def test_a_unify_screen_judges_at_the_unification_allowance(tmp_path, monkeypatch):
    first = {f"s1_{i}": -0.02 for i in range(16)}  # slightly worse clips (dB lost)
    stage = {"stage": 1, "seed": "t", "key_size": False, "unify": True, "families": [],
             "next": []}
    runs1 = fake_runs(tmp_path, "arm", list(first), stage)
    monkeypatch.setattr(devscreen, "stage2_runs", lambda *a: runs1)
    monkeypatch.setattr(devscreen, "gather", lambda a, arm, runs, builds, pool, k: (
        {s: points_for(first) for s in devscreen.SERIES}, {}, False))
    monkeypatch.setattr(devscreen.front_k, "resolve", lambda codec, preset, k: (K, "test"))
    a = argparse.Namespace(codec="av1", k=None, base_commit_canonical=None)
    result = devscreen.judge_sequential(a, devscreen.Arm("fast", ("a.b=1",)), "c0ffee", runs1,
                                        {}, {})
    assert result["decision"]["allowance"] == adoption.SIMPLICITY_VALUE


def test_a_futile_candidate_stops_after_stage_one(tmp_path, monkeypatch):
    result, submitted = run_sequential(tmp_path, monkeypatch, [-0.05] * 64)  # worse
    assert result["verdict"] == adoption.DOES_NOT and not submitted
    assert result["decision"]["clips"] == 16


def test_a_clear_gain_is_judged_over_both_stages(tmp_path, monkeypatch):
    gains = list(0.1 + 0.05 * np.random.default_rng(5).normal(size=64))
    result, submitted = run_sequential(tmp_path, monkeypatch, gains)
    assert submitted == ["stage 2"]
    assert result["verdict"] == adoption.IMPROVES and result["decision"]["clips"] == 64
    assert set(result["stages"]) == {"1", "2"} and len(result["draw"]["clips"]) == 64


# --- the hard check (tools/bench/hardcheck.py) -----------------------------------------------

def hard_screen(tmp_path, monkeypatch, stage_gain: float, hard_gain: float | None,
                series=tuple(devscreen.SERIES), shared: bool = False) -> tuple[dict, list]:
    """One arm's adoption screen with 16 stage-1 clips gaining `stage_gain` dB and, unless
    None, 4 hard clips gaining `hard_gain` dB (with `shared`, stage 1's clip s1_0 is a fifth
    hard clip, coded only in the hard run); returns (result, the runs gathered)."""
    monkeypatch.setattr(devscreen, "RUNS", tmp_path)
    first = {f"s1_{i}": stage_gain for i in range(16)}
    hard = {f"hard_{i}": hard_gain for i in range(4)} if hard_gain is not None else {}
    in_draw = ["s1_0"] if shared else []
    hard.update({n: first[n] for n in in_draw})
    stage = {"stage": 1, "seed": "t", "key_size": False, "families": [], "next": [],
             **({"hard": [{"name": c, "content_class": "crowd"} for c in hard],
                 "hard_in_draw": in_draw} if hard else {})}

    def runs_of(name, clips, record):
        runs = {}
        for s in series:
            run = tmp_path / f"{name}-{s}"
            run.mkdir()
            (run / "jobs.json").write_text(json.dumps([{"input": c, "class": "crowd"}
                                                       for c in clips]))
            (run / devscreen.ARM_FILE).write_text(json.dumps({"sequential": record}))
            runs[s] = run
        return runs
    runs1 = runs_of("arm", [c for c in first if c not in in_draw], stage)
    hard_runs = runs_of("arm" + devscreen.HARD_SUFFIX, list(hard),
                        {**stage, "stage": devscreen.HARD_STAGE}) if hard else {}
    gathered = []

    def gather(a, arm, runs, builds, pool, k):
        gathered.append("hard" if runs == hard_runs else "stage 1")
        clips = hard if runs == hard_runs else {c: g for c, g in first.items()
                                                 if c not in in_draw}
        return {s: points_for(clips) for s in series}, {}, False
    monkeypatch.setattr(devscreen, "gather", gather)
    monkeypatch.setattr(devscreen, "stage2_runs", lambda *a: runs1)
    monkeypatch.setattr(devscreen.devpool, "adopt", lambda series, run: False)
    monkeypatch.setattr(devscreen, "local_check", lambda judged, runs, points: None)
    monkeypatch.setattr(devscreen.front_k, "resolve", lambda codec, preset, k: (K, "test"))
    a = argparse.Namespace(codec="av1", k=None, base_commit_canonical=None)
    return devscreen.judge_sequential(a, devscreen.Arm("fast", ("a.b=1",)), "c0ffee", runs1,
                                      {}, {}), gathered


def test_the_hard_check_never_counts_in_the_verdict(tmp_path, monkeypatch):
    (tmp_path / "plain").mkdir()
    (tmp_path / "hard").mkdir()
    plain, _ = hard_screen(tmp_path / "plain", monkeypatch, 0.1, None)
    checked, gathered = hard_screen(tmp_path / "hard", monkeypatch, 0.1, -0.01)
    assert gathered[0] == "hard"  # judged before stage 1
    assert checked["verdict"] == plain["verdict"] and checked["chips"] == plain["chips"]
    assert checked["decision"] == plain["decision"]
    assert not any(c.startswith("hard_") for chip in checked["chips"].values()
                   for c in chip["per_clip"])
    hard = checked["hard_check"]
    assert not hard["stop"] and set(hard["clips"]) == {f"hard_{i}" for i in range(4)}
    assert "never counted in the verdict" in devscreen.describe(checked)


def test_a_hard_clip_in_the_draw_is_coded_once_and_counts_as_a_draw_clip(tmp_path, monkeypatch):
    (tmp_path / "plain").mkdir()
    (tmp_path / "shared").mkdir()
    # a futile change: stage 1 alone, so its 16 clips are the whole comparison
    plain, _ = hard_screen(tmp_path / "plain", monkeypatch, -0.05, None)
    shared, gathered = hard_screen(tmp_path / "shared", monkeypatch, -0.05, -0.01, shared=True)
    assert gathered[0] == "hard" and gathered.count("hard") == 1  # coded once, judged first
    assert shared["chips"] == plain["chips"] and shared["decision"] == plain["decision"]
    assert shared["verdict"] == adoption.DOES_NOT and shared["decision"]["clips"] == 16
    assert "s1_0" in shared["hard_check"]["clips"] and shared["hard_check"]["in_draw"] == ["s1_0"]
    assert "s1_0" in shared["draw"]["clips"]


def test_a_change_broken_on_the_hard_clips_stops_early(tmp_path, monkeypatch):
    result, gathered = hard_screen(tmp_path, monkeypatch, 0.1, -1.0)
    assert result["verdict"] == hardcheck.HARD_STOP and result["hard_check"]["stop"]
    assert gathered == ["hard", "stage 1"]  # the paid chips coded stage 1 beside it: no stage 2


def test_a_local_screen_broken_on_the_hard_clips_codes_nothing_more(tmp_path, monkeypatch):
    result, gathered = hard_screen(tmp_path, monkeypatch, 0.1, -1.0, (devscreen.LOCAL,))
    assert result["verdict"] == hardcheck.HARD_STOP and gathered == ["hard"]
    [row] = quick.ledger_rows({"arms": [{**result, "k": K, "commit": "c" * 40,
                                         "codec": "av1", "base_params": [],
                                         "params": ["a.b=1"], "preset": "fast"}]}, "t")
    assert row["level"].endswith(quick.HARD_SUFFIX) and row["draw"] == "hard:t"


def test_the_hard_check_rule():
    flat = hardcheck.FLAT_CURVE_CLIP

    def judged(clips: dict[str, float], missing=None):
        per = {c: {"dj_pct": dj, "dcpu_pct": 0.0} for c, dj in clips.items()}
        score = float(np.mean(list(clips.values())))
        return {"chips": {"pc": {"per_clip": per, "score": score}}, "missing": missing or {}}
    calm = hardcheck.summarise(judged({"a": 0.5, "b": 3.0, "c": -2.0}), 0.5, None)
    assert not calm["stop"] and calm["looks"] == ["b"]
    one = hardcheck.summarise(judged({"a": 6.0, "b": -3.0, "c": -2.0}), 0.5, None)
    assert one["stop"] and "a dJ" in one["reason"]
    mean = hardcheck.summarise(judged({"a": 1.5, "b": 1.5}), 0.5, None)
    assert mean["stop"] and "mean score" in mean["reason"]
    flat_only = hardcheck.summarise(judged({flat: 9.0, "b": -9.0}), 0.5, {"psnr_yuv": 0.1})
    assert not flat_only["stop"]
    assert "flat-curve clip, never a stop: psnr_yuv +0.10 %" in \
        "\n".join(hardcheck.describe(flat_only))
    partial = hardcheck.summarise(judged({"a": 9.0}, {"pc": {"b": "no score"}}), 0.5, None)
    assert not partial["stop"] and "incomplete" in partial["reason"]


def test_the_hard_check_leaves_the_draw_alone(monkeypatch):
    patch_draw(monkeypatch)
    pool = fake_pool()
    monkeypatch.setattr(devscreen, "pool_clips", lambda which=None: pool)
    hard = [{"name": "crowd_0_1", "why": "x"}, {"name": "static_3_0", "why": "y"},
            {"name": "videocall_1_1", "why": "z"}]
    monkeypatch.setattr(devclips, "fixed_list", lambda: hard)
    monkeypatch.setattr(hardcheck, "HARD_CLIPS", 3)
    args = lambda *extra: argparse.Namespace(
        fast_loop=False, long_window=False, clips=None, disjoint_from=[], draw="2026-11-29",
        key_size=False, unify=False, special_case=False, prior=None,
        prior_from=None, prior_why=None, no_hard_check="--no-hard-check" in extra)
    off_first, off = devscreen.screen_clips(args("--no-hard-check"))
    on_first, on = devscreen.screen_clips(args())
    assert on_first == off_first and on["next"] == off["next"]
    assert on["families"] == off["families"] and "hard" not in off
    drawn = {c["name"] for c in on_first + on["next"]}
    assert [c["name"] for c in on["hard"]] == [e["name"] for e in hard]
    assert set(on["hard_in_draw"]) == {e["name"] for e in hard} & drawn
    jobs = [{"input": n} for n in drawn]
    assert {j["input"] for j in devscreen.drop_hard(jobs, on)} == drawn - set(on["hard_in_draw"])

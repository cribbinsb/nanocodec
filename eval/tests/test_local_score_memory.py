"""The PC's scoring passes (tools/bench/localscore.py, devscreen.py): their memory fits the
scoring service, passes beyond it queue for a place, and a pass killed for memory is scored
again from its stored streams, never re-encoded (2026-11-29: two killed passes cost two screen
verdicts, and one screen re-encoded all 368 jobs of a chip)."""
import argparse
import sys
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "bench"))
import devscreen  # noqa: E402
import localscore  # noqa: E402
import score  # noqa: E402
from nceval import gpuscore  # noqa: E402


def gib(text: str) -> int:
    assert text.endswith("G")
    return int(text[:-1]) << 30


def test_the_decodes_have_a_budget_inside_the_pass_cap():
    env = localscore.local_env(Path("/nonexistent/vmafx"), 20 << 30)
    assert int(env[localscore.MEMORY_BUDGET_ENV]) == 20 << 30
    assert localscore.pass_memory_max(20 << 30) > 20 << 30


def test_the_budget_holds_every_workers_largest_decode_or_cuts_the_workers(monkeypatch):
    monkeypatch.delenv(localscore.DECODE_BUDGET_ENV, raising=False)
    per_worker = (1 << 30) + score.PC_WORKER_OVERHEAD_BYTES
    budget, workers, why = localscore.pass_budget(20, 1 << 30, f"MemAvailable: {60 * 2**20} kB\n")
    assert (budget, workers) == (20 * per_worker, 20) and "20 workers" in why
    budget, workers, why = localscore.pass_budget(20, 1 << 30, f"MemAvailable: {10 * 2**20} kB\n")
    assert workers == int(10 * 2**30 * localscore.DECODE_BUDGET_CAP_SHARE) // per_worker
    assert budget == workers * per_worker and "cut 20 ->" in why


def test_a_pass_beyond_the_places_waits_for_one(tmp_path, monkeypatch):
    monkeypatch.setattr(localscore.gpuscore, "queue_dir", lambda: tmp_path)
    held = [localscore.pass_places() for _ in range(localscore.LOCAL_PASSES)]
    for place in held:
        assert place.acquire(wait_s=1) is None
    late = localscore.pass_places()
    assert "busy" in late.acquire(wait_s=0, sleep=lambda _: None)
    held[0].release()
    assert late.acquire(wait_s=1) is None
    for place in [late, *held[1:]]:
        place.release()


def score_args(run: Path) -> argparse.Namespace:
    return argparse.Namespace(verify_scorer=False, run=run, series="c8i", ids=None,
                              score_workers=None, tag="-", rescore=False, follow=0,
                              no_merge=False)


def test_a_killed_pass_is_scored_again_and_keeps_what_it_scored(tmp_path, monkeypatch):
    run = tmp_path / "run"
    base = run / "series" / "c8i"
    base.mkdir(parents=True)
    (run / "jobs.json").write_text("[]")
    streams = [{"id": f"s{i}"} for i in range(3)]
    scored: set[str] = set()
    merged, passes = [], []

    def run_pass(_run, _base, todo, work, _workers, _tool):
        passes.append([r["id"] for r in todo])
        out = work / "out"
        out.mkdir(parents=True)
        if len(passes) == 1:  # the first pass scores one stream, then is killed
            (out / "scores.jsonl").write_text('{"id": "s0"}\n{"id": "s1", "per_')
            raise localscore.PassKilled("refused: local score.py killed [-9]")
        (out / "scores.jsonl").write_text("".join(f'{{"id": "{r["id"]}"}}\n' for r in todo))
        return out / "scores.jsonl"

    def merge_pass(_base, scores, _keys=None):
        ids = [line.split('"')[3] for line in scores.read_text().splitlines()]
        merged.append(ids)
        scored.update(ids)
        return len(ids)

    monkeypatch.setattr(localscore, "scorer_tool", lambda: Path("/vmafx"))
    monkeypatch.setattr(localscore, "scorer_identity", lambda _tool: "sha")
    monkeypatch.setattr(localscore, "unscored", lambda _b, done, _ids, _r: [
        dict(r) for r in streams if r["id"] not in done])
    monkeypatch.setattr(localscore, "copy_known", lambda _b, _s, todo, _k: todo)
    monkeypatch.setattr(localscore, "defer_to_twin", lambda _r, _s, todo: todo)
    monkeypatch.setattr(localscore, "pass_share", lambda todo: todo)
    monkeypatch.setattr(localscore, "run_pass", run_pass)
    monkeypatch.setattr(localscore, "merge_pass", merge_pass)
    monkeypatch.setattr(localscore.time, "sleep", lambda _s: None)
    localscore.score_local(score_args(run), lambda _b: set(scored), None, None)
    assert passes == [["s0", "s1", "s2"], ["s1", "s2"]]
    assert merged == [["s0"], ["s1", "s2"]]


def test_a_pass_killed_every_time_gives_up(tmp_path, monkeypatch):
    run = tmp_path / "run"
    (run / "series" / "c8i").mkdir(parents=True)
    (run / "jobs.json").write_text("[]")
    attempts = []

    def run_pass(*_args):
        attempts.append(1)
        raise localscore.PassKilled("refused: local score.py killed [-9]")

    monkeypatch.setattr(localscore, "scorer_tool", lambda: Path("/vmafx"))
    monkeypatch.setattr(localscore, "scorer_identity", lambda _tool: "sha")
    monkeypatch.setattr(localscore, "unscored", lambda *_a: [{"id": "s0"}])
    monkeypatch.setattr(localscore, "copy_known", lambda _b, _s, todo, _k: todo)
    monkeypatch.setattr(localscore, "defer_to_twin", lambda _r, _s, todo: todo)
    monkeypatch.setattr(localscore, "pass_share", lambda todo: todo)
    monkeypatch.setattr(localscore, "run_pass", run_pass)
    monkeypatch.setattr(localscore.time, "sleep", lambda _s: None)
    with pytest.raises(localscore.PassKilled):
        localscore.score_local(score_args(run), lambda _b: set(), None, None)
    assert len(attempts) == localscore.PASS_ATTEMPTS


def test_a_chip_whose_scoring_failed_is_neither_recoded_nor_pruned(tmp_path, monkeypatch):
    runs = {"c8i": tmp_path / "a-c8i", "c8g": tmp_path / "a-c8g"}
    pruned, retried = [], []
    monkeypatch.setattr(devscreen, "measure", lambda *_a: {
        "c8i": f"{devscreen.SCORING_FAILED} (log)"})
    monkeypatch.setattr(devscreen, "load_points", lambda _run: {})
    monkeypatch.setattr(devscreen, "run_clips", lambda _run: ["clip"])
    monkeypatch.setattr(devscreen, "verdict", lambda *_a: {"missing": {
        "c8i": {"clip": "no score"}, "c8g": {"clip": "quarantined"}}})
    monkeypatch.setattr(devscreen, "retry_missing", lambda _runs, lacking, *_a: (
        retried.append(set(lacking)) or ({}, {})))
    monkeypatch.setattr(devscreen.devpool, "done", lambda _run, _series: True)
    monkeypatch.setattr(devscreen.fleet, "prune", lambda _run, series, modes: pruned.append(series))
    arm = devscreen.Arm("medium", ())
    a = argparse.Namespace(codec="av1")
    _, failures, _ = devscreen.gather(a, arm, runs, {"x86_64": Path("/dec")}, {}, 0.1)
    assert retried == [{"c8g"}]  # only the chip that lacks encodes is coded again
    assert pruned == ["c8g"]  # the unscored chip's streams stay for a resumed screen
    assert devscreen.rescorable(failures) == {"c8i"}


def test_the_clip_cache_keeps_its_cap_and_the_clips_in_use(tmp_path):
    """Least recently used clips go past the cap; a clip used recently stays even then."""
    import os
    import time
    old, recent = tmp_path / "old.yuv", tmp_path / "recent.yuv"
    old.write_bytes(b"x" * 100)
    recent.write_bytes(b"x" * 100)
    os.utime(old, (time.time() - 10_000, time.time() - 10_000))
    localscore.evict_clip_cache(tmp_path, cap=50, in_use_s=3600)
    assert not old.exists() and recent.exists()


def test_a_new_pass_waits_for_its_memory_and_gives_up_after_the_wait():
    """A pass is admitted only with PASS_MIN_AVAILABLE_BYTES available (2026-12-11: four
    passes at once, as many as the scorer's turns)."""
    seen = iter([4 << 30, 8 << 30, 20 << 30])
    sleeps = []
    assert localscore.wait_for_pass_memory(wait_s=600, available=lambda: next(seen),
                                           sleep=sleeps.append) is None
    assert len(sleeps) == 2
    why = localscore.wait_for_pass_memory(wait_s=30, available=lambda: 4 << 30,
                                          sleep=lambda _: None)
    assert why and "12 GiB" in why


def test_as_many_passes_as_the_scorer_has_turns():
    sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "dev"))
    import pool_ab  # noqa: PLC0415
    assert localscore.LOCAL_PASSES == pool_ab.TURNS

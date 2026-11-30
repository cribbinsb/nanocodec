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
from nceval import gpuscore  # noqa: E402


def gib(text: str) -> int:
    assert text.endswith("G")
    return int(text[:-1]) << 30


def test_the_decodes_have_a_budget_inside_the_pass_cap():
    env = localscore.local_env(Path("/nonexistent/vmafx"))
    assert int(env[localscore.MEMORY_BUDGET_ENV]) == localscore.LOCAL_DECODE_BUDGET_BYTES
    assert localscore.LOCAL_DECODE_BUDGET_BYTES < gib(localscore.LOCAL_MEMORY_MAX)


def test_the_concurrent_passes_and_a_quick_fit_the_scoring_service():
    held = localscore.LOCAL_PASSES * gib(localscore.LOCAL_MEMORY_MAX)
    assert held + gpuscore.COMMAND_MEMORY_BYTES <= gib(gpuscore.SCOPE_MEMORY_MAX)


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

    def merge_pass(_base, scores):
        ids = [line.split('"')[3] for line in scores.read_text().splitlines()]
        merged.append(ids)
        scored.update(ids)
        return len(ids)

    monkeypatch.setattr(localscore, "scorer_tool", lambda: Path("/vmafx"))
    monkeypatch.setattr(localscore, "proven", lambda _identity: True)
    monkeypatch.setattr(localscore, "scorer_identity", lambda _tool: "sha")
    monkeypatch.setattr(localscore, "unscored", lambda _b, done, _ids, _r: [
        dict(r) for r in streams if r["id"] not in done])
    monkeypatch.setattr(localscore, "copy_known", lambda _b, _s, todo: todo)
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
    monkeypatch.setattr(localscore, "proven", lambda _identity: True)
    monkeypatch.setattr(localscore, "scorer_identity", lambda _tool: "sha")
    monkeypatch.setattr(localscore, "unscored", lambda *_a: [{"id": "s0"}])
    monkeypatch.setattr(localscore, "copy_known", lambda _b, _s, todo: todo)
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
    arm = argparse.Namespace(preset="medium")
    a = argparse.Namespace(codec="av1")
    _, failures, _ = devscreen.gather(a, arm, runs, {"x86_64": Path("/dec")}, {}, 0.1)
    assert retried == [{"c8g"}]  # only the chip that lacks encodes is coded again
    assert pruned == ["c8g"]  # the unscored chip's streams stay for a resumed screen
    assert devscreen.rescorable(failures) == {"c8i"}

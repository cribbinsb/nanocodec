"""The janitor (tools/dev/janitor.py): cargo target pruning, growth alerts, in-use detection,
and aws_cpu_ab's clip leases."""

import json
import os
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "dev"))
import aws_cpu_ab  # noqa: E402
import janitor  # noqa: E402

from nceval import retention  # noqa: E402

HOUR = 3600


def artifact(path: Path, size: int, age_h: float) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(b"x" * size)
    stamp = time.time() - age_h * HOUR
    os.utime(path, (stamp, stamp))


def test_prune_target_drops_idle_artifacts_then_the_oldest_until_it_fits(tmp_path):
    gate = tmp_path / "gate"
    artifact(gate / "deps" / "libold-1.rlib", 4096, 48)
    artifact(gate / "incremental" / "old-1" / "s-1", 4096, 30)
    stamp = time.time() - 30 * HOUR
    os.utime(gate / "incremental" / "old-1", (stamp, stamp))  # a session dir's own mtime
    artifact(gate / "deps" / "libmid-1.rlib", 4096, 3)
    artifact(gate / "deps" / "libnew-1.rlib", 4096, 1)
    assert janitor.prune_target(tmp_path, cap_bytes=1 << 30) >= 8192  # idle ones only
    assert not (gate / "deps" / "libold-1.rlib").exists()
    assert not (gate / "incremental" / "old-1").exists()
    assert (gate / "deps" / "libmid-1.rlib").exists()
    janitor.prune_target(tmp_path, cap_bytes=6000)  # over the cap: the oldest goes
    assert not (gate / "deps" / "libmid-1.rlib").exists()
    assert (gate / "deps" / "libnew-1.rlib").exists()


def test_growth_alerts_past_the_daily_limit(tmp_path):
    now = time.time()
    log = tmp_path / janitor.USAGE_LOG
    log.parent.mkdir(parents=True)
    gb = 1e9
    rows = [{"time": now - 25 * HOUR, "bytes": 300 * gb}, {"time": now, "bytes": 310 * gb}]
    log.write_text("".join(json.dumps(r) + "\n" for r in rows))
    assert janitor.growth_problem(tmp_path, now) is None
    rows[-1]["bytes"] = 330 * gb
    log.write_text("".join(json.dumps(r) + "\n" for r in rows))
    assert "grew 30 GB" in janitor.growth_problem(tmp_path, now)


def test_in_use_sees_an_open_file(tmp_path):
    held = tmp_path / "busy"
    held.mkdir()
    import subprocess
    proc = subprocess.Popen(["sleep", "30"], cwd=held)
    try:
        assert "works in it" in retention.in_use(held)
        assert retention.in_use(tmp_path / "other") is None
    finally:
        proc.kill()


def test_a_runs_clips_go_at_its_end_unless_another_run_holds_them(tmp_path, monkeypatch):
    monkeypatch.setattr(aws_cpu_ab, "CLIP_CACHE", tmp_path)
    monkeypatch.setattr(retention, "data_root", lambda: tmp_path / "elsewhere")
    mine, shared = tmp_path / "a.yuv.zst", tmp_path / "b.yuv.zst"
    with aws_cpu_ab.ClipLeases() as other:
        other.take(shared)
        with aws_cpu_ab.ClipLeases() as leases:
            for clip in (mine, shared):
                leases.take(clip)
                clip.write_bytes(b"clip")
        assert not mine.exists()
        assert shared.exists()  # the other run still holds it
    assert not shared.exists()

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


def test_the_janitor_never_removes_a_held_local_screen_clip_or_a_lock(tmp_path, monkeypatch):
    """2026-12-09 (review): the generic age-based sweep removed the local screens' clip stores
    whole once a day old, held clips and the stable lock files with them (a lease taken does
    not move an mtime). The janitor's sequence, localscreen.sweep then retention.sweep on the
    real manifest, over day-old stores: what is held stays, the lock files stay, and the old
    store (2026-12-09, still used by screens on the old code) is left alone, held or not."""
    import fcntl
    sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "bench"))
    import localscreen
    home = tmp_path / "work" / "localscreen"
    monkeypatch.setenv(retention.DATA_ROOT_ENV, str(tmp_path))
    monkeypatch.setattr(localscreen, "CLIPS", home / "keyed-clips")
    monkeypatch.setattr(localscreen, "SCRATCH", home / "scratch")
    monkeypatch.setattr(localscreen, "decompress", lambda source, target: target.write_bytes(b"y"))
    monkeypatch.setattr(localscreen.diskguard, "check_disk", lambda work: None)
    held_new = localscreen.Leases()
    new_raw = held_new.take("c1@4x2@150f", Path("c1.yuv.zst"))
    localscreen.Leases().take("c2@4x2@150f", Path("c2.yuv.zst"))  # its holder "died"
    import gc
    gc.collect()
    old = home / "clips"
    old.mkdir()
    for name in ("c3.yuv", "c3.lease", "c4.yuv", "c4.lease", "c5.yuv"):
        (old / name).write_bytes(b"y")
    old_lease = open(old / "c3.lease", "a")  # an old-code screen holds c3
    fcntl.flock(old_lease, fcntl.LOCK_SH)
    (home / "scratch").mkdir()

    def age() -> None:  # everything a day old (a removal moves its directory's mtime)
        stamp = time.time() - 25 * HOUR
        for path in [*tmp_path.rglob("*"), tmp_path / "work", home]:
            os.utime(path, (stamp, stamp))
    age()
    localscreen.sweep()
    age()
    retention.sweep(apply=True, root=tmp_path, say=lambda _: None)
    assert new_raw.read_bytes() == b"y" and (old / "c3.yuv").read_bytes() == b"y"
    assert (home / "keyed-clips" / "c1@4x2@150f.lock").exists()
    assert (home / "keyed-clips" / "c2@4x2@150f.lock").exists()
    assert not (home / "keyed-clips" / "c2@4x2@150f.yuv").exists()
    assert {p.name for p in old.iterdir()} == {"c3.yuv", "c3.lease", "c4.yuv", "c4.lease",
                                               "c5.yuv"}
    held_new.release("c1@4x2@150f")
    old_lease.close()
    localscreen.sweep()
    assert not new_raw.exists() and (old / "c4.yuv").exists()

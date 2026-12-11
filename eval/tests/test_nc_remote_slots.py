"""tools/dev/nc_remote_job.py: verify's kept slots and the overflow signal."""
import fcntl
import json
import os
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "dev"))
import nc_remote_job  # noqa: E402


def box(tmp_path, monkeypatch, slots=12):
    monkeypatch.setattr(nc_remote_job, "BOX", tmp_path)
    (tmp_path / "slots").mkdir()
    (tmp_path / "jobs").mkdir()
    for slot in range(slots):
        (tmp_path / "slots" / str(slot)).touch()


def test_verify_has_kept_slots_and_agents_use_the_rest(tmp_path, monkeypatch):
    box(tmp_path, monkeypatch)
    names = lambda job: [p.name for p in nc_remote_job.job_slots(job)]
    assert names("verifier-tests")[:2] == ["0", "1"] and len(names("verifier-x")) == 12
    assert names("agent") == [str(i) for i in range(2, 12)]


def test_free_counts_agents_slots_and_the_oldest_wait(tmp_path, monkeypatch, capsys):
    box(tmp_path, monkeypatch, slots=3)
    held = (tmp_path / "slots" / "2").open("w")
    fcntl.flock(held, fcntl.LOCK_EX)
    (tmp_path / "jobs" / "a").mkdir()
    since = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(time.time() - 150))
    (tmp_path / "jobs" / "a" / "waiting.json").write_text(json.dumps({"since": since,
                                                                       "pid": os.getpid()}))
    nc_remote_job.print_free()
    free, waited = capsys.readouterr().out.split()
    assert free == "0" and 148 <= int(waited) <= 152  # slot 2 held; 0-1 are verify's


def test_a_record_whose_process_is_gone_or_predates_the_boot_holds_nothing(tmp_path, monkeypatch,
                                                                        capsys):
    box(tmp_path, monkeypatch, slots=3)
    held = (tmp_path / "slots" / "0").open("w")
    fcntl.flock(held, fcntl.LOCK_EX)  # verify's job holds slot 0 now
    stamp = lambda t: time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(t))
    for name, record in (
            ("verifier-tests", {"slot": "0", "pid": os.getpid(), "command": "verify",
                                "started": stamp(time.time())}),
            # baked into the image five days before this boot, on slot 0 too
            ("av1-writer", {"slot": "0", "pid": os.getpid(), "command": "cargo test",
                            "started": "2026-11-16T09:39:28Z"}),
            ("gone", {"slot": "1", "pid": 2 ** 22 + 1, "command": "x",
                      "started": stamp(time.time())})):
        (tmp_path / "jobs" / name).mkdir()
        (tmp_path / "jobs" / name / "running.json").write_text(json.dumps(record))
    (tmp_path / "jobs" / "av1-writer" / "waiting.json").write_text(
        json.dumps({"since": "2026-11-16T09:39:28Z"}))
    monkeypatch.setattr(nc_remote_job, "boot_time", lambda: time.time() - 3600)
    nc_remote_job.print_status()
    out = capsys.readouterr().out
    assert "slot 0: verifier-tests since" in out and "av1-writer" not in out
    assert "slot 1: free" in out and "queue: 0 waiting" in out
    assert not (tmp_path / "jobs" / "av1-writer" / "running.json").exists()
    assert not (tmp_path / "jobs" / "gone" / "running.json").exists()


def fake_disk(monkeypatch, free_gib):
    """shutil.disk_usage reports `free_gib(removed)` GiB; rmtree is recorded, not done."""
    import collections
    removed = []
    Usage = collections.namedtuple("Usage", "total used free")
    monkeypatch.setattr(nc_remote_job.shutil, "disk_usage",
                        lambda _: Usage(0, 0, int(free_gib(removed)) << 30))
    monkeypatch.setattr(nc_remote_job.shutil, "rmtree",
                        lambda d, **_: removed.append(f"{d.parent.name}/{d.name}"))
    return removed


def used(path, hours_ago):
    path.mkdir(parents=True, exist_ok=True)
    (path / nc_remote_job.LAST_USED).touch()
    stamp = time.time() - 3600 * hours_ago
    os.utime(path / nc_remote_job.LAST_USED, (stamp, stamp))


def test_the_janitor_prunes_idle_trees_and_jobs_oldest_first_never_live_ones(tmp_path,
                                                                             monkeypatch):
    box(tmp_path, monkeypatch, slots=2)
    now = time.time()
    monkeypatch.setattr(nc_remote_job, "boot_time", lambda: now - 86400)
    for name, hours in (("current", 0), ("fresh", 1), ("verifier-tests", 30),
                        ("cpuab-x86_64", 30), ("running", 40), ("old", 7), ("older", 9)):
        used(tmp_path / "jobs" / name, hours)
    for key, hours in (("wt-a", 20), ("wt-live", 50), ("wt-b", 2)):
        used(tmp_path / nc_remote_job.TREES / key, hours)
    (tmp_path / "jobs" / "running" / "running.json").write_text(json.dumps(
        {"slot": "0", "pid": os.getpid(), "command": "x", "tree": "wt-live",
         "started": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())}))
    # 70 GiB free, 5 more per removal: two idle removals reach the 80 GiB mark
    removed = fake_disk(monkeypatch, lambda r: 70 + 5 * len(r))
    nc_remote_job.janitor({"current"})
    assert removed == ["trees/wt-a", "jobs/older"]
    # plenty of room: nothing goes, however old
    removed = fake_disk(monkeypatch, lambda r: 100)
    nc_remote_job.janitor({"current"})
    assert removed == []
    # under the 40 GiB floor any idle one goes, least recently used first; over it, only
    # those unused for PRUNE_IDLE_HOURS
    removed = fake_disk(monkeypatch, lambda r: 20 + 6 * len(r))
    nc_remote_job.janitor({"current"})
    assert removed == ["trees/wt-a", "jobs/older", "jobs/old", "trees/wt-b"]
    removed.clear()
    nc_remote_job.drop(["fresh", "running", "verifier-tests", "unknown"])
    assert removed == ["jobs/fresh"]
    removed.clear()
    nc_remote_job.drop(["wt-live", "wt-b"], nc_remote_job.TREES)
    assert removed == ["trees/wt-b"]


def test_the_janitor_removes_the_old_layouts_per_name_targets_unless_their_job_runs(
        tmp_path, monkeypatch):
    box(tmp_path, monkeypatch, slots=2)
    monkeypatch.setattr(nc_remote_job, "boot_time", lambda: time.time() - 86400)
    for name in ("idle", "running", "linked"):
        used(tmp_path / "jobs" / name, 0)
    (tmp_path / "jobs" / "idle" / "target").mkdir()
    (tmp_path / "jobs" / "running" / "target").mkdir()
    (tmp_path / "jobs" / "linked" / "target").symlink_to(tmp_path / "slots")
    (tmp_path / "jobs" / "running" / "running.json").write_text(json.dumps(
        {"slot": "0", "pid": os.getpid(), "command": "x",
         "started": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())}))
    removed = fake_disk(monkeypatch, lambda r: 100)
    nc_remote_job.janitor(set())
    assert removed == ["idle/target"]


def copy(root, files):
    """A job's source copy as the sync leaves it: changed files written now."""
    for relative, text in files.items():
        path = root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        if not path.exists() or path.read_text() != text:
            path.write_text(text)
    return root


def test_every_copy_of_one_content_gets_one_mtime_and_a_changed_content_a_new_one(tmp_path,
                                                                                monkeypatch):
    monkeypatch.setattr(nc_remote_job, "live_claims", lambda tree: {})  # one job at a time
    tree = tmp_path / "tree"
    tree.mkdir()
    a = copy(tmp_path / "a", {"src/lib.rs": "one", "Cargo.toml": "[x]"})
    (a / "remote-out").mkdir()
    (a / "remote-out" / "big.bin").write_text("never read")
    assert nc_remote_job.stamp_sources(a, tree) == (2, True)
    first = (a / "src/lib.rs").stat().st_mtime_ns
    time.sleep(0.01)
    b = copy(tmp_path / "b", {"src/lib.rs": "one", "Cargo.toml": "[x]"})
    assert nc_remote_job.stamp_sources(b, tree) == (0, True)
    assert (b / "src/lib.rs").stat().st_mtime_ns == first
    # b builds an edit; a, still holding the old content, must look newer than that build
    copy(b, {"src/lib.rs": "two"})
    assert nc_remote_job.stamp_sources(b, tree) == (1, True)
    edited = (b / "src/lib.rs").stat().st_mtime_ns
    time.sleep(0.01)
    assert nc_remote_job.stamp_sources(a, tree) == (1, True)
    assert (a / "src/lib.rs").stat().st_mtime_ns > edited
    assert "remote-out/big.bin" not in json.loads((tree / nc_remote_job.STAMPS).read_text())


def test_a_live_job_with_other_sources_sends_a_job_to_a_target_of_its_own(tmp_path,
                                                                          monkeypatch):
    tree = tmp_path / "tree"
    tree.mkdir()
    a = copy(tmp_path / "a", {"src/lib.rs": "one"})
    b = copy(tmp_path / "b", {"src/lib.rs": "two"})
    assert nc_remote_job.stamp_sources(a, tree)[1]  # this process's claim: content "one"
    assert nc_remote_job.stamp_sources(b, tree) == (0, False)
    assert nc_remote_job.stamp_sources(a, tree)[1]  # the same content shares
    # the claiming job ended: its claim no longer counts
    monkeypatch.setattr(nc_remote_job, "process_token", lambda pid: f"{pid}:other-start")
    assert nc_remote_job.stamp_sources(b, tree) == (1, True)


def test_a_job_with_a_queue_limit_gives_up_unstarted_when_no_slot_frees(tmp_path, monkeypatch):
    """--queue-limit: the job leaves the queue (STATUS_REQUEUE) so nc-remote can place it on
    the overflow box (2026-12-04: queued jobs never moved while the overflow box idled)."""
    box(tmp_path, monkeypatch, slots=3)
    held = (tmp_path / "slots" / "2").open("w")
    fcntl.flock(held, fcntl.LOCK_EX)
    waiting = tmp_path / "jobs" / "waiting.json"
    waiting.write_text("{}")
    assert nc_remote_job.take_slot(waiting, "agent", limit_s=0) is None
    assert not waiting.exists()
    held.close()
    lock, name = nc_remote_job.take_slot(waiting, "agent", limit_s=0)
    assert name == "2"
    lock.close()

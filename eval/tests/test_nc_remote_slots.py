"""tools/dev/nc_remote_job.py: verify's kept slots and the overflow signal."""
import fcntl
import json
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
    (tmp_path / "jobs" / "a" / "waiting.json").write_text(json.dumps({"since": since}))
    nc_remote_job.print_free()
    free, waited = capsys.readouterr().out.split()
    assert free == "0" and 148 <= int(waited) <= 152  # slot 2 held; 0-1 are verify's

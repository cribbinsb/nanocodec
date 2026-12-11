"""tools/dev/fix_forward.py: run/fix-forward updated under one lock (no record lost)."""

import os
import subprocess
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
SCRIPT = REPO / "tools" / "dev" / "fix_forward.py"
WRITERS = 24


def run(data: Path, *args: str) -> subprocess.Popen:
    return subprocess.Popen([sys.executable, str(SCRIPT), *args],
                            env={**os.environ, "NC_DATA_ROOT": str(data)})


def test_concurrent_adds_and_drops_lose_nothing(tmp_path):
    """Streams adds, tests drops and adds at once: every record that should stay stays."""
    run_dir = tmp_path / "run"
    run_dir.mkdir()
    stale = [f"s{n} b /logs/verify-{n:09d}.log" for n in range(WRITERS)]
    (run_dir / "fix-forward").write_text("".join(f"{line}\n" for line in stale))
    procs = [run(tmp_path, "add", f"h{n}", "b", f"/logs/verify-streams-{n:09d}.log")
             for n in range(WRITERS)]
    procs += [run(tmp_path, "drop", r"/verify-[0-9]*\.log$") for _ in range(4)]
    assert all(proc.wait(60) == 0 for proc in procs)
    lines = (run_dir / "fix-forward").read_text().splitlines()
    assert sorted(lines) == sorted(f"h{n} b /logs/verify-streams-{n:09d}.log"
                                   for n in range(WRITERS))


def test_forget_removes_only_that_log(tmp_path):
    (tmp_path / "run").mkdir()
    (tmp_path / "run" / "fix-forward").write_text("a b /x/one.log\nc d /x/one.log.old\n")
    assert run(tmp_path, "forget", "/x/one.log").wait(10) == 0
    assert (tmp_path / "run" / "fix-forward").read_text() == "c d /x/one.log.old\n"

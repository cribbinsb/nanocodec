"""A failing test fails `land.sh --verify tests` loudly: non-zero exit, listed in
run/fix-forward, an alert naming the test, and verify_state.py (the progress check's reader)
reporting it; and nc-remote jobs run with pipefail. (2026-12-04: two VVC round-trip tests
failed on main for 11 hours with nobody alerted; an ad hoc `cargo test | grep` job printed
the failures, then "exit 0".)"""

from __future__ import annotations

import os
import shutil
import subprocess
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "tools" / "dev"))
import nc_remote_job  # noqa: E402
import verify_state  # noqa: E402

STUBS = {
    # the plan: no Rust, no conformance, the eval suite
    "tools/dev/land_scope.py": ('print("rust none\\neval 1\\nconformance 0\\npython\\nshell\\n'
                                'toml\\nfuzz\\neval_skip\\nweb 0\\npage 0\\ncheckasm 0")\n'),
    "tools/dev/check_docs.py": "",
    "tools/dev/build_cache.py": "raise SystemExit(1)\n",
    "eval/nceval/__init__.py": "",
    "eval/nceval/heartbeat.py": (
        "import os, sys\n"
        "with open(os.environ['ALERTS'], 'a') as f:\n"
        "    f.write(' '.join(sys.argv[1:]) + '\\n')\n"),
    "eval/tests/test_dummy.py": ("def test_passes():\n    pass\n\n\n"
                                 "def test_deliberately_fails():\n    assert False\n"),
}


def git(cwd: Path, *args: str) -> str:
    return subprocess.run(["git", *args], cwd=cwd, check=True, capture_output=True,
                          text=True).stdout.strip()


def test_a_failing_test_fails_the_tests_verify_loudly(tmp_path):
    repo = tmp_path / "repo"
    git(tmp_path, "init", "-q", "-b", "integ", str(repo))
    for script in ("tools/dev/land.sh", "tools/dev/cargo-capped.sh", "tools/dev/verify_state.py",
                   "tools/dev/fix_forward.py"):
        (repo / script).parent.mkdir(parents=True, exist_ok=True)
        shutil.copy(REPO / script, repo / script)
    for name, text in STUBS.items():
        (repo / name).parent.mkdir(parents=True, exist_ok=True)
        (repo / name).write_text(text)
    env = {**os.environ, "NC_LAND_TARGET": "integ", "NC_DATA_ROOT": str(tmp_path / "data"),
           "NC_VERIFY_LOCAL": "1", "NC_VERIFIER_TREE": str(tmp_path / "verifier"),
           "NC_VERIFY_TARGET_DIR": str(tmp_path / "target"), "ALERTS": str(tmp_path / "alerts"),
           "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@t", "GIT_COMMITTER_NAME": "t",
           "GIT_COMMITTER_EMAIL": "t@t"}
    for message in ("base", "head"):
        (repo / "change.txt").write_text(message)
        git(repo, "add", "-A")
        subprocess.run(["git", "commit", "-qm", message], cwd=repo, env=env, check=True)
    done = subprocess.run(["bash", "tools/dev/land.sh", "--verify", "tests"], cwd=repo, env=env,
                          capture_output=True, text=True, timeout=120)
    assert done.returncode != 0, done.stdout + done.stderr
    assert "test_deliberately_fails" in done.stderr
    head = git(repo, "rev-parse", "HEAD")
    listed = (tmp_path / "data" / "run" / "fix-forward").read_text()
    assert listed.startswith(head)
    alerts = (tmp_path / "alerts").read_text()
    assert "TESTS FAILED" in alerts and "test_deliberately_fails" in alerts
    [line] = verify_state.open_failures(tmp_path / "data" / "run")
    assert line.startswith(f"VERIFY TESTS FAILED at {head[:9]}") and \
        "test_deliberately_fails" in line and "python checks failed" in line


def test_the_failing_tests_of_rust_and_pytest_logs_are_named(tmp_path):
    log = tmp_path / "verify.log"
    log.write_text("==== rust checks FAILED\n"
                   "test roundtrip::intra_multi_type_tree_streams_reconstruct_exactly ... FAILED\n"
                   "roundtrip::rd_split_streams_reconstruct_exactly_and_differ --- FAILED\n"
                   "test roundtrip::ok_one ... ok\n"
                   "FAILED tests/test_x.py::test_y - assert 1 == 2\n")
    assert verify_state.summary(log) == (
        "rust checks failed: roundtrip::intra_multi_type_tree_streams_reconstruct_exactly, "
        "roundtrip::rd_split_streams_reconstruct_exactly_and_differ, test_y")


def test_a_remote_job_whose_first_pipeline_stage_fails_fails():
    """The job shell's status for `cargo test ... | grep ...` is the failing stage's."""
    failing = subprocess.run([*nc_remote_job.JOB_SHELL,
                              "sh -c 'echo 2 tests FAILED; exit 101' | grep FAILED"],
                             capture_output=True)
    assert failing.returncode == 101
    assert subprocess.run([*nc_remote_job.JOB_SHELL, "true | cat"]).returncode == 0

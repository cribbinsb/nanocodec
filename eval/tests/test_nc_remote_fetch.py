"""tools/dev/nc_remote_job.py: the locked dependencies are fetched once per Cargo.lock."""
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "dev"))
import nc_remote_job  # noqa: E402


class FakeCargo:
    def __init__(self, status=0):
        self.status, self.calls = status, []

    def __call__(self, argv, **kwargs):
        self.calls.append((argv, kwargs["cwd"]))
        return subprocess.CompletedProcess(argv, self.status)


def tree(tmp_path, lock="version = 4\n"):
    src = tmp_path / "src"
    src.mkdir(exist_ok=True)
    (src / "Cargo.lock").write_text(lock)
    return src, {"CARGO_HOME": str(tmp_path / "cargo")}


def test_fetches_once_then_skips_the_same_lock(tmp_path):
    src, env = tree(tmp_path)
    cargo = FakeCargo()
    assert nc_remote_job.fetch_locked(src, env, run=cargo) is None
    assert cargo.calls == [(["cargo", "fetch", "--locked"], src)]
    assert nc_remote_job.fetch_locked(src, env, run=cargo) is None
    assert len(cargo.calls) == 1
    assert len(list((tmp_path / "cargo" / nc_remote_job.FETCH_STAMPS).iterdir())) == 1


def test_a_changed_lock_fetches_again(tmp_path):
    src, env = tree(tmp_path)
    cargo = FakeCargo()
    nc_remote_job.fetch_locked(src, env, run=cargo)
    tree(tmp_path, lock="version = 4\n[[package]]\nname = \"bumpalo\"\n")
    assert nc_remote_job.fetch_locked(src, env, run=cargo) is None
    assert len(cargo.calls) == 2


def test_a_failed_fetch_is_an_error_and_leaves_no_stamp(tmp_path):
    src, env = tree(tmp_path)
    failed = nc_remote_job.fetch_locked(src, env, run=FakeCargo(status=101))
    assert failed and "cargo fetch --locked" in failed and "exit 101" in failed
    assert not (tmp_path / "cargo" / nc_remote_job.FETCH_STAMPS).exists()
    cargo = FakeCargo()
    assert nc_remote_job.fetch_locked(src, env, run=cargo) is None and cargo.calls  # retried


def test_a_tree_without_a_lock_fetches_nothing(tmp_path):
    cargo = FakeCargo()
    assert nc_remote_job.fetch_locked(tmp_path, {"CARGO_HOME": str(tmp_path)}, run=cargo) is None
    assert cargo.calls == []


def test_the_cargo_home_defaults_to_the_home_cargo(monkeypatch, tmp_path):
    monkeypatch.setattr(Path, "home", lambda: tmp_path)
    assert nc_remote_job.cargo_home({}) == tmp_path / ".cargo"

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
    assert nc_remote_job.cargo_home({}, tmp_path / "src") == tmp_path / ".cargo"


def test_a_relative_cargo_home_is_stamped_where_cargo_fills_it(tmp_path, monkeypatch):
    """Cargo runs in src, so a relative CARGO_HOME names a cache per source directory: the
    second tree is fetched, though the first holds a stamp for the same lock."""
    monkeypatch.chdir(tmp_path)
    cargo, env = FakeCargo(), {"CARGO_HOME": "cargo-home"}
    for name in ("a", "b"):
        src = tmp_path / name
        src.mkdir()
        (src / "Cargo.lock").write_text("version = 4\n")
        assert nc_remote_job.fetch_locked(src, env, run=cargo) is None
        assert (src / "cargo-home" / nc_remote_job.FETCH_STAMPS).is_dir()
    assert [cwd.name for _, cwd in cargo.calls] == ["a", "b"]
    assert not (tmp_path / "cargo-home").exists()


def test_a_failed_fetch_reports_an_incomplete_environment_and_never_starts_the_job(
        tmp_path, monkeypatch, capfd):
    """The whole runner: a cargo that cannot download fails the job before its slot and its
    command, with land.sh's ENVIRONMENT INCOMPLETE marker and cargo's own diagnostic."""
    monkeypatch.setattr(nc_remote_job, "BOX", tmp_path / "ncbox")
    monkeypatch.setattr(Path, "home", lambda: tmp_path)
    fake = tmp_path / ".cargo/bin/cargo"  # first on the job's PATH (job_env)
    fake.parent.mkdir(parents=True)
    fake.write_text("#!/bin/sh\necho 'error: failed to download `bumpalo v3.20.3`' >&2\nexit 101\n")
    fake.chmod(0o755)
    src = tmp_path / "ncbox/jobs/j/src"
    src.mkdir(parents=True)
    (src / "Cargo.lock").write_text("version = 4\n")
    monkeypatch.setattr(nc_remote_job, "spot_notice", lambda: None)
    started = []
    monkeypatch.setattr(nc_remote_job, "take_slot", lambda *a: started.append("slot"))
    popen = subprocess.Popen

    def job_or_cargo(argv, **kwargs):
        if tuple(argv[:len(nc_remote_job.JOB_SHELL)]) == nc_remote_job.JOB_SHELL:
            started.append("job")
        return popen(argv, **kwargs)
    monkeypatch.setattr(nc_remote_job.subprocess, "Popen", job_or_cargo)
    monkeypatch.setattr(sys, "argv", ["job", "j", "c0ffee", "4", "touch ran"])
    assert nc_remote_job.main() == nc_remote_job.STATUS_FETCH_FAILED
    err = capfd.readouterr().err
    assert started == [] and not (src / "ran").exists()
    assert "failed to download `bumpalo v3.20.3`" in err
    assert f"[nc-remote] {nc_remote_job.INCOMPLETE}: " in err and "exit 101" in err
    assert not (tmp_path / "ncbox/jobs/j/waiting.json").exists()
    assert not (tmp_path / ".cargo" / nc_remote_job.FETCH_STAMPS).exists()


def test_the_incomplete_marker_is_the_one_land_sh_and_the_data_check_use():
    repo = Path(__file__).resolve().parents[2]
    import nc_remote_data
    assert f"grep -q '{nc_remote_job.INCOMPLETE}'" in (repo / "tools/dev/land.sh").read_text()
    assert nc_remote_data.report(["x"]).startswith(nc_remote_job.INCOMPLETE)

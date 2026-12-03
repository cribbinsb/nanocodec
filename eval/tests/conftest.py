"""Shared pytest setup for the eval suite.

Unit tests score with fake tools and models, so they pin the CPU metric
backend; tests of the VMAFx backend opt in with monkeypatch.
"""

import tempfile

import pytest

from nceval import metrics, tempdirs


def pytest_configure(config):
    """Every temporary path of the suite (tmp_path, tempfile) under nanocodec's own
    temporary root (nceval.tempdirs; owner, 2026-11-21: nothing of ours under another
    name in /tmp), not /tmp/pytest-of-USER."""
    tempfile.tempdir = str(tempdirs.root())


@pytest.fixture(autouse=True)
def cpu_metrics_backend(monkeypatch):
    monkeypatch.setenv(metrics.METRICS_BACKEND_ENV, metrics.LIBVMAF_CPU_BACKEND)


@pytest.fixture(autouse=True)
def private_lever_spool(monkeypatch, tmp_path):
    """Tools append to the lever ledger's spool; tests never touch the machine's."""
    monkeypatch.setenv("NC_LEVERS_SPOOL", str(tmp_path / "levers-spool.jsonl"))


@pytest.fixture(autouse=True)
def measure_here(monkeypatch):
    """Entry points offload themselves to a rented box (nceval.cloud) unless they run on
    one: tests run them here, as if on the box; tests of the offload unset it."""
    from nceval import cloud
    monkeypatch.setenv(cloud.ON_BOX_ENV, "1")


@pytest.fixture(autouse=True)
def pinned_clip_decoder(monkeypatch):
    """Clip decodes name the pinned ffmpeg without probing this machine's (machines without
    ffmpeg 8.0.1 still run the suite); tests/test_clipframes.py tests the probe itself."""
    from pathlib import Path

    from nceval import clipframes
    monkeypatch.setattr(clipframes, "clip_decoder", lambda: Path("/usr/bin/ffmpeg"))


@pytest.fixture(autouse=True)
def private_heartbeats(monkeypatch, tmp_path):
    """Jobs write heartbeats (nceval.heartbeat); tests never write the machine's, and each
    test starts without the process's heartbeat."""
    from nceval import heartbeat
    monkeypatch.setenv(heartbeat.HEARTBEAT_DIR_ENV, str(tmp_path / "heartbeats"))
    monkeypatch.setattr(heartbeat, "_CURRENT", None)
    monkeypatch.setattr(heartbeat, "alert_journal", lambda line: None)


@pytest.fixture(autouse=True)
def fresh_launch_plan(monkeypatch):
    """A test starts with no launch plan in its environment (nceval.launch): a gate passed
    in one test exports its justification and mark, which must not reach the next."""
    from nceval import launch
    for name in (launch.EXPECT_ENV, launch.JUSTIFY_ENV, launch.PLANNED_ENV):
        monkeypatch.setenv(name, "")  # recorded first, so the delete is undone after the test
        monkeypatch.delenv(name)


@pytest.fixture(autouse=True)
def private_queues(monkeypatch, tmp_path):
    """The machine's GPU scoring queue and pool_ab's scorer queue live under
    ~/nanocodec-data/run: tests use their own (2026-12-03: a test waiting on a queue held
    the verifier for 52 min)."""
    import sys

    from nceval import gpuscore
    monkeypatch.setattr(gpuscore, "queue_dir", lambda: tmp_path / "gpu-score")
    pool_ab = sys.modules.get("pool_ab")
    if pool_ab is not None:
        monkeypatch.setattr(pool_ab, "QUEUE", tmp_path / "pool-ab-queue")

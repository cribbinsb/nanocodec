"""Metric RAM leases bound parallel buffers and preserve disk fallback guards."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
import threading
from types import SimpleNamespace

import pytest
from nceval import metric_scratch as scratch


@pytest.fixture
def directories(tmp_path, monkeypatch):
    work, ram = tmp_path / 'work', tmp_path / 'ram'
    work.mkdir()
    monkeypatch.setenv('NC_VMAF_RAM_ROOT', str(ram))
    monkeypatch.setattr(scratch, 'available_memory', lambda: 64 << 30)
    monkeypatch.setattr(scratch.shutil, 'disk_usage', lambda _: SimpleNamespace(free=1 << 40))
    return work, ram


def test_ram_leases_limit_threads_and_release_after_cleanup(directories):
    work, ram = directories
    leases = ExitStack()
    contexts = [leases.enter_context(scratch.metric_directory(work, 1 << 20))
                for _ in range(scratch.RAM_SLOTS)]
    assert all(p.parent == ram for p in contexts)
    entered = threading.Event()
    def fifth():
        with scratch.metric_directory(work, 1 << 20) as path:
            entered.set()
            return path.parent
    with ThreadPoolExecutor(max_workers=1) as pool:
        future = pool.submit(fifth)
        try:
            assert not entered.wait(.2)
        finally:
            leases.close()
        assert future.result(timeout=2) == ram
    assert not list(ram.glob('nc-vmaf-v1-*'))
    assert len(list(ram.glob('.vmaf-slot-*.lock'))) == scratch.RAM_SLOTS


def test_oversize_or_memory_pressure_falls_back_to_guarded_disk(directories, monkeypatch):
    work, _ = directories
    with scratch.metric_directory(work, scratch.RAM_BUDGET_BYTES) as path:
        assert path.parent == work
    monkeypatch.setattr(scratch, 'available_memory', lambda: 0)
    with scratch.metric_directory(work, 1) as path:
        assert path.parent == work
    monkeypatch.setattr(scratch.shutil, 'disk_usage', lambda _: SimpleNamespace(free=1))
    with pytest.raises(scratch.DiskBudgetExceeded):
        with scratch.metric_directory(work, 1):
            pass


def test_exception_releases_lease_and_removes_files(directories):
    work, ram = directories
    with pytest.raises(RuntimeError):
        with scratch.metric_directory(work, 1) as path:
            (path / 'display.yuv').write_bytes(b'test')
            raise RuntimeError('failed metric')
    assert not list(ram.glob('nc-vmaf-v1-*'))
    with ExitStack() as leases:
        for _ in range(scratch.RAM_SLOTS):
            assert leases.enter_context(scratch.metric_directory(work, 1)).parent == ram

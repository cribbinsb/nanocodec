"""Metric RAM leases bound parallel buffers and preserve disk fallback guards."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
import fcntl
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
    with scratch.metric_directory(work, scratch.RAM_BUDGET_BYTES + 1) as path:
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


def lock_slot(ram, slot):
    handle = (ram / f'.vmaf-slot-{slot}.lock').open('a+b')
    try:
        fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BaseException:
        handle.close()
        raise
    return handle


@pytest.mark.parametrize(('required', 'slots'), [
    (0, 1), (1, 1), (4 << 30, 1), ((4 << 30) + 1, 2),
    (7 << 30, 2), (16 << 30, 4),
])
def test_ram_reservation_rounds_up_to_existing_four_gib_slots(directories, required, slots):
    work, ram = directories
    with scratch.metric_directory(work, required) as path:
        assert path.parent == ram
        available = []
        for slot in range(scratch.RAM_SLOTS):
            try:
                available.append(lock_slot(ram, slot))
            except BlockingIOError:
                pass
        try:
            assert len(available) == scratch.RAM_SLOTS - slots
        finally:
            for handle in available:
                handle.close()


def test_two_seven_gib_jobs_fill_budget_and_waiting_job_reuses_release(directories):
    work, ram = directories
    first, second = ExitStack(), ExitStack()
    assert first.enter_context(scratch.metric_directory(work, 7 << 30)).parent == ram
    assert second.enter_context(scratch.metric_directory(work, 7 << 30)).parent == ram
    entered = threading.Event()
    def waiting():
        with scratch.metric_directory(work, 7 << 30) as path:
            entered.set()
            return path.parent
    with ThreadPoolExecutor(max_workers=1) as pool:
        future = pool.submit(waiting)
        try:
            assert not entered.wait(.2)
            first.close()
            assert future.result(timeout=2) == ram
        finally:
            second.close()
            first.close()


def test_legacy_single_slot_lock_interoperates_with_multi_slot_job(directories):
    work, ram = directories
    ram.mkdir()
    with lock_slot(ram, 0):
        with scratch.metric_directory(work, 7 << 30) as path:
            assert path.parent == ram
            with pytest.raises(BlockingIOError):
                lock_slot(ram, 1)
            with pytest.raises(BlockingIOError):
                lock_slot(ram, 2)
            with lock_slot(ram, 3):
                pass


def test_incomplete_reservation_releases_partial_locks_before_wait(directories):
    _, ram = directories
    ram.mkdir()
    with lock_slot(ram, 0), lock_slot(ram, 1):
        assert scratch._try_ram_leases(ram, 3) == []
        with lock_slot(ram, 2), lock_slot(ram, 3):
            pass


def test_acquisition_error_releases_partial_locks(directories, monkeypatch):
    _, ram = directories
    ram.mkdir()
    original = type(ram).open
    def fail_third(path, *args, **kwargs):
        if path.name == '.vmaf-slot-2.lock':
            raise OSError('injected lock-file failure')
        return original(path, *args, **kwargs)
    with monkeypatch.context() as patch:
        patch.setattr(type(ram), 'open', fail_third)
        with pytest.raises(OSError, match='injected'):
            scratch._try_ram_leases(ram, 3)
    with lock_slot(ram, 0), lock_slot(ram, 1):
        pass


@pytest.mark.parametrize('pressure', ['memory', 'filesystem'])
def test_pressure_after_reservation_falls_back_and_releases_all_slots(directories, monkeypatch, pressure):
    work, ram = directories
    if pressure == 'memory':
        values = iter([64 << 30, 0])
        monkeypatch.setattr(scratch, 'available_memory', lambda: next(values))
    else:
        calls = []
        def space(path):
            if path == ram:
                calls.append(path)
                return SimpleNamespace(free=(1 << 40) if len(calls) == 1 else 0)
            return SimpleNamespace(free=1 << 40)
        monkeypatch.setattr(scratch.shutil, 'disk_usage', space)
    with scratch.metric_directory(work, 7 << 30) as path:
        assert path.parent == work
        with lock_slot(ram, 0), lock_slot(ram, 1):
            pass


def test_pressure_while_waiting_uses_guarded_disk_without_holding_locks(directories, monkeypatch):
    work, ram = directories
    ram.mkdir()
    values = iter([64 << 30, 0])
    monkeypatch.setattr(scratch, 'available_memory', lambda: next(values))
    monkeypatch.setattr(scratch.time, 'sleep', lambda _: None)
    with ExitStack() as leases:
        for slot in range(scratch.RAM_SLOTS):
            leases.enter_context(lock_slot(ram, slot))
        with scratch.metric_directory(work, 7 << 30) as path:
            assert path.parent == work


def test_multi_slot_measurement_error_releases_entire_reservation(directories):
    work, ram = directories
    with pytest.raises(RuntimeError):
        with scratch.metric_directory(work, 7 << 30):
            raise RuntimeError('metric failure')
    with ExitStack() as leases:
        for slot in range(scratch.RAM_SLOTS):
            leases.enter_context(lock_slot(ram, slot))


def test_invalid_negative_requirement_is_rejected(directories):
    work, _ = directories
    with pytest.raises(ValueError, match='nonnegative'):
        with scratch.metric_directory(work, -1):
            pass

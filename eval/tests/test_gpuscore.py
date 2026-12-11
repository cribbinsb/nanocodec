"""nceval.gpuscore: the GPU scoring service's guards and its queue of places (no GPU is used)."""


from nceval import gpuscore  # noqa: E402


def test_the_memory_gate_needs_the_free_memory_it_asks_for():
    assert gpuscore.gate_reason(gpuscore.START_FREE_MIB, lambda: 11788) is None
    assert "under 8192" in gpuscore.gate_reason(gpuscore.START_FREE_MIB, lambda: 8000)
    assert gpuscore.gate_reason(gpuscore.BATCH_FREE_MIB, lambda: 8000) is None
    assert gpuscore.gate_reason(gpuscore.START_FREE_MIB, lambda: None).startswith("GPU memory")


def test_the_gate_has_no_fixed_hours():
    """Coordinator, 2026-11-24: no quiet hours; the free-memory gate decides at 02:19 too."""
    assert not hasattr(gpuscore, "in_quiet_hours")
    assert gpuscore.gate_reason(0, lambda: 32000) is None


def test_the_batch_gate_waits_for_memory_then_gives_up(monkeypatch):
    free = iter([1000, 1000, 5000])
    slept = []
    assert gpuscore.wait_for_gpu(4096, lambda: next(free), wait_s=60, poll_s=1,
                                 sleep=slept.append) is None
    assert slept == [1, 1]
    assert "under 4096" in gpuscore.wait_for_gpu(4096, lambda: 1000, wait_s=0, poll_s=1,
                                                 sleep=slept.append)


def test_the_service_admits_its_places_then_queues_then_gives_up(tmp_path):
    """SERVICE_COMMANDS commands score at once; the next waits for a place, and takes
    one as soon as a command ends; it gives up (CPU scoring) only after its wait."""
    places = [gpuscore.GpuQueue(tmp_path, places=2) for _ in range(2)]
    assert all(p.acquire(wait_s=0) is None for p in places)
    waiting, slept = gpuscore.GpuQueue(tmp_path, places=2), []

    def sleep(seconds):
        slept.append(seconds)
        places[1].release()  # a command ends while the next waits
    assert waiting.acquire(wait_s=600, sleep=sleep) is None
    assert slept == [gpuscore.QUEUE_POLL_SECONDS]
    late = gpuscore.GpuQueue(tmp_path, places=2)
    reason = late.acquire(wait_s=0)
    assert reason.startswith("all 2 places busy") and "pid" in reason
    waiting.release()
    places[0].release()


def test_a_free_place_goes_to_the_oldest_waiter(tmp_path):
    """2026-11-28: places went to whichever poll came first, and a quick waited 5 min
    while later arrivals were let in. A live older waiter's ticket keeps the one free
    place for it; a dead waiter's ticket is dropped."""
    import os
    held = gpuscore.GpuQueue(tmp_path, places=2)
    assert held.acquire(wait_s=0) is None
    tickets = tmp_path / gpuscore.TICKET_DIR
    older = tickets / f"{0:020d}-{os.getpid()}-1"  # a live waiter that came first
    older.touch()
    late = gpuscore.GpuQueue(tmp_path, places=2)
    assert late.acquire(wait_s=0).startswith("all 2 places busy")
    older.unlink()
    (tickets / f"{0:020d}-4194999-1").touch()  # above pid_max: a waiter that died
    assert late.acquire(wait_s=0) is None
    assert list(tickets.iterdir()) == []
    late.release()
    held.release()



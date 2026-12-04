"""devpool's automatic size: the target per chip from demand, spot headroom, the GPU's
scoring queue and the cap, and the pool's slots following it (fleet.Fleet.wanted)."""
import json
import os
import sys
import threading
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "bench"))
import devpool  # noqa: E402
import fleet  # noqa: E402

GPU_FULL = devpool.GPU_BACKLOG_ROUNDS * devpool.gpuscore.SERVICE_COMMANDS + 1


def size(demand, other_demand=0, free_vcpu=800, actual=0, other_actual=0, gpu=0, cap=48):
    return devpool.size(demand, other_demand, free_vcpu, actual, other_actual, gpu, cap, 8)


def test_the_target_is_the_demand_when_there_is_room():
    assert size(12) == (12, "demand")
    assert size(0) == (0, "demand")


def test_headroom_is_split_by_demand_and_the_rest_goes_to_the_chip_that_wants_it():
    assert size(100, other_demand=100, free_vcpu=320) == (20, "headroom")  # 40 boxes, half
    # the chip that wants little keeps its share; the rest is this one's
    assert size(100, other_demand=5, free_vcpu=320, cap=99) == (38, "headroom")
    assert size(100, other_demand=1, free_vcpu=320, cap=99) == (39, "headroom")
    # the boxes both pools hold already are room too (they are in the spot usage)
    assert size(100, other_demand=100, free_vcpu=0, actual=10, other_actual=10,
                cap=99) == (10, "headroom")
    assert size(5, free_vcpu=-200) == (0, "headroom")


def test_the_stop_lines_room_is_split_by_demand_too():
    """2026-11-30: with the stop line shared, the chip that launched first took all 18
    boxes it allowed and the other chip none."""
    assert devpool.size(103, 106, 800, 0, 0, 0, 80, 8, affordable=18) == (8, "stop line")
    assert devpool.size(103, 106, 800, 18, 0, 0, 80, 8, affordable=18) == (8, "stop line")
    assert devpool.size(103, 0, 800, 0, 0, 0, 80, 8, affordable=18) == (18, "stop line")
    assert devpool.size(5, 5, 800, 0, 0, 0, 80, 8, affordable=18) == (5, "demand")


def test_the_affordable_boxes_count_every_fleets_commitment(tmp_path, monkeypatch):
    monkeypatch.setattr(fleet, "account_stop_usd", lambda: 965.0)
    monkeypatch.setattr(fleet, "account_spent", lambda: 959.2)
    pool = FakePool()
    pool.commitment = tmp_path / "c8i.json"
    budget = devpool.BOX_BUDGET_USD
    # this chip holds 10 boxes, the other chip's pool 8, another fleet $1 of the room
    pool.running = 10
    (tmp_path / "c8g.json").write_text(json.dumps({"pid": os.getpid(), "usd": 8 * budget}))
    (tmp_path / "other.json").write_text(json.dumps({"pid": os.getpid(), "usd": 1.0}))
    assert devpool.affordable_boxes(pool, 10, 8) == devpool.math.floor(
        (965.0 - 959.2 - 1.0) / budget)


def test_the_cap_bounds_it():
    assert size(400, free_vcpu=4000, cap=48) == (48, "cap")


def test_a_full_gpu_queue_stops_growth_but_forces_no_shrink():
    assert size(30, actual=10, gpu=GPU_FULL) == (10, "gpu")
    assert size(4, actual=10, gpu=GPU_FULL) == (4, "demand")
    assert size(30, actual=10, gpu=GPU_FULL - 1) == (30, "demand")


def test_demand_is_the_boxes_that_code_the_queue_in_the_demand_window():
    assert devpool.demand_boxes(0, 150.0) == 0
    assert devpool.demand_boxes(151, 150.0) == 2


class FakeRoom:
    def __init__(self):
        self.free_vcpu = 800

    def free(self, now):
        return self.free_vcpu, {"c8i": 0, "c8g": 0}


class FakePool:
    def __init__(self):
        self.queue, self.stop = fleet.WorkQueue([]), threading.Event()
        self.spent, self.running, self.target = 0.0, 0, 0


def test_the_sizer_grows_at_once_and_shrinks_after_the_hold(tmp_path, monkeypatch):
    monkeypatch.setattr(devpool, "POOL", tmp_path / "pool")
    monkeypatch.setattr(devpool, "gpu_waiting", lambda: 0)
    monkeypatch.setattr(devpool, "affordable_boxes", lambda *_a: 1000)
    devpool.pool_dir("c8i").mkdir(parents=True)
    pool = FakePool()
    sizer = devpool.Sizer("c8i", pool, FakeRoom(), 48, hold_s=600)
    sizer.rate = (0.0, 10.0)  # 10 jobs per box per window
    sizer.step(0.0, 55)
    assert pool.target == 6
    assert devpool.read_sizing("c8i", devpool.time.time())["target"] == 6
    sizer.step(300.0, 0)
    assert pool.target == 6  # held
    sizer.step(601.0, 0)
    assert pool.target == 0


def test_demand_counts_only_the_live_requests_unsettled_jobs(tmp_path, monkeypatch):
    """2026-11-30: a pool held an idle box 20+ min on a stale demand of ~25 jobs: the queue
    still held the entries of a finished screen's request and of an abandoned one."""
    monkeypatch.setattr(devpool, "POOL", tmp_path / "pool")
    home = devpool.pool_dir("c8i")
    (home / "requests").mkdir(parents=True)
    pool = FakePool()
    driver = devpool.Driver("c8i", pool, idle_minutes=10)

    def request(name, ids, pid):
        run = tmp_path / "runs" / name
        (run / "series" / "c8i").mkdir(parents=True)
        jobs = [{"id": i, "input": "c"} for i in ids]
        (home / "requests" / f"{name}.json").write_text(json.dumps(
            {"run": str(run), "jobs": jobs, "pid": pid}))
        return run, jobs

    live_run, live_jobs = request("live", ["a", "b", "c"], os.getpid())
    dead_run, dead_jobs = request("dead", [f"d{i}" for i in range(25)], 2 ** 22 + 1)
    pool.queue.add(dead_jobs)  # left from a driver step while its screen ran
    driver.step(0.0)
    live = devpool.unrouted(home)
    assert set(live) == {"live"}
    assert driver.demand_jobs(live) == 3
    pool.queue.settle("box0", {"a"})
    pool.queue.cancel({"b"})
    assert driver.demand_jobs(devpool.unrouted(home)) == 1
    (devpool.series_dir(live_run, "c8i") / devpool.DONE_MARK).write_text("{}")
    assert driver.demand_jobs(devpool.unrouted(home)) == 0  # routed: no demand left


def test_a_request_whose_build_is_gone_is_refused_not_queued(tmp_path, monkeypatch):
    """2026-11-30: an 11-29 request whose build the cache had evicted reached the c8g pool;
    every box sent one of its jobs failed and was replaced until the slots gave up."""
    monkeypatch.setattr(devpool, "POOL", tmp_path / "pool")
    home = devpool.pool_dir("c8i")
    (home / "requests").mkdir(parents=True)
    pool = FakePool()
    driver = devpool.Driver("c8i", pool, idle_minutes=10)
    built = tmp_path / "nanocodec"
    built.write_text("")
    for name, source in (("ok", built), ("stale", tmp_path / "gone" / "nanocodec")):
        run = tmp_path / "runs" / name
        (run / "series" / "c8i").mkdir(parents=True)
        jobs = [{"id": f"{name}{i}", "input": "c", "binary_source": str(source)} for i in range(3)]
        (home / "requests" / f"{name}.json").write_text(json.dumps(
            {"run": str(run), "jobs": jobs, "pid": os.getpid()}))
    driver.step(0.0)
    assert set(driver.open) == {"ok"}
    assert driver.demand_jobs(devpool.unrouted(home)) == 3
    assert devpool.done(tmp_path / "runs" / "stale", "c8i")


def test_slots_over_the_target_are_not_wanted():
    pool = type("P", (), {"target": None})()
    assert fleet.Fleet.wanted(pool, 30)
    pool.target = 3
    assert fleet.Fleet.wanted(pool, 2) and not fleet.Fleet.wanted(pool, 3)
    assert fleet.slot_index("box12-064829-3") == 12



def test_a_starting_driver_brings_the_stage_tools_to_its_checkout(tmp_path, monkeypatch):
    """2026-12-04: the c8i pool's boxes ran box.py as staged on 2026-11-28 (a stage is made once
    per pool directory), so no box-side fix reached them."""
    stage = tmp_path / "stage"
    (stage / "nceval").mkdir(parents=True)
    for name in fleet.BOX_SCRIPTS:
        (stage / name).write_bytes((fleet.REPO / "tools" / "bench" / name).read_bytes())
    for name in fleet.BOX_MODULES:
        source = fleet.REPO / "eval" / "nceval" / name
        (stage / "nceval" / name).write_bytes(source.read_bytes() if name != "__init__.py" else b"")
    (stage / "box.py").write_text("# staged long ago\n")
    (tmp_path / "manifest.json").write_text(json.dumps({"procedure_commit": "old"}))
    monkeypatch.setattr(fleet, "commit", lambda: "new")
    assert devpool.refresh_tools(tmp_path) == ["box.py"]
    assert (stage / "box.py").read_bytes() == (fleet.REPO / "tools" / "bench" / "box.py").read_bytes()
    assert json.loads((tmp_path / "manifest.json").read_text())["procedure_commit"] == "new"
    assert devpool.refresh_tools(tmp_path) == []

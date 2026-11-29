"""devpool's automatic size: the target per chip from demand, spot headroom, the GPU's
scoring queue and the budget, and the pool's slots following it (fleet.Fleet.wanted)."""
import sys
import threading
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "bench"))
import devpool  # noqa: E402
import fleet  # noqa: E402

GPU_FULL = devpool.GPU_BACKLOG_ROUNDS * devpool.gpuscore.SERVICE_COMMANDS + 1


def size(demand, other_demand=0, free_vcpu=800, actual=0, other_actual=0, gpu=0, budget=25,
         cap=48):
    return devpool.size(demand, other_demand, free_vcpu, actual, other_actual, gpu, budget, cap,
                        8)


def test_the_target_is_the_demand_when_there_is_room():
    assert size(12) == (12, "demand")
    assert size(0) == (0, "demand")


def test_headroom_is_split_by_demand_and_the_rest_goes_to_the_chip_that_wants_it():
    assert size(100, other_demand=100, free_vcpu=320) == (20, "headroom")  # 40 boxes, half
    # the chip that wants little keeps its share; the rest is this one's
    assert size(100, other_demand=5, free_vcpu=320, budget=99, cap=99) == (38, "headroom")
    assert size(100, other_demand=1, free_vcpu=320, budget=99, cap=99) == (39, "headroom")
    # the boxes both pools hold already are room too (they are in the spot usage)
    assert size(100, other_demand=100, free_vcpu=0, actual=10, other_actual=10,
                budget=99, cap=99) == (10, "headroom")
    assert size(5, free_vcpu=-200) == (0, "headroom")


def test_the_budget_and_the_cap_bound_it():
    assert size(40, budget=6) == (6, "budget")
    assert size(400, free_vcpu=4000, budget=999, cap=48) == (48, "cap")


def test_a_full_gpu_queue_stops_growth_but_forces_no_shrink():
    assert size(30, actual=10, gpu=GPU_FULL, budget=99) == (10, "gpu")
    assert size(4, actual=10, gpu=GPU_FULL) == (4, "demand")
    assert size(30, actual=10, gpu=GPU_FULL - 1, budget=99) == (30, "demand")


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
    devpool.pool_dir("c8i").mkdir(parents=True)
    pool = FakePool()
    sizer = devpool.Sizer("c8i", pool, FakeRoom(), 48, 8.0, hold_s=600)
    sizer.rate = (0.0, 10.0)  # 10 jobs per box per window
    pool.queue.add([{"id": str(i), "input": "c"} for i in range(55)])
    sizer.step(0.0)
    assert pool.target == 6
    assert devpool.read_sizing("c8i", devpool.time.time())["target"] == 6
    pool.queue.cancel({str(i) for i in range(55)})
    sizer.step(300.0)
    assert pool.target == 6  # held
    sizer.step(601.0)
    assert pool.target == 0


def test_slots_over_the_target_are_not_wanted():
    pool = type("P", (), {"target": None})()
    assert fleet.Fleet.wanted(pool, 30)
    pool.target = 3
    assert fleet.Fleet.wanted(pool, 2) and not fleet.Fleet.wanted(pool, 3)
    assert fleet.slot_index("box12-064829-3") == 12


def test_the_shared_budget_splits_by_demand_so_both_queues_drain_together():
    # c8g's queue needs twice c8i's boxes: it gets two thirds of what is left
    assert devpool.shared_budget_boxes(18.0, 1.0, 40, {"demand": 20, "spent": 1.0}) == 33
    assert devpool.shared_budget_boxes(18.0, 1.0, 20, {"demand": 40, "spent": 1.0}) == 16
    # no fresh sizing from the other chip: half
    assert devpool.shared_budget_boxes(16.0, 0.0, 10, None) == 25
    assert devpool.shared_budget_boxes(4.0, 3.0, 5, {"demand": 5, "spent": 2.0}) == 0

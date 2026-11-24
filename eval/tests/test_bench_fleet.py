"""tools/bench/fleet.py's driver: many boxes as threads of one process (owner, 2026-11-24: one
process per box held about 6 GB of the PC), each box's output in its own log."""
import os
import signal
import sys
import threading
import time
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "tools" / "bench"))
sys.path.insert(0, str(REPO / "eval"))
import fleet  # noqa: E402


def test_driver_groups_cap_boxes_per_process():
    groups = fleet.driver_groups(list(range(45)), 20)
    assert [len(g) for g in groups] == [20, 20, 5]
    assert sum(groups, []) == list(range(45))


def test_each_box_prints_to_its_own_log(tmp_path):
    logs = {i: tmp_path / f"box{i}.log" for i in range(5)}

    def work(index, stop):
        for _ in range(3):
            print(f"box {index} line")
            time.sleep(0.01)
        if index == 3:
            raise RuntimeError("refused: V7 on box 3")

    assert fleet.drive(logs, work) == [3]
    for index, log in logs.items():
        lines = log.read_text().strip().splitlines()
        assert [l for l in lines if l.startswith("box ") and l.endswith("line")] == \
            [f"box {index} line"] * 3
        assert lines[-1] == (fleet.BOX_FAILED + "refused: V7 on box 3" if index == 3
                             else fleet.BOX_DONE)


def test_a_signal_stops_every_box(tmp_path):
    logs = {i: tmp_path / f"box{i}.log" for i in range(3)}

    def work(index, stop):
        if not stop.wait(10):
            raise AssertionError("not stopped")
        raise RuntimeError("stopped by the driver")

    threading.Timer(0.2, lambda: os.kill(os.getpid(), signal.SIGTERM)).start()
    started = time.monotonic()
    assert fleet.drive(logs, work) == [0, 1, 2]
    assert time.monotonic() - started < 5
    assert all(log.read_text().strip().splitlines()[-1] ==
               fleet.BOX_FAILED + "stopped by the driver" for log in logs.values())

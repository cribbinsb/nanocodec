"""fleet.WorkQueue hands out a warm pool's requests oldest first (devpool's queue_seq)."""
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "bench"))
import fleet  # noqa: E402


def job(name, seq, expected, unit):
    return {"id": name, "input": "clip", "expected_s": expected, "queue_seq": seq, "unit": unit,
            "unit_order": 0}


def test_the_oldest_request_goes_first_whatever_its_job_lengths():
    queue = fleet.WorkQueue([])
    queue.add([job("old-short", 1, 1.0, "u1")])
    queue.add([job("new-long", 2, 60.0, "u2")])
    assert [j["id"] for j in queue.take("box", set())] == ["old-short"]
    assert [j["id"] for j in queue.take("box", set())] == ["new-long"]


def test_without_a_request_number_the_longest_goes_first():
    queue = fleet.WorkQueue([{"id": "a", "input": "c", "expected_s": 1.0},
                             {"id": "b", "input": "c", "expected_s": 900.0}])
    assert queue.take("box", set())[0]["id"] == "b"

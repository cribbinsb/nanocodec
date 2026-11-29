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


def test_jobs_an_earlier_driver_settled_are_never_handed_out_again():
    queue = fleet.WorkQueue([])
    queue.add([job("new", 1, 1.0, "u1")])
    queue.adopt_settled([job("kept", 1, 1.0, "u0")])
    assert "kept" in queue.settled and queue.total == 2
    assert [j["id"] for j in queue.take("box", set())] == ["new"]
    assert queue.take("box", set()) is None


def test_a_unit_is_one_requests_clip_not_every_requests():
    queue = fleet.WorkQueue([])
    queue.add([job("a1", 1, 1.0, "clip"), job("a2", 1, 1.0, "clip")])
    queue.add([job("b1", 2, 1.0, "clip")])
    assert sorted(j["id"] for j in queue.take("box", set())) == ["a1", "a2"]
    assert [j["id"] for j in queue.take("box", set())] == ["b1"]


def test_a_job_whose_timing_is_refused_again_and_again_is_quarantined_not_looped():
    queue = fleet.WorkQueue([])
    queue.add([job("x", 1, 1.0, "u")])
    for _ in range(fleet.RELEASE_LIMIT - 1):
        assert queue.take("box", set())
        assert queue.release("box", {"x"}) == 1
    assert queue.take("box", set())
    assert queue.release("box", {"x"}) == 0 and "x" in queue.quarantined
    assert queue.take("box", set()) is None


def test_a_job_never_coded_on_its_ended_boxes_is_never_quarantined():
    queue = fleet.WorkQueue([])
    queue.add([job("x", 1, 1.0, "u")])
    for _ in range(fleet.RELEASE_LIMIT + 2):  # stops, resizes, reclaims
        assert queue.take("box", set())
        assert queue.release("box", set()) == 1
    assert not queue.quarantined


def test_a_dev_screen_takes_v6_divergence_up_to_its_own_bound():
    import report
    assert report.REFERENCE_DIVERGENCE < report.DEV_REFERENCE_DIVERGENCE <= 0.10


def test_a_cancelled_requests_pending_jobs_are_dropped():
    queue = fleet.WorkQueue([])
    queue.add([job("a", 1, 1.0, "u1"), job("b", 2, 1.0, "u2")])
    assert queue.cancel({"b"}) == 1 and "b" in queue.quarantined
    assert [j["id"] for j in queue.take("box", set())] == ["a"]
    assert queue.take("box", set()) is None

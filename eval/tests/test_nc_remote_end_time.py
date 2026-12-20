"""tools/dev/nc_remote.py: the end booked for a gone build box. AWS forgets a terminated
instance about an hour after it ends; the booked end is then never past the box's hard end
(2026-12-16 and 2026-12-20: two self-ended boxes booked as running for days)."""
import importlib.util
import sys
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[2] / "tools" / "dev" / "nc_remote.py"
spec = importlib.util.spec_from_file_location("nc_remote", SCRIPT)
nc_remote = importlib.util.module_from_spec(spec)
sys.modules["nc_remote"] = nc_remote  # dataclasses look their module up by name
spec.loader.exec_module(nc_remote)


class Regional(nc_remote.Regional if hasattr(nc_remote, "Regional") else object):
    """end_time on a fake EC2 reply: `reason`, or the record gone (None)."""

    def __init__(self, reason):
        self.reason = reason

    def describe(self, _instance_id):
        if self.reason is None:
            raise RuntimeError("InvalidInstanceID.NotFound")
        return {"StateTransitionReason": self.reason}


def end_time(reason, latest, monkeypatch, now="2026-12-20T07:30:26Z"):
    monkeypatch.setattr(nc_remote, "utc_now", lambda: nc_remote.parse(now))
    regional = Regional(reason)
    return nc_remote.Aws.end_time(regional, "i-1", nc_remote.parse(latest))


def test_a_forgotten_box_ends_no_later_than_its_hard_end(monkeypatch):
    got = end_time(None, "2026-12-17T15:54:13Z", monkeypatch)
    assert got == nc_remote.parse("2026-12-17T15:54:13Z")


def test_a_forgotten_box_before_its_hard_end_ends_now(monkeypatch):
    got = end_time(None, "2026-12-20T09:00:00Z", monkeypatch)
    assert got == nc_remote.parse("2026-12-20T07:30:26Z")


def test_a_recorded_transition_is_used(monkeypatch):
    got = end_time("User initiated (2026-12-17 12:31:05 GMT)", "2026-12-17T15:54:13Z",
                   monkeypatch)
    assert got == nc_remote.parse("2026-12-17T12:31:05Z")

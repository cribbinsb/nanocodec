"""The local screen's clip stager keeps a clip until this attempt has coded its unit
(tools/bench/localscreen.py `unit_recorded`)."""

import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "bench"))
import localscreen  # noqa: E402

JOBS = [{"id": "a"}, {"id": "b"}]


def write_records(run: Path, records: list[dict]) -> None:
    path = localscreen.series_dir(run) / "encodes.jsonl"
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("".join(json.dumps(r) + "\n" for r in records))


def test_an_earlier_attempts_untimed_record_does_not_release_the_clip(tmp_path):
    earlier = [{"id": "a", "stream_sha256": "x"},
               {"id": "b", "stream_sha256": "y", "untimed": True}]
    write_records(tmp_path, earlier)
    assert not localscreen.unit_recorded(tmp_path, JOBS, since=len(earlier))
    write_records(tmp_path, [*earlier, {"id": "b", "refused": "again"}])
    assert localscreen.unit_recorded(tmp_path, JOBS, since=len(earlier))

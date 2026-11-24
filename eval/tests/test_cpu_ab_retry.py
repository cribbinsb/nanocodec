"""tools/dev/aws_cpu_ab.py launch_shards: a failed shard is retried on spot unless
--retry-on-demand (docs/aws-cost-guide.md rule 5); nothing is launched."""
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "dev"))
import aws_cpu_ab  # noqa: E402


class Done:
    def __init__(self, code):
        self.returncode = code

    def poll(self):
        return self.returncode


def run(tmp_path, monkeypatch, codes, **options):
    monkeypatch.setattr(aws_cpu_ab.time, "sleep", lambda s: None)
    starts, codes = [], iter(codes)

    def start(label, attempt, demand):
        starts.append((attempt, demand))
        return Done(next(codes))
    failed = aws_cpu_ab.launch_shards({"graviton4-1": tmp_path}, tmp_path, 1, False, "t", 0.1,
                                      start_shard=start, **options)
    return starts, failed


def test_retries_stay_on_spot_and_fail_with_the_flag_named(tmp_path, monkeypatch, capsys):
    starts, failed = run(tmp_path, monkeypatch, [1, 1, 1])
    assert starts == [(1, False), (2, False), (3, False)] and failed == ["graviton4-1"]
    assert "--retry-on-demand" in capsys.readouterr().out


def test_on_demand_retries_only_when_asked(tmp_path, monkeypatch):
    starts, failed = run(tmp_path, monkeypatch, [1, 0], retry_on_demand=True)
    assert starts == [(1, False), (2, True)] and failed == []

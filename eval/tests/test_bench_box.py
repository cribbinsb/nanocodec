"""tools/bench/box.py: the per-encode checks that need no root or timing box."""
import subprocess
import sys
from pathlib import Path

import pytest

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "tools" / "bench"))
sys.path.insert(0, str(REPO / "eval"))
import box  # noqa: E402
import pinning  # noqa: E402

GOOD = {"steal": 0.0, "wall_s": 1.0, "cpu_s": 0.99, "major_faults": 0, "working_threads": 3,
        "cpu": 1, "cpus_allowed": ["1"]}


def test_a_clean_encode_passes_the_timing_checks():
    box.check_timing(GOOD)


@pytest.mark.parametrize("change", [{"steal": 0.01}, {"wall_s": 1.2}, {"major_faults": 1},
                                    {"cpus_allowed": ["0-1"]}])
def test_each_timing_check_refuses(change):
    with pytest.raises(box.Refusal):
        box.check_timing({**GOOD, **change})


def test_placeholders_are_filled_from_the_box_paths():
    job = {"argv": ["{BIN}/x264", "--input", "{INPUT}", "-o", "{OUTPUT}", "{CFG}/a.cfg"]}
    paths = {"BIN": Path("/b"), "CFG": Path("/c"), "INPUT": Path("/i.yuv"), "OUTPUT": Path("/o")}
    assert box.concrete(job, paths) == ["/b/x264", "--input", "/i.yuv", "-o", "/o", "/c/a.cfg"]


def test_the_sampler_sees_a_second_working_thread():
    code = ("import threading\ndef spin():\n    x = 0\n    for i in range(3_000_000): x += i\n"
            "t = threading.Thread(target=spin); t.start(); spin(); t.join()")
    proc = subprocess.Popen([sys.executable, "-c", code])
    sampler = box.ThreadSampler(proc.pid, 0)
    sampler.start()
    proc.wait()
    sampler.done.set()
    sampler.join()
    assert sampler.working() >= 2


def test_a_file_off_tmpfs_is_refused(tmp_path):
    clip = tmp_path / "c.yuv"
    clip.write_bytes(b"\0" * 64)
    if box.mount_type(clip) == "tmpfs":
        pytest.skip("the test directory is on tmpfs")
    with pytest.raises(box.Refusal, match="V5"):
        box.check_resident(clip)


def test_cpu_lists_parse():
    assert pinning.cpus("1,3") == [1, 3] and pinning.cpus("0-2") == [0, 1, 2]


def test_residency_counts_whole_pages(tmp_path, monkeypatch):
    clip = tmp_path / "c.yuv"
    clip.write_bytes(b"\0" * 5000)  # not a page multiple: fincore reports 8192
    monkeypatch.setattr(box, "mount_type", lambda path: "tmpfs")
    monkeypatch.setattr(box.subprocess, "run",
                        lambda *a, **k: type("R", (), {"stdout": "8192\n"})())
    box.check_resident(clip)

"""tools/dev/nc_remote_data.py and its box-side check: what a box lacks, the full check's
marker, and the loud report."""
import hashlib
import json
import os
import subprocess
import sys
from pathlib import Path

DEV = Path(__file__).resolve().parents[2] / "tools" / "dev"
sys.path.insert(0, str(DEV))
import nc_remote_data  # noqa: E402
from nc_remote_data import Expected  # noqa: E402


def expected(home: Path, name: str, content: bytes, **kwargs) -> Expected:
    path = home / name
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(content)
    return Expected(name, len(content), hashlib.sha256(content).hexdigest(), "fetch it",
                    **kwargs)


def check(home: Path, files: list[Expected], full: bool = False) -> dict:
    out = subprocess.run([sys.executable, "-I", "-c", nc_remote_data.check_script()],
                         input=nc_remote_data.check_request(files, full), capture_output=True,
                         check=True, env={**os.environ, "HOME": str(home)})
    return json.loads(out.stdout)


def test_a_complete_set_is_checked_in_full_once_then_only_stat(tmp_path):
    files = [expected(tmp_path, "data/a.bit", b"aaaa"), expected(tmp_path, "data/b.bit", b"bb")]
    assert check(tmp_path, files) == {"full": True, "problems": []}
    (tmp_path / "data/a.bit").write_bytes(b"xxxx")  # same size: only a full check sees it
    assert check(tmp_path, files) == {"full": False, "problems": []}
    assert check(tmp_path, files, full=True)["problems"] == [
        ["data/a.bit", "SHA-256 differs from the expected one"]]


def test_missing_and_resized_files_are_named(tmp_path):
    files = [expected(tmp_path, "data/a.bit", b"aaaa"), expected(tmp_path, "data/b.bit", b"bb")]
    (tmp_path / "data/a.bit").unlink()
    (tmp_path / "data/b.bit").write_bytes(b"b")
    result = check(tmp_path, files)
    assert result["problems"] == [["data/a.bit", "missing"], ["data/b.bit", "1 bytes, expected 2"]]
    assert not list((tmp_path / "ncbox").glob("data-verified-*"))  # no marker for a bad set


def test_the_boxs_own_working_link_stands_for_an_anchor(tmp_path):
    target = tmp_path / "venv/clang-format"
    target.parent.mkdir()
    target.write_bytes(b"#!/bin/sh\n")
    link = tmp_path / "anchors/clang-format"
    link.parent.mkdir()
    link.symlink_to(target)
    files = [Expected("anchors/clang-format", 999, "0" * 64, "build it", own_link_ok=True)]
    assert check(tmp_path, files)["problems"] == []
    assert check(tmp_path, [Expected("anchors/clang-format", 999, "0" * 64, "build it")])[
        "problems"] == [["anchors/clang-format", "10 bytes, expected 999"]]


def test_the_digest_follows_every_field():
    one = Expected("a", 1, "0" * 64, "x")
    assert nc_remote_data.digest([one]) == nc_remote_data.digest([Expected("a", 1, "0" * 64, "x")])
    assert nc_remote_data.digest([one]) != nc_remote_data.digest([Expected("a", 2, "0" * 64, "x")])


def test_the_report_is_loud_and_bounded():
    text = nc_remote_data.report([f"~/f{i}: missing" for i in range(25)])
    assert text.startswith("ENVIRONMENT INCOMPLETE on the build box: 25 files")
    assert "~/f19: missing" in text and "~/f20" not in text and "and 5 more" in text

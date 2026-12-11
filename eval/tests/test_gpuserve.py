"""Switching VMAFx scoring pools is one way (nceval.gpuserve)."""

import os
import socket
import subprocess
from pathlib import Path

import pytest

from nceval import gpuserve


def server(name: str, generation: int | None, retired: bool = False) -> gpuserve.Server:
    state = {} if generation is None else {"generation": generation}
    return gpuserve.Server(name, 1, "/x/vmaf", retired, state, None)


def test_only_older_generations_are_drained(tmp_path):
    tool = tmp_path / "vmaf"
    tool.write_bytes(b"")
    own = gpuserve.server_name(tool, 0)
    found = [server(own, 10), server("nc-old-unversioned", None), server("nc-old-9", 9),
             server("nc-same-10", 10), server("nc-newer-11", 11),
             server("nc-old-retired", 3, retired=True)]
    names = [s.name for s in gpuserve.drain_targets(found, tool, 10)]
    assert names == ["nc-old-unversioned", "nc-old-9"]


def test_a_newer_live_pool_is_found_and_never_drained(tmp_path):
    found = [server("nc-newer", 11), server("nc-newer-retired", 12, retired=True),
             server("nc-old", 9)]
    assert [s.name for s in gpuserve.newer_live_servers(found, 10)] == ["nc-newer"]
    assert gpuserve.newer_live_servers(found, 11) == []
    tool = tmp_path / "vmaf"
    tool.write_bytes(b"")
    assert "nc-newer" not in [s.name for s in gpuserve.drain_targets(found, tool, 10)]


def test_an_older_tree_fails_instead_of_draining(tmp_path, monkeypatch):
    tool = tmp_path / "vmaf"
    tool.write_bytes(b"")
    monkeypatch.setattr(gpuserve, "tool_generation", lambda _: 9)
    monkeypatch.setattr(gpuserve, "servers", lambda: [server("nc-live", 10)])
    drains = []
    monkeypatch.setattr(gpuserve.subprocess, "run", lambda *a, **k: drains.append(a))
    with pytest.raises(gpuserve.OlderThanLivePool, match="rebase"):
        gpuserve.drain_older_builds(tool)
    assert drains == []


def test_a_tool_without_generations_is_unversioned(tmp_path):
    assert gpuserve.tool_generation(Path(tmp_path / "missing")) == gpuserve.UNVERSIONED_GENERATION


def test_the_current_build_pointer_is_read_on_every_call_and_written_atomically(tmp_path):
    assert gpuserve.current_tool(tmp_path) is None
    (tmp_path / "ext").mkdir()
    first, second = tmp_path / "a" / "vmaf", tmp_path / "b" / "vmaf"
    gpuserve.set_current_tool(tmp_path, first)
    assert gpuserve.current_tool(tmp_path) == first
    gpuserve.set_current_tool(tmp_path, second)
    assert gpuserve.current_tool(tmp_path) == second
    assert [p.name for p in (tmp_path / "ext").iterdir()] == ["vmafx-current"]


def _listener(name: str) -> socket.socket:
    server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    server.bind("\0" + name)
    server.listen(1)
    return server


def test_ensure_server_leaves_a_listening_server_alone():
    name = f"nanocodec-test-{os.getpid()}-listening"
    calls = []
    with _listener(name):
        assert gpuserve.ensure_server(Path("/bin/false"), name, run=lambda *a, **k: calls.append(a))
    assert calls == []


def test_ensure_server_starts_its_own_unit():
    name = f"nanocodec-test-{os.getpid()}-start"
    started = []

    def run(argv, **_):
        started.append(argv)
        started.append(_listener(name))  # the unit's server begins to listen
        return subprocess.CompletedProcess(argv, 0)

    assert gpuserve.ensure_server(Path("/opt/vmaf"), name, run=run, sleep=lambda _: None)
    argv = started[0]
    assert argv[:2] == ["systemd-run", "--user"]
    assert f"--unit={gpuserve.SERVER_UNIT_PREFIX}{name}" in argv
    assert f"MemoryMax={gpuserve.SERVER_UNIT_MEMORY_MAX}" in argv
    assert argv[-3:] == ["/opt/vmaf", "--serve", name]
    started[1].close()


def test_ensure_server_falls_back_to_the_client_when_the_unit_fails():
    name = f"nanocodec-test-{os.getpid()}-fail"
    assert not gpuserve.ensure_server(
        Path("/opt/vmaf"), name, run=lambda argv, **_: subprocess.CompletedProcess(argv, 1),
        sleep=lambda _: None)

"""The twin study's null (tools/dev/structure_twins.py) is its anchor: the same encoder
arguments, so the same packets whatever the continuation policy already forces. Review of
stack v3, round 2, finding 1: the null marked its span (rate.structure_force_from /
_frames), which moves where a policy's own force applies (forced depth 0.25: anchor 30,939
bytes, null 31,031). The packet check needs a built encoder (NC_NANOCODEC_BIN or
target/release) and is skipped without one."""

import math
import subprocess
import sys
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "dev"))
import structure_twins  # noqa: E402

WIDTH, HEIGHT, FRAMES = 160, 96, 48
#: A continuation policy that already forces an allocation over the whole stream.
FORCED_POLICY = ["layers.adaptive=1", "rate.structure_model_options=4",
                 "rate.structure_force_depth=0.25"]


def null_twins(plan: dict) -> list[tuple[str, list[str], list[str]]]:
    return [(name, params, plan["anchors"][anchor])
            for name, (anchor, params) in plan["twins"].items()
            if name.startswith("null@") or name[:3] in ("AnA", "BnB")]


def test_every_null_carries_its_anchors_exact_parameters():
    plans = [structure_twins.labels_plan({"Fd2": ["rate.structure_force=1"]}, [8, 12], 4),
             structure_twins.switch_plan(1, 2)]
    nulls = [null for plan in plans for null in null_twins(plan)]
    assert len(nulls) == 2 + 8
    for name, params, anchor in nulls:
        assert params == anchor, name


def pan(path: Path) -> None:
    """A textured picture panning two samples per frame (4:2:0)."""
    out = bytearray()
    for i in range(FRAMES):
        out += bytes(int(100 + 50 * math.sin((x + 2 * i) * 0.3 + y * 0.2))
                     for y in range(HEIGHT) for x in range(WIDTH))
        chroma = bytes(int(128 + 20 * math.sin((x + i) * 0.3 + y * 0.2))
                       for y in range(HEIGHT // 2) for x in range(WIDTH // 2))
        out += chroma * 2
    path.write_bytes(bytes(out))


def test_a_null_codes_the_anchors_packets_under_a_forced_policy(tmp_path):
    from nceval.config import find_tool, load_paths

    try:
        binary = find_tool("nanocodec", load_paths())
    except FileNotFoundError:
        pytest.skip("no nanocodec build")
    source = tmp_path / "pan.yuv"
    pan(source)
    plan = structure_twins.labels_plan({}, [12], 4)
    anchor_params = plan["anchors"]["cont"]
    _, null_params = plan["twins"]["null@12+4"]

    def stream(name: str, params: list[str]) -> bytes:
        out = tmp_path / f"{name}.264"
        argv = [str(binary), "encode", "--codec", "h264", "--preset", "medium",
                "--input", str(source), "--width", str(WIDTH), "--height", str(HEIGHT),
                "--fps", "30", "--frames", str(FRAMES), "--bitrate", "150",
                "--temporal-layers", "3", "--output", str(out)]
        for param in [*FORCED_POLICY, *params]:
            argv += ["--param", param]
        subprocess.run(argv, check=True, capture_output=True)
        return out.read_bytes()

    anchor = stream("anchor", anchor_params)
    assert stream("null", null_params) == anchor
    # Whether the case is live: marking the span alone (the old null) moves the policy's
    # force on the stack's encoder (7fc30e3f6); an older build (67d70257) codes it unmoved.
    if stream("marked", structure_twins.span_params(None, 12, 4)) == anchor:
        pytest.skip("this build's marked span leaves the policy's force in place: not live")

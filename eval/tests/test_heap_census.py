"""tools/dev/heap_census.py: the dhat format parser, plane sizes, the site filter and the
configuration syntax (no valgrind run)."""

import json
import sys
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "dev"))
import heap_census  # noqa: E402

FRAMES = ["[root]",
          "0x1: alloc_zeroed (library/alloc/src/alloc.rs:290)",
          "0x2: zeroed<u8> (aligned.rs:29)",
          "0x3: new<u8> (plane.rs:90)",
          "0x4: new (references.rs:45)",
          "0x5: nanocodec::main (main.rs:298)",
          "0x6: push<i16, alloc::alloc::Global> (library/alloc/src/vec/mod.rs:2500)",
          "0x7: push (syntax.rs:120)",
          "0x8: main (in /box/target/gate/nanocodec)",
          "0x9: next<usize> (library/core/src/iter/range.rs:900)"]
#: Two stacks of one loop (they differ in an inlined library frame) and a small-block site.
DHAT = {"dhatFileVersion": 2, "mode": "heap", "te": 1000, "tu": "instrs", "ftbl": FRAMES,
        "pps": [{"tb": 2496638, "tbk": 2, "tl": 2000, "mb": 2496638, "mbk": 2, "gb": 2496638,
                 "gbk": 2, "eb": 0, "ebk": 0, "fs": [1, 2, 3, 4, 5, 8]},
                {"tb": 1248319, "tbk": 1, "tl": 1000, "mb": 1248319, "mbk": 1, "gb": 1248319,
                 "gbk": 1, "eb": 0, "ebk": 0, "fs": [1, 2, 3, 9, 4, 5, 8]},
                {"tb": 4096, "tbk": 64, "tl": 640, "mb": 128, "mbk": 2, "gb": 64, "gbk": 1,
                 "eb": 0, "ebk": 0, "fs": [6, 7, 5, 8]}]}


def test_plane_sizes_are_the_encoders():
    # nc_common::Plane::new(1280, 720, 64) and its 640x360 chroma with border 32.
    assert heap_census.plane_bytes(1280, 720, 64) == 1472 * 848 + 63
    assert heap_census.plane_bytes(640, 360, 32) == 832 * 424 + 63
    sizes = heap_census.full_resolution_sizes(1280, 720)
    assert sizes[1280 * 720] == "packed luma"
    assert sizes[1472 * 848 + 63] == "luma plane, border 64"


def test_sites_are_parsed_merged_and_filtered_by_block_size():
    profile = heap_census.parse_dhat(json.dumps(DHAT))
    assert [site["max_bytes"] for site in profile["sites"]] == [2496638, 1248319, 128]
    (row,) = heap_census.large_sites(profile, 64 * 1024, 1)
    assert (row["each"], row["max_blocks"], row["life"]) == (1248319, 3, 1.0)
    # Past the allocator and the plane constructors: the owner of the planes.
    assert row["site"] == "new (references.rs:45)"
    assert heap_census.own_frames(profile["sites"][2]["stack"], 2) == [
        "push (syntax.rs:120)", "nanocodec::main (main.rs:298)"]


def test_another_profile_kind_is_refused():
    with pytest.raises(ValueError):
        heap_census.parse_dhat(json.dumps({**DHAT, "mode": "copy"}))


def test_configurations():
    config = heap_census.Config.parse("av1@medium:nv12,spatial.layers=2")
    assert (config.codec, config.preset, config.nv12) == ("av1", "medium", True)
    assert config.params == ("spatial.layers=2",)
    assert config.spec == "av1@medium:nv12,spatial.layers=2"
    assert config.name == "av1-medium-nv12-spatial.layers=2"

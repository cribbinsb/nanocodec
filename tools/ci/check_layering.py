#!/usr/bin/env python3
"""Enforce the one-way crate layering from CLAUDE.md.

Each workspace crate has a layer. A crate may depend only on crates in a
strictly lower layer, so codec crates can use the shared engine, but the
engine can never reach a codec (and codecs never depend on each other).

    0  nc-common
    1  nc-dsp, nc-rtp, nc-mux
    2  nc-analysis
    3  nc-encoder
    4  nc-h264, nc-hevc, nc-vvc, nc-av1, nc-vp9, nc-av2
    5  nc-decoder                      (one decoder over every codec's)
    6  nc-capi, nc-cli, nc-web, nanocodec, nc-checkasm   (front ends and tools)

A new crate must be added to LAYERS, or this check fails, so the layering is
always a deliberate decision.
"""

import json
import subprocess
import sys

LAYERS = {
    "nanocodec-common": 0,
    "nanocodec-dsp": 1,
    "nanocodec-rtp": 1,
    "nanocodec-mux": 1,
    "nanocodec-analysis": 2,
    "nanocodec-encoder": 3,
    "nanocodec-h264": 4,
    "nanocodec-hevc": 4,
    "nanocodec-vvc": 4,
    "nanocodec-av1": 4,
    "nanocodec-vp9": 4,
    "nanocodec-av2": 4,
    "nanocodec-decoder": 5,
    "nanocodec-capi": 6,
    "nanocodec-cli": 6,
    "nanocodec-web": 6,
    "nc-checkasm": 6,
    "nanocodec": 6,
}


def main() -> int:
    metadata = json.loads(subprocess.run(
        ["cargo", "metadata", "--format-version", "1", "--no-deps"],
        check=True, capture_output=True, text=True).stdout)
    workspace = {p["name"]: p for p in metadata["packages"]}
    errors = []
    for name, package in sorted(workspace.items()):
        if name not in LAYERS:
            errors.append(f"{name}: not assigned a layer in tools/ci/check_layering.py")
            continue
        for dep in package["dependencies"]:
            target = dep["name"]
            if target not in workspace:
                continue  # external crate
            if target == name and dep["kind"] == "dev":
                # A crate's dev-dependency on itself only switches one of its
                # own features on for its tests and examples (nc-analysis:
                # `source-chain`); it is not a dependency between crates.
                continue
            if LAYERS.get(target, 99) >= LAYERS[name]:
                errors.append(f"{name} (layer {LAYERS[name]}) must not depend on "
                              f"{target} (layer {LAYERS.get(target, '?')})")
    for e in errors:
        print(f"layering: {e}")
    if not errors:
        print(f"layering ok ({len(workspace)} crates)")
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())

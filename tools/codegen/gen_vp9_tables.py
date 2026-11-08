#!/usr/bin/env python3
"""Extract the small VP9 intra/lossless probability subset from pinned libvpx.

Usage: gen_vp9_tables.py /path/to/libvpx-v1.16.0
No compiler, full reference build, network or generated object files required.
"""
import ast
from pathlib import Path
import re
import subprocess
import sys

COMMIT = "1024874c5919305883187e2953de8fcb4c3d7fa6"


def array(source, name):
    match = re.search(r"\b" + name + r"\s*\[[^=]+?=\s*(\{.*?\});", source, re.S)
    if match is None:
        raise ValueError(f"missing table {name}")
    value = re.sub(r"/\*.*?\*/|//[^\n]*", "", match[1], flags=re.S)
    return ast.literal_eval(value.replace("{", "[").replace("}", "]"))


def declaration(name, ty, value):
    return f"pub(crate) const {name}: {ty} = {value!r};\n"


def main():
    source = Path(sys.argv[1])
    commit = subprocess.check_output(["git", "-C", str(source), "rev-parse", "HEAD"], text=True).strip()
    if commit != COMMIT:
        raise ValueError(f"expected {COMMIT}, got {commit}")
    entropy = (source / "vp9/common/vp9_entropy.c").read_text()
    modes = (source / "vp9/common/vp9_entropymode.c").read_text()
    scan = (source / "vp9/common/vp9_scan.c").read_text()
    quant = (source / "vp9/common/vp9_quant_common.c").read_text()
    coefficients = array(entropy, "default_coef_probs_4x4")
    intra = [plane[0] for plane in coefficients]
    inter = [plane[1] for plane in coefficients]
    for plane in inter:
        plane[0] += [[0, 0, 0]] * 3
    for plane in intra:
        plane[0] += [[0, 0, 0]] * 3  # unused band-zero contexts 3..5
    text = '''//! Generated VP9 intra tables from libvpx v1.16.0 (BSD-3-Clause).
//! Copyright (c) 2010 The `WebM` Project authors. See `THIRD_PARTY.md`.
//! Regenerate with `tools/codegen/gen_vp9_tables.py`; do not edit manually.
'''
    text += declaration("COEFFICIENTS", "[[[[u8; 3]; 6]; 6]; 2]", intra)
    text += declaration("INTER_COEFFICIENTS", "[[[[u8; 3]; 6]; 6]; 2]", inter)
    text += declaration("INTER_PARTITION", "[[u8; 3]; 16]", array(modes, "default_partition_probs"))
    text += declaration("INTER_MODES", "[[u8; 3]; 7]", array(modes, "default_inter_mode_probs"))
    inter8 = [plane[1] for plane in array(entropy, "default_coef_probs_8x8")]
    for plane in inter8:
        plane[0] += [[0, 0, 0]] * 3
    text += declaration("INTER_COEFFICIENTS_8", "[[[[u8; 3]; 6]; 6]; 2]", inter8)
    text += declaration("BANDS_8", "[usize; 64]", array(entropy, "vp9_coefband_trans_8x8plus")[:64])
    text += declaration("SCAN_8", "[usize; 64]", array(scan, "default_scan_8x8"))
    text += declaration("NEIGHBORS_8", "[usize; 130]", array(scan, "default_scan_8x8_neighbors"))
    text += declaration("PARETO", "[[u8; 8]; 255]", array(entropy, "vp9_pareto8_full"))
    text += declaration("BANDS", "[usize; 16]", array(entropy, "vp9_coefband_trans_4x4"))
    text += declaration("SCAN", "[usize; 16]", array(scan, "default_scan_4x4"))
    text += declaration("NEIGHBORS", "[usize; 34]", array(scan, "default_scan_4x4_neighbors"))
    text += declaration("PARTITION", "[[u8; 3]; 16]", array(modes, "vp9_kf_partition_probs"))
    text += declaration("Y_MODES", "[[[u8; 9]; 10]; 10]", array(modes, "vp9_kf_y_mode_prob"))
    text += declaration("UV_MODES", "[[u8; 9]; 10]", array(modes, "vp9_kf_uv_mode_prob"))
    for name in ("row", "col"):
        text += declaration(name.upper() + "_SCAN", "[usize; 16]", array(scan, name + "_scan_4x4"))
        text += declaration(name.upper() + "_NEIGHBORS", "[usize; 34]", array(scan, name + "_scan_4x4_neighbors"))
    text += declaration("CATEGORY6", "[u8; 14]", array(entropy, "vp9_cat6_prob"))
    text += declaration("DC_QUANT", "[i32; 256]", array(quant, "dc_qlookup"))
    text += declaration("AC_QUANT", "[i32; 256]", array(quant, "ac_qlookup"))
    target = Path(__file__).resolve().parents[2] / "crates/nc-vp9/src/tables.rs"
    target.write_text(text)
    subprocess.run([str(Path.home() / ".cargo/bin/rustfmt"), str(target)], check=True)


if __name__ == "__main__":
    main()

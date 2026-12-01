#!/usr/bin/env python3
"""Generate crates/nc-dsp/src/txfm/dct.rs and dct/*.rs: AV1's 1-D DCTs over SIMD lanes.

nc-dsp evaluates each 1-D transform on several columns (or rows) at once:
the butterfly network is identical for every lane, so it is written once,
generic over a minimal lane trait (`ForwardLanes` / `InverseLanes`, which
every `I32Lanes` type implements), and instantiated per ISA (and with a
one-lane scalar type as the reference). Guarded 16-bit NEON lanes implement
the same traits.

libaom writes its 1-D DCTs as long, completely regular butterfly listings
over two ping-pong buffers (`bf1[i] = half_btf(...)`,
`clamp_value(bf0[a] + bf0[b], stage_range[stage])`). This script translates
them mechanically from the pinned libaom tree (BSD-2-Clause, Copyright (c)
2016, Alliance for Open Media; see THIRD_PARTY.md):

  av1/encoder/av1_fwd_txfm1d.c  av1_fdct4/8/16/32/64  (encoder only)
  av1/common/av1_inv_txfm1d.c   av1_idct4/8/16/32/64  (normative, AV1 §7.13.2)

Translation rules:
  - `output` is the `&mut [V; N]` argument, `step` a local array; `bf0` and
    `bf1` are tracked as aliases of `input` / `output` / `step`;
  - `a + b`, `a - b`, `-a + b` become lane `add` / `sub`;
  - `half_btf(w0, a, w1, b, cos_bit)` becomes `V::half_btf` with `cospi[k]`
    taken from the table argument;
  - `clamp_value(x, stage_range[stage])` becomes `V::clamp_stage(x, range)`,
    with `range` an argument of every inverse graph: the lane type's own
    stage range (`()` for the fixed 16-bit clamp of 8-bit depth, the bounds
    at higher depths; libaom `av1_gen_inv_stage_range`: row `bd + 8`,
    column `max(bd + 6, 16)`), so one graph instantiation per lane type
    serves every depth;
  - in the sparse (`_lowN`) inverse graphs, a `half_btf` whose second input is
    a structural zero becomes `V::mul_round(w, a, cos_bit)`;
  - range checks, stage counters and declarations are dropped.

Usage:
    gen_dsp_dct.py <libaom source dir> crates/nc-dsp/src/txfm/dct.rs

(the module root; the graphs go to the `dct/` directory beside it, one file per
MODULES entry, then `cargo fmt -p nanocodec-dsp`).
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

FUNCTIONS = [
    ("av1/encoder/av1_fwd_txfm1d.c", "av1_fdct4", "fdct4", 4),
    ("av1/encoder/av1_fwd_txfm1d.c", "av1_fdct8", "fdct8", 8),
    ("av1/encoder/av1_fwd_txfm1d.c", "av1_fdct16", "fdct16", 16),
    ("av1/encoder/av1_fwd_txfm1d.c", "av1_fdct32", "fdct32", 32),
    ("av1/encoder/av1_fwd_txfm1d.c", "av1_fdct64", "fdct64", 64),
    ("av1/common/av1_inv_txfm1d.c", "av1_idct4", "idct4", 4),
    ("av1/common/av1_inv_txfm1d.c", "av1_idct8", "idct8", 8),
    ("av1/common/av1_inv_txfm1d.c", "av1_idct16", "idct16", 16),
    ("av1/common/av1_inv_txfm1d.c", "av1_idct32", "idct32", 32),
    ("av1/common/av1_inv_txfm1d.c", "av1_idct64", "idct64", 64),
]

REF = r"(\w+)\[(\d+)\]"
WEIGHT = r"(-?)cospi\[(\d+)\]"
ASSIGN = re.compile(r"^\s*bf1\[(\d+)\]\s*=\s*(.+);\s*$")
ALIAS = re.compile(r"^\s*(bf0|bf1)\s*=\s*(\w+);\s*$")
HALF_BTF = re.compile(rf"^half_btf\({WEIGHT},\s*{REF},\s*{WEIGHT},\s*{REF},\s*cos_bit\)$")
CLAMP = re.compile(r"^clamp_value\((.+),\s*stage_range\[stage\]\)$")
SUM = re.compile(rf"^(-?){REF}\s*([+-])\s*{REF}$")
COPY = re.compile(rf"^{REF}$")


def function_body(text: str, name: str) -> list[str]:
    start = text.index(f"void {name}(")
    open_brace = text.index("{", start)
    depth, i = 0, open_brace
    while True:
        if text[i] == "{":
            depth += 1
        elif text[i] == "}":
            depth -= 1
            if depth == 0:
                break
        i += 1
    return text[open_brace + 1:i].splitlines()


def lane_ref(name: str, index: str, alias: dict[str, str | None]) -> str:
    target = alias[name] if name in alias else name
    if target not in ("input", "output", "step"):
        raise ValueError(f"unknown buffer {name!r}")
    return f"{target}[{index}]"


def translate_expr(expr: str, alias: dict[str, str | None]) -> str:
    expr = expr.strip()
    if m := CLAMP.match(expr):
        return f"V::clamp_stage({translate_expr(m.group(1), alias)}, range)"
    if m := HALF_BTF.match(expr):
        s0, k0, n0, i0, s1, k1, n1, i1 = m.groups()
        a = lane_ref(n0, i0, alias)
        b = lane_ref(n1, i1, alias)
        return f"V::half_btf({s0}cospi[{k0}], {a}, {s1}cospi[{k1}], {b}, cos_bit)"
    if m := SUM.match(expr):
        neg, n0, i0, op, n1, i1 = m.groups()
        a = lane_ref(n0, i0, alias)
        b = lane_ref(n1, i1, alias)
        if neg:
            if op != "+":
                raise ValueError(f"unsupported expression {expr!r}")
            return f"{b}.sub({a})"
        return f"{a}.add({b})" if op == "+" else f"{a}.sub({b})"
    if m := COPY.match(expr):
        return lane_ref(m.group(1), m.group(2), alias)
    raise ValueError(f"unsupported expression {expr!r}")


def translate_sparse_expr(expr: str, alias: dict[str, str | None], zeros: set[str]) -> str | None:
    """Propagate structural zeros, preserving every nonzero stage clamp/rounding."""
    expr = expr.strip()
    def ref(name, index):
        value = lane_ref(name, index, alias)
        return None if value in zeros else value
    if m := CLAMP.match(expr):
        value = translate_sparse_expr(m.group(1), alias, zeros)
        return None if value is None else f"V::clamp_stage({value}, range)"
    if m := HALF_BTF.match(expr):
        s0,k0,n0,i0,s1,k1,n1,i1 = m.groups()
        a,b = ref(n0,i0),ref(n1,i1)
        if a is None and b is None:
            return None
        if a is None:
            return f"V::mul_round({s1}cospi[{k1}], {b}, cos_bit)"
        if b is None:
            return f"V::mul_round({s0}cospi[{k0}], {a}, cos_bit)"
        return f"V::half_btf({s0}cospi[{k0}], {a}, {s1}cospi[{k1}], {b}, cos_bit)"
    if m := SUM.match(expr):
        neg,n0,i0,op,n1,i1 = m.groups()
        a,b = ref(n0,i0),ref(n1,i1)
        if neg:
            if op != "+": raise ValueError(expr)
            a,b,op = b,a,"-"
        if a is None and b is None: return None
        if b is None: return a
        if a is None: return b if op == "+" else f"V::splat(0).sub({b})"
        return f"{a}.add({b})" if op == "+" else f"{a}.sub({b})"
    if m := COPY.match(expr): return ref(m.group(1),m.group(2))
    raise ValueError(f"unsupported sparse expression {expr!r}")


def translate(lines: list[str], rust_name: str, size: int, nonzero: int | None = None) -> str:
    alias: dict[str, str | None] = {"bf0": None, "bf1": None}
    body: list[str] = []
    uses_step = False
    zeros = {f"input[{i}]" for i in range(nonzero or size, size)}
    for line in lines:
        if m := ALIAS.match(line):
            alias[m.group(1)] = m.group(2)
            continue
        if m := ASSIGN.match(line):
            target = alias["bf1"]
            if target not in ("output", "step"):
                raise ValueError(f"{rust_name}: bf1 aliases {target!r}")
            slot = f"{target}[{m.group(1)}]"
            rhs = (translate_expr(m.group(2), alias) if nonzero is None else
                   translate_sparse_expr(m.group(2), alias, zeros))
            if rhs is None:
                zeros.add(slot)
                continue
            zeros.discard(slot)
            uses_step |= target == "step"
            uses_step |= "step[" in rhs
            body.append(f"    {target}[{m.group(1)}] = {rhs};")
            continue
        if "stage" in line and "//" in line:
            body.append(f"    // {line.strip().lstrip('/').strip()}")
    if nonzero is not None:
        body.extend(f"    output[{i}] = V::splat(0);" for i in range(size) if f"output[{i}]" in zeros)
    lane_trait = ("super::forward_lanes::ForwardLanes" if rust_name.startswith("fdct")
                  else "super::inverse_lanes::InverseLanes")
    head = [
        f"/// libaom `av1_{rust_name.split('_low')[0]}`"
        + (f" with only the first {nonzero} inputs nonzero" if nonzero else " on every lane")
        + " (GENERATED; see module docs).",
        "#[inline(always)]",
        f"pub(crate) fn {rust_name}<V: {lane_trait}>(",
        f"    input: &[V; {size}],",
        f"    output: &mut [V; {size}],",
        "    cospi: &[i32; 64],",
        "    cos_bit: u32,",
    ]
    if lane_trait.endswith("InverseLanes"):
        head.append("    range: V::Range,")
    head.append(") {")
    if uses_step:
        head.append(f"    let mut step = [V::splat(0); {size}];")
    return "\n".join(head + body + ["}"])


def forward_sum(full: str, size: int) -> str:
    """Expose the DC input sum before the first cosine rotation."""
    dc = re.compile(r"^(    )(?:step|output)\[0\] = V::half_btf\(cospi\[32\], "
                    r"(step|output)\[0\], cospi\[32\], \2\[1\], cos_bit\);$", re.M)
    marked, count = dc.subn(
        lambda m: f"    let sum = {m[2]}[0].add({m[2]}[1]);\n{m[0]}", full)
    assert count == 1
    result = marked.replace(") {", ") -> V {", 1)
    result = result.removesuffix("\n}") + "\n    sum\n}"
    if size == 32:
        return result
    wrapper = """/// Full 16-point transform.
#[inline(always)]
pub(crate) fn fdct16<V: super::forward_lanes::ForwardLanes>(
    input: &[V; 16],
    output: &mut [V; 16],
    cospi: &[i32; 64],
    cos_bit: u32,
) {
    fdct16_with_sum(input, output, cospi, cos_bit);
}

"""
    return wrapper + result.replace("fn fdct16<", "fn fdct16_with_sum<", 1)


def forward_low_half_specialization(full: str, size: int) -> str:
    """Share the full graph, explicitly pruning dependencies of discarded outputs.

    LLVM does not reliably remove these operations from aliased scratch arrays.
    Reverse liveness must track each assignment, not merely each array slot:
    output/step alternate roles between stages.
    """
    keep = size // 2
    assignments = list(re.finditer(r"((?:output|step)\[\d+\])\s*=\s*(.*?);", full, re.S))
    live = {f"output[{i}]" for i in range(keep)}
    dead = []
    for match in reversed(assignments):
        if match[1] in live:
            live.remove(match[1])
            live.update(re.findall(r"(?:output|step)\[\d+\]", match[2]))
        else:
            dead.append((match.start(), match.end()))
    assert not live
    groups = []
    for start, end in sorted(dead):
        if groups and not full[groups[-1][1]:start].strip():
            groups[-1] = (groups[-1][0], end)
        else:
            groups.append((start, end))
    for start, end in reversed(groups):
        statements = full[start:end].replace("\n", "\n    ")
        full = full[:start] + f"if !LOW{keep} {{\n        " + statements + "\n    }" + full[end:]
    full = full.replace(f"pub(crate) fn fdct{size}<V: super::forward_lanes::ForwardLanes>(",
                        f"fn fdct{size}_impl<V: super::forward_lanes::ForwardLanes, const LOW{keep}: bool>(", 1)
    wrappers = []
    for name, low, description in [
        (f"fdct{size}", "false", f"Full {size}-point graph retained as the scalar/reference implementation."),
        (f"fdct{size}_low{keep}", "true", f"Exact low{keep} outputs; entries{keep}..{size-1} are scratch and must not be consumed."),
    ]:
        wrappers.append(f"""/// {description}
#[inline(always)]
pub(crate) fn {name}<V: super::forward_lanes::ForwardLanes>(
    input: &[V; {size}],
    output: &mut [V; {size}],
    cospi: &[i32; 64],
    cos_bit: u32,
) {{
    fdct{size}_impl::<V, {low}>(input, output, cospi, cos_bit);
}}
""")
    if size == 32:
        wrappers.append("""/// Full 32-point transform, returning the input sum before DC rounding.
#[inline(always)]
pub(crate) fn fdct32_with_sum<V: super::forward_lanes::ForwardLanes>(
    input: &[V; 32],
    output: &mut [V; 32],
    cospi: &[i32; 64],
    cos_bit: u32,
) -> V {
    fdct32_impl::<V, false>(input, output, cospi, cos_bit)
}
""")
    return "\n".join(wrappers) + "\n" + full


def inverse_half_schedule(full: str, name: str, size: int) -> str:
    """Run independent odd/even halves to completion before the final merge.

    Preserve every expression and stage clamp. Check the independence when
    generating so a future upstream graph cannot silently break the schedule.
    """
    head, body = full.split("    // stage 0;", 1)
    half_size = size // 2
    final_stage = 9 if size == 32 else 11
    marker = f"    // stage {final_stage}"
    independent, merge = body.split(marker, 1)
    halves: list[list[str]] = [[], []]
    for line in independent.splitlines():
        if not line.strip() or line.strip().startswith("//"):
            continue
        match = re.fullmatch(r"    (?:step|output)\[(\d+)\] = (.*);", line)
        if match is None:
            raise ValueError(f"unrecognised {name} assignment: {line}")
        half = int(match[1]) // half_size
        dependencies = re.findall(r"(?:step|output)\[(\d+)\]", match[2])
        if any(int(index) // half_size != half for index in dependencies):
            raise ValueError(f"{name} cross-half dependency: {line}")
        halves[half].append(line)
    head = head.replace(f"fn {name}<", f"fn {name}_half_scheduled<")
    head = head.replace("#[inline(always)]", '#[cfg(target_arch = "x86_64")]\n#[inline(always)]')
    if "_low" in name:
        lines = merge.splitlines()
        assert not lines[0] and lines[-1] == "}" and len(lines) == size + 2
        # Consume both results of each butterfly before loading the next pair.
        merge = "\n" + "\n".join(
            line for index in range(half_size) for line in (lines[1 + index], lines[size - index])
        ) + "\n}"
    return (head + "    // Independent odd half, then even half.\n"
            + "\n".join(halves[1] + halves[0]) + "\n" + marker + merge)


NARROW_FORWARD_CFG = """#[cfg(any(
    target_arch = "x86_64",
    target_arch = "aarch64",
    all(target_arch = "wasm32", target_feature = "simd128"),
    test
))]"""


def widen_dc_rotations(full: str, dest: str, src: str) -> str:
    """Widen the final DC and half-frequency rotation where requested."""
    pairs = [
        f"cospi[32], {src}[0], cospi[32], {src}[1], cos_bit",
        f"-cospi[32], {src}[1], cospi[32], {src}[0], cos_bit",
    ]
    for index, args in enumerate(pairs):
        old = f"{dest}[{index}] = V::half_btf({args});"
        assert full.count(old) == 1
        full = full.replace(
            old,
            f"{dest}[{index}] = if WIDE_DC {{\n"
            f"        V::half_btf_wide({args})\n"
            f"    }} else {{\n"
            f"        V::half_btf({args})\n"
            "    };",
        )
    return full


def forward16_wide_dc(full: str) -> str:
    declaration = "pub(crate) fn fdct16_with_sum<V: super::forward_lanes::ForwardLanes>("
    implementation = "fn fdct16_impl<V: super::forward_lanes::ForwardLanes, const WIDE_DC: bool>("
    assert full.count(declaration) == 1
    full = widen_dc_rotations(full.replace(declaration, implementation), "step", "output")
    wrappers = """/// 16-point word-row graph with the final DC pair multiplied at wider precision.
__NARROW_FORWARD_CFG__
#[inline(always)]
pub(crate) fn fdct16_wide_dc<V: super::forward_lanes::ForwardLanes>(
    input: &[V; 16],
    output: &mut [V; 16],
    cospi: &[i32; 64],
    cos_bit: u32,
) {
    fdct16_impl::<V, true>(input, output, cospi, cos_bit);
}

/// Full 16-point transform, returning the input sum before DC rounding.
#[inline(always)]
pub(crate) fn fdct16_with_sum<V: super::forward_lanes::ForwardLanes>(
    input: &[V; 16],
    output: &mut [V; 16],
    cospi: &[i32; 64],
    cos_bit: u32,
) -> V {
    fdct16_impl::<V, false>(input, output, cospi, cos_bit)
}
"""
    return wrappers.replace("__NARROW_FORWARD_CFG__", NARROW_FORWARD_CFG) + "\n" + full


def forward32_wide_dc(full: str) -> str:
    full = full.replace("const LOW16: bool>(", "const LOW16: bool, const WIDE_DC: bool>(")
    for low in ("true", "false"):
        full = full.replace(f"fdct32_impl::<V, {low}>", f"fdct32_impl::<V, {low}, false>")
    full = widen_dc_rotations(full, "output", "step")
    wrapper = """/// 32-point word-row graph with the final DC pair multiplied at wider precision.
__NARROW_FORWARD_CFG__
#[inline(always)]
pub(crate) fn fdct32_wide_dc<V: super::forward_lanes::ForwardLanes, const LOW16: bool>(
    input: &[V; 32],
    output: &mut [V; 32],
    cospi: &[i32; 64],
    cos_bit: u32,
) {
    fdct32_impl::<V, LOW16, true>(input, output, cospi, cos_bit);
}
"""
    return wrapper.replace("__NARROW_FORWARD_CFG__", NARROW_FORWARD_CFG) + "\n" + full

#: Output modules of `dct/` (CLAUDE.md "Small modules"): each holds one family of
#: graphs, named by the Rust functions it receives (`_impl` / `_wide_dc` / `_with_sum` /
#: `_half_scheduled` helpers go with their transform).
MODULES = [
    ("forward", "forward DCTs of 4 to 32 points (with their sum and wide-DC variants)",
     ("fdct4", "fdct8", "fdct16", "fdct32")),
    ("forward64", "the 64-point forward DCT (full and low-32 outputs)", ("fdct64",)),
    ("inverse", "inverse DCTs of 4 to 32 points", ("idct4", "idct8", "idct16", "idct32")),
    ("inverse64", "the full 64-point inverse DCT", ("idct64",)),
    ("inverse_low", "sparse inverse DCTs of 8 to 32 points (`_lowN`: only the first N inputs nonzero)",
     ("idct8_low4", "idct16_low8", "idct32_low8", "idct32_low16")),
    ("inverse64_low8", "the sparse 64-point inverse DCT with 8 nonzero inputs", ("idct64_low8",)),
    ("inverse64_low16_32", "the sparse 64-point inverse DCTs with 16 and 32 nonzero inputs",
     ("idct64_low16", "idct64_low32")),
]

LICENCE = [
    "`tools/codegen/gen_dsp_dct.py` from libaom (BSD-2-Clause, Copyright (c)",
    "2016, Alliance for Open Media; see `THIRD_PARTY.md`): do not edit by hand.",
]


def module_of(rust_name: str) -> str:
    """The output module of a generated function: the longest matching prefix."""
    best = max(((prefix, name) for name, _, prefixes in MODULES for prefix in prefixes
                if rust_name == prefix or rust_name.startswith(prefix + "_")),
               key=lambda item: len(item[0]))
    return best[1]


def graphs(libaom: Path) -> list[tuple[str, str]]:
    """Every generated function as (module, Rust source), in output order."""
    out = []
    for source, c_name, rust_name, size in FUNCTIONS:
        text = (libaom / source).read_text()
        translated = translate(function_body(text, c_name), rust_name, size)
        if rust_name in ("fdct16", "fdct32"):
            translated = forward_sum(translated, size)
        if rust_name == "fdct16":
            translated = forward16_wide_dc(translated)
        if rust_name in ("fdct32", "fdct64"):
            translated = forward_low_half_specialization(translated, size)
        if rust_name == "fdct32":
            translated = forward32_wide_dc(translated)
        out.append((module_of(rust_name), translated))
        if rust_name == "idct32":
            out.append((module_of(rust_name), inverse_half_schedule(translated, rust_name, size)))
    inverse = (libaom / "av1/common/av1_inv_txfm1d.c").read_text()
    for size, limits in [(8, (4,)), (16, (8,)), (32, (8, 16)), (64, (8, 16, 32))]:
        for limit in limits:
            name = f"idct{size}_low{limit}"
            translated = translate(function_body(inverse, f"av1_idct{size}"), name, size, limit)
            if size <= 16:
                translated = translated.replace("#[inline(always)]", '#[cfg(target_arch = "x86_64")]\n#[inline(always)]')
            out.append((module_of(name), translated))
            if size == 32 or (size == 64 and limit == 8):
                out.append((module_of(name), inverse_half_schedule(translated, name, size)))
    return out


def main() -> None:
    """Write OUT (the `dct` module root) and one file per MODULES entry in OUT's
    sibling directory `dct/`."""
    libaom, out_path = Path(sys.argv[1]), Path(sys.argv[2])
    by_module: dict[str, list[str]] = {name: [] for name, _, _ in MODULES}
    for module, source in graphs(libaom):
        # One level deeper than `txfm::dct`: name the lane traits from the crate root.
        by_module[module].append(source.replace("super::forward_lanes::", "crate::txfm::forward_lanes::")
                                 .replace("super::inverse_lanes::", "crate::txfm::inverse_lanes::"))
    root = [
        "//! AV1 1-D DCT butterflies over SIMD lanes. GENERATED by",
        *(f"//! {line}" for line in LICENCE),
        "//!",
        "//! Each function applies one libaom 1-D DCT independently to every lane of",
        "//! its input vectors: `input[i]` holds element `i` of `V::LANES` separate",
        "//! transforms. The inverse transforms clamp every add/sub stage with the",
        "//! lane type's `clamp_stage` at the caller's `range` (16 bits at 8-bit",
        "//! depth; `InverseLanes::Range`). The graphs are split by family into the",
        "//! modules below and re-exported here.",
        "",
    ]
    root += [f"mod {name};" for name, _, _ in MODULES]
    root.append("")
    # Glob re-exports: some graphs exist only on some targets (their `cfg`s).
    root += [f"pub(crate) use {name}::*;" for name, _, _ in MODULES]
    out_path.write_text("\n".join(root) + "\n")
    out_dir = out_path.with_suffix("")
    out_dir.mkdir(exist_ok=True)
    for name, summary, _ in MODULES:
        lines = [
            f"//! AV1 1-D DCT butterflies over SIMD lanes: {summary}. GENERATED by",
            *(f"//! {line}" for line in LICENCE),
            "//! See the `dct` module docs.",
            "",
            "#![allow(clippy::too_many_lines, clippy::inline_always)]",
            "",
        ]
        for source in by_module[name]:
            lines += [source, ""]
        (out_dir / f"{name}.rs").write_text("\n".join(lines))


if __name__ == "__main__":
    main()

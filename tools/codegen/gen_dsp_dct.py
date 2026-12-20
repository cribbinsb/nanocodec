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
  - each inverse graph of 8 or more points is one listing generic over
    `LIVE`, the count of leading inputs that may be nonzero (AV1's sparse
    inverses: only the top-left coefficients are coded; `LIVE` = the size is
    the full transform). The script propagates the structural zeros: an
    operation whose inputs are all zero for a given `LIVE` is guarded by
    `if LIVE > k`, and one with a single zero input calls the lane trait's
    `*_live` form (`half_btf_live` then becomes `V::mul_round(w, a,
    cos_bit)`). `LIVE` is a constant, so every guard folds away and each
    instantiation compiles to the pruned graph;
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


def inverse_statements(lines: list[str]) -> list[tuple[str, ...]]:
    """libaom's inverse listing as ("stage", comment) and ("assign", target, tree)
    items. A tree is ("ref", slot), ("clamp", tree), ("add" | "sub", a, b) or
    ("btf", w0, a, w1, b), with `a` and `b` slots such as "step[3]"."""
    alias: dict[str, str | None] = {"bf0": None, "bf1": None}
    items: list[tuple[str, ...]] = []

    def tree(expr: str) -> tuple:
        expr = expr.strip()
        if m := CLAMP.match(expr):
            return ("clamp", tree(m.group(1)))
        if m := HALF_BTF.match(expr):
            s0, k0, n0, i0, s1, k1, n1, i1 = m.groups()
            return ("btf", f"{s0}cospi[{k0}]", lane_ref(n0, i0, alias),
                    f"{s1}cospi[{k1}]", lane_ref(n1, i1, alias))
        if m := SUM.match(expr):
            neg, n0, i0, op, n1, i1 = m.groups()
            a, b = lane_ref(n0, i0, alias), lane_ref(n1, i1, alias)
            if neg:
                if op != "+":
                    raise ValueError(f"unsupported expression {expr!r}")
                return ("sub", b, a)
            return ("add" if op == "+" else "sub", a, b)
        if m := COPY.match(expr):
            return ("ref", lane_ref(m.group(1), m.group(2), alias))
        raise ValueError(f"unsupported expression {expr!r}")

    for line in lines:
        if m := ALIAS.match(line):
            alias[m.group(1)] = m.group(2)
        elif m := ASSIGN.match(line):
            if alias["bf1"] not in ("output", "step"):
                raise ValueError(f"bf1 aliases {alias['bf1']!r}")
            items.append(("assign", f"{alias['bf1']}[{m.group(1)}]", tree(m.group(2))))
        elif "stage" in line and "//" in line:
            items.append(("stage", line.strip().lstrip("/").strip()))
    return items


def zero_thresholds(items: list[tuple[str, ...]], size: int, sparse: bool) -> list[dict[str, int]]:
    """Per item, the zero threshold of every slot it reads, and of its result
    under the key "=": a value is a structural zero exactly when LIVE <= its
    threshold (input `i` has threshold `i`; 0 means never zero). Zeros only
    shrink as LIVE grows, so one threshold per value describes every LIVE."""
    zero = {f"input[{i}]": (i if sparse else 0) for i in range(size)}

    def result(t: tuple, reads: dict[str, int]) -> int:
        if t[0] == "clamp":
            return result(t[1], reads)
        slots = t[1:2] if t[0] == "ref" else (t[1:3] if t[0] in ("add", "sub") else (t[2], t[4]))
        for slot in slots:
            reads[slot] = zero[slot]
        return min(zero[slot] for slot in slots)

    out = []
    for item in items:
        reads: dict[str, int] = {}
        if item[0] == "assign":
            reads["="] = zero[item[1]] = result(item[2], reads)
        out.append(reads)
    out.append({f"output[{i}]": zero.get(f"output[{i}]", 0) for i in range(size)})
    return out


def render_tree(t: tuple, reads: dict[str, int], guard: int) -> str:
    """Rust for one tree inside `if LIVE > guard`: an operand whose threshold
    exceeds the guard may be zero, so its operation takes the `*_live` form."""
    def live(slot: str) -> str:
        return "true" if reads[slot] <= guard else f"LIVE > {reads[slot]}"
    kind = t[0]
    if kind == "clamp":
        return f"V::clamp_stage({render_tree(t[1], reads, guard)}, range)"
    if kind == "ref":
        return t[1]
    if kind in ("add", "sub"):
        a, b = t[1], t[2]
        if live(a) == live(b) == "true":
            return f"{a}.{kind}({b})"
        return f"V::{kind}_live({a}, {live(a)}, {b}, {live(b)})"
    _, w0, a, w1, b = t
    if live(a) == live(b) == "true":
        return f"V::half_btf({w0}, {a}, {w1}, {b}, cos_bit)"
    return f"V::half_btf_live({w0}, {a}, {live(a)}, {w1}, {b}, {live(b)}, cos_bit)"


def render_item(item: tuple[str, ...], reads: dict[str, int]) -> str:
    if item[0] == "stage":
        return f"    // {item[1]}"
    guard = reads["="]
    statement = f"{item[1]} = {render_tree(item[2], reads, guard)};"
    return f"    {statement}" if guard == 0 else f"    if LIVE > {guard} {{ {statement} }}"


def inverse_order(items: list, size: int, half_scheduled: bool) -> tuple[list, list, list]:
    """Item indices in emission order: everything up to the final merge stage, the
    merge, and the merge with both results of each butterfly consumed together
    (empty unless half-scheduled). Half-scheduled: the independent odd half, then
    the even half. The independence is checked here so that a future upstream
    graph cannot silently break the schedule."""
    order = list(range(len(items)))
    if not half_scheduled:
        return order, [], []
    final = next(i for i, it in enumerate(items)
                 if it[0] == "stage" and it[1] == f"stage {9 if size == 32 else 11}")
    halves: list[list[int]] = [[], []]
    half_size = size // 2
    for i in order[:final]:
        if items[i][0] != "assign":
            continue
        half = int(items[i][1].split("[")[1][:-1]) // half_size
        deps = re.findall(r"(?:step|output)\[(\d+)\]", repr(items[i][2]))
        if any(int(d) // half_size != half for d in deps):
            raise ValueError(f"idct{size} cross-half dependency: {items[i]}")
        halves[half].append(i)
    merge = order[final + 1:]
    assert len(merge) == size
    paired = [i for k in range(half_size) for i in (merge[k], merge[size - 1 - k])]
    return halves[1] + halves[0] + [final], merge, paired


def inverse_graph(lines: list[str], size: int, half_scheduled: bool = False) -> str:
    """One libaom inverse listing; from 8 points on, generic over LIVE."""
    items = inverse_statements(lines)
    sparse = size >= 8
    zero = zero_thresholds(items, size, sparse)
    name = f"idct{size}" + ("_low" if sparse else "") + ("_half_scheduled" if half_scheduled else "")
    head = [
        f"/// libaom `av1_idct{size}` on every lane"
        + (" with only the first `LIVE` inputs nonzero" if sparse else "")
        + (", the independent odd half first" if half_scheduled else "")
        + " (GENERATED; see module docs).",
        "#[inline(always)]",
        # One line per butterfly, as in libaom: rustfmt would spread each guard over three.
        "#[rustfmt::skip]",
        f"pub(crate) fn {name}<V: crate::txfm::inverse_lanes::InverseLanes"
        + (", const LIVE: usize" if sparse else "") + ">(",
        f"    input: &[V; {size}],",
        f"    output: &mut [V; {size}],",
        "    cospi: &[i32; 64],",
        "    cos_bit: u32,",
        "    range: V::Range,",
        ") {",
    ]
    if any(it[0] == "assign" and ("step[" in it[1] or "step[" in repr(it[2])) for it in items):
        head.append(f"    let mut step = [V::splat(0); {size}];")
    body = []
    order, merge, paired = inverse_order(items, size, half_scheduled)
    for i in order:
        if half_scheduled and items[i][0] == "stage" and not body:
            body.append("    // Independent odd half, then even half.")
        if half_scheduled and items[i][0] == "stage" and items[i][1] != f"stage {9 if size == 32 else 11}":
            continue
        body.append(render_item(items[i], zero[i]))
    if half_scheduled:
        # The merge order each instantiation was tuned with (x86 register pressure):
        # paired for the sparse graphs, libaom's for the full one.
        body.append(f"    if LIVE < {size} {{")
        body += ["    " + render_item(items[i], zero[i]) for i in paired]
        body.append("    } else {")
        body += ["    " + render_item(items[i], zero[i]) for i in merge]
        body.append("    }")
    body += [f"    if LIVE <= {z} {{ {slot} = V::splat(0); }}" for slot, z in zero[-1].items() if z]
    return "\n".join(head + body + ["}"])


def full_inverse(size: int, half_scheduled: bool = False) -> str:
    """The full transform under its historical name: `LIVE` = `size`."""
    suffix = "_half_scheduled" if half_scheduled else ""
    return f"""/// libaom `av1_idct{size}` on every lane (GENERATED; see module docs).
#[inline(always)]
pub(crate) fn idct{size}{suffix}<V: crate::txfm::inverse_lanes::InverseLanes>(
    input: &[V; {size}],
    output: &mut [V; {size}],
    cospi: &[i32; 64],
    cos_bit: u32,
    range: V::Range,
) {{
    idct{size}_low{suffix}::<V, {size}>(input, output, cospi, cos_bit, range);
}}
"""


#: Modules only the x86 kernels use.
X86_MODULES = {"inverse_half_scheduled"}
X86_CFG = '#[cfg(target_arch = "x86_64")]'


def translate(lines: list[str], rust_name: str, size: int) -> str:
    """One libaom forward listing (`fdct*`), every lane."""
    alias: dict[str, str | None] = {"bf0": None, "bf1": None}
    body: list[str] = []
    uses_step = False
    for line in lines:
        if m := ALIAS.match(line):
            alias[m.group(1)] = m.group(2)
            continue
        if m := ASSIGN.match(line):
            target = alias["bf1"]
            if target not in ("output", "step"):
                raise ValueError(f"{rust_name}: bf1 aliases {target!r}")
            rhs = translate_expr(m.group(2), alias)
            uses_step |= target == "step"
            uses_step |= "step[" in rhs
            body.append(f"    {target}[{m.group(1)}] = {rhs};")
            continue
        if "stage" in line and "//" in line:
            body.append(f"    // {line.strip().lstrip('/').strip()}")
    lane_trait = "super::forward_lanes::ForwardLanes"
    head = [
        f"/// libaom `av1_{rust_name}` on every lane (GENERATED; see module docs).",
        "#[inline(always)]",
        f"pub(crate) fn {rust_name}<V: {lane_trait}>(",
        f"    input: &[V; {size}],",
        f"    output: &mut [V; {size}],",
        "    cospi: &[i32; 64],",
        "    cos_bit: u32,",
        ") {",
    ]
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
    ("inverse", "inverse DCTs of 4 to 32 points (`_low`: generic over the nonzero input count)",
     ("idct4", "idct8", "idct16", "idct32")),
    ("inverse64", "the 64-point inverse DCT (`_low`: generic over the nonzero input count)",
     ("idct64",)),
    ("inverse_half_scheduled", "the 32- and 64-point inverse DCTs in the x86 schedule (the "
     "independent odd half, then the even half, then the merge)", ("idct32_half", "idct64_half")),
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
        if rust_name.startswith("idct"):
            lines = function_body(text, c_name)
            out.append((module_of(rust_name), inverse_graph(lines, size)))
            # AV1 codes at most 32 inputs of a 64-point transform: its full graph
            # has no production caller under the plain name.
            if 8 <= size <= 32:
                out.append((module_of(rust_name), full_inverse(size)))
            half = module_of(f"{rust_name}_half")
            if size in (32, 64):
                out.append((half, inverse_graph(lines, size, half_scheduled=True)))
            if size == 32:
                out.append((half, full_inverse(size, half_scheduled=True)))
            continue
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
    cfg = {name: f"{X86_CFG}\n" if name in X86_MODULES else "" for name, _, _ in MODULES}
    root += [f"{cfg[name]}mod {name};" for name, _, _ in MODULES]
    root.append("")
    # Glob re-exports: some graphs exist only on some targets (their `cfg`s).
    root += [f"{cfg[name]}pub(crate) use {name}::*;" for name, _, _ in MODULES]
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

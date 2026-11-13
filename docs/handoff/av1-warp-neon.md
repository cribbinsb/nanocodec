# AV1 baseline NEON warp kernel (2026-11-13)

Source: `77e93299`, corrected bound `2241ab1e`, readability-only follow-up
`201afbf4` on `feature/av1-warp-neon-kernel`, based on `3a3d48f5`.
The root agent combines this source with the paired-measurement handoff and
lands through the merge train. No separate landing was attempted here.

## Implementation and arithmetic

`av1_mc/warp_neon.rs` replaces only the NEON `WarpFn` pointer. It follows
local dav1d 1.5.4's `src/arm/64/mc.S` horizontal signed-byte multiplication
and pairwise reduction, rolling intermediate rows, and vertical widening
multiply-add layout. The coefficient transpose follows
`src/arm/64/util.S:transpose_8x8b_xtl`. Sources and authors are credited in
the module and `THIRD_PARTY.md` under BSD-2-Clause. This is baseline NEON;
no optional dotprod instructions or new CPU detection are required.

Each horizontal row is loaded once as sixteen bytes. XOR by 128 makes
samples signed, permitting eight signed-byte products and a pairwise
reduction tree. After `INTER_ROUND0`, a derived constant restores the
uncentered intermediate exactly. The shared 193-row coefficient table is
used through a checked byte accessor; scalar invalid-phase panic semantics
are retained rather than promising AVX2's separate internal clamp behavior.

The new coefficient test corrected an inherited documentation error:
maximum absolute tap sum is **222**, with negative weight 47, not 188/30.
Every filter sums to 128. Therefore every centered partial sum is bounded
by `128 * 222 = 28416`; adding the first-stage rounding bias remains safe
in i16. The restored intermediate fits i16 and vertical products accumulate
in i32. Unlike dav1d's final pixel kernel, this function preserves variable
`round1` 1–11 and signed i32 output without clipping or premature narrowing.
That is required by the shared single/compound caller contract.

The existing window contract remains 15 rows with 16 readable bytes per row,
last-row span `14 * stride + 16`. Only samples 0–14 contribute. The kernel
writes exactly 64 i32 values. Scalar, SIMD128 and the landed AVX2 byte-pair
kernel are unchanged, as are the shared warp driver and edge handling.

## Validation and generated code

Jetson native validation:

- All five direct warp tests pass, including the new complete rounding-shift
  test and centered-bound/compensation test.
- NEON checkasm: **2,261,421 cases pass**.
- Strict clippy for `nc-dsp` and `nc-checkasm`, all targets, passes.

The direct test calls each available private ISA kernel against scalar.
It includes valid table endpoints 0/192, constant and varying phases,
negative outputs, zero/max/mixed/sign-selected samples, shifts 1–11,
strides 16/19/1280, unaligned exact-extent windows and output sentinels.
Invalid table phases are intentionally excluded from scalar equivalence.

Release LTO assembly is 474 disassembly lines, with a 288-byte stack frame.
The first seven horizontal rows are initially materialized on the stack,
then loaded once into registers before the vertical loop. There are **no
vector row-window spills in the steady loop and no hot helper calls**;
remaining calls are cold bounds/panic paths. The gate build has the same
structure. The frame also contains normal callee-saved registers and scalar
loop state; its size alone should not be mistaken for per-row vector spills.

Release CLI SHA-256:
`57a03bc7693765ad2b971567478004fe6e91209beb0f055f39b421ae02656d25`.
The independent paired owner measured identical raw output against the
baseline/golden hash and a whole-decode gain; its paired-result handoff owns
the timing details. Landing conformance is the root agent's gate.

Artifacts: `~/nanocodec-data/work/av1-warp-neon-kernel/`, especially
`validate-corrected.log`, `clippy.log`, `release-build.log`,
`release-binary.txt`, `warp-neon-gate.asm` and `warp-neon-release.asm`.
The first validation log contains the deliberately corrected 188-bound test
failure; it is not the final validation result. Builds used isolated remote
source/target directories, tracked `cargo-capped.sh` with -j4 and the Jetson
build lock. No heavy jobs remain owned by the implementation agent.

## Cross-codec reuse

This operation combines AV1's phase-varying eight-tap table and AV1 rounding;
HEVC, VVC, H.264 and VP9 do not call this warp entry, so copying this kernel
into those codecs would not implement their arithmetic. The existing shared
DSP entry is retained for every AV1 caller.

AV2 was checked explicitly: `nc-av2/src/sequence.rs` disables causal warp,
warp delta and warp extension, while `interp_filter.rs` documents warped
motion outside the supported subset. There is currently no enabled AV2
consumer to wire up. A future AV2 warp implementation should first compare
its filter/rounding contract before reusing this kernel; no duplicate or
speculative AV2 pipeline was added.

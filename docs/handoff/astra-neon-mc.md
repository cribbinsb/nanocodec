# Fractional NEON eight-tap motion compensation

Selected source 55718b130, 2026-11-18, `feature/astra-neon-mc-shared-20261117` in
`~/nanocodec-data/worktrees/astra-kernels-20261117`. CDEF and transforms are
closed; shared copies already landed as 175e7c9c0, verified by 1f85eff44.
This phase starts from that copy landing, not from the older CDEF baseline.

The reference is dav1d 1.5.4 `src/arm/64/mc_dotprod.S` and `mc.S`, BSD-2;
see `THIRD_PARTY.md` and the retained notices in `docs/licenses/dav1d/MC.txt`.
Reference timings are the existing same-core wall-clock table in
[av1-veryfast.md](av1-veryfast.md#validation-against-dav1d-jetson), not
dav1d checkasm's inflated ns column. The target is about 1.2 times that
reference per call; tiny-block public dispatch/setup remains part of ours.

The shared `mc/av1_neon.rs` family handles AV1 regular/smooth/sharp and mixed
filters, HEVC luma and VVC normal/affine eight-tap luma. AV1 halves its even
taps and rounds the horizontal intermediate; HEVC/VVC use their full
signed-byte taps, unrounded horizontal rows and their final shifts. HEVC
luma compound preparation also uses these passes. Four-tap chroma and
HEVC's combined bi-prediction retain their existing generic NEON paths.
VP9's clipped byte intermediate and H.264's six-tap/quarter-pel arithmetic
remain separate families. Scalar and all other ISA tiers are retained;
NEON without dotprod retains its existing fallback. Encoder prediction and
decoder prediction both reach the shared DSP dispatch.

The horizontal-only path shares five byte shuffles between eight by-element
SDOTs per sixteen outputs. Its rounding is folded into the initial bias.
The vertical-only path transposes two groups of four rows into packed bytes,
uses SDOT, then updates the window with two-register table lookups. The
combined pass keeps horizontal i16 rows and accumulates vertical sums into
i32: paired output rows for six-tap vertical filters and paired column
vectors for full eight-tap filters. Full footprints are checked once;
output loops store directly to their validated rows.

The final allocation row uses exact-size 11/15/23-byte source windows.
Earlier rows can use direct Q loads: any unused lanes crossing the row edge
remain within the validated allocation. The six-tap window retains a whole
unused source row after its final filtered row. Unlike dav1d, the vertical
pass never fetches a row beyond the final needed tap window. Unit cases
cover all phases, every width, odd heights and minimally sized unaligned
source/destination slices, with destination guards.

Artifacts: `~/nanocodec-data/work/astra-neon-mc-shared-20261117/`.
Initial gate experiments are in `focused-first/`; final release numbers
below supersede them. All per-size gains and losses are retained in
`kernel-comparison.json`.


## Selected release measurements

Jetson core 3, fixed 1.728 GHz, exclusive `jetson-timed.sh`, three alternating
paired rounds of the same wall-clock fixture as the reference (fractions
5/16 and 9/16, source stride 160, 20 ms calibrated, minimum of five samples
per round; median across rounds). Baseline: verified shared-copy runtime
22f9a3b44, production-identical to 175e7c9c0 / 1f85eff44. Candidate:
55718b130. Both release harnesses use the public DSP API; scalar fixtures
are checked before timing. AVX2/ICL/SIMD128 production kernels are unchanged.

32x32 ns/call:

| Filter | Axis | Output | Before | Selected | Change | dav1d wall | Ours / dav1d |
|---|---|---|---:|---:|---:|---:|---:|
| regular | H | put | 675.8 | 487.6 | -27.8% | 478 | 1.02 |
| regular | H | prep | 616.1 | 461.6 | -25.1% | 445 | 1.04 |
| regular | V | put | 628.5 | 589.3 | -6.2% | 518 | 1.14 |
| regular | V | prep | 637.5 | 589.0 | -7.6% | 517 | 1.14 |
| regular | HV | put | 1769.4 | 1703.6 | -3.7% | 1344 | 1.27 |
| regular | HV | prep | 1701.7 | 1623.7 | -4.6% | 1358 | 1.20 |
| sharp | H | put | 670.0 | 485.1 | -27.6% | 477 | 1.02 |
| sharp | H | prep | 609.2 | 460.6 | -24.4% | 445 | 1.04 |
| sharp | V | put | 849.7 | 589.3 | -30.6% | 573 | 1.03 |
| sharp | V | prep | 851.7 | 588.9 | -30.9% | 547 | 1.08 |
| sharp | HV | put | 2056.1 | 1878.2 | -8.7% | 1617 | 1.16 |
| sharp | HV | prep | 1985.8 | 1798.8 | -9.4% | 1640 | 1.10 |

Most wide H/V cases and sharp HV meet the approximate 1.2x target. Regular
HV put retains a 1.27x gap in the final release, despite a faster gate
measurement; the actual release result is kept. Tiny blocks also retain
public API/setup costs: regular 8x8 H 56.5→45.4 ns, V 52.1→53.0 ns, HV
145.8→133.7 ns. The 8x8 V loss is retained. No further marginal tuning was
attempted after the main H/sharp-V gaps closed.

Release Valgrind 3.24 counts, NEON tier on the Jetson, 1,000/2,000-call subtraction to
remove startup, identical output checksums (profile fractions 1/16, or
1/4 for HEVC). The traces confirm the shared dotprod kernels were exercised:

| Case | Instructions before | Selected | Change |
|---|---:|---:|---:|
| 32-regular-h-put | 3654 | 1875 | -48.7% |
| 32-regular-hv-put | 7522 | 4824 | -35.9% |
| 32-sharp-v-put | 4565 | 2912 | -36.2% |
| 32-sharp-hv-put | 8444 | 6605 | -21.8% |
| 32-regular-hv-prep | 7532 | 4697 | -37.6% |
| 8-regular-h-put | 357 | 255 | -28.6% |
| 32-hevc-hv-put | 9211 | 6438 | -30.1% |
| 32-vvc-hv-put | 9211 | 6438 | -30.1% |

The actual gate and fat-LTO release disassemblies were inspected, including
row loops, register frames and tail loads; they contain no out-of-line SIMD
intrinsics. The faithful eight-output sharp HV driver was measured before
selecting the faster paired-column variant. Earlier experiments and the
superseded gate/whole expectations remain in the artifact directory.

## Whole encode and decode

Five quiet alternating pairs on each of lowlight_city_night and
crowd_mot17_09, 150 frames at 1280x720, shipped AV1 Veryfast/Faster presets,
fixed chart QP 165/198, one discarded warmup pair, no parameter overrides.
Per-clip medians are combined geometrically. All 48 encode observations
have identical stream SHA256 hashes between baseline and candidate.

| Shipped preset | User cycles | Retired instructions |
|---|---:|---:|
| Veryfast | +0.5071% | -1.9080% |
| Faster | -0.3778% | -1.5488% |

Veryfast's per-clip cycle results are lowlight +1.6846%, crowd -0.6569%;
Faster lowlight -0.4509%, crowd -0.3046%. These mixed cycle results are
retained: **no 2–4% whole-encode speedup is claimed**. The exact kernel
instruction savings support landing; whole timing is not used to reject
this change on noise. Both cost rows are in `eval/results/levers.jsonl`
and the external lever ledger, with raw per-clip observations preserved.

Whole decode: one public 90-frame FourPeople AV1 Veryfast stream, five quiet
pairs, `--discard 1`, separate frame-hash comparison. All 90 frames match;
cycles -0.2398%, instructions -2.5915%. Artifacts: `whole-final/`,
`decode-final/`, `focused-release/`, `callgrind-final/`; binary SHA256 and
exact recipes are recorded beside the measurements.

## Correctness and landing

- Native Jetson NEON checkasm: 2,937,199 exact cases; 320 DSP unit tests pass
  (eight existing benchmark ignores), including every fractional phase and
  odd heights on minimal unaligned windows for pixel and compound outputs.
- PC AVX2, AWS native ICL, SDE ICX and SPR, and SIMD128 under Node/WASI:
  2,782,204 exact cases each. The later source edits affect AArch64 only.
- Host, AArch64 and SIMD128 clippy pass. Outlined-SIMD guards report zero
  for host/WASM, native NEON gate, and the final release CLI, benchmark and
  instruction-count executables. The external cross-test link leaves two
  optional weak pidfd probes unresolved so Rust's fallback runs on the
  Jetson's older libc; no production source or behaviour is changed.
- Canonical Jetson `preset_identity`: **297/297 shipped streams identical**
  against the verified shared-copy baseline (45 frames, public CTC trio).
- Kernel landed as **e8ed13cff** on `variance-integration`; licence-path
  documentation correction **ed1fa6a14**. Formal conformance and workspace
  verification passed (receipt below). CDEF, transforms and the preceding
  shared-copy landing stay closed.


## Final verification receipt — 2026-11-18

The landed integration ARM build passes **2,942,877** NEON checkasm cases
and its outlined-SIMD guard is zero; AArch64 all-target clippy also passes.
All five production MC source files are byte-identical to measured source
55718b130. The extra integration cases come from the intervening decoder
landings, which were preserved during rebasing.

`land.sh --verify` conformance on e8ed13cff passed **539/539** streams in
all required standard decoders and ours: H.264 33, HEVC 27, VVC 21, AV1 225,
VP9 215, AV2 18. No reconstructed/decoded YUV files were retained.
Workspace verification on ed1fa6a14 passed all scoped Rust checks and unit/
integration tests, host checkasm and outlined-SIMD guards, crate layering,
encode-path checks, **502 eval tests** (one existing skip, 22 subtests),
**48 JavaScript tests**, both SIMD128/relaxed browser builds, and **106 WASM
reference streams**. Page tests were correctly skipped because no page changed.

Formal logs: `~/nanocodec-data/run/land-logs/verify-streams-e8ed13cff.log`
and `verify-ed1fa6a14.log` (with its `.parts/` directory). Native final-head
artifacts are in `integration-neon/`, `check-neon-integration.log` and
`outlined-neon-integration.log` under the task artifact directory. All Cargo
work for this task ran on AWS through the external `cargo-remote` bridge;
landing, native timing and the verification driver stayed local. Temporary
owned verifier checkouts are removed after this documentation receipt.

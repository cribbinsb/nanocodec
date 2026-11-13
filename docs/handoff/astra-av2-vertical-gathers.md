# AV2 vertical gather trial — rejected (2026-11-13)

Keep the current kernel. A libaom-style packed-128 transpose fused with
widening reduced instructions but missed the predefined Jetson cycle targets.
The trial remains on `feature/astra-av2-gathers` at `f8b18426`; no runtime
change from it lands. The split-load alternative was not implemented or tested.

## Baseline and reference audit

Runtime baseline `ca6ee2e5`; frozen probe-only baseline `b14c1ea2` on
`feature/astra-av2-gathers-baseline`. `Columns::octet` in
`crates/nc-dsp/src/deblock/av2_decide.rs` gathers eight rows, transposes byte
positions, then widens them to the eight segment-decision lanes. Inner first
and last lines are gathered first; outer samples and middle-line step samples
are gathered only when needed. Public `Dsp::av2_deblock_line`, descriptors,
scalar arithmetic and ramps are unchanged by the trial.

References inspected:

- AVM v1.0.0 `avm_dsp/loopfilter.c`: normative four-line filter and width
  decision, BSD-3-Clause-Clear. Its generic deblock RTCD lists C/SSE4, not NEON.
- dav2d `237229e`, `src/arm/deblock.h`: ARM overrides threshold setup, not
  the deblocking kernel. No matching exact NEON reference was found in these
  inspected pinned sources.
- libaom v3.15.3 `aom_dsp/arm/transpose_neon.h`,
  `transpose_elems_u8_8x8` (BSD-2-Clause): pairs rows in 128-bit registers,
  transposes bytes/halfwords, then separates column pairs. The trial widens
  each final half directly through an AV2-only `QuadBytes::transpose_widen`
  override; other ISAs keep the existing transpose followed by widening.

The standalone AVM comparator mechanically extracts unchanged functions,
constants, macros and clamp/clip helpers. It matches the installed AVM archive
on all 100 input cases. Original `loopfilter.c` SHA256:
`5c1a2e7cd136cb5248b008b126f3b4e61a8cbda4a5572b3d2e8b304e4d890176`.

## Per-call measurement

One 32-line/eight-segment chunk, lengths 4/8/10/14/18, both orientations,
strides 32/37 and five deterministic patterns: rough, smooth step, mixed
segments, slope, and noisy/asymmetric widths. Jetson core 3; profiling builds
with fat LTO and one codegen unit; exclusive timing lock. Four interleaved
rounds reverse binary order every other round. Cycles/instructions per call
are minimum-counter slopes between 10,000 and 20,000 calls, subtracting fixed
process overhead. All 100 full-buffer outputs match current NEON, candidate,
Rust scalar and AVM C.

ABI caveat: these slopes include input reset and our public DSP validation.
AVM uses 16-bit storage and eight unchecked four-line calls, so its reset
copies twice the bytes. Its numbers provide external context, not isolated
arithmetic or matched-ABI costs.

The initial baseline established these representative packed-stride costs:

| Call | Current NEON cycles | Rust scalar | AVM C |
|---|---:|---:|---:|
| Vertical short rough | 355.77 | 557.15 | 527.58 |
| Vertical short smooth | 434.98 | 745.27 | 699.86 |
| Vertical full18 smooth | 574.72 | 2542.48 | 2219.24 |
| Vertical full18 mixed | 494.00 | 1456.63 | 1310.74 |
| Horizontal short rough | 186.94 | 363.83 | 464.50 |
| Horizontal full18 smooth | 639.33 | 2594.94 | 2729.24 |

Targets set before candidate timing: at least 10% cycle reduction on short
vertical calls and at least 5% on full-length smooth/mixed vertical calls,
without a material horizontal regression. The matched candidate run gave:

| Vertical call | Current cycles | Candidate cycles | Cycle change | Instruction change |
|---|---:|---:|---:|---:|
| Short rough | 355.62 | 354.81 | −0.23% | −2.55% |
| Short smooth | 436.30 | 434.71 | −0.36% | −2.13% |
| Short mixed | 353.48 | 355.14 | +0.47% | −2.54% |
| Full18 smooth | 574.93 | 566.60 | −1.45% | −3.26% |
| Full18 mixed | 492.11 | 485.73 | −1.30% | −3.75% |

Across all 50 vertical cases, median cycle change is −1.32%, range −2.90%
to +0.47%. Horizontal median is −0.05%, with short-case variation spanning
−3.45% to +3.53%. The vertical result is clearly below the screening targets;
additional timing or whole-encoder builds would not resolve that decision.

## Validation and scope

Strict x86 and cross-ARM clippy pass; 194 DSP unit tests pass (five ignored);
AVX2 checkasm passes 994,140 cases. All 100 Jetson candidate probe cases match
scalar and the independent AVM oracle. Full randomized NEON checkasm,
whole-encoder AV2 Default/Fast stream/reconstruction identity, whole-encoder
Jetson cycles on the three chart clips, and x86 performance guards were not
run: the per-call candidate was rejected before that stage. No whole-encoder
speedup or adoption claim is made.

Evidence on host and Jetson: `~/nanocodec-data/work/astra-av2-gathers/`:
`baseline-counts.json`, `counts.json`, host `baseline-per-call.csv` and
`candidate-per-call.csv`, `host-validation.log`, and the build/measure logs.
Baseline binary SHA256:
`84aa7704b6f3d0ffc179d2bb9f4291020ff9837ed9d05594eb5d7d2304777adc`;
candidate:
`bd5d5a9c8cd1f49afca1fb1e2396b3b06532378898d8ee753f486014bd5099f4`.

# Shared AVX512ICL / GFNI deblocking (2026-11-16)

The shared AVX512ICL/GFNI implementation and pre-landing validation are complete.
Baseline source: `4b37a9236`. Measured runtime candidate: `b5da56628`.
Artifact directory: `/home/mark/nanocodec-data/work/astra-avx512-deblock/`.

## Implementation and feature contract

AV1 and VP9 share grouped byte/word adapters and tile IO: four independent
8-line groups in the low eight bytes of each 128-bit quarter, widening to
32 i16 lanes. AV1 uses 32/16/8/4-line groups, including the line/grid/sparse-run
entry points. VP9 uses 32-line groups and its established narrow tails.
All ISA tiers and scalar references remain.

AV2 has a different algorithm: curvature decisions and asymmetric Q15 ramps,
rather than AV1/VP9's flat box filters. Its eight decision lanes remain
narrow; the vertical ramp updates batch four rows of eight taps through the
same grouped adapter. Horizontal chunks retain their eight-segment axis.

GFNI unsigned and sign-extending byte shifts are shared across 8/16/32-line
adapters. Other arithmetic delegates to existing AVX2 operations or the same
portable filter graph. There is no second codec implementation.

The owner explicitly requires one Ice Lake contract for the **entire** AVX-512
tier, including GFNI. `Isa::Avx512` / `NC_DSP_ISA=avx512` keep their names;
older AVX-512 CPUs select AVX2 globally. There are no per-kernel GFNI probes.
The exact mask follows dav1d 1.5.4 `src/x86/cpu.h:36`, `cpu.c:78-82`:
AVX2 + BMI1/BMI2; AVX-512 F/CD/BW/DQ/VL/VNNI/IFMA/VBMI/VBMI2/VPOPCNTDQ/
BITALG; GFNI/VAES/VPCLMULQDQ; OS ZMM/opmask state checked by Rust's detector.

## References

Read dav1d 1.5.4 `src/x86/loopfilter_avx512.asm` (8-bit) and
`loopfilter16_avx512.asm` (high bit depth), libaom 3.15.3
`aom_dsp/x86/loopfilter_avx2.c`, and libvpx 1.16.0
`vpx_dsp/x86/loopfilter_avx2.c`. The brief's `loopfilter16` is the high-depth
reference; the byte path supplies the useful GFNI shifts. Attribution is in
module docs, `THIRD_PARTY.md`, and the existing dav1d BSD-2 notice.

dav1d's exclusive narrow/flat predicates and paired byte multiply-add
smoothing are useful future candidates. This change retains the existing
rolling word sums and exact scalar equations. VP9's 15-tap p7..q7 smoothing
remains distinct from AV1's 13-tap p6..q6 filter.

## Measurement and sizing, recorded before edits

AV1/AV2 Default, crowd/bodycam, 60 frames, 720p. Fixed chart QPs: AV1/VP9
214 / 206, AV2 176 / 177; FPS 30/1 / 29970/1000; intra-period 300,
temporal-layers 1. The manifests record binary/input hashes and exact commands.

The production fat-LTO profiling link exceeded the original 6 GiB cap.
Comparisons therefore use **matched optimized gate builds (no LTO), Rust
1.99.1**. Remote stable was 1.100 and raised unrelated legacy lint errors;
1.99.1 was installed for the matched builds. Later builds used nc-remote once
its procedure landed; private clips stayed local.

SDE/Callgrind nesting crashes even on `/bin/true`. Native AVX2 Callgrind Ir
and separate SDE SPR application instruction counts are compared within each
tool. They are not interchangeable, nor evidence of Zen 5 throughput.

Baseline target self shares: AV1 `av1_edge` 3.489 / 3.398% native,
3.823 / 3.790% SDE; AV2 `av2_chunk` 1.981 / 1.831% native,
2.098 / 1.951% SDE. Conditional sizing estimate: halving those targets would
save about 1.7–1.9% whole AV1 instructions and 0.9–1.0% AV2. This was an
estimate, not an observed gain; short runs, IO and unchanged AV2 decisions
limit batching gains.

## Instruction results

All values below cover the whole 60-frame program, including the keyframe.
Negative changes mean fewer instructions. `plain512.json` freezes the
non-GFNI four-group comparison, with narrow AV2 decisions and grouped ramps.

| Case | SDE before | SDE GFNI after | Whole change | GFNI vs plain four-group | Native AVX2 change |
|---|---:|---:|---:|---:|---:|
| av1-bodycam_bc1 | 6,492,713,815 | 6,412,547,458 | -1.235% | -0.104% | +0.048% |
| av1-crowd_mot17_09 | 6,743,093,301 | 6,685,113,739 | -0.860% | -0.194% | +0.072% |
| av2-bodycam_bc1 | 7,974,072,961 | 7,971,627,880 | -0.031% | +0.046% | +0.158% |
| av2-crowd_mot17_09 | 8,728,754,595 | 8,727,353,482 | -0.016% | +0.069% | +0.166% |
| vp9-bodycam_bc1 | 7,639,448,616 | 7,561,001,865 | -1.027% | -0.021% | -0.836% |
| vp9-crowd_mot17_09 | 7,620,306,082 | 7,579,457,199 | -0.536% | -0.008% | -0.518% |

GFNI is a clear instruction benefit for AV1 and a smaller benefit for VP9;
AV2's ramp arithmetic gets no GFNI benefit. Native AVX2's small AV1/AV2 cost
(max +0.166%) is retained for the shared mechanism; VP9's common-driver
refactoring reduces native instructions. No hardware cycle/fps gain is claimed.

## Validation

- Strict clippy (`--all-targets -D warnings`) and formatting pass on Rust 1.99.1.
- Native AVX2 checkasm: **1,053,113 cases**, zero mismatches.
- SDE Ice Lake AVX-512/GFNI checkasm: **1,053,113 cases**, zero mismatches.
- CPU dispatch tests: four pass natively, four under SDE SKX (pre-ICL AVX2
  fallback), four under SDE ICL (new tier accepted).
- DSP unit tests with debug/overflow checks: **306 passed, five ignored**.
- AArch64 and wasm SIMD128 compilation pass. An optional scalar-wasm probe
  hit unchanged baseline cfg/import errors (`lpf_bytes`, `narrow_inverse`);
  it is separate from the shipped SIMD128 target and was not altered here.
- All six chart streams match the baseline, for both forced native AVX2
  and SDE AVX-512/GFNI.
- Full `preset_identity.py` matrix: **360/360 comparisons identical**:
  AV1 72/72, AV2 27/27 and VP9 81/81, for each of candidate GFNI and candidate
  native AVX2 versus baseline native AVX2. Three clips, every Default/shipped
  preset (including Slow and L2/L3), both CBR modes and fixed QP, 21 frames
  (includes the recurring key at frame 20). First two GFNI batches used two
  workers; remaining batches resumed from completed checkpoints with four
  low-priority workers. No completed comparison was discarded.


Expanded deterministic cases cover 32-line boundaries and 4..28-line tails,
independent decisions in each quarter, AV2 7/8/9/12/15/16/17-segment chunks,
asymmetric lengths, zero/alternating masks, signed row steps, unaligned data,
padding and exact last rows, plus VP9 rejected filters with outer taps absent.

Manifests: `baseline.json`, `plain512.json`, `candidate.json`. Results:
`baseline-callgrind-summary.json`, `candidate-avx2-summary.json`,
`candidate-sde-summary.json`, `identity-results.json`, and the complete logs.
`candidate-source.patch` preserves the measured source against the baseline
if the final branch is squashed/rebased. Prototype results are not the final
accepted comparison. `tools/dev/land.sh --verify` supplies the separate post-landing standard-decoder
conformance gate; its results and the landed commit are reported in the inbox.

## Native AWS validation follow-up (2026-11-16)

The live build box reported **Intel Xeon Platinum 8375C (Ice Lake), 64 vCPUs**,
rather than the earlier coordinator description of a 32-vCPU Zen 4 box. Its
CPUID exposes the full tier, including GFNI. On source `66aa73a67`, Rust 1.99.1
gate-profile `nc-checkasm --isa avx512` (default 200 iterations) passed
**2,715,189 cases, zero mismatches**, running directly on hardware. This count
uses the current full suite; it is separate from the earlier SDE result.

The installed **Valgrind 3.26.0 cannot execute the AVX-512 tier**. Under
Callgrind, checkasm reports the forced tier unavailable. An unconditional
AVX-512/GFNI assembly probe passes natively but receives SIGILL under
Callgrind at its first `vpxord zmm0,zmm0,zmm0` (unhandled EVEX bytes
`62 f1 7d 48 ef c0`). `/bin/true` passes as a Callgrind control. Thus the
box supplies native correctness proof, but no AVX-512 Callgrind instruction
comparison or throughput claim. The matched SDE instruction results above
remain the AVX-512 measurement.

Full CPU identity, checker hash, probe commands/statuses and logs are under
`work/astra-avx512-deblock/native-remote/remote-out/astra-native/`; probe
sources are `native_probe.c` and `native_probe.py` in the artifact directory.
No private clips were transferred. Builds/probes ran remotely; landing stays
local.

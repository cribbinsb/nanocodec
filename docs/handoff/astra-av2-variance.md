# AV2 ordinary variance and kernel decisions (2026-11-13)

Adopt production variance `65de0e42`: paired eight-byte NEON dot-product
rows and removal of duplicated kernel extent checks after a complete caller
audit. Whole AV2 Fast cycles improve **0.58–0.72%** on all three chart clips;
Default improves **0.16–1.50%**. Stream, reconstruction and own-decoder hashes
match. Other ISA paths, sub-pixel variance, energy and block sums retain their
implementations. Other codecs share ordinary variance and inherit the change.

## Whole encoder

Jetson Cortex-A78AE with dotprod, core 3, exclusive timing lock, 150 frames,
1280×720, CBR 600 kb/s, 1000 ms buffer, intra period 300. Three rotated/reversed
rounds; minimum user-space hardware cycles/instructions. Lowlight/crowd use
30 fps and bodycam 30000/1001, matching the Jetson chart setup.

| Preset / clip | Baseline Gcycles | Candidate Gcycles | Cycles | Instructions |
|---|---:|---:|---:|---:|
| fast / lowlight_city_night | 5.3595 | 5.3273 | -0.602% | -1.061% |
| fast / crowd_mot17_09 | 5.4862 | 5.4543 | -0.582% | -1.229% |
| fast / bodycam_bc1 | 6.4369 | 6.3906 | -0.719% | -1.219% |
| default / lowlight_city_night | 7.6633 | 7.6507 | -0.164% | -0.712% |
| default / crowd_mot17_09 | 7.6453 | 7.5619 | -1.092% | -0.979% |
| default / bodycam_bc1 | 9.5416 | 9.3987 | -1.498% | -0.930% |

Benchmark-only `265e2de6` contains frozen baseline kernels from `ca6ee2e5`
and all candidates in one profiling CLI: generic CPU, opt-level 3, fat LTO,
one codegen unit. Selection happens once at Dsp construction, with no hot-loop
trial branch. Every arm uses SHA256
`9a5026db0a7f2dcc51bb81cdd7534bbbb575aaf0db0c6d7bc2dfe57028c1b471`.
Candidate/frozen function bodies were checked against their source commits.
The experimental selector and baseline copies are excluded from production.

**Common prerequisite:** every arm includes the hardened public prediction
coordinate guard `01fadad0`. Its cost is excluded from kernel gains. These
are same-binary dispatch comparisons against the common hardened baseline.
Raw counters, execution order, commands, source/binary stamps and hashes are
under `work/astra-av2-kernels/trial-*-results.json` and `trial-binary.json`.

## Kernel and validation

Row packing follows libaom 3.15.3 `aom_dsp/arm/variance_neon_dotprod.c`
(BSD-2/AOM patent terms); module and THIRD_PARTY attribution are present.
Loads read exactly eight bytes; zero/odd heights and plain NEON fallback are
preserved. Dsp validates both PlaneViews before dispatch. The caller audit
covers ordinary variance, batched 8×8 variance, prediction variance and direct
test/benchmark calls. Subtraction-based public coordinate checks cannot
wrap; private ordinary-dotprod extent checks become debug assertions.

Final `65de0e42` passes **994,140 NEON checkasm cases** (seed 1592594996,
one iteration), logged in `work/astra-av2-variance/final65-checkasm.log`.
Tight/unaligned/extreme tests cover zero/odd heights; final standalone probes
also match scalar across those heights and all widths. The public coordinate
boundary regression and ARM/native all-target strict clippy pass.
Production-only union `20434b9d` passes **994,140 AVX2 checkasm cases** and
strict native clippy. This is a correctness guard, with no native whole-speed
claim.

All five experimental arms match baseline stream/reconstruction/own-decode
hashes for all three AV2 clips, Default and Fast, 150 frames. Variance alone
also matches H.264, HEVC, AV1, VP9 and VVC, Default and Fast, 13 crowd frames.
No decoded/reconstruction YUV files were retained. Landing conformance is
handled by the coordinator's verifier before publication.

Initial public-call baselines versus best libaom/SVT NEON at stride 1280 were
32.44/18.60 cycles for 8×8,53.92/37.99 for 8×16,54.14/53.80 for 16×16,
154.12/144.59 for 32×32 and 540.16/543.57 for 64×64. Targets were 26,43,146 cycles
for 8×8,8×16,32×32. Pairing alone improves public 8×16 54.23→42.28 and 8×32
91.33→68.26, while 8×8 is flat. The later check-removal standalone probe
uses a different boundary: paired 8×8 24.90→20.63,8×16 36.73→33.05,
16×16 50.50→45.85,32×32 149.79→143.91 cycles ; 22–23 instructions removed.
Do not add these percentages or claim all public-call/reference targets met.
Wide controls are mostly flat (64×64 standalone+0.39%). Full measurements,
reference caveats and discarded variance variants are in
`work/astra-av2-variance/BASELINE.md`, `REPORT.md` and raw JSON artifacts.

## Additional candidates: do not adopt

Whole Fast cycle changes in the same experiment:

| Clip | Forward32 b4fd7417 | Deblock 94fe2fa1 | All three |
|---|---:|---:|---:|
| lowlight_city_night | -0.033% | -0.204% | -0.738% |
| crowd_mot17_09 | -0.012% | +0.890% | -1.107% |
| bodycam_bc1 | -0.470% | -0.069% | -0.679% |

Forward32 follows AVM's independent-product schedule. Plain Rust sums were
reassociated by LLVM; register-only assembly enforces four chains. Exact 16
scalar/AVM full-output cases pass, and production-flag micro cycles improve
3.28–4.01%, below the 15% target, with 5.07% more instructions. Whole
instructions rise 0.105–0.228%; two clips are flat. Preserve it unlanded.

The AVM-inspired zero-adjustment vertical segment gate passes 120 exact cases.
Its three-instruction gate improves zero-step fixtures 28–41% and half-zero
fixtures 14–20%, but costs nonzero fixtures about 1–2.7%. Whole instructions
save less than 0.02%; crowd cycles regress. Preserve it unlanded. The combined
arm does not establish a consistent incremental benefit worth these additions
beyond variance. Their Default/Fast identities passed; negative adoption
decisions use the three-clip Fast timing, without extra Default timing.

Earlier rejected byte-plane and transpose trials remain documented in
[forward32](astra-av2-forward32.md) and
[vertical gathers](astra-av2-vertical-gathers.md). Detailed later micro
results remain in `work/astra-av2-forward32/enforced-generic-counts.json`
and `work/astra-av2-gathers/zero-probe/segment-counts.json`. CDEF was not
reopened for this AV2 queue.

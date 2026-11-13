# AV1 warp nonadjacent-row/two-output schedule: rejected

2026-11-13. Tiny probe only; unchanged production source baseline b892f28c. No Cargo, full CLI build, or runtime edits.

Dav1d 1.5.4 src/x86/mc_avx2.asm .main/.main2 retains pairs 02/24/46 and 13/35, computes 57 then output 0, computes 68 then output 1, and rotates pairs. This probe implements that specific schedule. Unlike the previous adjacent-pair trial, horizontal results remain in the high word of each 32-bit lane; shift/blend builds nonadjacent pairs without horizontal packing or adjacent-row interleaving. Vertical tap transpose is reordered to 02/46/13/57. Exact normative arithmetic, clamping, and output narrowing remain unchanged.

2,048 direct dav1d comparisons pass. Generic x86-64 rustc opt3, one codegen unit, panic abort; two tiny builds took under two seconds. Five phase fixtures, single and compound modes, five alternating-order rounds of 100,000 calls on reserved core 14. Timing lock held two seconds. Hardware cycles unavailable: these are nanoseconds.

| Fixture | Compound baseline → trial ns | Delta | Single baseline → trial ns | Delta |
|---|---:|---:|---:|---:|
| 0 | 126.866 → 127.048 | +0.14% | 131.185 → 132.857 | +1.27% |
| 1 | 126.478 → 126.991 | +0.41% | 128.927 → 132.472 | +2.75% |
| 2 | 126.064 → 128.126 | +1.64% | 130.473 → 131.211 | +0.57% |
| 3 | 126.436 → 129.331 | +2.29% | 130.744 → 132.732 | +1.52% |
| 4 | 125.803 → 125.652 | −0.12% | 130.725 → 132.880 | +1.65% |

No convincing multi-phase gain. Dav1d compound remains 55–58 ns for these fixtures; the schedule alone does not close the gap. Both ours wrappers include final output normalization; source gathering/model setup is excluded. No whole-decoder claim.

Emitted nonadj.s confirms retained row pairs really remain in YMM registers across the two-output loop. It does not spill a row-pair array. However, the compiler keeps phase vectors, rounding/shift constants, and scalar loop state in stack slots; the loop has ten vector stack-memory operands per two outputs, in addition to scalar stack accesses. Vertical i16 tap reordering adds shuffle work beyond dav1d's packed-byte transpose. The retained register schedule therefore does not imply lower total instruction cost or elapsed time. No instruction-count claim is made for this final variant.

Artifacts: make-nonadj.py, warp_nonadj.rs, nonadj.rs, nonadj.s, baseline-multiphase.rs, measure-nonadj.py, nonadj-results.json, nonadj-measure.log. Existing baseline and earlier rejected candidates were preserved. Stop this bounded trial; do not promote it or launch a whole build.

## Initial baseline and earlier rejected screens

The initial compound per-call comparison measured 125.104 ns for our existing kernel versus 54.961 ns for dav1d (2.276×), with 1,628 versus 1,046 instructions. This cleared the coordinator's 1.3× investigation threshold. The source-extracted baseline retains the exact existing kernel and tables. Both arms operate on prepared source windows and normalize output to i16; the single-reference arm additionally widens its byte output, so compound is the cleaner comparison.

Removing eight redundant vertical filter-table checks per row preserved all 2,048 exact cases and reduced compound instructions 7.75%, but time was mixed: compound −1.35%, single +2.03%. A minimal adjacent-pair fused schedule was also exact but mixed: compound −4.08%, single +1.13%, with more instructions. Neither was promoted. The nonadjacent schedule above was the final bounded trial.

All artifacts are under `work/astra-av1-warp-probe/`. No production warp changes landed. The existing gap remains; these negative results rule out the tested schedules, not every possible implementation.

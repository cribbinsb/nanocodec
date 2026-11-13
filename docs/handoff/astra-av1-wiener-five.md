# AV1 AVX2 Wiener five-tap stripe specialization

Runtime candidate `09458d56`, based on landed `dc71f720`. The follow-up adds deterministic checkasm coverage and lint-only semicolons; it does not change runtime arithmetic.

The stripe entry selects zero outer coefficients independently for horizontal and vertical axes. A zero horizontal outer tap removes its shuffle/multiply/add. A zero vertical outer tap removes the two outer row loads and their sum; duplicating the remaining pair supplies the same signed multiply-add because the other coefficient is zero. Seven-tap arithmetic, the seven-row ring, input extent checks, saturating horizontal clamp, and exact destination tails remain unchanged. The standalone row entries keep their original implementation; the specialization belongs to the full-stripe AVX2 path.

Reference: BSD-2-Clause dav1d 1.5.4 `src/x86/looprestoration_avx2.asm`, `wiener_filter5_8bpc` (entry at line 411 and five-row arithmetic near line 600). Attribution is updated in the source and THIRD_PARTY.md. No interface or other-ISA kernel changed. This AV1-specific filter has no shared codec kernel to modify.

## Stripe measurement

256×64 prepared-source stripes, identical 32 KiB destination reset per call, seven rotating-order rounds of 20,000 calls on reserved host core 14. Both ours binaries use the gate profile (opt3, 16 codegen units, no LTO). Hardware counters are unavailable: these are nanoseconds, not CPU cycles. Source gathering is excluded. The timing lock was held three seconds.

| Filter | Baseline ns | Candidate ns | Change | dav1d ns |
|---|---:|---:|---:|---:|
| Seven taps | 3,919 | 3,856 | −1.61% | 3,269 |
| Five taps | 3,833 | 3,450 | −9.99% | 2,845 |

The predefined ≥5% five-tap stripe target passes with no measured seven-tap regression. The kernel remains slower than dav1d. Whole-decoder controlled release validation is pending separately; no whole-decoder speedup is claimed here.

The frozen baseline is the earlier probe `38e92dcb` (`work/astra-av1-wiener/candidate-probe`). Its Wiener source is identical to landed `dc71f720`; intervening changes affect SGR and do not run in these Wiener-only measurements. The candidate is frozen as `work/astra-av1-wiener-five/candidate-probe`. Raw seven-round observations are in `timings.json`; `measure.py` reproduces the protocol. Temporary oracle modules are outside the production commit.

## Exactness and validation

The direct dav1d oracle passed 384 cases: seven/seven, five/five, five/seven and seven/five tap axes; all 16 edge masks; six geometries including 1-pixel, odd widths, vector tails, and stripe boundaries. Interior right/bottom fixtures use dav1d's required full unit width/height.

The existing scalar checkasm chose zero outer taps randomly and did not guarantee the independent-axis cases. The follow-up adds 128 deterministic cases covering all four choices, extreme legal inner taps, four sample patterns, 1×1 and 33×70 geometry (tail plus stripe boundary).

Strict native nc-dsp and nc-checkasm all-target clippy: PASS. Full native AVX2 checkasm: PASS, 994,272 cases (seed 1592594996, one iteration), including the 128 new deterministic axis cases. No cross-ISA repetition was needed because neither their interfaces nor runtime paths changed.

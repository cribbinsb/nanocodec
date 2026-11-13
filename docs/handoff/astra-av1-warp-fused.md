# AV1 fused AVX2 warp port

Runtime candidate `8d974cc2`, parent `f64f5726`. Per-call target met; whole-decoder instruction savings measured below. Whole wall-time improvement remains unproven.

The complete port uses dav1d 1.5.4 `src/x86/mc_avx2.asm` (`warp_affine_8x8_8bpc`, BSD-2-Clause): packed-byte vertical taps, scalar phase addressing, alternating nonadjacent row pairs, two-output rotation, and fixed-register scheduling. Attribution is included in the module and THIRD_PARTY.md. Earlier bounds-only and schedule-only trials failed; those results remain in `work/astra-av1-warp-probe/REPORT.md` and `NONADJ-REPORT.md`.

A complete intrinsic version improved compound calls 31–34% but remained about 1.55× dav1d. Actual emitted code hoisted phase intermediates/constants into stack slots and interleaved the seven-row prologue. The isolated assembly keeps the reference's register lifetime and shared horizontal body. It does not reinterpret the API as a byte-output filter.

## Final source-faithful micro

Generic x86-64 rustc opt3, panic abort, one codegen unit; five alternating-order rounds of 100,000 calls for each of five phase fixtures and single/compound modes on reserved core 14. These are nanoseconds; hardware counters are unavailable. The final timing lock held two seconds. Source gathering/model setup is excluded on both sides. Our wrapper performs the same final narrowing/clipping as the reference. Single-reference output is additionally normalized from bytes to i16, so compound is the cleaner comparison. The baseline AVX2 source is unchanged between b892f28c and f64f5726.

The target of at most 1.3× dav1d per call passes across every fixture/mode. Compound improves 45.3–47.7% and single 43.5–46.7% versus baseline. These are kernel-call measurements. The controlled whole-decoder comparison is recorded below.

| Phase | Mode | Baseline ns | Candidate ns | dav1d ns | Candidate/dav1d | Change |
|---|---|---:|---:|---:|---:|---:|
| 0 | single | 139.339 | 74.997 | 65.070 | 1.153× | -46.18% |
| 0 | compound | 135.317 | 71.992 | 58.490 | 1.231× | -46.80% |
| 1 | single | 136.237 | 75.661 | 65.280 | 1.159× | -44.46% |
| 1 | compound | 133.771 | 71.569 | 59.304 | 1.207× | -46.50% |
| 2 | single | 133.745 | 73.303 | 62.971 | 1.164× | -45.19% |
| 2 | compound | 134.460 | 70.377 | 58.544 | 1.202× | -47.66% |
| 3 | single | 140.589 | 79.425 | 67.039 | 1.185× | -43.51% |
| 3 | compound | 137.840 | 75.462 | 62.585 | 1.206× | -45.25% |
| 4 | single | 138.720 | 73.987 | 64.056 | 1.155× | -46.66% |
| 4 | compound | 138.682 | 73.059 | 58.019 | 1.259× | -47.32% |

## Exactness and memory contract

The source-faithful tiny scalar oracle passes 26,268 raw comparisons: all 193 filter rows, round1=1..11, three strides, four source patterns, table endpoints and out-of-range clamped phases, with untouched output guards. It compares all 64 signed i32 results before narrowing. Direct dav1d comparison passes another 2,048 cases.

An i64 corner guard validates the entire horizontal 15×8 and vertical 8×8 affine phase domain before unchecked addressing. Out-of-range phases use the unchanged clamped AVX2 fallback. The source extent uses checked multiplication/addition. The aligned table includes one extra eight-byte row: a final-row 16-byte insert stays inside the allocation, and its extra bytes are discarded. Config's repr(C) assembly offsets are asserted at compile time.

Horizontal magnitudes are below 7,077. Multiplication of signed vertical taps by 256 therefore keeps the accumulated i32 magnitude below 7,077×222×256, comfortably below 2^31. Final rounding uses signed i32 shifts for every valid round1; there is no pixel clipping or word saturation in WarpOut.

All modified GPRs/YMMs are declared; rsi/r14/r15 remain unchanged. The internal horizontal CALL/RET uses/restores stack space, so no nostack/nomem/preserves_flags options are used. The default stack contract prevents compiler red-zone storage across these return-address writes. Explicit VZEROUPPER is required: when the fallback was outlined, LLVM did not infer this transition from the asm-only fast path. Omitting it produced a large measured caller transition penalty; it is present in the final code.

Strict native nc-dsp and nc-checkasm all-target clippy: PASS. Existing permanent raw-output unit test direct_kernel_rounding_and_exact_window: PASS. Full native AVX2 checkasm: PASS, 994,272 cases. No other-ISA runtime or interface changed.

## Artifacts

Directory `work/astra-av1-warp-port`: `production.rs` mechanically extracts the committed module with only import adapters; `production-main.rs` holds the scalar/dav1d probe; `production-probe.s` is emitted assembly; `production-results.json` contains all timings; `measure-production.py` reproduces the sweep. `warp_full.rs`/`intrinsic-results.json` preserve the complete intrinsic stage. `warp_asm-eightbyte.rs` preserves the intermediate safe 8-byte-load stage. Baseline and final binary hashes are in `binary-sha256.txt`. Whole builds are owned separately; no full CLI was built by this agent.

## Independent assembly review

Root checked phase bounds, row-pair progression, signed rounding, table padding, memory spans and register/stack declarations. The code uses the default memory, flags and stack effects; internal calls restore the stack pointer before exit. This matches the [Rust inline-assembly contract](https://doc.rust-lang.org/reference/inline-assembly.html#rules-for-inline-assembly). No production-source changes were required by the review.

The [Jetson NEON comparison](astra-av1-warp-neon.md) is a separate landed result: all five phase fixtures are below 1.3× dav1d, so the NEON implementation is retained. Only the AVX2 implementation changes here. Current callers of these warp kernels are AV1 decoder paths; no encoder or other codec uses this entry.

## Matched whole-decoder validation

One release fat-LTO binary (one codegen unit), benchmark commit `2daf961916b6a70fb517e6eca1b0c19e3c9ebfc4`, SHA256 `7ed6abd616592628cee128baa58f56124f319e6eaa5a90440272d67596963b46`. A constructor-only function-pointer selector compares the candidate with a separate byte-identical copy of the original `f64f5726` AVX2 module. The old implementation is not replaced by the newly outlined cold fallback for this comparison. No selector or frozen benchmark module lands.

| Stream | Baseline whole Ir | Candidate whole Ir | Change | Warp self Ir change |
|---|---:|---:|---:|---:|
| crowd720 SVT p8, 150 frames | 3,262,192,443 | 3,261,028,776 | -0.0357% | -27.4094% |
| crowd720 aom good4, 40 frames | 1,392,326,480 | 1,372,008,606 | -1.4593% | -27.4094% |

Warp accounts for 0.130% and 5.324% of baseline instructions respectively. Candidate self counts sum both assembly helper contexts; the whole savings agree with that attribution. Baseline, candidate and dav1d decoded SHA256 hashes match on both streams: `f210eef342017c3019f39289ac9c38474c7760417c95b23072df19845ee1248a` and `ab008f1c6a0cba23709b017a862095016ccde1fa19c34f86b625ce7de7d583d8` respectively.

Six simultaneous paired timing rounds swapped reserved cores 14/15. Individual changes span -5.12% to +1.12% for SVT and -1.99% to +0.04% for aom. Whole wall-time improvement is inconclusive on this loaded host; these are not hardware-cycle measurements. Per-call speed and whole instruction savings support adoption. No further timing run is warranted. No encoder or other-codec hashes are needed because this entry is used only by the AV1 decoder.

Artifacts: `work/astra-av1-warp-whole/{source-manifest.json,results.json,validate.py,trial-release}` and per-stream Callgrind/identity logs. Coordinator owns post-landing verification.

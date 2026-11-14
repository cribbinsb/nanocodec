# AV1 range writer: common upper-bound arithmetic rejected

Candidate `809ec5f8` is **shelved and unlanded**. It passes frozen-writer equivalence but regresses immediate coding, particularly zero-biased symbols; deferred coding has mixed results. No whole-encoder build or timing is justified by this screen. The coordinator approved this documentation-only closure.

The baseline is `c09528b6`. The five-line replacement in `write_interval` computes the lower bound once, selects the upper bound, then shares the low/range arithmetic. **Normalization was not optimized:** the existing CLZ normalization, byte emission, deferred intervals, spans, carry resolution, `finish`, and `coded_bits` remain unchanged. The trial is preserved on `bench/astra-range-probe`.

## Jetson result

Ratios below are candidate/baseline cycles; above 1 means slower. Each range covers the corresponding 16 fixtures. The middle column is the median of those fixture ratios, not a call-frequency-weighted encoder estimate.

| Writer mode | Symbol distribution | Lowest ratio | Median ratio | Highest ratio |
|---|---|---:|---:|---:|
| Immediate | Balanced random | 0.951× | 1.050× | 1.110× |
| Immediate | Approximately 90% zero | 1.058× | 1.111× | 1.142× |
| Deferred | Balanced random | 0.804× | 0.954× | 1.071× |
| Deferred | Approximately 90% zero | 0.916× | 0.956× | 1.046× |

Only 27 of 64 fixtures improve. Every immediate zero-biased fixture regresses by 5.8–14.2%. The best result is deferred, mixed-literal, two-symbol uniform coding: 33.887 → 27.251 cycles per coded operation (−19.6%). The worst is immediate, four-symbol skewed coding with zero-biased symbols: 15.832 → 18.078 (+14.2%). These extremes do not establish a whole-encoder benefit. Fresh profiles put `write_interval` self time at 1.12–1.30% for Default and 1.49–1.98% for Fast.

## Exactness

The standalone probe mechanically includes the complete original and candidate `SymbolWriter`, plus the actual CDF and symbol-cost support code. The independent oracle is the frozen original writer, rather than two callers sharing the modified arithmetic.

All **144 full-stream scenarios** pass, with 8,192 iterations each. They cover alphabets 2/3/4/5/8/16, uniform/squared-uniform/extreme CDFs, balanced/zero-biased symbols, adaptation enabled/disabled, and immediate/deferred writers. Scenarios include adaptive and fixed symbols, both literal-bit values, reserved literals filled in reverse order, omitted literals, and late spans containing literals and adaptive symbols. Checkpoints compare `coded_bits`, low, range, count, precarry, priced count, and the floating-point pricing accumulator bits. Final output bytes and CDFs match. Assertions confirm that pending carries ≥256 were exercised.

This proves equivalence for the tested scenarios, not a new independent standard-decoder conformance result. No full project checks were commissioned after the performance rejection.

## Measurement scope and code generation

Timing includes complete writer setup, 512 fixed-symbol events, and final flush/carry resolution per stream. Mixed fixtures additionally emit one false literal every fourth symbol; this is a fixed-bit control, not a representative literal distribution. Deferred cases include recording and replay during `finish`. Timed fixtures exclude CDF adaptation and `coded_bits` queries. They therefore measure full fixed-probability writer operations, not an isolated `write_interval` function or the whole encoder.

The 64-fixture matrix spans alphabets 2/4/8/16, two CDF shapes, two symbol distributions, immediate/deferred operation, and fixed-only/mixed literals. Five rounds alternate baseline/candidate order. Hardware counters subtract 100-stream from 200-stream runs and divide by the additional coded operations, canceling process startup. The exclusive Jetson timing lock pins core 3; the sweep held it for five seconds and exited 0. Allocation/reset/flush costs are amortized but included. No decoded files were written.

ARM disassembly confirms the original symbol-zero branch skips an upper-bound multiply. The candidate emits `CSEL` and computes both bounds before selection. This is a concrete extra-arithmetic risk for zero-biased input. It does not justify attributing every timing difference to that instruction sequence; normalization code is inlined into both functions.

## Reproduction and provenance

Artifacts are under `/home/mark/nanocodec-data/work/astra-range-probe/`:

- `source.json`: frozen baseline/candidate writer and support-file hashes; candidate `809ec5f8`.
- `src/`, `build.sh`, `build.log`: complete extraction, diagnostic-only state access, and exactness output.
- `measure.py`, `raw.json`, `summary.json`, `measure.log`: all counter pairs and all 64 fixture results.
- `baseline-interval.asm`, `candidate-interval.asm`, `probe.asm`: emitted code.

Timed executable SHA256: `aac05111a400226f51551f37f28ea8bf99a0f1fa192a97bcf8ee38c8ff0d0f2b`. Source import prefixes were adjusted for the standalone crate; no writer semantics were stubbed. This report lands no runtime code and closes this candidate without another variant.

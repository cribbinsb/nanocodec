//! Decoder fuzz campaign evidence and crash handoff; decoder fixes are out of scope.

# Task C — public decoder fuzz targets

Status: all five campaigns completed. The fuzz targets build and lint clean;
AArch64 and SIMD128 workspace clippy also pass with warnings denied.
The shared landing script supplies the host workspace integration gate.

Five cargo-fuzz targets call the public `Decoder::decode` API for H.264, HEVC,
AV1, VP9 and AV2. Each input constructs a fresh decoder, accepts ordinary error
returns, and exposes panics and sanitizer failures to libFuzzer. No decoder
implementation, scalar oracle or expected test value was changed.

The independent `fuzz/Cargo.toml` workspace avoids changes to root manifests.
Build from the repository root with `cargo +nightly fuzz build --fuzz-dir fuzz`.
See `fuzz/README.md` for bounded run and replay commands.

## Campaign provenance

- Decoder base: `6e68d306915466a9c3f0cf196638e2d5d8129912`.
- Compiler: `rustc 1.102.0-nightly (f5cedb83a 2026-11-07)`.
- cargo-fuzz 0.13.2, libfuzzer-sys 0.4.13; address sanitizer enabled by cargo-fuzz.
- Evidence: `~/nanocodec-data/work/astra-simd/fuzz/`, including binary SHA-256
  manifest, per-segment logs, corpora, artifacts and `campaign.json` durations.
- One systemd user scope `astra-decoder-fuzz.scope`, MemoryMax=4G,
  MemorySwapMax=0, at most four active fuzz workers, nice 19.
- Five phases, each omitting one codec; each codec receives four segments with
  `-max_total_time=450` (at least 1800 cumulative fuzzing seconds). This keeps
  each individual run bounded while accommodating five codecs with four workers.
- Every worker uses `-fork=1 -ignore_crashes=1 -ignore_ooms=1
  -ignore_timeouts=1 -timeout=5 -rss_limit_mb=700 -malloc_limit_mb=512
  -max_len=262144 -print_final_stats=1`. Failures remain artifacts even though
  the supervisor continues exploring inputs.
- H.264/HEVC seeds are the first Annex-B key access units from the previously
  validated identity streams. AV1/VP9/AV2 seeds are IVF frame payloads, with
  container headers removed. Exact source paths are in the manifest.

This is a bounded search, not a proof of decoder safety. Fresh decoder instances
limit inter-frame state coverage; crash-free seeded runs do not imply all legal
codec syntax or long sequences have been exercised.

## Findings

All twenty segment supervisors exited successfully. Every final
`oom/timeout/crash` counter was `0/0/0`, and all five artifact directories are
empty. No crashes were found to minimize or report as repro inputs. No decoder
fixes were made. The scope peaked at 1,791,303,680 bytes (about 1.67 GiB), below
the shared 4 GiB cap.

| Decoder | Fuzzing seconds | Executions | Max covered edges | Artifacts |
|---|---:|---:|---:|---:|
| H264 | 1884 | 329,751 | 1,834 | 0 |
| HEVC | 1876 | 82,009 | 1,987 | 0 |
| AV1 | 1868 | 583,045 | 4,419 | 0 |
| VP9 | 1883 | 2,005,199 | 887 | 0 |
| AV2 | 1865 | 154,239 | 2,047 | 0 |

Durations and execution counts come from libFuzzer's last completed-worker
summary in each segment, summed per codec; they are not inferred from the
orchestrator's total runtime. The frozen binaries were tested on the decoder
base above. Codec development continued elsewhere during the run; these
results are not claimed to cover later decoder changes.

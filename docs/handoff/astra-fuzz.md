//! Decoder fuzz campaign evidence, current coverage audit and crash handoff.

# Decoder fuzzing

## Campaign 2026-11-13 (dec-fuzz agent; supersedes the preparation below)

Harness (`45ac4263`): every target takes a config byte selecting the browser
(`decode_shown` + shown rows), C API (`decode`) or CLI path (the CLI's own
`framing.rs` compiled in, plus `--all-layers`); packets are `NCPK`-separated
into one stateful decoder. Seeds: `fuzz/build_seeds.py` (8 frames max) from
retained landing streams (`work/landing-conformance/run-n20ixojj`), official
vectors, `web/streams-ref`, own encodes (colour, tiny, resize, LTR, grain,
SVC). Astra's VVC streaming change (`48ea021c`) was taken over unchanged.

Working state: `~/nanocodec-data/work/dec-fuzz/` — `run.sh CODEC SECS
WORKERS` (MAX_LEN env), frozen binaries in `bin/`, merged corpora in
`corpus/<codec>` (keep them between sessions), `triaged/` (one directory per
root cause), `timeouts-seed/` (benign: valid multi-frame streams slow under
ASan), `min/` (minimised inputs), `stats.py` (per-codec totals from logs).

Round 1 used 64 KiB inputs: throughput was 2-30 exec/s because seeds are
real pictures. Rounds 2-4 used `-max_len=16384`, which raised VVC coverage
from 12.9k to 16.5k edges at 4x the rate: prefer small inputs.

Findings: AV1 picture-size cap (reading, `e0336751`); AV1 deblocking areas
beyond the frame edge, overflow on official 18-wide vectors (`13c9d0e2`,
in av1-dec-parity's new deblock code); HEVC slice PPS id >= 64 indexed past
the slots, a release panic (`b5f5c850`); AV1 film grain points not
increasing, divide by zero / overflow in the scaling lookup (`ca6ee2e5`).
Numbers: `docs/results/fuzzing.md`.

Next: VP9 and HEVC got the fewest executions (slow decodes); give them
small-input sessions first. Not yet fuzzed: inputs > 64 KiB, the WASM build
itself, NEON/SIMD128 kernels.

## Current campaign preparation — 2026-11-13

Coordinator authorized fresh coverage of all six decoders and fixes for confirmed
crashes/hangs with regression tests. Old results below apply only to their frozen
base, not today’s decoder. Current snapshot: `12c38bd2`; worktree
`~/nanocodec-data/worktrees/astra-vvc-fuzz-audit`. No fresh build or campaign has
run yet; host slot is pending.

All six targets exist. VVC’s old stateful path ended packets only on NAL types
0/8, although the current decoder accepts VCL 0..3 and 7..10. The harness now
retains raw packet decoding and feeds every NAL through the shared Annex-B parser
and public `push_nal`/output/flush API. This exercises reference and reorder state
without maintaining a narrower private framer. This edit awaits sanitizer build
and seed replay. No decoder implementation changed.

VVC seed preparation: 54 deduplicated prefixes, 4,522,504 bytes total, from the
nine official 8-bit manifest entries and ten retained landing-conformance VVC
streams. Prefixes retain 1/2/4 VCL units, each at most 1 MiB, total budget 8 MiB.
Actual seed NAL types: 0, 1, 8, 9, 15, 16, 17, 24. Types 2/3/7/10 are accepted by
the streaming harness but not represented in these seeds. There are no VVC files
in current `web/streams-ref`; do not claim that source for VVC. These prefixes
are prepared inputs, not yet proven successful decoder executions.

Artifacts: `~/nanocodec-data/work/astra-fuzz-current/prepare_vvc.py`,
`vvc-seeds.json` (source SHA/byte ranges), `seeds/vvc`, `artifacts/vvc`, `logs`.
Maximum four active fuzz workers total; one heavy team build at a time;
cargo-capped with four build jobs; aggregate fuzz scope 8 GiB/no swap. Planned
segments: two 900-second segments per codec, timeout 10 s, RSS 1500 MiB per
worker, malloc 1024 MiB, max_len 1 MiB. See fuzz/README.md for exact commands.

Coverage audit: H.264 already has a stateful Annex-B path; VP9 requires up to
four u16-length-prefixed packets. HEVC, AV1 and AV2 currently test fresh packet
decoders, so raw key packets are useful but long reference-state coverage is
limited. Web H.264/HEVC streams are IVF-wrapped and need payload extraction.
No build, run, execution-rate or zero-findings claim is made for this preparation.

## Historical five-target campaign

### Task C — public decoder fuzz targets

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

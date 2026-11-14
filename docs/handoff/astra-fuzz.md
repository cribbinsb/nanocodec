//! Decoder fuzz campaign evidence, current coverage audit and crash handoff.

# Decoder fuzzing

## Round 2, 2026-11-13/14 (small inputs, dictionaries, WASM replay)

Three rotations (HEVC+VP9, H.264+VVC, AV2+AV1; one worker each, 25 min)
over `corpus4k/<codec>` (4 KiB; seeds from `tiny/encode_tiny.py`, 3-frame
16x16..64x64 encodes of every preset and tool, plus `--headers` seeds),
`schedule.sh` / `merge4k.sh` / `stats2.py` in the work directory. No
fuzzer findings; 2.02 M executions; numbers in `docs/results/fuzzing.md`.
Throughput stays at 19-180 exec/s per worker: whole decodes cost 1-2 ms
natively, 20-50x that under ASan with coverage and overflow checks.

Audit fixes landed (each with a regression test and its conformance suite):
`17778a70` H.264 crop (32-bit wrap), `fec88cbf` HEVC ue(v) bounds
(`nc_common::BitReader::read_ue_max`), `d0bb84bf` VVC chroma QP start.

WASM: `fuzz/replay` (wasm32-wasip1 + SIMD128 under node) replayed all
round-1 and round-2 corpora and triaged inputs without a trap; a build from
before `b5f5c850` traps on the HEVC crash input (control). Pipe-fed stdin
fails with EAGAIN under node WASI: redirect an archive file.

Next: AV1 and VVC remain slowest per execution; a target that skips the
CLI path (mode 2/3) for them, or 1-frame-only seeds, would deepen header
and tile parsing further.

## Audit 2026-11-13: stream-derived indices and sizes (by reading)

Every array indexed by a value read from the stream, and every allocation,
loop or arithmetic sized by one, per decoder. "OK" names the bound found;
"Fixed" names the commit. Arithmetic includes `+ 1`, sums and products
that wrap a 32-bit `usize` in the WASM build.

| Decoder | Value | Used as | Bound |
| --- | --- | --- | --- |
| H.264 | sps/pps id | slot index | OK: `ue_max(MAX_*_ID)` |
| H.264 | pic size in MBs | allocation | OK: 543 per side, 36,864 MBs (level 5.2) |
| H.264 | frame_crop offsets | window arithmetic | Fixed `17778a70` (bounded before `*2` and sums) |
| H.264 | first_mb, mb_skip_run | MB index, loop | OK: checked against MB count; `macroblock` checks every address |
| H.264 | ref_idx, list modifications, MMCO | list index, loop | OK: `te(max)`, `ref_idx >= count`, i64 pic-num arithmetic |
| H.264 | coded_block_pattern code | table index | OK: `table.get` |
| HEVC | slice PPS id | slot index | Fixed `b5f5c850` |
| HEVC | sps/pps ids, sps_id in PPS | slot index | OK: checked at parse |
| HEVC | width, height | allocation | OK: 16,888 per side, 35,651,584 samples |
| HEVC | conformance window | window arithmetic | Fixed `fec88cbf` |
| HEVC | log2 sizes, POC lsb bits, DPB sizes, RPS counts and deltas, ref counts, tiles, merge level, entry-point offset length, header extension length | `+ n`, shifts, loops, sums | Fixed `fec88cbf` (`read_ue_max` with each §7.4 range) |
| HEVC | entry points | skip length | OK: <= CTB count |
| HEVC | scaling-list reference delta | index | Fixed `fec88cbf` (bounded), `checked_sub` |
| VVC | all general-decoder header syntax | indices, sizes | OK: `Reader::ue(max)` / `se(min, max)` throughout `decoder_headers` |
| VVC | APS id / type | slot index | OK: type 0..2, id <= 7 (3 for LMCS) |
| VVC | coded size | allocation | OK: 4096 per side |
| VVC | chroma QP table start / points | bias, loop | Fixed `d0bb84bf` |
| VVC | PH extension, slice count | loop | OK: <= 256, <= 599 |
| AV1 | max frame size | allocation | Fixed `e0336751` (level 6.3) |
| AV1 | ref_frame_idx, primary_ref_frame | slot index | OK: 3-bit into 8 slots; primary 7 = none, 0..6 into 7 |
| AV1 | reference size vs frame | scaled prediction | OK: 2x down / 16x up checked (`scaled_reference.rs`) |
| AV1 | OBU size | slice | OK: `try_from` + `get` |
| AV1 | tile counts / sizes | loops, allocation | OK: MAX_TILE_WIDTH / MAX_TILE_AREA |
| AV1 | film grain points | division | Fixed `ca6ee2e5` |
| AV1 | operating point | index | OK: <= 31 |
| VP9 | frame size | allocation | OK: 4096 per side |
| VP9 | ref slots, refresh | slot index | OK: 3-bit into 8 |
| VP9 | reference scaling | prediction | OK: invalid ratios marked `Scaling::Invalid` |
| VP9 | superframe index | slicing | OK: <= 8 frames, sizes checked against the packet |
| VP9 | tile columns | loop | OK: log2 bounded by MAX_TILE_WIDTH_SB |
| AV2 | max frame size | allocation | OK: <= 4096 wide, <= 2304 64x64 units |
| AV2 | reference slot | slot index | OK: SLOT_BITS into 8 slots |
| AV2 | OBU size | slice | OK: `u32` + `checked_add` + `get` |
| AV2 | crop | window | OK: `< max_width/height` |

Recursion: coding trees recurse at most CTB/superblock depth (64x64 or
128x128 down to 4x4) in every decoder; no syntax-controlled recursion was
found. Not covered by the audit: the encoders, and nc-dsp kernels beyond
their documented preconditions.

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

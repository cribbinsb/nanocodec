# Astra kernel round, 2026-11-18

Worktree `~/nanocodec-data/worktrees/astra-kernels-20261117`, branch
`feature/astra-evidence-kernels-20261118`. Sole Codex session; no delegated
agents or additional git worktrees were used for implementation.

Landed on variance-integration at 0fa1cdc31, 2026-11-18 10:18:57 UTC.
The rebase onto ddfbcde05 changed commit identities, not production source:
ad3cf7ec0 (original bfcc38f26, AV1 DC writer/pricing), b943ba7bd (938bc03ca,
shared AV1/AV2 EOB grouping), 2f7a6c420 (4f96abf70, rolling CDEF source),
cf73b8e4f (057f29041, shared vectored raw I/O). Diagnosis cfa490fac was already
landed. Post-landing verification receipts are recorded below.

## Jetson caches: diagnosis and fixes

See [AV1 Veryfast](av1-veryfast.md#why-instructions-dont-turn-into-cycles)
for the method, PMU caveats, buffer attribution and exact per-point results.
This is a mixed memory/execution/frontend limit, not proven DRAM saturation.
MC only accounts for about 4–5% of sampled cycles. The libc copy callers
identified frame I/O, CDEF source staging and border extension as the main
copied buffers. TLB walks were secondary. A78AE r0p1 erratum 2446531 prevents
using the frontend/backend *slot* split; cycle events were used instead.

The CDEF source previously retained old rows physically despite logically
advancing its first row. AV1's encoder did not even advance that marker.
Rolling compaction preserves the unfiltered halo across in-place bands and
skips uncopied gaps. Both u8/u16 use the same implementation; AV1/AV2 encoder
and decoder callers benefit. A new source keeps only the live band; a prior
full-picture strength-search allocation may retain capacity. u8/u16 unit
oracles cover gaps, overwritten past bands, edge padding and later full reuse.
On normal AV1 Veryfast encodes, CDEF alone cuts Jetson cycles 1.48% lowlight /
1.22% crowd; Faster 1.42% / 0.24%, with essentially flat instructions.

Raw input reads whole visible planes through `read_vectored`; output collects
visible byte rows into frame-wide vectors. The replay reader forwards vectors.
The shared write loop handles partial writes, Interrupted, empty slices and
WriteZero for encoder reconstruction and cropped decoder output. u16 output
retains explicit little-endian conversion. No unsafe or device-specific
special cases were added. Tests cover truncation, replay, short/interrupted
I/O and buffer bypass. Normal AV1 Veryfast total CPU falls another 1.30% /
1.63% in a separate comparison; with reconstruction 4.69% / 3.08%. H.264
Veryfast gains 1.96% / 3.30%, or 6.05% / 6.12% with reconstruction. Total
task-clock includes system time; user+system resource counters independently
agree. Do not add these separate comparisons into a combined speed claim.

Whole decode on one public prepared-720p FourPeople AV1 stream, 90 frames,
five paired rounds: user cycles -12.71%, task-clock -12.51%, instructions
+0.35%, all 90 decoded frame hashes identical. Decoder output was discarded;
no decoded YUV files were written. This is one stream, not a chart result.
Instruction-cache pressure is not claimed fixed.

## Reference-first SAD and variance

Matched native Jetson wall-clock calls against installed libaom 3.15.3 and
libvpx 1.16.0 NEON/dotprod, same core and inputs, both compact stride 128 and
frame stride 1344. Thirty-two cases, three alternating program runs, five
adaptive >=20 ms rounds per case: fifteen observations each, checksums agree.
The complete 85-cost search grid matched, including cost values and tags.

Variance widths 32/64 are within 1.01–1.04x of the fastest reference, below
the brief's 1.2x threshold. Our shared grid costs 0.37–0.43x repeated reference
8x8 calls. No arithmetic rewrite is justified. Small public SAD/x4 APIs can
be 1.26–2.36x slower due to fixed validation/dispatch overhead, about 6 ns
single / 12 ns x4. Current encoder search uses grids and quadrant SAD rather
than those direct public APIs, so this is not an encode-speed prediction.

A cold-panic/inline prototype (rejected 6c611b707) improved some single calls
but regressed narrow x4 by 4–6%; it was removed before adoption. Production
`dispatch.rs` is unchanged from cfa490fac. No SAD speed-up is claimed.

## Exact AV1 coefficient work against SVT M12

Native Zen 5 c8a.large (EPYC 9R45), pinned core 1, five public CTC sequences,
130 frames, shipped AV1 Faster at qindex 135/210 versus SVT M12 QP 34/52.
Profiles on the three small clips confirmed coefficient cost/writer and
block/plane glue as useful targets. FourPeople ratios to M12 were 1.445 /
1.307; SnowMountain 1.229 / 1.281; Stockholm 1.202 / 1.118. These are this
probe's points, not a replacement for the full twelve-sequence chart.

The exact DC-only path shares writing and pricing through SymbolSink before
scan/map construction. Adapted-CDF tests compare against the old general
level-map cost across transforms, planes, sign contexts and signed coefficient
boundaries including i16 extrema. SVT 4.3.0 attribution is in the module and
THIRD_PARTY.md. AV2 parity/Rice syntax differs, so that helper cannot serve AV2.
The identical twelve-group EOB search in AV1 writer/trellis and AV2 is shared
in nc-common as a bit-length operation with a u16 boundary table. Tests cover
0..4096 and usize::MAX against the old capped scan, including AV2's zero case.

Four shuffled links per side (seeds 17/41/83/137), five alternating rounds,
five clips and two QPs: 450 encodes including M12, ten stream hashes all
identical across both builds/layouts. DC-only mean case/layout cycle delta
-0.236%; DC+EOB -0.088%. Both are mixed, noise-level observations, not evidence
that the roughly 6% chart gap has closed. The changes remove exact work and
are retained under the owner's identity rule. The final cache/I/O/coeff bundle against the original cfa490fac control
improves mean cycles 0.973%, instructions 0.687%, total task-clock 1.004%.
The same four-layout/five-round protocol completed 450 encodes, all ten
stream hashes identical. Thirty-nine of forty case/layout cycle medians
improve; the other is +0.005%. Managed EPYC 9R45 session terminated normally,
ledger cost $0.01. These fixed probe points are not a chart-wide estimate.

| Public sequence | qindex | Mean cycles change | Current / M12 cycles |
|---|---:|---:|---:|
| FourPeople_480x270_60 | 135 | -0.715% | 1.439x |
| FourPeople_480x270_60 | 210 | -0.697% | 1.296x |
| Johnny_1280x720_60 | 135 | -1.708% | 1.023x |
| Johnny_1280x720_60 | 210 | -2.020% | 0.872x |
| SnowMountain_640x360_2997 | 135 | -0.521% | 1.238x |
| SnowMountain_640x360_2997 | 210 | -0.609% | 1.299x |
| Stockholm_640x360_5994 | 135 | -0.707% | 1.214x |
| Stockholm_640x360_5994 | 210 | -0.417% | 1.129x |
| WestWindEasy_1280x720p30_420 | 135 | -1.286% | 0.876x |
| WestWindEasy_1280x720p30_420 | 210 | -1.047% | 0.914x |

The remaining small-sequence gap to M12 is substantial; these exact changes
do not close the overall 6% chart gap. Raw data: `zen5-cache/`, derived
`zen5-cache-analysis.json`, frozen inputs/commands in `zen5-cache-stage/`.


## Correctness and receipts

Selected source unit checks: 66 common, 320 DSP (5 existing ignored), 34 CLI,
157 AV1 and 148 AV2 tests passed; host and AArch64 all-target clippy clean.
Native PC AVX2, AWS native AVX2/AVX512ICL, SDE Ice Lake and Sapphire Rapids,
and SIMD128 each pass 2,787,877 cases. Jetson NEON passes 2,942,877. All three
native/NEON/WASM outlined-SIMD checks report zero functions. GFNI remains
required by the complete AVX512ICL tier.

Coefficient-only PC preset_identity: 297/297 identical. CDEF-only Jetson:
297/297 identical. Final cache/I/O Jetson: 297/297 identical. Each uses the
canonical preset matrix and 45 frames with public CTC source substitutions.
Every native performance comparison also checked complete bitstream SHA256.
Post-landing conformance at 0fa1cdc31 passed **539/539**, 142 seconds:
H.264 33, HEVC 27, VVC 21, AV1 225, VP9 215, AV2 18, bit-exact in every
own/standard decoder. Receipt `verify-streams-0fa1cdc31.log` in
`~/nanocodec-data/run/land-logs/`; `verified-streams-head` advanced to that head.
The local conformance driver used the private clips without uploading them.
Full post-landing verifier also passed at 0fa1cdc31: strict workspace clippy,
1,496 workspace tests (35 existing ignored), native checkasm and outlined-SIMD
guard, crate layering/one-encode-path checks, both browser SIMD128 and relaxed
modules, codec/colour smokes, all 48 JavaScript tests and 106 WASM reference
streams. Chromium page tests were correctly skipped because no page changed.
The eval suite passed 502 tests, 1 skipped, 22 subtests. `verified-head` and
`verified-streams-head` both advanced to the landed code head. Tests receipt:
`verify-0fa1cdc31.log` and its `.parts/{python,rust}` files in the same log
folder; complete orchestration receipts `verify-cache*.log` in the round.
The final documentation/cost-row follow-up changes no production code.

All raw data, exact binary hashes, frozen source exports, drivers, counters,
native reference libraries and timing manifests are under
`~/nanocodec-data/work/astra-evidence-kernels-20261118/`:
`metrics-native/`, `metrics-compare/`, `metrics-*-analysis.json`, `zen5-profile/`,
`zen5-ab/`, `zen5-final/`, `perf-cdef/`, `perf-io/`, `decode-cache/` and
`remote-out/astra-evidence-kernels-20261118/final-checks/`. Source exports are
immutable git archives, not extra worktrees. The first mutable control build
captured CDEF changes during sync; binary/source hashes caught that before
measurement. It became the compact candidate, and the true coefficient-only
control was rebuilt from an immutable 938bc03ca export. Metadata identifies
all measured binaries; no mislabeled control was measured.

Heavy builds/checks use nice 19, cargo-capped j4 and nc-remote, 20 GiB cap
(the original 10 GiB cold profiling build hit its limit). Private clips stay
on local machines. Managed c8a sessions terminate in Session cleanup and are
logged automatically. No AWS ledger bottom line was edited.

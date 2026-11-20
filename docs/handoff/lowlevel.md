# Low-level pass: CPU overhead, data layout, build settings (lowlevel agent, 2026-11-09)

Worktree `~/nanocodec-data/worktrees/lowlevel`, target `~/nanocodec-data/targets/lowlevel`,
data `~/nanocodec-data/work/lowlevel/` (PC) and the same path on the Jetson.

Tools (PC, `work/lowlevel/tools/`): `ident.sh A B` (byte identity, 5 codecs Default +
AV1 Fast / HEVC Fast / h264-balanced, 2 clips x 2 QPs + CBR, 30 f, 4 jobs), `ship.sh NAME [REV]`
(send a revision or the working tree to the Jetson as `~/nanocodec-tools/src/ll-NAME`),
`mkbase.sh REV NAME`, `cgfn.py` (per-function cachegrind totals, optional minus a second
file). Jetson (`work/lowlevel/`): `build.sh NAME...` (profiling profile under the shared
build lock), `ab.py A B [codec[:preset]...]` (CPU ms/frame, 150 f crowd 720p, rate-matched
QPs, core 3, rotated rounds, `ROUNDS=n`), `prof.sh BIN TAG` (perf stat counters + perf
record for 5 codecs), `tlb.sh`.

## Profile (base e564cf39, crowd 720p, rate-matched QPs)

Jetson perf stat, 60 f, Default: IPC about 2.5 in every codec; `stall_backend_mem` 12-15 %
of cycles; branch mispredictions 0.6 % of instructions; L1D TLB refills about twice the
L1D cache refills (AV1: 57M vs 30M per 60 frames), but almost all hit the L2 TLB (page
walks under 1M).

Shared-engine items (Jetson cycles, AV1 / HEVC Default): `decide_inter_leaf` self 3.1 /
3.9 % (the inlined ranking; cachegrind shows ~3 branch mispredicts per leaf),
`Measurer::measure` self 1.6 / 1.6 % (x86: ~100 instructions of glue per call),
`analyze_written_timed` self 1.2 %, `__memcpy_generic` 3.6 / 3.2 %.

x86 cachegrind (D1 32 KiB) shows few cache misses outside the motion-search reference
reads (`sad_grid_best_64x64`, `variance_w*`); x86 is not memory-bound here.

## size_of audit (bytes)

| struct | size | owner | note |
|---|---|---|---|
| AV2 `deblock::edges::BlockEdges` | 32 | AV2 | usize fields |
| AV2 `mv_refs::Cell` | 24 | AV2 | align 8 |
| VP9 `CodedTx` | 64 | VP9 | |
| VP9 `ModeInfo` | 20 | VP9 | `Option<(InterMode, Mv)>` |
| H.264 `MbInfo` | 62 | H.264 | per macroblock (3600 at 720p, referenced, not copied): not worth shrinking |
| HEVC `grid::Cell` | 20 | HEVC | u32 cu/tu ids |
| AV1 `ModeInfo` | 16 -> **10** | lowlevel | landed f6d00fcb |
| AV1 `cdef::Unit` | 24 | lowlevel | per-frame list, streamed once per strength: left as is |
| engine `Block` | 24 | | passed by reference |
| engine `Measurer` | 160 | | one per block |
| `BlockStats` | 16 | | `Option<u32>` |
| `SbStats` / `AggregatedBlock` | 28 / 12 | | |
| `Mv`, `MotionBlock`, `Variance`, `PredictionMode` | 4-8 | | already compact |

The AV2/VP9/HEVC items were routed to their owners by the coordinator.

## Landed (byte-identical: ident.sh 48/48, AV1 syntax stress 192/192)

| commit | change | Jetson CPU (3-5 rounds) | x86 callgrind (6 f) |
|---|---|---|---|
| e5e3da57 | `BlockSize::width/height` by shift; `Mv::full_pel`/`fraction` by shift and mask | H.264 -0.5, HEVC -1.6, AV1 -1.1, VP9 -0.4, AV2 -0.7 % | -1.24 / -0.44 / -0.34 / -0.17 / -0.16 % |
| 716e48a5 | branch-free candidate-list scans (`holds`, `Mv::bits`) | H.264 0.0, HEVC -0.2, AV1 -0.5 % | +0.1 % instr., AV1 branch misses -3.5 % |
| f6d00fcb | AV1 `Av1Mv` i16 (`ModeInfo` 16 -> 10 B, `MvStack` smaller) | AV1 -0.9 % Default, -1.6 % Fast (5 rounds) | 0.0 % |
| (this landing) | analysed pictures keep an 8-sample chroma border (`Picture::with_borders`), not 98: ~0.45 MB fewer border stores per 720p frame | 5 rounds: H.264 +0.6, HEVC 0.0, HEVC Fast -0.1, AV1 0.0, AV1 Fast +0.1 % (noise) | memset/memcpy bytes only |

| (this landing) | AV1 CDEF copies the unfiltered plane one 64-row band at a time, interleaved with in-place filtering (`CdefSource::start`/`fill_rows_to`) | AV1 -1.2 % Default, -1.7 % Fast (7 rounds) | +0.1 % instructions (same bytes copied; the gain is cache locality) |

| (this landing) | refinement stages measure their four cross vectors in one `prediction_variance_x4` call (`RefineCost`, `Measurer::measure_four`) | H.264 -0.35, HEVC -0.1, HEVC Fast -0.05, AV1 -0.2, AV1 Fast -0.5, VP9 0.0, AV2 -0.1 % | -0.06 / +0.02 / +0.01 % |

The batched measure is the engine side for the SIMD agent's shared-load x4 kernels; with
the reference dispatch (four kernel calls) it is neutral, as expected.

The chroma-border change is neutral on the Jetson at 720p (`extend_borders` is only
0.2-0.3 % of HEVC Fast cycles on crowd); it is landed for WASM, where the WASM agent
measured `extend_borders` at ~7 % of a 360p H.264 encode (analyser ingest 43 % of that).
Verified with `syntax_stress.py --quick` (256/256) as well as the identity set.

## Measured and rejected

- 2 MiB alignment of large planes (transparent huge pages, `always` on L4T): L1D TLB
  refills -85 %, but CPU time unchanged (-0.05..+0.33 %), because the refills hit the L2
  TLB. Not landed. `GLIBC_TUNABLES=glibc.malloc.hugetlb=1` changes nothing either.
- `-C target-cpu=cortex-a78` (Jetson): -0.8..+1.3 % per codec, noise. The dotprod
  kernels already dispatch at run time, so there is nothing to gain. Keep generic aarch64.
- AV1 CDEF search filtering luma in place (no trial plane): x86 -0.4 % instructions,
  Jetson AV1 +0.3/+0.8 % Default, +0.7 % Fast. Not landed.
- `Plane::extend_borders` filling only the requested border (not the 64-aligned slack):
  breaks conformance (syntax stress 106/256). Reference chroma (border 32, padded to 64)
  is read past its requested border by motion compensation near the clamp limit, so the
  slack must stay replicated. The 720p identity test did not catch it: border changes need
  `tools/ci/syntax_stress.py --quick` (odd sizes, extreme vectors). It also measured +2 %
  on HEVC. Not landed.
- Per-superblock CDEF search (`choose_superblocks`) filtering luma in place band by band
  instead of into a picture-sized trial copy: Jetson AV1 +0.02 %, AV1 Fast 0.00 % (7
  rounds). The trial copy is not what costs. Not landed.
- Reading a raw frame with one vectored read straight into the rows (no BufReader row
  copies): user time +0.7 %, system time -0.03 ms/frame on AV1 Fast. The `BufReader`
  copy also warms the caches for the analysis that follows. Not landed.
- Reading an unpadded plane in one call (`yuv::read_frame`): the encoder reads into the
  analyzer's padded picture, so the path never triggers. Dropped.

## Build profile

Release: `lto = "fat"`, `codegen-units = 1`, `panic = "abort"`, debug-assertions and
overflow-checks off (defaults). Fine as is.

**x86_64: `-C target-cpu=x86-64-v3` (owner decision, 2026-11-19).** Set in
`.cargo/config.toml` for every x86_64 target, so every build in the repository (land
gate, nc-remote, build cache, chart_refresh timing builds, release and its PGO build)
uses it; aarch64 (Jetson, Graviton) and wasm32 keep their own defaults (target-cpu
measured noise on the Jetson, above). Non-kernel code gets AVX2/BMI2/FMA/LZCNT
generation; nc-dsp kernels are still dispatched at run time (AVX-512 tier included).
Requires a Haswell / Zen 1 or later CPU. Cargo does not read the file for `cargo
install` or downstream crates (README says to set RUSTFLAGS). Any script that sets
RUSTFLAGS replaces the config flags: `pgo_build.sh` therefore passes its profile flags
with `cargo --config target.<host>.rustflags=[...]`, which cargo joins to the config's.
Only the wasm32 builds (`check.sh`, `tools/web/build.sh`) set RUSTFLAGS, for a target
the config does not cover. The build cache's donor key (`BUILD_INPUTS`) includes
`.cargo`, so no pre-v3 binary is reused for a later commit.

Measured (commit `1acb99efe`, fat-LTO release, base built with `-C target-cpu=x86-64`):
streams identical (`preset_identity.py` 306/306); checkasm AVX2 and AVX-512 pass on
the box (EPYC 9R14). Callgrind on the box, Johnny 720p, 60 frames, medium, 600 kbps
CBR (AVX2 tier under valgrind), instructions v3 against base:

| | H.264 | HEVC | VVC | AV1 | VP9 | AV2 |
|---|---|---|---|---|---|---|
| encode | -3.54 % | -3.31 % | -4.43 % | -2.70 % | -2.86 % | -2.84 % |
| decode | -0.52 % | -0.60 % | -1.72 % | -0.59 % | -0.35 % | -1.30 % |

Paired CPU time (user+sys) on the PC timing core (5950X, CPU 14, loaded machine
otherwise), crowd_mot17_09 720p, 150 frames, medium, 600 kbps CBR, base/v3 order
shuffled, 5 rounds, median ratio v3/base (range):

| | H.264 | HEVC | VVC | AV1 | VP9 | AV2 |
|---|---|---|---|---|---|---|
| encode | 0.987 (0.955..0.989) | 1.000 (0.976..1.013) | 0.974 (0.962..1.024) | 0.998 (0.984..1.012) | 0.991 (0.939..1.020) | 0.989 (0.977..1.016) |
| decode | 0.984 (0.968..0.986) | 0.973 (0.966..0.980) | 0.977 (0.972..0.982) | 0.981 (0.980..0.986) | 0.977 (0.967..0.979) | 0.969 (0.963..0.970) |

Decode is 2-3 % faster in every round. Encode is 0-2.6 % faster at the median, but HEVC
and AV1 sit within the round-to-round spread (the instruction saving, about 3 %, is
partly in code that was not on the critical path). Not measured on c8a (Zen 5).

## Next

- Batched sub-sample refinement: `refine_subpel` evaluates 4 independent positions per
  stage. Agreed with the SIMD agent: `Dsp::prediction_variance_x4(size, reference,
  [(x, y, fx, fy); 4], src) -> [Variance; 4]`, contract = four `prediction_variance`
  calls. It adds the reference entry first; the engine side then measures the glue
  saving, and the shared-load kernels follow if the subpel kernels under refinement are
  still above ~2 % of Jetson cycles. Worth about 0.5-1 %.
- AV1 `residual_rd_cost` copies the coefficients before the in-place quantize (0.4 %
  of x86 instructions). An out-of-place `av1_quantize_from` kernel would remove it (the
  SIMD agent agreed to the shape; not started).
- AV1 memcpy on the Jetson: what remains after the band copy and the SIMD agent's
  `av1_quantize_from` is input reading (0.8 %, see rejected) and small copies; removing
  the CDEF search's trial plane measured nothing.
- Shared-load `prediction_variance_x4` kernels: parked by the SIMD agent (refinement
  subpel is ~1.9 % of Jetson cycles, so at most ~0.5 %); the engine already calls the
  entry, so a kernel drops in without engine changes.

## Fast-rung exact pass (2026-11-20)

Branch `fast-rung-speed`, data `~/nanocodec-data/work/fast-rung-speed/` (`tools/agg.py` self cost
per function summed over a rung's runs, `lines.py` hottest source lines, `callers.py` /
`callees.py` / `calls.py` call edges, `cmp.py` A/B totals and stream identity; `jrun.sh` the
Jetson pairs). Goal: byte-identical speed for AV1 Faster / Veryfast and VP9 Faster / Veryfast,
whose ladder spacing needs code speed ("Ladder spacing" in presets.md).

**Profile** (x86 callgrind on the box, AVX2 tier, `profiling` build of b09581cf; 61 frames of
Johnny and ControlledBurn 720p, `--intra-period 300`, CBR 600 kbps and `--qp 128`, four runs a
rung; one key in 61 frames, so key-only work weighs ~5x the chart's). Self cost by crate:

| rung | G Ir | nc-dsp kernels | codec | engine | analysis | libc mem |
|---|---:|---:|---:|---:|---:|---:|
| AV1 Faster | 12.52 | 40.0 % | 29.6 % | 21.6 % | 3.5 % | 3.3 % |
| AV1 Veryfast | 9.12 | 49.6 % | 30.1 % | 9.9 % | 5.2 % | 3.9 % |
| VP9 Faster | 14.65 | 44.4 % | 37.6 % | 11.0 % | 3.2 % | 3.2 % |
| VP9 Veryfast | 11.50 | 43.9 % | 39.8 % | 8.1 % | 3.5 % | 3.9 % |

Top self costs: AV1 Faster `BlockAq::plan_layer` (layer propagation) 9.2 %, AV1 coefficient
writing 4.7 % and costing 3.8 %, `code_block` / `code_plane` 4.2 / 3.7 %; AV1 Veryfast
coefficient writing 6.9 %, `sad_grid_best_64x64` 4.9 %, `sub_pixel_variance_w32` 4.8 %, CDEF
8x8 4.1 %; VP9 both rungs `encode_block` 9-10 % (token emission into the tile recorder: ~6.5 %
of Veryfast), `forward_16_bounded` 9-10 % (~2,000 instructions per 16x16 forward, 32-bit lanes),
`code_residuals` 5.5 %, `end_frame` 5 % (replaying the recorded bools), coefficient costing
4-6 %. Kernels measured per call are near what their data size implies (variance 32x32 ~520,
sub-pixel 32x32 ~830, SAD grid ~420 instructions): the exact headroom is in glue, not kernels.

**Landed** (each exact: `preset_identity.py` 306/306, syntax stress `--codecs vp9,av1` 128/128,
checkasm AVX2 + AVX-512, 0 outlined SIMD functions; x86 instructions against the commit before):

| commit | change | AV1 Faster | AV1 Veryfast | VP9 Faster | VP9 Veryfast |
|---|---|---:|---:|---:|---:|
| dcea37cc3 | layer propagation overlap in integer cells, a visitor | -4.79 % | 0 | 0 | 0 |
| dabb0ac23 | generic DCT drivers count lane groups (no `step_by`) | -0.23 % | -0.07 % | -0.65 % | -0.69 % |
| 2011219af | VP9 prediction windows inside the extended border read in place | 0 | 0 | -1.54 % | -1.97 % |
| (bundle 2) | shared `nc_common::cell_grid::fill_square` (AV1, VP9, HEVC grids) | -0.94 % | -1.22 % | -0.14 % | -0.18 % |
| (bundle 2) | AV1 CDEF unit and block lists sized up front | -0.52 % | -0.59 % | 0 | 0 |
| all | against b09581cf | -6.4 % | -1.9 % | -2.3 % | -2.8 % |

Jetson (jperf, 5 interleaved rounds, min; crowd / bodycam / static 150-frame copies, 90 frames,
CBR 600, key period 300) for the first three: AV1 Faster cycles -1.27 / -0.06 / -0.48 %
(instructions -1.49 / 0 / 0: the propagation runs only where the adaptive layers turn on, and
on bodycam and static they stay flat), AV1 Veryfast -0.50 / -0.09 / -0.95 % cycles, VP9 Faster
-1.12 / -0.22 / -1.32 %, VP9 Veryfast -0.91 / -0.85 / -1.94 %. The whole pass (b2387fbd against
b09581cf, same protocol), cycles (instructions):

| rung | crowd | bodycam | static |
|---|---:|---:|---:|
| AV1 Faster | -1.66 % (-2.25 %) | -0.86 % (-0.63 %) | -1.03 % (-1.01 %) |
| AV1 Veryfast | -0.30 % (-0.95 %) | -0.93 % (-0.89 %) | -1.12 % (-1.19 %) |
| VP9 Faster | -0.85 % (-1.41 %) | -1.06 % (-0.83 %) | -1.47 % (-2.07 %) |
| VP9 Veryfast | -1.38 % (-1.54 %) | -0.46 % (-0.94 %) | -1.87 % (-2.28 %) |

The x86 gains on the CTC clips are larger than these (AV1 Faster -6.4 %): most of AV1 Faster's
comes from the layer propagation, which runs only on clips whose adaptive layers turn on.

**Measured and dropped:** VP9 `recon::tx_blocks` as one counted loop: -0.22 / -0.09 %
(a division per block).

**What is left** (the large exact candidates, not started): the 16x16/32x32 forward DCT at
~2,000 instructions per 16x16 is 10 % of VP9 (and 2.5-3.3 % of AV1); a 16-bit-lane forward
would be a kernel restructure across every ISA tier with an exactness proof of its ranges.
VP9 token emission into the tile recorder (~6.5 % of VP9 Veryfast, inside `encode_block`) and
its replay through the bool coder in `end_frame` (5.6 %) are scalar per coefficient and per bool;
they need a different recording scheme, not trimming. The rest of every profile is diffuse (no other single item over
~2 % of exact, avoidable work found).

## VP9 fast-rung exact levers: 16-bit forward DCT and coefficient tokens (2026-11-20)

Branch `vp9-enc-speed`, data `~/nanocodec-data/work/vp9-enc-speed/` and
`remote-out/prof/` of the worktree (`prof/run_prof.sh`, the fast-rung kit's profile: 61 frames
of Johnny and ControlledBurn 720p, CBR 600 and `--qp 128`, x86 callgrind, AVX2 tier since
valgrind hides AVX-512). Base d9008aa35: VP9 Faster 14.095 G Ir, Veryfast 11.011 G
(`forward_16_bounded` 8.8 / 9.5 %, `encode_block` 9.2 / 10.5 %, `end_frame` 5.0 / 5.9 %).

**1. Forward DCT on 16-bit lanes, one driver for every ISA.** NEON already ran the exact
libaom forwards of 16x16 and larger on eight 16-bit lanes (`neon_forward`), with the range
proofs in `range_probe`; AVX2, SIMD128 and AVX-512's 16/64-point entries ran the 32-bit
`generic` drivers (AVX2: two eight-lane graph runs per pass). The NEON driver is now the
shared `txfm::narrow_forward` over a `ForwardWords` lane trait (load, store, input shift,
rounding shift, square tile transpose, saturating L1 norm, the 32-bit fallback), implemented by
the existing forward word lanes of AVX2 (sixteen, `avx2_forward::Column`), NEON and SIMD128
(eight). Every 16-, 32- and 64-point forward of those tables (column-major, raster, low,
bounded) runs on it; AVX2's 16-point low forward keeps 8 frequencies, fewer than its tile, and
stays 32-bit. The scalar reference is unchanged (`generic` on `i32`). Bounds, per stage (module
doc of `narrow_forward`): inputs `255 << 2`; column graphs need no guard (amplitude limits 1023
for 16- and 32-point, 511 for the pruned 64-point, proved by outward-rounded Q40 intervals
including the equal-weight pre-adds; the 32/64 proof is new); middle rounding shifts exact on
`i16`; rows guarded per batch by input L1 <= 32000 (proved limits 32765 / 32762 / 32754, and
32762 for the low-16 32-point graph), a 32-bit fallback above it; outputs are graph nodes, so
in `i16` and equal to libaom's. Only products widen (pairs to 32 bits, then the rounding
shift). HEVC/VVC/H.264/AV2 forwards are other arithmetic (staged HEVC rows are already word
lanes); the AV1 forwards share this driver (same libaom functions), so AV1's 16/32/64 x86
forwards change too.

**2. Recorded bools replayed through one probability table (reverted: slower on the Jetson).** The tile must be written after
the frame (nodes 0 and 1 of each coefficient model take the frame's forward updates, chosen on
its counts), so writing straight into the bool coder is impossible while `coef_updates` is on
(every preset). The recorder stored each bool as `{bit, prob, slot}` and the replay matched the
slot's kind (fixed / mode / segment / coefficient) per bool: ~2.4 % of VP9 Veryfast beside the
bool coder's own ~2.4 %. Now each bool records `{index, bit}` (4 bytes, as before), the index of
its final probability in one table: fixed probabilities are their own index (0..255), then
coefficient slots, segment-tree nodes and mode slots. Mode bits take a slot index only when the
frame may send mode updates (spatial layers, known at `begin_frame`: `TileRecorder::new`), else
the probability they were coded with, which is what the replay used without updates. Segment
ids of a frame whose segmentation was turned off at `end_frame` are filtered out first (rare).
The replay is `writer.write(bit, table[index])`.

**Measured and dropped: libvpx-style tokens** (one 6-byte entry per scan position, expanded by a
`token_bits` shared with the rate estimate). It saved little on the recording side (most scan
positions are zeros, one bool each either way) and nothing in the replay, and moved the rate
estimate's Pareto tail out of line: +1.45 / +1.09 % (Faster / Veryfast) with closures,
+0.80 / +0.19 % with an inlined sink trait (patch in `lever2-tokens.patch` of the data dir).

**Results** (each exact: `preset_identity.py` 306/306, `landing_conformance.py --codecs vp9,av1`
440/440 bit-exact in every decoder, checkasm AVX2 + AVX-512 + SIMD128 (+ relaxed) ok, 0
outlined SIMD functions, unit tests; x86 instructions, the profile above):

| commit | change | VP9 Faster | VP9 Veryfast | AV1 Faster | AV1 Veryfast |
|---|---|---:|---:|---:|---:|
| 72d55f858 | 16-bit forward DCT driver | -4.51 % | -4.58 % | -2.84 % | -2.59 % |
| 805c9d435 | recorder probability table | -1.97 % | -2.19 % | 0 | 0 |
| both | against d9008aa35 | -6.39 % | -6.67 % | -2.84 % | -2.59 % |

`forward_16_bounded` fell from ~1,850 to ~970 instructions per call (9.5 to 5.3 % of VP9
Veryfast). Kernel time on Zen 4 (`nc-checkasm --bench`): 16x16 61 ns AVX2 word lanes. On the
Jetson the forwards were already 16-bit, so lever 1 there is only the NEON driver's move onto
the shared code (fdct32_low16 now also in NEON's low-32 forward).

Jetson (jperf, 5 interleaved rounds, min; crowd / bodycam / static 150-frame copies, 90 frames,
CBR 600, key period 300), cycles (instructions):

| rung | crowd | bodycam | static |
|---|---:|---:|---:|
| 72d55f858 (59ce5c274) VP9 Faster | -1.39 % (-1.10 %) | -1.40 % (-1.28 %) | -1.48 % (-1.61 %) |
| 72d55f858 VP9 Veryfast | -1.75 % (-1.73 %) | -1.72 % (-1.80 %) | -2.10 % (-2.39 %) |
| 72d55f858 AV1 Faster | -0.24 % (-0.33 %) | -0.34 % (-0.14 %) | -0.11 % (-0.08 %) |
| 72d55f858 AV1 Veryfast | -0.01 % (-0.39 %) | -0.22 % (-0.21 %) | -0.33 % (-0.09 %) |
| 805c9d435 (27cdb3b7b) VP9 Faster | -0.27 % (+0.03 %) | +0.18 % (-0.01 %) | +0.59 % (-0.27 %) |
| 805c9d435 VP9 Veryfast | +0.25 % (+0.04 %) | +0.49 % (-0.02 %) | +0.65 % (-0.22 %) |

The recorder table saved x86 instructions only, and cost Jetson cycles. 15 interleaved paired
rounds (27cdb3b7b against its parent; `paired.py` in the Jetson data dir), per-round cycle ratio
median (rounds worse): VP9 Faster crowd +0.21 % (10/15), bodycam +0.25 % (12/15), static
+0.24 % (12/15); Veryfast +0.30 % (12/15), +0.27 % (13/15), +0.52 % (14/15); instructions
-0.27..+0.04 %. Reverted outright (an aarch64-only cfg would keep two recorder formats): the
Jetson is the primary platform. Why the table is slower there is not known (both forms are
instruction-equal on aarch64; the table adds ~1.6 KB stack fill and a dependent load per bit).

**Left in the forward:** each 16x16 call still loads its 16 residual rows with a bounds check
each and round-trips the transposed columns through the stack buffer; the bounded form loads
the row inputs twice (zero test, then row pass). A register-only path for `N == LANES` would
save roughly 100 of ~970 instructions. Not done.

## H.264 / HEVC / VVC exact pass (2026-11-20)

Branch `hhv-speed`, data `~/nanocodec-data/work/hhv-speed/` (the fast-rung kit's `tools/` plus
`selfper.py`: self cost, calls and self per call; `prof/run_prof.sh` of the worktree, the same
profile as the fast-rung pass with QP 32 for H.264/HEVC and 37 for VVC; `jprof.sh` Jetson
pcsample, `jpair.sh` Jetson paired cycles through `paired.py`). Goal: byte-identical speed for
the Default and fastest rung of H.264 (Veryfast), HEVC (Faster) and VVC (Fast).

**Profile** (x86 callgrind on the box, AVX2 tier, `profiling` build of 979155b14; 61 frames of
Johnny and ControlledBurn 720p, `--intra-period 300`, CBR 600 kbps and fixed QP, four runs a
rung). Self cost by crate:

| rung | G Ir | nc-dsp kernels | codec | engine | analysis | libc mem |
|---|---:|---:|---:|---:|---:|---:|
| H.264 Default | 16.37 | 45.3 % | 27.7 % | 21.8 % | 3.7 % | 1.0 % |
| H.264 Veryfast | 7.21 | 35.2 % | 32.5 % | 23.6 % | 5.8 % | 1.8 % |
| HEVC Default | 25.84 | 43.8 % | 37.4 % | 14.6 % | 1.8 % | 1.7 % |
| HEVC Faster | 10.23 | 49.2 % | 28.6 % | 13.4 % | 4.5 % | 2.8 % |
| VVC Default | 34.26 | 46.1 % | 40.0 % | 7.3 % | 1.4 % | 3.9 % |
| VVC Fast | 19.94 | 44.1 % | 38.3 % | 10.4 % | 2.3 % | 3.6 % |

Top self costs: H.264 Default sub-pixel and whole-sample variance (6.2 / 4.8 %), the engine's
`choose_inter_mode` 5.9 %, motion-search SAD kernels, trellis 3.3 %; H.264 Veryfast the engine's
`choose_inter_mode` / `code_leaf` (6.1 / 5.5 %: ~590 and ~450 instructions of decision glue per
macroblock), CABAC macroblock and residual writing (3.8 / 3.9 %), the static-skip SAD test
(`residual_skip_views` 3.4 % + its kernel 3.1 %); HEVC Default `code_residual` 12.6 % (the
trellis, inlined) plus its rate model ~7 %; HEVC Faster `code_residual` 7.3 % (the SAD zero path
of 2.2M transform blocks), CABAC transform-tree writing 7.3 %, deblocking edge derivation inside
`code_picture` 3.9 %; VVC both rungs the 32x32 forward (`staged32_bounded` 3.3 / 5.1 %),
`quantize_rect` (trellis inlined) 6.1 / 3.9 %, coefficient pricing walks 5.5 / 4.9 %.
Jetson pcsample (crowd, 90 frames, CBR 600) agrees: VVC Fast `staged32_bounded` 6.1 %; H.264
Veryfast and HEVC Faster have no item above 4.2 %, and border extension plus input reading
(`readv`) take 3-6 % of H.264 Veryfast.

**Landed** (each exact: `preset_identity.py` 306/306; unit tests and clippy of the crate on the
box; 0 outlined SIMD functions; nc-dsp untouched, so no checkasm; vvc-v1 conformance 226/226 for
the walk shared with the decoder; x86 instructions against the commit before):

| commit | change | HEVC Faster | VVC Default | VVC Fast |
|---|---|---:|---:|---:|
| e390a0981 | VVC coefficient writer walks the source grid (`SourceLevels`, as pricing; no `i32` grid cleared per block); `recon::store` copies through the shared `copy_rect` | 0 | -0.51 % | -1.55 % |
| 2cee17102 | VVC writer bins inlined into the walk; split direction context by log2 ratios, no division | 0 | -0.18 % | -0.33 % |
| 74d92f1ed | HEVC TU16 chroma check reads four 8x8 quadrant statistics once (two `variance_8x8_row` per plane; their SSEs sum to the 16x16 bound's) | -1.39 % | 0 | 0 |
| all | against 979155b14 | -1.39 % | -0.69 % | -1.87 % |

H.264 Default/Veryfast and HEVC Default: 0 (no change reached them; their streams and code paths
are unchanged).

Jetson (paired cycles, 7 rounds alternating order, crowd / bodycam / static 150-frame copies,
90 frames, CBR 600, key period 300; median of per-round ratios, rounds worse):

| rung | crowd | bodycam | static |
|---|---:|---:|---:|
| VVC Fast (first two commits) | -1.29 % (0/7) | -1.17 % (0/7) | -1.75 % (0/7) |
| VVC Default (first two commits) | -0.79 % (0/7) | -0.91 % (0/7) | -0.88 % (0/7) |
| HEVC Faster (TU16 check) | -0.64 % (0/7) | -1.00 % (0/7) | -1.24 % (0/7) |

Reverted: f90f132d9 inlined VVC's coefficient `contexts` (3.4M calls) and `MotionGrid::mv_at`
(5M calls): x86 -0.56 % / -0.60 % (Default / Fast), but on the Jetson, paired against its
parent on the same base, VVC Fast crowd +0.46 % cycles (7/7 rounds worse), bodycam +0.21 %
(7/7), static -0.55 %; Default -0.07 / +0.11 / -0.29 %. Why it is slower there is not known
(instructions -0.3..-0.9 %).

The landed bundle (f90f132d) against 979155b14, H.264 Veryfast as a check of code it does not
change: instructions identical, cycles +0.44 / +0.19 / +0.52 % (6/7, 6/7, 7/7 rounds worse).
That build also carries other agents' nc-dsp commits (AV1 decoder NEON) between the two bases,
so the H.264 drift is layout, not this work; not investigated further.

**Short of the 5 % target, and why.** The profiles hold no large avoidable item: every big
self cost is either a kernel already at the work its data implies (HEVC/VVC 32x32 forward: AVX2
runs its columns as a paired `vpmaddwd` matrix product, ~7,000 instructions a call; NEON's 32-bit
butterflies are cheaper than a lane-MAC matrix; a 16-bit-lane butterfly overflows, as rows reach
32640), real syntax work (CABAC writing, trellis and its rate models), or decision glue already
cut in earlier passes (H.264 per-macroblock engine glue ~1,500 instructions; deblocking strengths;
the static-skip test). H.264 Veryfast's largest single items are 4 % or less of the encode on
both machines.

**Measured or examined and not done:**
- VVC 64x64 inverse scratch fills (`add_large`, `vvc_tx64::inverse`): 0.6 % of VVC Fast in
  callgrind, but callgrind counts memset bytes; ~18 KB of stores per coded 64x64 block.
- HEVC `coded_sub_blocks` (0.85 % of HEVC Faster, out of line, ~29 instructions per 4x4
  sub-block test): a raster OR pass would save perhaps half.
- VVC per-unit `level.to_vec()` in `encode_block` (~40k mallocs per 61 frames, ~0.6 % with
  `free`): needs a frame-level level store like HEVC's `LevelStore`.
- Border extension (`Plane::extend_border_rows`): two libc fills per row plus whole top and bottom
  rows; 0.45 % of H.264 Veryfast on x86, but 2.6-3.2 % of Jetson pcsample samples (analysis input
  and reference recon). Shared by every codec; not attempted (sizes are what motion compensation
  may read; the 2026-11-09 attempt to shrink the fill broke conformance).

**What is left** (not started): the remaining cuts are each 0.3-0.9 % (the three above, VVC
`Allowed::of` recomputed per planner visit (2.5M calls, 0.8 %), HEVC `code_residual`'s zero path
view set-up (2.2M transform blocks)); none is large enough to change a rung's ladder spacing alone.

## Jetson-first encoder pass: NEON tiers against their AVX2 family (2026-11-20)

Branch `jetson-enc`, data `~/nanocodec-data/work/jetson-enc/` (PC) and the same path on the
Jetson: `jprof.sh` / `agg.py` (pcsample profiles summed over clips), `xprof.sh` (x86 callgrind),
`cmp.py` (Jetson share against x86 share, names folded across ISA tiers and kernel families),
`table-head.txt` / `table-top15.txt` (all twelve rungs), `bench-ratio.txt` (per-kernel
`nc-checkasm --bench` time, Jetson NEON over 5950X AVX2), `jbuild.sh` / `jpair.sh` / `final.sh`
(Jetson builds of the worktree, 7-round paired cycles, identity). Goal: find encoder kernels that
are relatively slow on the Jetson (scalar or generic where x86 has a family kernel, weaker NEON
technique) and fix them exactly.

**Method.** Head 0a7d849f, the Default and fastest rung of each codec (H.264 Veryfast, HEVC
Faster, AV1 Veryfast, VP9 Veryfast, AV2 Faster, VVC Fast), crowd / bodycam / static 720p, 90
frames, CBR 600, key period 300. Jetson: pcsample of the release build (cycles), 6-37k samples a
rung. x86: callgrind of a `profiling` build on the PC (AVX2, `NC_DSP_ISA=avx2`), instructions, same
clips. A cycle share against an instruction share mixes IPC into the ratio, so the decisive
signal is the kernel bench: Jetson/x86 time per call has median 3.3 over 1104 kernels; NEON
against AVX2 at half the lane width lands near 5-7; 8x and above marks a NEON kernel that is
weak for its family.

**What is hotter on the Jetson.** Items at >= 0.7 % of a Jetson rung and >= 1.9x their x86 share
(the rest of the top 15 of every rung sits within 0.5-1.8x):

| item | rungs | Jetson / x86 share | kernel bench Jetson/x86 | verdict |
|---|---|---|---|---|
| HEVC/VVC `hevc_quantize_from` / `vvc_quantize_from` | HEVC, VVC all | 1.7-3.0 % / 0.9-1.4 % | 7.5-9.7x | generic 4-lane i32; **fixed** (below) |
| HEVC/VVC `staged16_bounded` (16-point forward) | HEVC, VVC all | 1.9-3.8 % / 0.65-1.7 % | 4.2-4.4x | AVX2 pairs `vpmaddwd` columns; NEON 32-bit butterflies; ledger: a NEON lane-MAC matrix costs more (no 16-bit pair dot on NEON) |
| `sad_quads_8x8_row` | H.264, VP9, AV1, HEVC | 0.8-3.4 % / 0.4-1.5 % | 0.9x (8x8), 2.6x (16x16) | kernel fine in isolation; encode cost is reference-cache misses (ledger 2026-11-10 attempts) |
| `sse_8x8_row` | H.264, HEVC, VVC | 1.0-2.8 % / 0.5-1.4 % | 1.3x | dot-product kernel (2026-11-17); same cache effect |
| HEVC/VVC four-tap chroma MC (generic `separable_w8/16`) | HEVC, VVC | 0.8-1.7 % | 9-11x (`hevc_chroma_2d`) | tried, not landed (below) |
| VP9 Default `forward_32_bounded`, AV2 forward DCTs | VP9, AV2 Default | 9.8 / 10.7 % vs 5.6 / 6.7 % | 6.2-7.8x | width ratio: VP9 is already the shared 16-bit driver; AV2's AVX2 forward is `vpmaddwd` pairs, which NEON has no instruction for (ledger: signed-byte planes +4.4 % cycles) |
| VP9 MC convolve, VP9 loop filter | VP9 | 7.3 / 3.4 % vs 3.8 / 1.9 % | MC 7.5-8x | dot-product MC already; about the width ratio |
| `Planner::plan_node`, `preanalysis::analyze`, `frame_plan_with_rc_key`, `encode_frame` | all | 0.7-1.4 % vs 0.1-0.7 % | - | engine glue / whole-frame passes: different inlining and memory-bound per-frame work, not NEON tiers |
| libc `read` (input) | all | 1.1-3.7 % vs ~0.1 % | - | harness input (callgrind does not count the syscall) |

Other NEON kernels at 8x and above in the bench whose encode share is small: `av1_dequantize`
(9x, 0.75-0.95 % of AV1 on the Jetson: the generic 4-lane kernel; a 16-bit route like the
quantiser's would save perhaps 0.15-0.3 %), `variance` / `variance_energy` / `block_sums` at 4x8
and 4x16 (10-18x, not in any profile), `hevc_inverse_add_dc` 16x16/32x32 (10-15x, not in the
encoder profiles), `av2_inverse_dct` 32x32 (9.2x, 1.6-2.5 % of AV2: the same missing pair dot).

**Landed: NEON HEVC/VVC `quantize_from` on eight 16-bit lanes** (`codec_txfm/neon.rs`). One
`umlal` per half forms the 32-bit numerator straight from the 16-bit magnitude, a saturating
narrow returns the level to 16 bits, and groups of eight at most the quantiser's largest zero
coefficient skip the products (the AV1 quantiser's skip). Exact by the ranges in its doc
comment; checkasm now also runs VVC's rectangular quantisers (QP to 63) on ragged lengths.
Kernel ns (Jetson, before the skip): 4x4 18.3 -> 13.7, 8x8 68.1 -> 45.2, 16x16 267 -> 173, 32x32
1068 -> 683. Paired Jetson cycles, 7 rounds, every round faster:

| rung | crowd | bodycam | static |
|---|---:|---:|---:|
| HEVC Faster | -0.92 % | -1.58 % | -1.54 % |
| HEVC Default | -2.04 % | -2.36 % | -1.57 % |
| VVC Fast | -1.33 % | -1.95 % | -1.21 % |
| VVC Default | -1.08 % | -1.30 % | -0.49 % |

The skip alone, 3 rounds on HEVC Faster: -0.65 / -1.29 / -0.79 %. x86 code is unchanged
(aarch64 only); the AVX2 tier still runs the generic i32 lanes without the skip (queued in the
ledger: x86's share is 0.9-1.4 %).

**Measured and dropped: four-tap chroma put on the dot-product passes** (patch
`chroma-c1.patch` in the data dir): one `sdot` per four outputs on the eight-tap family's gathers,
exact final-row loads, the vertical pass as the eight-tap `both`; V-only and compound stayed
generic. Checkasm and a minimal-window unit test passed, but against the quantiser commit,
paired 7 rounds: instructions -0.05..-0.53 %, cycles HEVC Faster +0.00 / -0.44 / +0.02 %, HEVC
Default -0.01 / -0.15 / -0.17 %, VVC Fast +0.02 / -0.02 / +0.43 % (7/7 worse on static), VVC
Default +0.21 / +0.12 / +0.16 %. Why the instruction cut does not reach cycles is not known
(the generic kernel's share was 0.8-1.7 %; its 9-11x bench ratio is on 2-D blocks).

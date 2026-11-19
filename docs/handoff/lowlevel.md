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

# Handoff: nc-dsp (SIMD kernels) and loop filters

Updated 2026-11-06 ~17:45. Owner: the kernels / loop-filter agent.
Conventions are in `docs/ARCHITECTURE.md`; procedures in `docs/PROCEDURES.md`.

## Kernels and SIMD status

Every kernel has a scalar reference and AVX2 (x86-64), NEON (AArch64) and
SIMD128 (wasm32) versions, checked bit-exact by `nc-checkasm` on all three
ISAs (`cargo run --release -p nc-checkasm`; NEON on the Jetson, SIMD128
under node via `tools/ci/wasi-run.mjs`). There is no AVX-512 path.

| Module | Kernels | Notes |
|---|---|---|
| `pixel/` | SAD (+4-candidate), SATD (4x4/8x8 Hadamard tiles), ME grid / scan kernels | wasm32 4x4 SAD deliberately uses scalar (faster) |
| `sample/` | 8x8 moments, 2x downscale, 8x8-quadrant SADs | pre-analysis |
| `mc/` | prediction: AV1 regular 8/4-tap, HEVC luma 8-tap / chroma 4-tap, H.264 6-tap + quarter averages / bilinear chroma | `Dsp::predict(Filter, …)` |
| `diff/` | residual, add-residual, variance, sub-pixel variance (libaom `svf`) | |
| `txfm/` | AV1 DCT_DCT 4–32 forward, inverse + add, quantise, dequantise | AV1 64-point is still **scalar in `nc-av1/src/dct_large.rs`** (AV1 agent owns it) |
| `codec_txfm/` | HEVC DCT 4–32 + DST 4x4, HM quantiser, scaling; H.264 4x4/8x8, Intra16x16 DC Hadamard, quantise/scale | |
| `cdef/` | AV1 CDEF block filter (8x8 / 4x4), direction search (`cdef_find_dir`) | `CdefSource`: padded 16-bit plane |
| `sao/` | HEVC SAO edge-offset statistics and apply | |
| `deblock/` | H.264 luma/chroma edges; HEVC luma/chroma edges | one lane per line; decisions as 0/1 masks |

## Measured numbers

**Kernels vs SVT-AV1's own code** (`tools/bench-svt/run.sh`, `ASM.md`; ratio > 1 means we are slower):

| Kernel | x86 | Orin |
|---|---|---|
| SAD 16x16 / 64x64 | 1.03× / 1.27× | 0.98× / 0.99× |
| AV1 8-tap 2-D 16x16 / 64x64 | 1.22× / 1.42× | 1.48× / 1.40× |
| forward DCT 8x8 / 32x32 | **0.52×** / 2.03× | 1.15× / 1.07× |
| inverse DCT + add 8x8 / 32x32 | 1.01× / 2.42× | 1.61× / 2.53× |
| quantise 32x32 | 1.31× | 1.07× |
| sub-pixel variance 16x16 | 1.24× | 2.86× |

**Loop filters**, callgrind instructions per inter frame (crowd 720p, intra period 300; AV1 q180, HEVC/H.264 QP36). The budget for SVT-class speed is ≤ 10M per codec:

| Codec / filter | Scalar original | After `c8a2cf5` / `4aa46d8` / `ca4e168` | After `5c2927a` |
|---|---|---|---|
| AV1 CDEF | ~362M | ~52M | **18.5M** |
| HEVC deblock + SAO | ~160M | ~36.5M | **20.8M** |
| H.264 deblocking | ~44M | ~9.4M | ~9.4M (within budget) |

All of these changes were byte-identical, verified by stream compare and the conformance matrix.

## Known gaps / next steps (in value order)

1. **AV1 CDEF (18.5M) and HEVC deblock + SAO (20.8M) are still about 2× over the 10M budget.** Re-profile at HEAD for the split before choosing what to attack.
2. **32-point transforms are about 2–2.5× slower than SVT** on x86, and the inverse 32x32 on the Orin too. dav1d uses 16-bit intermediates where the range allows.
3. **NEON prediction is about 1.4–1.5× slower than SVT.** SVT uses a NEON dot-product path on the Orin (`neon_dotprod`).
4. **NEON sub-pixel variance is 2.9× slower.** NEON inverse 8x8 is 1.6×.
5. **AV1 64-point DCT** (scalar, about 22M per frame) needs coordinating with the AV1 agent: either they SIMD it, or it moves into `nc-dsp/txfm`.
6. **Kernel timings in `ASM.md` predate the HEVC odd-part (`9704b76`) and loop-filter round 2 (`5c2927a`) changes.** Re-run `tools/bench-svt/run.sh` on a quiet machine.

## Gotchas

- **Closures inside `#[target_feature]` kernels lose the target feature** (`array::map`, `bool::then`, `array::from_fn`). Use `#[inline(always)]` helper functions instead.
- **Branch-free lane decisions:** with only lane-wise arithmetic, a compare is `min(max(b − a, 0), 1)` and a select is `old + mask·(new − old)`.
- **Bounds checks per tap dominated the first SIMD CDEF.** Slice one window per block and index it with constants.
- **Each backend's scalar code is the semantic reference.** Prove byte-identity on real streams (5 quick clips, several QPs and intra periods) and with `tools/ci/nanocodec_conformance.sh`, not just with checkasm.

## Where things are

- **Build dir:** `~/nanocodec-data/targets/filters` (my builds; safe to delete).
- **Worktree:** none left. Create `~/nanocodec-data/worktrees/dsp` for new work.
- **Jetson:** the copies used for NEON checks and timing were removed. Recreate them under `/home/mark/nanocodec-tools/src/<name>`.

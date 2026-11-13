# AV1 inverse transform screen: fixed extent did not improve time

Date: 2026-11-13. Investigation only; no production kernel change or adoption.

## Evidence scope

Runtime source is `b892f28c`. Both screens reused its completed **gate-profile** nc-dsp/nc-common rlibs, linked into a standalone opt-level-3, panic-abort probe. These are not production release measurements; release confirmation would be required before adopting a positive candidate. No new Cargo or whole-CLI build was run.

Reference: BSD-2-Clause dav1d 1.5.4, pinned under `~/nanocodec-data/anchors/x86_64/src/dav1d-1.5.4`, linked from `anchors/x86_64/build/ffmpeg-n8.0.1/dav1d/lib/libdav1d.a`. The directly called symbols are `dav1d_inv_txfm_add_dct_dct_{4x4,8x8,16x16,32x32}_8bpc_avx2` and `dav1d_inv_txfm_add_adst_adst_{8x8,16x16}_8bpc_avx2`.

Our side includes public `Dsp::av1_inverse_add` validation and dispatch; dav1d is a direct kernel call. Our coefficients are column-major i32; dav1d consumes and clears equivalent i16 coefficients, with its EOB argument equal to our EOB minus one. Both timed arms include the same i16 scratch reset and 1024-byte destination reset. Buffers are aligned and padded, with stride 32. Thus these are matched call-boundary measurements, not isolated arithmetic costs.

## Initial twelve-fixture screen

Each fixture compared the complete destination buffers exactly before timing. Coefficients are deterministic DC-only or full small values. This limited oracle is not broad scalar/checkasm coverage. Five alternating rounds of 50,000 calls ran on reserved core 14; instructions are Callgrind 102-minus-2 call slopes. Hardware cycle counters were unavailable.

| Side | Transform | Input | Our ns | dav1d ns | Time ratio | Ir ratio |
|---:|---|---|---:|---:|---:|---:|
| 4 | dct | dc | 25.610 | 12.604 | 2.032 | 3.458 |
| 4 | dct | full | 33.556 | 18.444 | 1.819 | 2.591 |
| 8 | dct | dc | 28.447 | 15.479 | 1.838 | 3.168 |
| 8 | dct | full | 49.251 | 34.473 | 1.429 | 2.294 |
| 16 | dct | dc | 46.281 | 22.612 | 2.047 | 2.391 |
| 16 | dct | full | 104.382 | 80.182 | 1.302 | 1.493 |
| 32 | dct | dc | 68.276 | 40.468 | 1.687 | 1.932 |
| 32 | dct | full | 572.908 | 321.320 | 1.783 | 1.789 |
| 8 | adst | dc | 58.171 | 39.764 | 1.463 | 2.592 |
| 8 | adst | full | 59.810 | 39.833 | 1.502 | 2.576 |
| 16 | adst | dc | 161.525 | 93.299 | 1.731 | 2.287 |
| 16 | adst | full | 160.268 | 91.725 | 1.747 | 2.285 |

These identify leads, not production gains. The 16x16 full DCT ratio of 1.302 is borderline, not strong evidence beyond a 1.3 threshold. The larger concrete gaps are full 32x32 DCT and 16x16 ADST. Public wrapper self-cost is approximately 118 instructions per full 32x32 call and 156 per 16x16 ADST call, versus complete measured costs of about 8,025 and 2,705 respectively; the kernel dominates both gaps.

## Bounded candidate and negative result

The existing full-size `Dsp::av1_inverse_dct_add(DctSize::N32, ...)` reaches `txfm::avx2_inverse::inverse_32`, whose extent is constant 32. The current general AV1 entry sends full 32x32 DCT through `inverse_32_sparse` with a runtime extent. The experiment called both existing entries from the same frozen rlib: no extracted substitute, arithmetic rewrite, or production dispatch change. The full small-coefficient fixture matched the existing path and dav1d exactly.

Five rotating rounds of 200,000 calls, pinned to reserved core 14:

| Entry | Median ns/call | Instructions/call |
|---|---:|---:|
| Current public AV1 path | 550.171 | 8029.10 |
| Existing constant-32 path | 555.971 | 6871.63 |
| Direct dav1d AVX2 | 306.653 | 4488.97 |

The constant-extent path reduced instructions by 14.42% but its median time increased 1.05%. **Not adopted:** there is no meaningful per-call time gain. The comparison includes the different public wrappers, so the instruction reduction is not attributed entirely to the kernel. No further transform variant or release build was justified by this result.

Both our AVX2 code and dav1d already use sixteen i16 lanes per YMM and 8x8 half-register transposes. Dav1d explicitly schedules odd/even 32-point halves (`itx_avx2.asm:4203`) and its 16x16 ADST keeps a packed register layout (`:2643`). The generic Rust graph and its retained sparse/guard control produce substantially more spill/control work. Replacing that scheduling would be a separate, larger experiment; this screen does not establish that such a rewrite would win.

## Reproduction and provenance

Initial artifacts: `~/nanocodec-data/work/astra-av1-itx-probe/{main.rs,measure.py,results.json,manifest.json,REPORT.md}`. Candidate artifacts: `~/nanocodec-data/work/astra-av1-itx-trial/{probe,measure.py,results.json,baseline32.asm}`. Standalone probe source: `~/nanocodec-data/worktrees/astra-av1-itx-route/crates/nc-dsp/examples/itx_route_probe.rs`. No raw video artifacts.

SHA-256:

- `/home/mark/nanocodec-data/work/astra-av1-itx-probe/probe`: `141262fe9315e05e24f594b756d4ced75c071c6f30d79b5122011343ba79d67c`
- `/home/mark/nanocodec-data/targets/astra-av1-lr-whole/gate/deps/libnc_dsp-a7fe363077a1ee6c.rlib`: `a18d7fb230ad62b93932722c62815f5133bf5d63497920328dba495ed2e34b3c`
- `/home/mark/nanocodec-data/targets/astra-av1-lr-whole/gate/deps/libnc_common-65fcb5c3189f12bc.rlib`: `13f272b4a10a92ff9af4dce733f4c9eff4ccd4b8db088e3baa7622528dd9a9eb`
- `/home/mark/nanocodec-data/worktrees/astra-av1-itx-route/crates/nc-dsp/examples/itx_route_probe.rs`: `d462a146b27f9c426255e577d5534e1831173ecb9ded3a6b8cb79ff82d751d11`
- `/home/mark/nanocodec-data/work/astra-av1-itx-trial/probe`: `305d8c6ef41225bee8d99af74c8d046726351a02c749ac8a915942157cb1a1f6`

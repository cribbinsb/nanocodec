# AV1 warp NEON baseline: within the investigation threshold

2026-11-13. Decision: keep the current ordinary NEON warp kernel. All five measured phase fixtures are below the coordinator's 1.3x dav1d cycle threshold; this measurement does not justify another NEON port. No production kernel changed.

## Exact boundary and source

`warp_neon.rs` was copied byte-for-byte from runtime source `f64f57263336e0d42542618a7fd8f96cd49d9e8d`. The filter-table literal comes from the same source; its accessor retains the original checked phase-index arithmetic. The probe calls the copied kernel, including its existing extent checks, and normalizes its i32 output to i16. The reference calls the ordinary NEON symbols `dav1d_warp_affine_8x8_8bpc_neon` and `dav1d_warp_affine_8x8t_8bpc_neon` from the pinned dav1d static archive (`~/nanocodec-data/anchors/aarch64/lib/libdav1d.a`; BSD-2-Clause reference implementation in dav1d 1.5.4 `src/arm/64/mc.S`).

Both sides exclude source-window gathering and affine-model setup. The source window uses stride 32 and contains all taps; the dav1d pointer starts three rows and three columns into that window. For shear coefficients `(alpha,beta,gamma,delta)`, our horizontal phases are `(mx + 3*beta, alpha, beta)` and vertical phases `(my,gamma,delta)`. Compound output uses shift 7, single output shift 11 with byte clipping. Dav1d compound destination stride is eight i16 elements.

Single-reference comparison includes byte-to-i16 normalization on the dav1d side; the compound boundary is the cleaner performance comparison. These are complete 8x8 kernel-call results with those wrappers, not whole-decoder measurements or a general parity claim.

Before timing, 2,048 deterministic randomized source/phase comparisons pass (1,024 cases, both output types). Each timed phase/output fixture also checks the complete output against dav1d before its loop.

## Jetson cycles

Jetson Orin Nano / Cortex-A78AE, CPU 3, exclusive `jetson-timed.sh` lock held for six seconds. Three alternating rounds use hardware-counter slopes `(count(200000 calls) - count(100000 calls)) / 100000`; the table reports median cycles per call. Compilation used rustc 1.99.1, opt-level 3, one codegen unit, panic abort, generic AArch64 and `-C target-feature=-dotprod,-i8mm`. The reference entry points are ordinary NEON. Disassembly found no SDOT/UDOT/SMMLA/UMMLA in the probe.

| Phase | Output | Our cycles | dav1d cycles | Ratio |
|---:|---|---:|---:|---:|
| 0 | single | 556.299 | 484.864 | 1.147x |
| 0 | compound | 548.906 | 448.872 | 1.223x |
| 1 | single | 547.221 | 484.681 | 1.129x |
| 1 | compound | 543.846 | 448.830 | 1.212x |
| 2 | single | 550.563 | 484.973 | 1.135x |
| 2 | compound | 546.729 | 447.858 | 1.221x |
| 3 | single | 549.637 | 484.986 | 1.133x |
| 3 | compound | 545.164 | 449.145 | 1.214x |
| 4 | single | 552.551 | 484.427 | 1.141x |
| 4 | compound | 547.409 | 448.744 | 1.220x |

Single output is 1.129–1.147x dav1d cycles; compound is 1.212–1.223x. Instructions are about 2,419 versus 1,579 for single and 2,374 versus 1,470 for compound. The larger instruction ratio does not override the measured Jetson cycle result.

Phase fixtures `(alpha,beta,gamma,delta), mx, my`:

```text
0: (192,-384,256,128),      1536,-1024
1: (0,0,0,0),                0,0
2: (-512,768,-256,512),    -1024,2048
3: (768,-512,512,-768),     3072,-2048
4: (64,128,-64,192),         512,1536
```

## Artifacts and provenance

Host and Jetson artifacts: `~/nanocodec-data/work/astra-av1-warp-neon/{probe,manifest.json,counts.json,summary.json,measure.py,jperf.py}`. Source is retained in the private worktree under `crates/nc-dsp/examples/warp_neon_probe/`; it is not part of this docs-only change. No Cargo/CLI build or raw-video artifact was needed.

- Kernel SHA-256: `a2190c8f180a4708a7dd22c0c802b2ac66d289d5c9067758818e57672f7731b7`
- Probe SHA-256: `df5cf9847b20c2e75475226e4c882284cafe7e31b48cc8a4ebc8420fd9332bea`
- Reference archive SHA-256: `ca3b378a6f7e29a6af16a3c9953db6d7f17b0601b49e53c08a3f6eec4ec6be94`

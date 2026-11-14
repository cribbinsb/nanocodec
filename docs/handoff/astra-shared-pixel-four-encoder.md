# Shared pixel kernels: four-encoder profile follow-up

Disposition: no ordinary variance/SAD or measured sub-pel case exceeds 1.2× the best tested reference in this fresh sweep. No new candidate or whole-encoder trial. The already-landed sub-pel change and its six-codec effects remain recorded in [the adoption report](neon-subpel-paired.md).

The [four-encoder profiles](astra-four-encoder-profiles.md) include variance widths16/32/64, sub-pel widths16/32/64, hierarchical SAD x4 and scan16. Widths are identifiable in symbols; dynamic heights and phase frequencies are not. These tables cover representative rectangles without inventing a call histogram.

Source audit: pixel/neon.rs, pixel/neon_dotprod.rs, simd/neon_dot.rs and diff/generic.rs are byte-identical between the previous ordinary reference screen c76c8a2a and profiled a54cb042. Variance bodies differ only by replacing literal4 with the equal constant64/16. The current sub-pel body is re-extracted unchanged from the profiled source. Source/hash audit: work/astra-four-encoder-profiles/shared-source-audit.json. Previous [libaom/SVT ordinary, native hierarchy and composed scan baselines](astra-neon-diff-reference.md) therefore remain applicable as source-extracted kernel evidence.

The new probes link direct libvpx v1.16.0 NEON/dotprod symbols from the installed archive. Sub-pel has no separate dotprod export: its NEON wrapper uses the library runtime-selected variance implementation, initialized before checks/timing. Ordinary variance receives the same SSE-minus-squared-sum normalization on both sides. Sub-pel reports nc raw SSE/sum against normalized library variance interfaces; that extra reference arithmetic limits interpretation. No dispatch/geometry or whole-encoder timing claim.

Core3 under exclusive timing lock; three alternating C/2C rounds, median user-cycle slopes. Ordinary:96 fixtures over8 rectangular shapes, packed and1280 strides, random/extreme patterns; scalar plus both libvpx arms exact. Sub-pel:4096 all-phase fixtures per compact/image-stride oracle against scalar and five reference arms (libaom/SVT NEON+dotprod and libvpx NEON), plus4608 odd-height scalar fixtures per stride. Timing uses32 shape/phase pairs at stride1280.

## Ordinary variance and SAD

| Kernel | Shape | Current cycles | Best libvpx NEON/dotprod | Ratio |
|---|---|---:|---:|---:|
| var | 16×8 | 37.1 | 37.3 | 0.994 |
| var | 16×16 | 58.4 | 67.3 | 0.868 |
| var | 16×32 | 96.7 | 92.2 | 1.049 |
| var | 32×16 | 97.9 | 136.9 | 0.715 |
| var | 32×32 | 163.1 | 164.1 | 0.994 |
| var | 32×64 | 319.5 | 320.7 | 0.996 |
| var | 64×32 | 291.3 | 297.4 | 0.980 |
| var | 64×64 | 552.6 | 596.7 | 0.926 |
| sad4 | 16×8 | 64.8 | 65.7 | 0.987 |
| sad4 | 16×16 | 101.2 | 104.1 | 0.972 |
| sad4 | 16×32 | 170.1 | 171.0 | 0.994 |
| sad4 | 32×16 | 170.6 | 178.7 | 0.955 |
| sad4 | 32×32 | 315.5 | 324.7 | 0.972 |
| sad4 | 32×64 | 620.2 | 627.3 | 0.989 |
| sad4 | 64×32 | 565.9 | 582.1 | 0.972 |
| sad4 | 64×64 | 1143.5 | 1185.3 | 0.965 |
| sad | 16×8 | 34.8 | 32.4 | 1.074 |
| sad | 16×16 | 49.2 | 45.8 | 1.075 |
| sad | 16×32 | 81.1 | 76.4 | 1.062 |
| sad | 32×16 | 79.0 | 86.0 | 0.918 |
| sad | 32×32 | 139.7 | 138.3 | 1.010 |
| sad | 32×64 | 289.9 | 271.6 | 1.068 |
| sad | 64×32 | 257.0 | 252.8 | 1.017 |
| sad | 64×64 | 498.2 | 502.1 | 0.992 |

Worst var ratio across both strides and patterns: 1.049×.

Worst sad4 ratio across both strides and patterns: 0.994×.

Worst sad ratio across both strides and patterns: 1.096×.

## Fused sub-pel variance

| Shape | Phase | Current cycles | libvpx NEON | SVT dotprod | Current/best |
|---|---|---:|---:|---:|---:|
| 16×8 | 4,0 | 40.6 | 64.2 | 37.2 | 1.090 |
| 16×8 | 0,4 | 32.6 | 47.2 | 33.9 | 0.962 |
| 16×8 | 4,4 | 40.4 | 59.7 | 38.1 | 1.059 |
| 16×8 | 2,6 | 51.6 | 132.6 | 50.5 | 1.021 |
| 16×16 | 4,0 | 66.5 | 108.9 | 66.5 | 1.000 |
| 16×16 | 0,4 | 56.5 | 93.2 | 59.3 | 0.954 |
| 16×16 | 4,4 | 74.3 | 118.7 | 77.7 | 0.956 |
| 16×16 | 2,6 | 84.3 | 277.5 | 88.9 | 0.948 |
| 16×32 | 4,0 | 117.2 | 159.0 | 116.4 | 1.007 |
| 16×32 | 0,4 | 92.7 | 159.4 | 100.2 | 0.925 |
| 16×32 | 4,4 | 130.1 | 201.4 | 132.7 | 0.981 |
| 16×32 | 2,6 | 155.5 | 468.9 | 152.4 | 1.021 |
| 32×16 | 4,0 | 113.8 | 198.5 | 112.1 | 1.015 |
| 32×16 | 0,4 | 96.4 | 194.0 | 99.7 | 0.967 |
| 32×16 | 4,4 | 121.4 | 229.2 | 136.7 | 0.888 |
| 32×16 | 2,6 | 146.9 | 508.8 | 149.8 | 0.980 |
| 32×32 | 4,0 | 212.2 | 285.9 | 199.7 | 1.063 |
| 32×32 | 0,4 | 177.0 | 291.9 | 180.4 | 0.981 |
| 32×32 | 4,4 | 224.1 | 376.7 | 254.5 | 0.881 |
| 32×32 | 2,6 | 277.1 | 922.4 | 280.9 | 0.987 |
| 32×64 | 4,0 | 485.7 | 594.5 | 424.6 | 1.144 |
| 32×64 | 0,4 | 374.5 | 614.3 | 345.9 | 1.083 |
| 32×64 | 4,4 | 441.8 | 760.3 | 497.4 | 0.888 |
| 32×64 | 2,6 | 556.0 | 1840.9 | 551.4 | 1.008 |
| 64×32 | 4,0 | 407.4 | 527.9 | 373.9 | 1.090 |
| 64×32 | 0,4 | 336.6 | 574.0 | 353.6 | 0.952 |
| 64×32 | 4,4 | 408.7 | 736.4 | 431.9 | 0.946 |
| 64×32 | 2,6 | 541.9 | 1826.5 | 552.0 | 0.982 |
| 64×64 | 4,0 | 893.3 | 1117.5 | 753.7 | 1.185 |
| 64×64 | 0,4 | 674.7 | 1127.0 | 689.3 | 0.979 |
| 64×64 | 4,4 | 820.2 | 1496.3 | 849.4 | 0.966 |
| 64×64 | 2,6 | 1085.7 | 3631.9 | 1073.0 | 1.012 |

The older64×64 horizontal-half fixture was1.204× SVT; this fresh same-body sweep gives1.185× (893.3/753.7 cycles). It is not a stable >1.2× lead, and no horizontal schedule trial was opened. All measured sub-pel cases are at most0.817× libvpx.

Hierarchy/scan contracts are not interchangeable with ordinary SAD. Native SVT eight-candidate85-block hierarchy remains the exact fused comparator (current2193 vs2519 cycles on even rows); libaom/SVT scan/quadrant compositions are explicitly labelled in the prior report. A faster ordinary SAD call is not evidence of a faster hierarchy.

Artifacts: work/astra-shared-vpx-reference and work/astra-subpel-vpx-reference contain sources, build logs, exactness oracles, raw paired counters and summaries. Timing locks held10s and3s. Ordinary probe SHA25683f8b42e33ec2529317ad5f1e77f96d497a4003c74c84eb8e054f05b6f517fed; sub-pel probe5399c2d6a1d00002f2669ea78d6271bc3c89701856ad7c553ccec0e19d541b0a. Reference identity:

```text
fb142c584e738b1b22a62629d3b0ba32af62191af894ebd129464a3a0a88c955  /home/mark/nanocodec-data/anchors/aarch64/lib/libvpx.a
1024874c5919305883187e2953de8fcb4c3d7fa6
```

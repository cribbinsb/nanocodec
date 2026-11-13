# VP9 NEON loop-filter experiment (2026-11-13)

Baseline fea384fd; paired+mask candidate 17abee40; masks-only 717ae20d. Jetson A78AE profiling, fat LTO, one codegen unit. Probe calls the public DSP filter and resets a 64×64 source per iteration. Cycles per call are the minimum-counter slope between 10,000 and 20,000 iterations, three rounds each. This subtracts fixed startup but still includes buffer reset. libvpx 1.16 uses its direct NEON dual/single functions, so ABI/dispatch differs. All 90 input cases match baseline/candidate/libvpx checksums. Full NEON checkasm passes 991,682 cases.

| Width | Lines | Median candidate cycle change | Range |
|---|---|---|---|
| 4 | 8 | -3.71% | -10.15% to -1.03% |
| 4 | 16 | -1.64% | -8.41% to +6.76% |
| 4 | 32 | -8.74% | -18.78% to +0.44% |
| 8 | 8 | -4.28% | -8.48% to -0.84% |
| 8 | 16 | -2.34% | -13.01% to +7.33% |
| 8 | 32 | -11.82% | -20.82% to +9.20% |
| 16 | 8 | -6.81% | -8.09% to -3.22% |
| 16 | 16 | -10.93% | -18.46% to +14.80% |
| 16 | 32 | -19.25% | -22.31% to +16.94% |

Pairing regresses the half-flat/half-rough synthetic case because a paired group performs wide work for both halves. Width-16 mixed cases regress 10.7–16.9%. Uniform width-16 32-line patterns improve 18–22%. Existing eight-line calls improve consistently with native absolute differences and unsigned threshold comparisons (1–10%). Whole-decoder three-arm measurement below supports adopting pairing. The paired width-16 routine has a 1,168-byte stack frame.

Remaining structural lead from libvpx source audit: its 15-tap sum keeps input taps as bytes and uses UADDW/USUBW, then rounded narrowing (RSHRN); our generic `wide` eagerly widens the full input array and uses separate shifted saturating narrowing. A future measured trial should expose byte-to-word accumulation and rounded narrowing to avoid the 32 widened tap registers in the paired path. Also libvpx skips narrow/7-tap arithmetic when flat2 is all lanes. These are hypotheses, not measured wins.


Validation: native strict clippy nc-dsp/nc-checkasm all-targets passed; nc-dsp 194 unit tests passed, five ignored. AVX2 and NEON checkasm each passed 991,682 cases (seed 1592594996, iterations 1). ARM strict all-target clippy passed. Paired probe adds 15/16/17/24/31/32 line cases plus exact-footprint tests to exercise tails and paired groups. The scalar reference and public EdgeRun/Dsp signatures remain unchanged. Architecture-neutral mask fallbacks retain their existing instruction formulations; only NEON overrides use UABD and unsigned comparisons.

Evidence directory: `~/nanocodec-data/work/astra-vp9-neon-dual/` (host: `host-final.log`, `counts.json`, `edge-results.csv`; Jetson: `build.log`, `measure.log`, `decode-build.log`, `decode-counts.json`). Counter tuples are instructions then cycles. Remote source snapshots and fixed-copy binary stamps identify all arms.


## Whole public decoder: adopt paired groups plus native masks

Baseline fea384fd, masks-only 717ae20d, paired+mask 17abee40. Seven existing VP9 yardstick streams; the six crowd streams have 150 shown frames and the resize vector has 10. All three arms match the saved libvpx MD5 oracle for every stream. The standalone probe invokes exactly the CLI's public `decode_kept`/`shown_frame` path, with IVF input read into memory before decode. Counter runs discard output; identity runs stream YUV through a hash without writing YUV files. This measures the whole public decoder, not the all-codec CLI or isolated loop-filter stage. Same profiling configuration, core 3, three interleaved rounds in fixed baseline → paired+mask → masks-only order, minimum cycles/instructions per arm, exclusive Jetson timing lock. The order was not reversed or randomized, so residual temperature/cache/order bias is not ruled out; the reported percentages describe this protocol.

| Stream | Paired+mask cycles | Masks-only cycles | Paired+mask instructions |
|---|---:|---:|---:|
| crowd1080.3000k.ours.vp9.ivf | -6.23% | -2.71% | -1.22% |
| crowd1080.3000k.vpxgood.vp9.ivf | -4.14% | -1.91% | -1.12% |
| crowd720.1000k.svc-l2t1.vp9.ivf | -6.96% | -3.15% | -2.17% |
| crowd720.1000k.svc-l2t3.vp9.ivf | -6.93% | -3.03% | -2.22% |
| crowd720.1000k.vpxrt.vp9.ivf | -7.99% | -3.77% | -1.53% |
| crowd720.600k.ours.vp9.ivf | -7.68% | -3.41% | -2.35% |
| resize1080.vector.vp9.ivf | -8.29% | -3.87% | -0.90% |

Adopt pairing: every measured stream improves beyond the masks-only arm. Synthetic mixed-half regressions remain documented above. Per-edge parity with libvpx is not yet achieved for all cases: width16, 16 lines, vertical flat-step costs 774.07 baseline → 631.64 candidate cycles versus libvpx 528.61; vertical narrow-only costs 462.03 → 393.91 versus libvpx 457.10. Horizontal flat-step costs 630.40 → 554.61 versus libvpx 475.82. Those slopes include the buffer reset/public DSP call; direct libvpx has a different ABI, so they do not isolate arithmetic alone.

No decoder/EdgeRun signature change is required. The separate decoder driver's line-batching experiment remains dropped. Ask the decoder owner to rerun `vp9_dec_yardstick.py` on integration to update stage-level comparison with libvpx; this experiment makes no claim about that unmeasured combined integration stage total.

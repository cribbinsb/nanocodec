# Ideas backlog (coordinator's list, 2026-11-06)

Not yet done, roughly by expected value. Each item names the evidence or the
reason behind it. Measure before adopting: both PSNR-YUV and VMAF-NEG must hold,
on every codec the change touches.

## Compression: reach SVT M12 parity, then beat it

1. **Sub-pel step margin applied only when moving off zero (SVT style).**
   - Evidence: SVT's NEW vectors win at sub-pel level, and ours can't creep there.
   - Setting: `decision.subpel_move_bias_nonzero=1.0`. Being screened.
2. **Joint key-frame planning/CfL tuning.** Optional CfL and quantizer controls
   are landed0b7dee7 with exact old defaults and cross-ISA conformance. The
   AV1 TRAIN search is running; no default promotion yet. SVT M12 itself uses
   DC-only luma, so broader luma modes remain an additional experiment.
   - Evidence: keyframe quality carries forward, since 78–93% of P-frame area is skipped.
3. **The 4-frame effort cadence** (`decision.base_lambda_scale`). Extend it into each backend's skip and λ, not just the engine.
4. **AV1 CDEF with 2 strengths per superblock** (SVT level 9).
   An isolated uncompiled prototype is prepared in overnight-cdef; validate
   only after the current TRAIN search finishes. See handoff/av1.md.
5. **Investigate unaccounted coding bits:** the inspection residual is larger,
   but actual saved-stream P headers are112 bits vs SVT120–152 across the
   three diagnostic clips. Header syntax is not the demonstrated cause;
   investigate symbol-accounting estimates and entropy overhead instead.
   See docs/analysis/av1-vs-svt.md.
6. **Dead zone and coefficient shaving for H.264 and AV1.**
   - Evidence: the HEVC finding (954ad5e). openh264's dead-zone tables may drop texture the same way.
7. **Joint parameter search for every codec**, with the new protocol (≥12 TRAIN clips, 150 frames, PSNR + VMAF-NEG, ≤3% per-class guard, deterministic instruction cost). Presets fast/default/better are points on the front.
   - H.264 v2 improves natural full-VAL quality, but all three selections fail
     the clean-reference noise guard. A future study must include TRAIN noise
     constraints (best measured quality and common fixed-rate quality on both
     metrics), rather than selecting parameters against VAL failures. Do not
     use BD-rate on noise clips.
8. **Re-tune after each structural change:** parameters interact. For example, hevc-better p69 was tuned before the dead-zone change.
9. **Beat SVT on camera content**, once at parity:
   - a background long-term reference for static scenes;
   - better static detection (noise-aware);
   - cyclic-refresh AQ (SVT applies it in CBR only; it wasn't in our CQP comparison);
   - crowd and independent motion;
   - temporal denoise, experimental, only within the ~10% time budget.

## Speed

10. **H.264:**
    - apply the joint-search result (fewer operations);
    - a lighter analysis setting (9.5M vs openh264's ~6.8M for motion search and pre-analysis);
    - a fused per-MB residual/transform/quant kernel;
    - cheaper SATD paths for I frames.
    - Target ≤1.2× openh264. Wall time on the Jetson is the final judge.
11. **HEVC:**
    - predict all-zero TUs before the forward transform (60% quantise to zero);
    - SAO statistics in 8-bit lanes (~−5M);
    - residual writer cost.
12. **AV1:**
    - per-call kernel overhead;
    - CDEF batching (~−3M);
    - 32-point transforms (2× slower than SVT);
    - NEON prediction and sub-pixel variance gaps (`tools/bench-svt/ASM.md`).
13. **Engine:**
    - kernel call overhead (~100–150 instructions per call, ~45k calls per frame): resolve kernels per block, or batch the 4 sub-pel cross positions into one call;
    - analysis at ~9.5M per frame.

## Product features (planned, not started)

14. Hierarchical-P (L1T2/L1T3) with a QP cascade, and per-layer effort.
15. LTR with ack/invalidate feedback, GDR intra refresh, keyframe on request, and the recovery-policy options (LTR-first / GDR-only / IDR-only for MoQ).
16. Real-time rate control: 1-pass CBR/VBV, frame-size cap, keyframe cap, frame-drop policy (switchable off), cyclic refresh, and changing fps/GOP mid-stream.
17. Per-frame metadata out of the encoder, plus a C API crate (`nc-capi`).
18. Subset decoders for the three codecs (sharing reconstruction), a browser
    demo and WASM speed targets. WASI SIMD128 CLI builds and cross-ISA
    bitstream/conformance cases are now validated; browser integration remains.

## Evaluation and tooling

19. Full main-suite and long-clip sweeps at the current tip. Run the sealed TEST split at the parity milestone.
20. SVT in real-time CBR mode (`--rc 1`, default layers) as a reference line.
21. Stream stats maps for H.264 (ffmpeg export_mvs, JM trace) and HEVC (HM trace or a small extractor), and the `nceval explain` drill-down tool.
22. 1080p and 5 MP compression checks (only speed has been measured there).
23. More drone and bodycam source material: inventory gaps.

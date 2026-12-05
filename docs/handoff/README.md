# Handoff notes

One file per work area (av1.md, hevc.md, h264.md, dsp.md, neon.md, analysis.md, eval.md).
Each agent updates its file before stopping: current state, measured numbers,
next steps, gotchas, and where its worktree/build dir is.

Latest continuation and experiment state: [overnight.md](overnight.md).

AV1 medium and VP9 fast speed loss 12-02..12-04 (bisect, per-function reading, the five trades with fast-loop figures, open items, the VP9 per-side border cut, cross-codec to-do): [av1-vp9-speed.md](av1-vp9-speed.md).

Source-history removal (reference validity from the reconstruction, step 1 landed; reviewer notes; step 2 next): [source-history-removal.md](source-history-removal.md).

VMAFx on the GPU (our patches, scoring servers, frame-0 fix, throughput and where the time goes): [vmafx-gpu.md](vmafx-gpu.md).

Long-held second reference for fixed cameras (`refs.second_hold`, reach per codec, usage and re-arm rules; fixed-QP gain vs CBR result): [background-reference.md](background-reference.md).

RTP transport (`nanocodec-rtp`: H.264, HEVC, VVC, AV1 with the Dependency Descriptor, VP9; CLI, C API, browser receiver; interop with GStreamer, Pion and Chrome over WebRTC): [rtp.md](rtp.md).

Psychovisual RD (`--psy-rd STRENGTH`, off by default: the engine's texture-energy term, the AC energy kernel, CLI / C API / browser / demo switch, per-tier CPU on-cost, measured metric effect): [psy-rd.md](psy-rd.md).

Quality under packet loss (closed-loop simulator `nceval.losssim`, `nanocodec session`, LTR / key recovery, start-up through loss): [loss-resilience.md](loss-resilience.md).

H.264 Fast preset, CAVLC verdict, rate-matched gap to openh264: [h264-fast.md](h264-fast.md).

Encoder entropy path vs kvazaar / SVT-AV1 / libaom / VVenC (cost per coded bit; AV1 coefficient-walk port shelved: x86 -1..-2%, Jetson not faster): [entropy-cost.md](entropy-cost.md).

H.264 Fastest preset (CAVLC writer, 16x16-only and DC-only P-intra levers, bundles against x264 ultrafast): [h264-fastest.md](h264-fastest.md).

HEVC Faster preset (levers, bundles, stage profile against SVT-AV1 M13): [hevc-faster.md](hevc-faster.md).

VP9 Faster and Fastest presets (levers, bundles, verdict against libvpx rt 9): [vp9-faster.md](vp9-faster.md).

Chroma policy (one luma/chroma balance for every codec; reference-encoder survey, gaps, screens): [chroma-policy.md](chroma-policy.md).

Zero-trial split selector (`planner.split_selector`: the planner's leaf-vs-split bias shifted by a fit to the RD partition search's verdicts; labels, feature ranking, per codec x preset results): [planner-selector.md](planner-selector.md).

Trellis quantisation (shared RDOQ core, AV1/HEVC rate models): [trellis.md](trellis.md).

Mode decision exact speed-ups (WindowVariance, AV1 MV pricing, profile of the decision, what was tried): [mode-decision.md](mode-decision.md).

Fast-rung mode decision: stage profile and decision-change rates per rung, VP9 bilinear refinement gate, gates that do not pay: [fast-decision.md](fast-decision.md).

Polish sweep (small exact cleanups, shared CABAC encoder, what was dropped and why): [polish.md](polish.md).

Block AQ (per-block QP per codec, variance and persistence terms, AV1 texture-smoothing diagnosis): [block-aq.md](block-aq.md).

AV1 film grain synthesis (experimental, off; crops and verdict): [av1-grain.md](av1-grain.md).

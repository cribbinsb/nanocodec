# Status (updated 2026-11-07 ~08:38)

Read with `docs/PROCEDURES.md` (how), `ENCODER_PLAN.md` (why), `CLAUDE.md`
(rules). Per-area detail and next steps are in `docs/handoff/<area>.md`; the
AV1 gap diagnosis is in `docs/analysis/av1-vs-svt.md`; the full list of
next ideas is `docs/IDEAS.md`. Branch:
`phase0-harness`.

## Overnight continuation

Current evidence and live jobs: `docs/handoff/overnight.md`. The actual-rate
cap is enforced throughout evaluation; TEST remains sealed. The user requests
measured speed/PSNR/VMAF tradeoffs, including approximate early exits and joint
threshold tuning. Exact equivalence is useful, not an optimization requirement;
bitstream conformance and decoder/reconstruction agreement remain mandatory.

Fresh default comparison: five natural clips,150 frames,10-second GOP,
all clips reliable for both metrics, actual source/2 bitrate caps, every stream
independently decoder-gated. This is a descriptive quick comparison, not full VAL.

| Codec | Reference | PSNR-YUV BD-rate | VMAF-NEG BD-rate |
|---|---|---:|---:|
| AV1 | SVT M12 RTC | +9.74% | +2.71% |
| HEVC | SVT M12 RTC | +3.77% | +12.34% |
| H.264 | OpenH264 baseline | -11.36% | -22.07% |

Frozen5154b1c defaults; later exact speed changes preserve these streams.
Evidence: external `work/overnight/reference-refresh/report-coverage.json`.

Native Jetson speed still misses the reference targets. Before the newest
HEVC work, matched-rate bodycam/crowd CPU was2.85x/2.05x SVT M12. Integrated
transform bounds save a measured3.21%/2.55% versus the preceding optimized
build. The new dot-product subpixel kernel independently saves HEVC5.91%/5.66%
and AV1 7.02%/6.28%, five paired300-frame runs, identical streams. A combined
all-codec timing run is active; do not multiply independent measurements into
an asserted total. H.264 previously required1.14x/1.43x OpenH264 CPU before
its latest caches and subpixel kernel. Full ARM workspace tests/lint pass.

Optional quality presets now include local CDEF and the source-correct motion
walk. The walk improves supported VAL by1.62% PSNR/1.31% VMAF, with unchanged
noise curves but more instructions. Stronger noise-adaptive CDEF improves
full TRAIN by2.25%/1.41% at+.29% instructions, but fails held-out VAL:
static-class PSNR/VMAF regress6.75%/4.35%; overall-.70%/+.61%. The earlier
local CDEF preset remains better validated; the stronger setting is not promoted.
It preserves the prior local CDEF noise curves, including the disclosed
-0.0099dB TRAIN exception. No default quality change is claimed.

Tunable AV1 pre-transform skipping, HEVC column thresholds and sampled SAO
are integrated, with original behavior as defaults. Joint32-trial AV1 and
HEVC studies are active on15 natural+6 noise TRAIN clips. Noise-report mode
retains explicit losses alongside the original strict guard status; it does
not silently call a tradeoff guard-passed. Bounded/categorical domains and
seed/binary hashes are recorded.39 evaluation tests and11 subtests pass.

Earlier AV1 search was stopped at47 COMPLETE/25 FAIL, not100 completed;
its frozen results remain separate from these new studies. The H.264 v2
quality presets remain experimental because their clean-noise guard failed.

## Decisions so far

- Language: Rust workspace, maintained only by AI.
- Codecs: H.264, HEVC and AV1. EVC was rejected.
- Bitstreams are strictly conformant.
- Live camera input: no scene cuts, no slices, frame-level resilience.
- **SVT-AV1 M12 `--rtc` is the primary guide and bar.** Reach rough parity first, then improve.
- Motion estimation follows SVT's design.
- Noise is removed, not reproduced.
- 720p30 is the main operating point; intra period 2–15 s.
- Anchors: openh264-baseline (the bar) and openh264-high; SVT M12/M13 as reference lines.
- **Heuristics are registered parameters,** tuned jointly by multi-objective search on TRAIN and validated on VAL. TEST is sealed.
- Changes are adopted only if both PSNR-YUV and VMAF-NEG hold.

## Measured anchor facts (720p30)

- **SVT M12:** about −49% BD (PSNR-YUV) vs openh264-baseline, at 1.24–1.65× its CPU (PC and Jetson); −43% at 360p.
- **Jetson single core, SVT M12:** about 10.5 ms/frame at 720p, 20–31 ms at 1080p, 48–74 ms at 5 MP.
- **openh264-baseline:** about 7.2 ms/frame on the Jetson at 720p; 44.3M instructions/frame on crowd, QP 36 (P frames 41.1M).

## Historical comparison (quick suite, 10 s IP; official harness unless noted)

The table predates strict actual-rate filtering; retain it for provenance.
Read-only capped reanalysis gives AV1 +30.0% PSNR / +4.2% VMAF-NEG and HEVC
−6.4% / +8.1% against SVT M12. Fresh capped sweeps remain the acceptance
standard; historical broad fixed-QP screens do not establish legal-domain
quality gains.

| Codec | Compression | Speed |
|---|---|---|
| HEVC | **beats SVT M12 on PSNR** (−7.7% at c7f19fd). VMAF-NEG +12.6% → about +8% with the dead-zone and shaving change (954ad5e, fast check). Tuned preset `presets/hevc-better.toml` (p69): a further −4.0% PSNR / −3.5% VMAF on VAL | ~125M instr per P frame; ~2.3× SVT wall time on the PC |
| AV1 | +31.9% PSNR / +4.2% VMAF-NEG vs SVT M12 (c7f19fd). Crowd at parity, bodycam/low-light behind | ~114–120M instr/frame (SVT 57M) |
| H.264 | −8.7% vs openh264-baseline | P frames 59M vs openh264 41M (1.44×); Jetson wall time 1.18× bodycam, 1.53× crowd |

## Why AV1 trails SVT (docs/analysis/av1-vs-svt.md)

At equal size, SVT spends its bits on prediction: NEW vectors on 3× our area, more skip, a better keyframe. That lets it run a finer base qindex, and its better references compound over the clip.

- **The nonzero sub-pel margin matters:** `decision.subpel_move_bias_nonzero=1.0` improves both metrics, at about 7% extra AV1 P instructions. It remains optional while joint tuning seeks a better trade-off.
- **Our keyframes need better partition/chroma decisions.** SVT M12 also uses DC-only luma, confirmed by source and saved-stream inspection. Optional broader luma modes are an additional experiment; CfL is a missing SVT tool. Engine intra planning is `planner.intra_plan`, but the unrestricted small-block experiment regresses crowd/bodycam.
- **No 4-frame effort cadence:** `decision.base_period`, `decision.base_lambda_scale`.
- **CDEF uses one strength per frame, not per superblock.**
- **Ruled out:** chroma QP, NEW pricing, skip margin.

## In flight

See `docs/handoff/overnight.md` for active sessions, frozen binaries,
experiments, measurements and next steps. Earlier work-area handoffs retain
historical results; the overnight log records the current continuation.

## Next after that

1. Land whichever engine changes hold (both metrics, all codecs).
2. AV1: CfL and measured intra partition planning; optional broader luma modes; per-superblock CDEF; investigate unaccounted coding bits.
3. H.264: validate the joint-search result on VAL; lighter analysis. Fused per-MB transforms and quantisation are already landed.
4. HEVC speed: predict all-zero TUs; SAO cost.
5. Official sweep on the full main set. Run the TEST split at the parity milestone.
6. Not started:
   - hierarchical-P and temporal layers;
   - LTR, intra refresh, the feedback API;
   - real-time rate control (CBR/VBV, cyclic refresh);
   - subset decoders and browser WASM integration (WASI CLI builds are now validated);
   - the C API.

## Harness gotchas

- Results are keyed by a fingerprint of the binary and the clip, so rebuilding invalidates them. Measure your own build (`NC_NANOCODEC_BIN`).
- Disk guard: the work directory has a 100 GiB budget and 200 GiB must stay free.
- SVT needs `--rtc 1`. kvazaar needs `--no-bipred`. aomenc needs `--disable-warning-prompt`.
- BD-rate on synthetic-noise clips is meaningless; use best-quality and fixed-rate quality instead.
- Instruction counts are the reliable speed proxy on a loaded PC. Timing goes on the idle Jetson.

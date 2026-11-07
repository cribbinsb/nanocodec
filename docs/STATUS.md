# Status (updated 2026-11-07 ~06:29)

Read with `docs/PROCEDURES.md` (how), `ENCODER_PLAN.md` (why), `CLAUDE.md`
(rules). Per-area detail and next steps are in `docs/handoff/<area>.md`; the
AV1 gap diagnosis is in `docs/analysis/av1-vs-svt.md`; the full list of
next ideas is `docs/IDEAS.md`. Branch:
`phase0-harness`.

## Overnight continuation

Actual bitrate ceilings are now enforced in tuning, sweeps and reports
(7014bb6). The initial uncapped overnight study was retired without adopting
any preset. Its quality numbers, and older broad fastbd screens, must be
remeasured in the legal rate domain before use. Historical fixed-QP CPU
probes remain labelled as such; new cost QPs come from legal curves.

Current log: `docs/handoff/overnight.md`. Cumulative native Jetson results at77ed9b7
versus the starting2e1d875 baseline now show CPU-time geomean reductions of
**1.93% H.264, 1.89% HEVC, 6.49% AV1**, over bodycam_airport and
crowd_mot17_09. Five alternating paired runs,300frames, one pinned core,
fixed1.728GHz, legal actual bitrates; every output decoder/recon gated and
all before/after streams byte identical. These are same-stream speed gains,
not new compression gains or fresh speed comparisons against external anchors.

The selected new batch omits an extra NEWMV bound: that bound saves host
instructions but slows native AV1 by0.33%, so was rejected. The simpler batch
reduces host P instructions by5.80% AV1/2.31% HEVC/H264 unchanged beyond
previous accepted changes, at calibrated legal cost QPs. The selected batch is landed as77ed9b7 after full selected
host/cross/WASM/decoder checks, native workspace tests and NEON checks. Artifacts: work/overnight/native-final-summary.json,
native-free-final.json and combined-cost.json under the data root.

Subpel nonzero bias 1.0 improves official AV1/HEVC quality, but costs about
7%/5% more P-frame instructions. It remains an optional candidate preset;
quality defaults are unchanged. Richer AV1 keyframe intra prediction is
validated behind an off-by-default parameter; its earlier uncapped quick
quality screen is provisional and needs a capped rerun. The 100-trial H.264
TRAIN search v2 has completed100 valid trials on a frozen binary and capped
QPs. Full VAL confirms natural-clip gains for all three selections (balanced:
−14.5% PSNR / −12.6% VMAF-NEG), but each fails the predeclared clean-noise
guard. They remain experimental candidate files; no preset is promoted.
The tuner now supports clean-reference TRAIN noise constraints;34 Python
tests pass. The larger AV1 "header/unaccounted" inspection residual is not
a demonstrated header-size problem: saved-stream trace inspection finds
112-bit P headers vs SVT120–152. Optional CfL and quantization controls are landed as0b7dee7: host/ARM/WASM
tests and conformance pass, enabled streams match across ISAs, defaults stay
byte-identical. Host GOP300 overhead is0.125% disabled/2.14% with full CfL
search (GOP60 enabled9.8%). The AV1 TRAIN-only search was stopped at47 completed trials with no new
eligible point, to prioritize compiled implementation work. Its frozen
results are preserved; no100-trial completion or candidate promotion is
claimed. The NEON dot-product prototype is now undergoing validation.
TEST remains sealed.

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

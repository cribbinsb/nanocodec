# Handoff: tunable parameters and Pareto tuning

## Current protocol (supersedes historical instructions below)

See `docs/PROCEDURES.md` and `docs/handoff/overnight.md` for active searches.
Current acceptance uses full-frame pinned VMAF v1.0.16_3d0h and PSNR-YUV;
legacy NEG/subsampled curves below remain archival. Natural-only PSNR/MS-SSIM
screening may defer all-six clean-reference noise and V1 scoring to finalists,
under its own frozen identity. The user authorizes measured speed/quality
tradeoffs rather than an unconditional no-loss rule. Current HEVC search costs
are amortized GOP300 instructions, followed by Jetson timing for finalists.
Do not restart or delete historical studies using old resume recipes below.

## Update 2026-11-07

Use `docs/handoff/overnight.md` for the current study and job state. H264 v2
completed100 trials with source-capped scored curves and instruction QPs.
All three preselected candidates improve natural VAL BD but fail the original
clean-reference noise guard; no preset/default was promoted. Do not resume
that completed study under the changed tuner protocol.

New `--noise-guard` searches include all6 TRAIN noise clips. They are scored
against clean originals and never enter BD-rate. Feasibility requires no
loss in best measured quality or at baseline-covered pixel-rate-scaled
200/400kbps, for both PSNR-YUV and VMAF-NEG. Missing candidate coverage is a
failed trial. Natural class guards remain +3%; feasible trials are filtered
before Pareto dominance. Clean references and report logic are fingerprinted.
33 Python tests pass, including clean-reference selection and a trial whose
noise loss rejects it without changing its natural BD objectives.

The historical registry counts and pilot measurements below are archival;
use `nanocodec params` for the current registry and source-capped studies for
quality claims.

## What exists

- **Registry:** `crates/nc-encoder/src/params.rs` (a `pub mod`, so the exported `param_group!` macro's `$crate::params::…` paths resolve in backend crates).
  - `param_group!` (exported macro) declares a typed group: field, default, range, and a one-line doc of what raising it trades.
  - `ParamOverrides` lives on `EncoderConfig.params`, and `Encoder::new` validates it against the engine groups plus `CodecBackend::PARAM_SPECS`.
  - Groups are read once per encoder into plain `f32` fields, never in hot loops.
- **Registered so far:**
  - `planner.*` (11, `partition_plan.rs`);
  - `decision.*` (3, `decision.rs`);
  - `h264.*` (7, `nc-h264/src/backend.rs`): key-frame QP offset, Intra4x4 gate, split gate, sub-pel skip variance, 3 elimination thresholds.
  - `av1.*` (3, registered by the AV1 agent in 7424d66): `residual_rd_max_mv` (8), `skip_bias_pct` (60), `skip_bias_energy` (0.0625). Its fast check: `skip_bias_pct` 75 without the energy gate gave static −36 points but low-light +29, so class-wise results matter. The tuner reports BD per clip (`per_clip_bd` user attribute); a class-weighted or worst-class objective is a candidate extension.
  - Every migration was byte-compared with default parameters against the previous build (AV1, HEVC, H.264).
- **Not yet registered:** see the bottom of this file.
- **CLI:**
  - `nanocodec params` lists every parameter;
  - `--preset NAME` (files in `presets/`, built in), `--params FILE` and `--param name=value`, applied in that order, later settings winning.
- **Tuner:** `eval/nceval/tune.py` (Optuna 4.9, multivariate multi-objective TPE with a constraint). Redesigned after the pilot, on the coordinator's and Mark's instructions:
  - **Objectives, all against the encoder's default parameters:**
    1. BD-rate on PSNR-YUV;
    2. BD-rate on VMAF-NEG (libvmaf, every 3rd frame);
    3. **instructions per P frame** (callgrind: crowd_mot17_09 and bodycam_bc1, 13-frame minus 1-frame runs).
  - **Why instructions:** CPU time varied ×0.68–×1.15 for identical settings on the loaded machine, and the pilot's "×0.61" points cost ×1.05 in instructions.
  - **Constraint:** no content class may regress more than 3% on either metric (`MAX_CLASS_REGRESSION`). Infeasible trials can't reach the front.
  - **Proxy:** 15 TRAIN clips, 3 per class, distinct sources, sizes that are multiples of 8; 150 frames at the 10 s intra period (one key frame, 149 P frames); 4 QPs.
  - **Mechanics:**
    - up to 8 trials at once; reconstructions and streams deleted per point;
    - references cached in `tuning/refs`;
    - studies in `~/nanocodec-data/tuning/<study>.sqlite`, resumable;
    - `cost` subcommand: deterministic instruction cost of preset files.
- **Validation is through the full harness.** Presets live in `presets/candidates/` until validated, and `nanocodec-<codec>@candidates/<name>` runs our encoder with them. Their values go on the command line, so result fingerprints cover them. Run `nceval sweep --split val ...` then `nceval report`: PSNR-YUV, VMAF-NEG and XPSNR, every stream gated by the two standard decoders.

## Held-out rule (from Mark, strict)

- Search on the TRAIN proxy only.
- Choose presets from the Pareto front, then report their full-length VAL BD-rate beside the train number, so overfitting shows.
- TEST is sealed: `tune.py` refuses it. The coordinator runs it at milestones.
- VAL is slightly contaminated: `bodycam_airport` is in the quick suite and hand-tuning has looked at it. Treat VAL as optimistic.

## Pilot (HEVC, engine parameters) — study `pilot-hevc`

- **Old protocol:** 4 TRAIN clips × 60 frames, PSNR only, CPU cost.
- **Parameters:** 9 (planner ×7, decision intra gate and sub-pel bias); 100 trials.
- **Validation:** full harness on VAL (12 clips; `crowd_mot20_06` is 1884 wide, which HEVC rejected before odd-size support on 2026-11-08), 10 s intra period. BD-rate vs nanocodec-hevc defaults:

| Point | Train proxy (PSNR) | VAL PSNR-YUV | VAL VMAF-NEG | VAL XPSNR-Y | Instructions/P frame |
|---|---|---|---|---|---|
| p69 | −8.1% | **−4.0%** | **−3.5%** | **−2.9%** | ×1.048 |
| p85 | −8.6% | −3.1% | −3.3% | −2.7% | ×1.064 |
| p55 | −9.5% | −3.5% | −2.2% | −4.5% | ×1.074 |
| p67 | +1.9% | +2.1% | +1.0% | +1.9% | ×1.013 |

- **Findings:**
  - The gains hold on VAL at about half the train figure. The small proxy overstated them, which is overfitting or proxy bias.
  - No class regresses for p69 or p85.
  - The pilot's CPU axis was noise: no point is actually faster.
  - The common thread is `planner.lambda_scale` ≈ 6.7–7.4 with `planner.split_rate_factor` ≈ 3.6, i.e. far fewer splits.
- **Adopted:** p69 as the built-in preset `hevc-better` (`presets/hevc-better.toml`). The defaults are unchanged.
- **Reference,** same VAL run: svtav1-m12 needs +8.3% bits vs HEVC defaults on PSNR-YUV and −6.8% on VMAF-NEG; openh264-baseline needs +92%.
- **AV1 check** of p69's shared values (fastbd, quick clips, 150 frames, vs svtav1-m12; indicative only, the quick clips include a VAL clip):
  - PSNR-YUV +17.7% → **+14.7%**;
  - VMAF-NEG +6.0% → **+5.4%**.

  So the same planner and decision values also help AV1, by about 3 points. Not adopted for AV1 yet; that needs an AV1 VAL run. Files: `~/nanocodec-data/tuning/av1-check-{default,p69}.txt`.

## H.264 joint search — study `h264-v1` (new protocol)

- **Parameters:** decision ×3 and `h264.*` ×7 (gates, sub-pel skip, elimination, key-frame offset); 100 trials.
- **Protocol (tuner v2):**
  - 15 TRAIN clips (3 per class), 150 frames at the 10 s intra period, 4 QPs (24/28/32/36);
  - objectives: BD on PSNR-YUV and on VMAF-NEG (every 3rd frame) vs H.264 defaults, plus instructions per P frame (callgrind, crowd_mot17_09 + bodycam_bc1);
  - constraint: no class worse than +3% on either metric;
  - 8 workers; binary `targets/tuning/release/nanocodec` built at 9d1e330 plus the H264Params commit.
- **State when the session ended (2026-11-06 ~21:20):** stopped on the coordinator's order before any trial completed.
  - The anchor (defaults) was measured and cached in `~/nanocodec-data/tuning/h264-v1.anchor.json`: **64.2M instructions per P frame**.
  - The study holds 8 trials stuck in RUNNING (killed mid-trial). Optuna won't resume them.
- **To resume cleanly:** delete `~/nanocodec-data/tuning/h264-v1.sqlite` (keep the `.anchor.json`) and rerun the search command below. It recreates the study and reuses the cached anchor.
  - The anchor is only valid for the exact binary it was measured with: `~/nanocodec-data/targets/tuning/release/nanocodec`, built from 9d1e330 plus the H264Params commit (dbd4d8d content).
  - If that binary has been rebuilt from a newer tip, delete the `.anchor.json` too, and use a new study name.
- About 2–3 minutes per trial, 8 in parallel, so 100 trials take about 35–40 minutes.
- **Resume or inspect** (from `eval/`), using the same command to continue an unfinished study:

  ```sh
  python3 -m nceval.tune front --study h264-v1
  python3 -m nceval.tune search --codec h264 --binary ~/nanocodec-data/targets/tuning/release/nanocodec \
      --params decision.intra_gate_variance,decision.skip_no_refine_lambdas,decision.subpel_move_bias,h264.keyframe_qp_offset,h264.intra4x4_gate_satd,h264.split_gate_satd,h264.subpel_skip_variance,h264.eliminate_luma_8x8,h264.eliminate_luma_mb,h264.eliminate_chroma_ac \
      --trials 100 --workers 8 --study h264-v1
  ```

  The anchor (defaults) is cached in `~/nanocodec-data/tuning/h264-v1.anchor.json`. **Rebuild the binary only for a new study.** The anchor and the trials must come from the same build.
- **Then:**
  1. `write-presets` for 2 front points (cheapest feasible, best BD);
  2. validate on VAL with the harness, ≤8 workers, two points plus the default and the anchors:

     ```sh
     NC_NANOCODEC_BIN=~/nanocodec-data/targets/tuning/release \
     python3 -m nceval sweep --clipset ~/nanocodec-data/clips/main.json --split val \
         --encoders nanocodec-h264,nanocodec-h264@candidates/h264-X,openh264-baseline \
         --intra-period-seconds 10 --temporal-layers 1 --workers 8
     python3 -m nceval report --clipset ~/nanocodec-data/clips/main.json --split val \
         --intra-period-seconds 10 --temporal-layers 1 --anchor nanocodec-h264 \
         --metric psnr_yuv,vmaf_neg,xpsnr_y
     ```

  3. report train vs VAL side by side;
  4. adopt as `presets/h264-*.toml` and register it in `crates/nc-cli/src/params.rs` `PRESETS` only if it holds.

## Caveats / gotchas

- **The cost axis is now instructions per P frame** (callgrind on two clips, about 1 minute per trial). Wall time on a quiet machine is still worth a final check.
- **The proxy is 150 frames with one key frame**, against 300 in the real 10 s clips, so key-frame parameters (`h264.keyframe_qp_offset`) are still somewhat over-weighted.
- **BD-rate is against our defaults, not an external anchor.** Absolute positions come from the harness with `nanocodec-<codec>@<preset>`.
- **An earlier run hit a thread race** in the core pool (two trials on one core, truncated reconstructions). It's fixed with a per-call context manager, and failed trials are caught and recorded.

## Next steps

1. Register the remaining heuristics:
   - nc-av1: `RESIDUAL_RD_MAX_MV` and others (the AV1 agent has the recipe);
   - nc-hevc: SAO, key-QP offset, intra shortlist sizes;
   - loop-filter search effort.
2. (Done: the adapters take `@<preset>`.)
3. Run per-codec searches with backend parameters included, choose fast/default/better presets, validate on VAL, register them in `PRESETS` (`crates/nc-cli/src/params.rs`).

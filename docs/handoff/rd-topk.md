# RD trials over close candidates (`decision.rd_topk`)

Goal (Mark, 2026-11-09): a cheap version of full rate-distortion mode
decision. The engine ranks inter candidates on prediction cost (variance +
λ · estimated mode bits) and codes only the winner; x264 (subme >= 6) and
x265 (rd 3) code the best 2-3 candidates for real. Mark's idea: do that only
when the ranking is close, where it is most likely wrong.

**Status: rejected, not landed (coordinator, 2026-11-09).** Trials cost
about one block coding each, so the gain (consistent, every class, about
-0.6..-0.8% J_real at margin 1.02) cannot pay for the CPU at Fast's k 0.6
(J +4.1..4.2%) and only breaks even at Default's k 0.1 (AV1 +0.19%, HEVC
+0.01%). The mechanism costs +0.13..0.17% P instructions even when off, so
the default-off lever was not landed either. The code stays on branch
`rd-topk` (commits 86e03e28, 361742c9; based on 04ac9c3e, not rebased).

Worktree `~/nanocodec-data/worktrees/rd-topk` (branch `rd-topk`), targets
`~/nanocodec-data/targets/rd-topk*`, data `~/nanocodec-data/work/rd-topk/`
(`sweep/`: screen logs and JSON, `cpu*.jsonl` callgrind maps, `cpu.py`,
`bd.sh`/`bd2.sh`; `ident/ident.sh`: byte identity).

## Design

- `nc-encoder/src/rd_topk.rs`. The ranking (`decision.rs`, both the exact
  and the bilinear path) offers every ranked candidate to `Contenders`,
  which keeps the best `rd_topk` by ranking cost (the bilinear path's
  refined winner replaces its entry). After `choose_inter_mode`, if inter
  won and a runner-up costs at most `rd_topk_margin` × the winner's (and the
  winner at least `rd_topk_min_lambdas` λ per luma sample), each close
  candidate and the winner go through `CodecBackend::rd_trial`, and the
  lowest `distortion + λ · bits` is coded.
- `CodecBackend::rd_trial` / `SUPPORTS_RD_TRIAL`: code the block as
  `encode_block` would (prediction of all planes, transform, normal
  quantiser, reconstruction), write nothing, return SSE over all planes and
  estimated bits (mode + residual). Trials use the normal quantiser, so a
  winner-only trellis composes with them.
- Reuse: the engine tries the winner last; the backend keeps its last
  trial and `encode_block` writes it as it is when that vector is chosen
  (exact; -24..31% of the trials' cost).
- HEVC (`backend/rd.rs`): `predict_inter_cu` + `code_inter_residual` (the
  same function `encode_inter_cu` uses); levels stay in the level store
  only for the kept trial. Chroma levels are priced with the luma contexts
  (a chroma call de-specialised the shared estimator: +1.4% instructions
  with the trials off).
- AV1 (`backend/rd_trial.rs`): `code_planes`, shared with `encode_block`
  and never inlined (inlined into both callers, the plane coders were
  outlined: +0.2%); the per-block caches keyed by block (`cached_intra`,
  `tree_trial`) are cleared around trials. CDEF index bits are not priced;
  split-tree leaves are priced against the block's neighbour contexts.
- H.264, VP9, AV2: no trial yet (flag false; params are ignored).
- Fire rate: the CLI prints `rd_topk: ranked N fired M ...` to stderr.
- Off cost (rd_topk 1): byte-identical (5 codecs x 2 clips x (2 QPs +
  CBR)); P instructions +0.17% AV1, +0.13% HEVC (crowd09 + bodycam_bc1,
  `tune.instruction_cost`).

## Map (fixed-QP proxy-6, 60 frames, 4 QPs; BD = mean of PSNR-YUV and VMAF v1)

dCPU: callgrind P-frame instructions vs the same binary at default
(`tune.COST_CLIPS`), with trial reuse. Fire rate: share of ranked inter
leaves that ran trials (crowd09 / pan0117 / bodycam_airport, 60 frames;
AV1 q180, HEVC QP 36). J = BD + k · dCPU.

| codec | topk | margin | BD PSNR / VMAF | BD mean | dCPU P | fire rate | J k0.1 | J k0.6 |
|---|---|---|---|---|---|---|---|---|
| AV1 | 2 | 1.02 | -0.55 / -0.94 | -0.75 | +7.9% | 11 / 16 / 2% | +0.04 | +4.0 |
| AV1 | 2 | 1.05 | -0.83 / -0.87 | -0.85 | +15.7% | 23 / 32 / 4% | +0.72 | +8.6 |
| AV1 | 2 | 1.1 | -1.22 / -1.47 | -1.35 | +21.9% | 35 / 46 / 8% | +0.84 | +11.8 |
| AV1 | 2 | 1.2 | -1.19 / -1.35 | -1.27 | +27.0% | 46 / 57 / 16% | +1.43 | +14.9 |
| AV1 | 3 | 1.1 | -1.25 / -1.38 | -1.32 | +29.0% | 35 / 46 / 9% | +1.58 | +16.1 |
| HEVC | 2 | 1.02 | -0.66 / -0.32 | -0.49 | +8.1% | 14 / 17 / 10% | +0.32 | +4.4 |
| HEVC | 2 | 1.05 | -1.16 / -0.73 | -0.95 | +16.8% | 28 / 35 / 21% | +0.73 | +9.1 |
| HEVC | 2 | 1.1 | -1.44 / -1.36 | -1.40 | +25.9% | 44 / 54 / 31% | +1.19 | +14.1 |
| HEVC | 2 | 1.2 | -1.44 / -1.14 | -1.29 | +35.5% | 61 / 73 / 45% | +2.26 | +20.0 |
| HEVC | 3 | 1.1 | -1.64 / -1.52 | -1.58 | +30.7% | 44 / 54 / 31% | +1.49 | +16.8 |
| HEVC | 2 | 1.2, min_lambdas 0.3 | -0.58 / -0.62 | -0.60 | +15.8% | | +0.98 | |
| HEVC | 2 | 1.2, min_lambdas 1.0 | -0.17 / -0.07 | -0.12 | +7.2% | | +0.60 | |

Of the fired blocks, 22-45% switch to a runner-up. The gain saturates by
margin 1.1; a third candidate adds little. Trials cost about one block
coding each (AV1: 85% of a trial is `code_planes`, of which the inter
transform-split decision is ~30%; coefficient pricing 8%).

`rd_topk_min_lambdas` does not work: on the trials' own `D + λR`, blocks
below 0.3 λ per sample were 61-64% of the fires but only 15-29% of the
summed gain, yet gating them out lost most of the BD gain (HEVC -1.29% ->
-0.60%): the gain on cheap blocks (better skip/merge choices) is temporal
and invisible to a per-block `D + λR`. Leave it at 0.

## Verdicts

J_real (real-use CBR ladder; `nceval.screen --mode real`, `--dcpu` = the
P-frame dCPU above; the screen's own J uses k 0.6, the Fast weight; the
Default k 0.1 J is (J-full + J-low) / 2 + 0.1 · dCPU):

- AV1 k2 m1.02 (`sweep/real-av1-k2-m1.02.log`): proxy-4 J-full -0.5%,
  J-low -0.5%; proxy-6 (150 frames) J-full -0.6%, J-low -0.6%, every clip
  and class better (worst-1% NEG -1.0%), no guard. J (k 0.6) +4.2%: WORSE,
  so not for Fast. J (k 0.1) +0.19%: not a Default win either (the quality
  gain is consistent but does not pay for +7.9% P instructions; the wider
  margins buy less than 0.1% BD per 1% CPU).
- HEVC k2 m1.02 (`sweep/real-hevc-k2-m1.02.log`): proxy-4 J-full -0.8%,
  J-low -0.6%; proxy-6 J-full -0.8%, J-low -0.8%, every clip better or
  equal, worst-1% NEG -1.6%, no guard. J (k 0.6) +4.1%: WORSE (not for
  Fast). J (k 0.1) +0.01%: break-even for Default.

Not run: the TRAIN stage at k 0.1 (stopped: a break-even cannot clear
the bar), Jetson timing (pointless after an x86 rejection), long GOP.

## If someone revisits it

- H.264, VP9 and AV2 trials were not built: the same pattern applies
  (share the backend's plane-coding function between `encode_block` and the
  trial; keep the last trial), and the same cost argument.
- Zero-cost proxies do not exist in the data: switched blocks trade bits
  for distortion inconsistently (AV1: 72% of switches go to fewer bits;
  HEVC: 73% to lower distortion).
- A cheaper trial (luma only, or no transform-split decision inside trials)
  saves at most 20-30% of the trial cost and loses the reuse.

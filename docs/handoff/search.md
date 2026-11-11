# Search infrastructure (multi-fidelity tuning)

> **Legacy (2026-11-11).** This is the `tune search-legacy` machinery (fixed
> TRAIN proxy, ladder rungs, surrogate, warm start). The current tuner is
> `eval/nceval/tune_pool.py` (`tune search`); see `docs/handoff/tuning.md`.

Goal (Mark, 2026-11-08): find Pareto speed/quality presets per codec quickly.
Owner: search-infra agent; worktree `~/nanocodec-data/worktrees/search-infra`,
target `~/nanocodec-data/targets/search-infra`, data
`~/nanocodec-data/work/search-infra/` (fidelity points, 360p sources).

## What exists

| Piece | Where | State |
|---|---|---|
| Fidelity study runner and analysis | `eval/nceval/fidelity.py` | AV1 done (below); HEVC ready, not run |
| Ladder: rung pruning and stream-hash dedup | `eval/nceval/ladder.py`, `tune search --ladder` | landed; sigmas measured (AV1) |
| Surrogate model and sampler | `eval/nceval/surrogate.py`, `tune search --surrogate-every N` | landed |
| Warm start from earlier studies | `tune search --warm-start A,B` | landed |
| Real-use objective (CBR ladder, J_real terms, guards as constraints) | `eval/nceval/tune_realuse.py`, `tune search --objective realuse` | landed |

## Facts measured

- **Prefix causality.** At fixed QP our encoder has no look-ahead: a 60-frame
  encode is byte-identical, and reconstructs identically, to the first 60
  frames of a 150-frame encode (AV1 and HEVC, crowd_mot17_09, checked
  2026-11-08). One 150-frame encode with per-frame bytes and metrics
  therefore gives every shorter fidelity at no extra cost.
- **Per-frame CPU from one callgrind run:** `--dump-after='*Encoder*encode_frame'`
  writes one profile per coded frame (`cg.out.N`; frame 1 includes start-up).
- **Clip subsets** (history: 199 trials of five 2026-11-07 tune studies, 150
  frames, PSNR-YUV and VMAF-NEG, per-clip BD vs each study's default).
  Within-study Spearman of the subset mean with the 15-clip mean: proxy-4
  0.958, proxy-6 0.983. Greedy forward selection did no better than proxy-6
  (0.984 at 6 clips). Tune trials spread widely (target sd 12 % PSNR, 7.5 %
  VMAF), so ranking needs far fewer clips than an A/B screen of a small
  change. On the 23 all-stage A/B screens (sd 1.7 %), proxy-4 at 60 frames
  ranks poorly (rho 0.77 PSNR, 0.44 VMAF); proxy-6 at 150 frames ranks well
  (0.98, 0.93).
- **60 vs 150 frames** (history: 49 A/B sides with per-clip points at both
  lengths on the same clips, 60 frames on the outer 3 QPs). Side-mean
  Spearman 0.915 PSNR, 0.886 VMAF; RMS error 1.34 % and 1.66 %; sign agreement
  0.87 and 0.91.
- **Surrogate accuracy** (GP + boosted trees, fitted on the first 60 % of
  trials, predicting the rest; `python3 -m nceval.surrogate validate`):

  | study (trials) | PSNR BD rho / rmse | VMAF BD rho / rmse | CPU rho / rmse |
  |---|---|---|---|
  | h264-overnight-20261107-v2 (100) | 0.80 / 5.2 % (sd 14.0) | 0.95 / 2.5 % (sd 8.7) | 0.96 / 0.125 (sd 0.33) |
  | av1-noise-20261107-v1 (47) | 0.84 / 2.9 % (sd 6.1) | 0.79 / 4.1 % (sd 6.0) | 0.94 / 0.018 (sd 0.058) |
  | av1-joint-pretx-v1 (30, narrow space) | 0.64 / 1.6 % (sd 1.5) | 0.45 / 1.8 % (sd 1.6) | 0.78 / 0.031 (sd 0.045) |

  The CPU objective is predictable from about 30 trials. Quality becomes
  useful once a study's spread is several times the measurement noise.

## Fidelity study: AV1 (2026-11-08)

Setup: `python3 -m nceval.fidelity` on the preset agent's AV1 space
(`work/presets2/av1_space.json`, binary `work/search-infra/bin/nc-p2e`, the
pre-ad3a648 default as anchor). 11 configurations (3 seeds, 8 uniform random
draws) and the default, on the preset study's 6 clips (bodycam_bc1,
crowd_mot17_09, crowd_pp22_027, lowlight_city_night, pan_jaad_0223,
static_meva_hospital), 150 frames, 4 QPs each (288 gated points), plus
callgrind of 1 + 48 frames on the two cost clips. Every cheaper fidelity is
derived from these points. Output: `work/search-infra/fidelity/av1_analysis_ref{150,60}.{txt,json}`.

Agreement with 150 frames x 4 QPs (Spearman / sign agreement / pairwise
sigma, the RMS error of a *difference* between two configurations; cost
relative to the reference):

| fidelity | cost | PSNR BD | VMAF BD | worst class PSNR | worst class VMAF |
|---|---|---|---|---|---|
| 30 f x 4 QP | 0.20 | 0.95 / 0.91 / 3.5 % | **0.77** / 0.91 / 3.3 % | 0.83 / 1.00 / 3.7 % | 0.71 / 1.00 / 5.2 % |
| 30 f x 3 QP | 0.15 | 0.95 / 0.91 / 3.6 % | **0.76** / 0.91 / 3.4 % | 0.87 / 1.00 / 3.4 % | 0.65 / 1.00 / 5.3 % |
| 60 f x 4 QP (preset study) | 0.40 | 0.98 / 1.00 / 2.0 % | 0.96 / 0.91 / 2.1 % | 0.95 / 1.00 / 2.2 % | 0.85 / 1.00 / 3.0 % |
| 60 f x 3 QP | 0.30 | 0.98 / 1.00 / 2.0 % | 0.96 / 0.91 / 2.4 % | 0.98 / 1.00 / 2.0 % | 0.70 / 1.00 / 4.3 % |
| 150 f x 3 QP | 0.75 | 0.99 / 1.00 / 0.4 % | 0.96 / 1.00 / 1.0 % | 0.99 / 1.00 / 1.2 % | 0.80 / 1.00 / 3.6 % |
| 60 f x 4 QP, VMAF every 4th frame | 0.40 | 0.98 | 0.90 / 1.00 / 2.1 % | | |
| 360p (Lanczos) 30 f x 4 QP | 0.05 | 0.90 / 0.91 / 4.9 % | 0.89 / 0.91 / 3.8 % | 0.94 / 1.00 / 5.6 % | 0.93 / 1.00 / 8.0 % |
| 360p 60 f x 4 QP | 0.10 | 0.98 / 1.00 / 4.0 % | 0.93 / 1.00 / 3.2 % | 0.93 / 1.00 / 5.5 % | 0.90 / 1.00 / 9.4 % |
| 360p 150 f x 4 QP | 0.25 | 0.95 / 1.00 / 3.2 % | 0.86 / 1.00 / 4.1 % | 0.92 / 0.91 / 9.7 % | 0.65 / 0.91 / 17.1 % |

Against the preset study's own fidelity (60 f x 4 QP), which is what a
ladder rung must predict: 30 f x 3 QP Spearman 0.96 PSNR / 0.80 VMAF,
pairwise sigma 1.64 % / 1.66 % (now `RUNG_SIGMAS["30fx3"]`); 30 f x 4 QP
1.59 % / 1.32 %; 60 f x 3 QP only 0.25 % / 0.65 %.

CPU (P-frame instructions vs 48 P frames): 6 P frames Spearman 0.93, RMS
2.8 %; 12 P frames (the default) 0.99, RMS 1.9 %.

Conclusions:

- **Cheapest fidelity with rank correlation >= 0.9 on every objective:**
  60 frames (3 or 4 QPs) for BD; 30 frames fails on VMAF (0.77) and the
  class guards. The worst-class guard is the noisiest term at every
  fidelity: judge guards at >= 60 frames, and re-check front members at 150.
- **Short sequences are optimistic for lossy settings.** Mean BD at 60 f is
  about 1 % lower than at 150 f, and the gap grows with the loss: rand9 is
  +0.8 % PSNR / -0.6 % VMAF at 60 f and on the 60-frame front, but +3.8 % /
  +3.1 % at 150 f and off the 150-frame front. Across the 11 configurations
  the 150-60 drift correlates with `av1.chroma_skip_sad_num` (Spearman
  +0.82) and `decision.intra_gate_variance` (+0.70): skip and intra gates
  whose errors accumulate over a P chain. Treat skip/zero-residual gates
  like GOP, key and rate-control parameters: confirm at >= 150 frames
  (single-key full length for the latter).
- **360p sources rank but do not measure.** 360p at 60 frames keeps rank
  correlation (0.98 / 0.93) at a tenth of the cost, but its pairwise error
  (3-4 %) is twice native 60 frames' and its class guards are unusable
  (5-9 %; 17 % at 150 frames: the decisions move with resolution). As a
  rung it is worse value than native 30x3 (sigma 2.8-3.0 % at 0.25 of a
  trial vs 1.66 % at 0.375). Use it only to rank a very large candidate
  pool (e.g. surrogate candidates), never for guards or adoption.
- **VMAF subsampling** saves little (VMAF is one of several costs per point)
  and costs rank fidelity (0.90 vs 0.96): not recommended.
- **Ladder economics.** A 30x3 rung costs 0.375 of a 60x4 trial, so it pays
  only when more than 37.5 % of trials stop there. Replaying the ladder over
  these 12 configurations (200 random orders, sigma 1.66 %) stops 16 % and
  never a front member; random configurations are a weak stand-in for a
  converging TPE search, whose front dominates more of its later trials.
  Watch `pruned` in `python3 -m nceval.tune stats`: below about 40 %
  after 40 trials, drop `--ladder`.

**Fixed-QP proxy vs J_real** (`nceval.screen --mode real`, the same 6 clips,
150 frames, CBR ladder; cqp numbers are mean PSNR/VMAF BD; results in
`work/search-infra/fidelity/real/`):

| config | J_real (Q_full / Q_low) | cqp 150 f | cqp 60 f |
|---|---|---|---|
| seed0 | -7.2 % (-8.4 / -6.0) | -6.4 % | -6.1 % |
| seed4 | -0.8 % (-1.3 / -0.2) | +1.0 % | +1.2 % |
| rand9 | -1.3 % (-2.0 / -0.5) | +3.5 % | +0.1 % |
| rand11 | +8.0 %, 10 guards tripped | +16.8 % | +14.1 % |

Large effects agree in sign; cqp roughly doubles losses. Effects within
about 3 % can flip sign (rand9: cqp loss, J_real gain). Spearman over the
four: 0.8 for cqp 150 f, 1.0 for cqp 60 f (four points: indicative only).
The proxy is fine for exploration; presets are confirmed by J_real, which
`tune --objective realuse` (`nceval/tune_realuse.py`) now runs as a study:
about 2.25x (3 rungs) to 3x (4 rungs) a cqp trial per trial; measured 17-21
min per trial for HEVC, 6 clips, 30 frames, 3 rungs, at load about 30.

**Real-use (CBR) rung errors** (AV1, seed0/seed4/rand9/rand11 and the
default, 6 clips; J_real terms vs 150 frames on all four targets; pairwise
error of Q_full / Q_low; `work/search-infra/fidelity/real/rungs_analysis.txt`):

| rung | cost vs 150 f x 4 | Spearman | pairwise error Q_full / Q_low | dFlicker error |
|---|---|---|---|---|
| 150 f x 3 targets (0,1,3) | 0.75 | 1.0 | 0.23 / 0.07 % | 0.00 dB |
| 150 f x 2 targets (0,3) | 0.50 | 1.0 | 0.37 / 0.37 % | 0.00 dB |
| 30 f x 4 targets | 0.20 | 1.0 | 2.82 / 2.31 % | 0.01 dB |
| 30 f x 2 targets (0,3), the default | 0.10 | 1.0 | 3.34 / 2.78 % | 0.02 dB |

The number of targets matters little; the length dominates. 30 frames keeps
the order but compresses the BD (seed0 -5.6 % vs -8.4 %, rand11 +5.9 % vs
+7.7 %), so a +3 % class guard at 30 frames is lenient: confirm the front
at 150 frames (`--frames 150`, or a `--ladder 30x2,150x4` study with
`--real-targets 0,1,2,3`). Four configurations only: the Spearman values
are indicative.

Recommended search hierarchy (per codec):

1. Explore: `nceval.tune search` on the preset 6 clips at 60 frames (4 QPs;
   3 QPs is equivalent within 0.25-0.65 % pairwise, if the tool grows a
   3-QP final rung), 12 P cost frames, `--surrogate-every 3`, `--ladder
   30x3,60x4` while its stop rate stays above 40 %.
2. Confirm the feasible front at 150 frames: `nceval.screen` proxy-6 then
   TRAIN (history: proxy-6 vs 15-clip Spearman 0.98). Drop horizon-optimistic
   trials such as rand9 here.
3. Choose among the confirmed front by J_real: a short `tune --objective
   realuse` study seeded with the front (`--seed-trials`), or the J_real
   screen per candidate; then VAL and the long-GOP check, as PROCEDURES says.

## Speed-up delivered (2026-11-08/09)

- Studies could not run at all before f3b128a: the serial anchor outlasted
  every 25-minute slice and restarted from zero. Parallel, checkpointed
  anchors finish in about 6 min (presets2-av1-d).
- Cost probe: one callgrind run per clip (24da475), 41 % fewer AV1
  instructions profiled per trial.
- Fidelity: 60 frames on 6 clips (the preset studies' choice) is validated
  against 150 frames; that is 2.5x cheaper than 150 frames on the same clips
  and 6x cheaper than the 15-clip TRAIN proxy, with Spearman 0.98 / 0.96.
- Ladder and dedup: worth up to 1.6x only while more than 40 % of trials
  stop at rung 1; watch `tune stats`.
- Throughput at load 30 with 15 of 16 slots busy: 5-24 trials/h for the
  preset studies (machine-bound).

## Open

- HEVC replication of the fidelity study: configs and chain ready
  (`work/search-infra/fidelity/hevc_configs.json`, `chain_hevc.sh`); not run.
- More configurations for the real-use rung errors (four so far).
- Surrogate hit rate on a live study: `tune stats` reports surrogate vs
  sampler front members once 20+ trials exist.

## Gotchas

- Horizon-dependent parameters (QP cadence, rate-control horizon) are
  understated about 10x at 30 frames: rc-flicker-av1b point #11 (cadence
  base 0.84 / leaf 0.84) read +0.32% J_real at 30 frames and +3.2% at 150
  (the generic 30-frame compression is ~0.7x). Use >= 150-frame trials for
  them; a 30-frame front of such parameters is not a shortlist.

- Changing `eval/nceval/tune.py` changes the study protocol hash, so a running
  study cannot resume on the new code; new options apply to new studies.
- Dedup trusts the first rung's streams: a parameter that acts only after the
  first rung's frame count would be deduplicated wrongly.
- Keep surrogate fits single-threaded: an unconstrained sklearn GP took 13
  cores on the shared machine (`surrogate._single_threaded`).

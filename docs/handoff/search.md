# Search infrastructure (multi-fidelity tuning)

Goal (Mark, 2026-11-08): find Pareto speed/quality presets per codec quickly.
Owner: search-infra agent; worktree `~/nanocodec-data/worktrees/search-infra`,
target `~/nanocodec-data/targets/search-infra`, data
`~/nanocodec-data/work/search-infra/` (fidelity points, 360p sources).

## What exists

| Piece | Where | State |
|---|---|---|
| Fidelity study runner and analysis | `eval/nceval/fidelity.py` | AV1 study running (below) |
| Ladder: rung pruning and stream-hash dedup | `eval/nceval/ladder.py`, `tune search --ladder` | landed; sigmas provisional |
| Surrogate model and sampler | `eval/nceval/surrogate.py`, `tune search --surrogate-every N` | landed |
| Warm start from earlier studies | `tune search --warm-start A,B` | landed |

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

## Fidelity study (running)

`python3 -m nceval.fidelity measure` on the preset agent's AV1 space
(`work/presets2/av1_space.json`): default, 3 seeds and 8 random configurations,
on the preset study's 6 clips, 150 frames, 4 QPs, plus callgrind (49 frames)
and 360p sources. Chain: `work/search-infra/fidelity/chain_av1.sh`, log
`chain_av1.log`. When it ends, run `analyse` (with `--reference-frames 60` for
the ladder sigmas) and replace `RUNG_SIGMAS`.

## Gotchas

- Changing `eval/nceval/tune.py` changes the study protocol hash, so a running
  study cannot resume on the new code; new options apply to new studies.
- Dedup trusts the first rung's streams: a parameter that acts only after the
  first rung's frame count would be deduplicated wrongly.
- Keep surrogate fits single-threaded: an unconstrained sklearn GP took 13
  cores on the shared machine (`surrogate._single_threaded`).

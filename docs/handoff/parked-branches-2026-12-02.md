# Parked branches (2026-12-02 worktree clean-up)

The 2026-12-02 clean-up removed every finished worktree (82 in `git worktree list` before,
see `docs/analysis/param-purge-2026-12-02.md` for the count after). Branches were kept.
These are the branches not merged into main whose worktree was removed, each with what it
is and its outcome in the ideas ledger (`python3 -m nceval.levers ideas search ...`).
To resume one: `git worktree add ~/nanocodec-data/worktrees/<name> <branch>`.

## Named branches

| Branch | What it is | Ledger outcome |
|---|---|---|
| `wip/row-pipeline-analyzer` | WIP (does not build): row-wise recon-only analyzer fed by a superblock-row `SourceRing` | no row; the recon-analysis work in flight today (`analysis.recon_*`) supersedes its direction |
| `bp4-prep` | `localscore`: one score per stream SHA-256 within a pass | no row (tooling); BP-4 shipped without it |
| `feature/fable-midkey` | WIP `persist.debt`: a key's still-cell debt paid per quantizer square | rejected: `key-refinement-debt-paid-per-quantizer` (H.264 medium +1.48) |
| `diag/midkey-diag` | WIP `persist.reuse_keys=3` / `reuse_key_spread`: deferred key still-cell refinement | held: `deferred-key-still-cells-persist-reuse` (medium -0.09 [-0.27,+0.10], neutral) |
| `feature/gemini-avx512-20261129` | AV2 chroma-from-luma (encoder search + fast-path decoder) | rejected: `av2-chroma-from-luma-encoder-search` (medium +0.09, does not improve) |
| `feature/gemini-loss-aware-rc-20261128` | `rate.loss_aware` CBR mode and demo toggle | held: `loss-aware-cbr-rate-loss-aware` (landed default off, owner: optional) |
| `feature/gemini-psy-20261128` | default-off quant matrices / scaling lists for H.264, HEVC, AV2; AV1 QM fix | superseded: scaling lists adopted on main (`h-264-scaling-lists-at-every-rung`, `hevc-default-scaling-lists`) |
| `feature/gemini-round10` | stillness-adaptive periodic-key cap (0.40 -> 1.00) | superseded: per-codec stillness key caps adopted 2026-11-29 (`h-264-stillness-key-cap-repair`, `vvc-stillness-key-cap-replay`, ...) |
| `feature/gemini-zerocopy-2b24` | zero-copy step 2b2.4 (analyzer reads via `SourceFetch`), Gemini's version | superseded: adopted on main as `zero-copy-2b2-4-analyzer-reads-the-cal` (f800f7825) |
| `static-skip-texture` | `decision.static_skip_texture`: texture bound on static skip offers (off) | held: `static-skip-texture` (not screened) |
| `feature/psy-rd` | psy-rd tune rounds (textured-only routing, cached energies, `psy_strength 0`) | partial: `psy-tune-svt-av1-ac-bias-texture-energ` (landed as the opt-in `--psy-rd`) |
| `work/recon-proof` | disposable-frame exit on recon SADs (`decision.disposable_exit`), zero-vector residual grid (WIP), AV1 chroma proof | held: `disposable-frame-exit-from-analysis-sa`; the AV1 chroma proof was adopted separately (`av1-chroma-zero-quantisation-proof`) |
| `rowlocal-filters` | row-local AV2 CDEF and VVC ALF (exact) | rejected for AV2: `av2-row-local-in-loop-filters-on-inter` (medium dJ +0.34 %); VVC part continues as `rowlocal-vvc` |
| `rowlocal-vvc` | VVC luma ALF row by row on pictures reusing the held APS bank (exact) | held: `vvc-row-local-alf-on-bank-reusing-pict` |
| `feature/split-override` | `planner.split_override`: shared split test past early no-split exits | rejected / remediate at every codec (`*-replay-split-override*`, 2026-11-29: off everywhere) |
| `trailing-dots-3` | shared isolated-peak penalty (`decision.peak_*`) with an nc-dsp `flat_peak` kernel | held: `shared-isolated-peak-penalty-for-skip-` |
| `feature/vp9-svc-pricing` | VP9 SVC: RD priced with each layer's adapted probability estimate | rejected: `vp9-svc-rd-pricing-adapted-estimate` (neutral) |
| `vvc-palette` | VVC decoder palette mode and 4:2:2 / 4:4:4 SPS support | no row (decoder conformance feature, never landed) |

## Refs made to keep detached heads and uncommitted work

Detached worktrees with commits on no branch, and worktrees with uncommitted tracked
changes, were preserved as `parked/*` branches before removal (uncommitted changes via
`git stash create`, a commit on no other ref; the trees themselves were not touched).
Untracked files (profiles, logs, local scripts) were scratch and went with the worktrees.

| Branch | What it is | Ledger outcome |
|---|---|---|
| `parked/cpuab-b96ca88f3` | possible-intra map relative form (`decision.intra_map_source_ratio`), MB energy pre-pass, intra label dump: an orphaned `aws_cpu_ab.py` build tree | superseded: the pre-pass and label dump landed (1978c2204, 73a296e7e); the map is `parked/intra-map` |
| `parked/zc-time-37dc58bdc` | zero-copy step 2b2 part 3 timing tree's head | superseded by the landed 2b2 steps |
| `parked/wip-zc-time-37dc58bdc` | its uncommitted 193-line follow-up (raw frame, fetch, held frames, VVC backend) | superseded by the landed 2b2 steps |
| `parked/hist1130` | release 0.10.0 bump commit variant (c948388c1; the tag `v0.10.0` is 948f7594b) | n/a (release) |
| `parked/wip-gaudit-b2`, `parked/wip-gaudit-b3` | one-line HEVC audit arms (`rate.aq_strength 0.25`, `quant.trellis_key_lambda_scale 0.5`) | audit arms of 2026-11-28; no separate row |
| `parked/wip-midkey-diag` | 20 uncommitted lines of key-reuse diagnostics on `diag/midkey-diag` | as `diag/midkey-diag` |
| `parked/wip-moving-still` | 53 uncommitted lines: moving-still diagnostics in the noise skip and H.264 decoder stats | no row (diagnostic) |

## `parked/intra-map`: the analysis intra table and possible-intra map (2026-12-02)

> Historical (before the one-path bundle, 81c79b7a3, 2026-12-03): names removed options.

The possible-intra map (`decision.intra_map_lambdas`, `intra_map.rs`) was removed from main
(off in every preset). `parked/intra-map` (3d7484dba) holds its last form: one per-frame table of
16x16 cells, open where the analysis residual (SAD^2 / 256) exceeds `decision.intra_analysis_ratio`
x the source energy, used both as the intra gate and, with `decision.intra_map_unread`, as the map
(exact: streams identical with the unread skip on or off), plus the label column
`trial_analysis_ratio` and fit_gate.py's analysis and two-level forms. Data kept in
`~/nanocodec-data/results/intra-gate-fit-2026-12-02` (retention.toml).

- **Fit, analysis on the reconstruction** (128 encodes, H.264 veryfast and medium, forced and
  shipped layers): the table alone must stay open on 94-99 % of trials to lose < 0.01 % of their J
  (alpha 0.003-0.01); higher alpha loses fast (medium forced base, 0.06: 69 % run, 0.108 % lost).
  The post-search relative test (residual > 0.25 x source energy) runs 48-77 % at 0.02-0.21 % lost.
  The best two-level forms never shut a cell.
- **Fast loops:** source analysis, alpha 0.125: veryfast dJ +2.35 % (forced) / +3.99 % (shipped),
  videocall clips +13-15 %. Reconstruction analysis, alpha 0.01: veryfast forced dJ -1.39 %,
  instructions +1.82 % (the gain is the trial opening, the table shutting ~5 % of cells).
- **Map ceiling** (after the fact, 16 clips, two rates): 93.5-98.3 % of disposable-frame
  macroblocks have no intra right/below neighbour (veryfast forced 98.3 %, with the disposable gate
  at 16 93.5 %, medium forced 96.5 %); the reconstruction proper is 3-4 % of a disposable frame.
- **A retry should test:** the table fitted per block size and QP band (the fit pooled them),
  on the corrected SAD from the reference-error grid (`PreAnalysis::corrected_sads`, landed
  a16f6825a), which this fit did not have.

## Second pass (2026-12-02, evening)

`git worktree list` went from 33 to 19 (with the release agent's new 0.12.0 trees and a
transient `aws_cpu_ab.py` build tree under `work/cpu-ab/` included). Removed with `git worktree
remove`: `av1-svc-conformance`, `fitgate-land`, `h264-chroma-cost`, `nonbase-retune`,
`static-early-exit`, `t1-base`, `t1-readers-land`, `vvc-dec-trunc` (all in main), the four
branches below, and the finished releases' trees `release-0.7.0` (its only change an
unneeded lockfile version line), `release-v0.7.0`, `release-v0.8.0`, `release-v0.10.0`; their
protection in `tools/dev/retention.toml` now covers only a release in progress (148783448), and
the tags stay. Branches were kept.

| Branch | What it is | Ledger outcome |
|---|---|---|
| `driver-trellis` (ff3d758b5) | VP9 `vp9.inter_tx_trellis`: inter transform-size trials without the trellis | rejected: `vp9-inter-transform-size-trials-withou...` (fast loop dJ +0.70 %, dCPU -3.09 %) |
| `feature/gemini-h264-hadamard` (e1b5532e4) | H.264: intra prediction deferred past the P-frame fallback, second Hadamard transpose dropped | rejected: `h-264-sparse-hadamard-intra-costs-on-k...` (exact but callgrind veryfast +1.89 %) |
| `intra-gate-ratio` (3d7484dba) | the same commit as `parked/intra-map` (above) | as `parked/intra-map` |
| `t1-readers` (be05b3413) | disposable frames feed no distortion reader | partial: `h-264-approximate-skip-admission-on-di...`; carried on by the live `t1-bundle` |
| `parked/release-v0.8.0-bump` (66b747e5b) | release 0.8.0 bump commit variant left on `release-v0.8.0`'s detached head, on no branch (the tag `v0.8.0` is 81b30c0f1) | n/a (release) |

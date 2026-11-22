# The stop network: a nonlinear, heuristic-containing term tuned closed-loop (nn-leg, 2026-11-22)

**Question (owner).** A network in which today's heuristic is one of the discoverable settings,
so it cannot in principle be worse than today, trained on real encodes, not on offline labels.

## Design

The decision: the RD partition search's post-trial stop (`rd_split.rs` `FirstTrialStop`): once a
planned inter node's planned candidate is coded, skip its other candidates where a score is above
0. Its linear form (`planner.rd_split_stop_*`, nn-tools) was the best linear correction at a slow
rung on 600-frame windows (AV1 slow, study av1-slow-stop-w1 trial 15: J -0.70 % at CPU x0.985 on
its own trial clips).

The stop network (`stop_value.rs`) adds `sum_j h_j * planner.rd_split_stop_net_h{j} -
planner.rd_split_stop_net_weight * value` to that score:

- inputs (`stop_inputs.rs`, 26 bytes, exact integer arithmetic): the planned coding's cost, bits,
  distortion, skip flag, levels, coded blocks and largest transform; the node's size, plan, planner
  margin; the depth context; lambda; the planner's eleven trial bytes;
- 26 -> 32 -> 8 -> 1, int8, on the nc-dsp `nn_dense_*` kernels; `h_j` the eight last hidden
  activations in [0, 1], `value` the value head;
- the hidden layers are fitted offline (they only supply features); the nine output terms are
  registered parameters, all 0 by default: then the network does not run and the stop is the linear
  one exactly (identity: the linear point's stream is byte-identical on the new build);
- trained closed-loop: `nceval.tune search` (TPE) over the nine output terms and the linear bias,
  warm-started at the linear point, 600-frame windows, both key shares (`--second-key-share 5:150`),
  k = AV1 slow's front slope 0.0707, the network's own CPU counted (callgrind).

## Offline fit (features only; never adoption evidence)

On-policy dump at the linear point (`eval/learned/stop_export.py`; the dump records the network's
input bytes and, new, `node.admitted`: the candidates the gates admitted before any stop), AV1 slow,
274 jobs (182 qp-high, 92 CBR) on nn-data v0.3's AV1 slow clips and starts, 30 frames: 1.14 M stop
points (16 % held-out families). The linear stop there stops 34 % of the points, saving 43 % of the
alternatives' work for 9.9 % of their coded-cost gain.

`eval/learned/stop_train.py` (three heads: value ln(1 + 1000 r / (1 + w)), gain indicator, ln(1 +
w); quantisation-aware): held-out value correlation 0.58; at the linear stop's work share the
network order keeps 89.7 % of the gain against the linear stop's 88.2 %. Capacity is not the limit
(25 epochs vs 6: 0.56 -> 0.58). So offline the network is a small step over the linear stop; the
closed loop decides.

## Closed loop: AV1 slow (stopped, 22:20)

Two TPE studies (`av1-slow-stopnet-1`, `-2`), rotations `nn-leg-a` / `nn-leg-b` (fresh long-window
draws, not the linear study's clips), 600-frame windows, both key shares, k 0.0707, 2.3 min and
$0.02 a trial; stopped after 26 and 32 full trials.

- **The linear point did not replicate**: on the two fresh draws t15 measured J -0.09 % and
  -0.17 % at CPU x0.985 (score -0.20 / -0.28), against -0.70 % on its own study's clips. Its
  held-out check (coordinator, 2026-11-22) was +0.04 % [-0.30, +0.38]: no better than today.
- **The network terms found nothing that survives a re-check**: best trials -0.58 % (x0.990)
  and -0.37 % (x0.977) in study 1 re-measured on fresh clips at -0.17 % and +0.20 %; -0.25 %
  (x0.963) at +0.68 %; study 2's -0.28 % at +0.04 %.
- **Why (measured): the objective is noise-limited for this lever.** Stage-1 intervals put the
  per-clip J spread at about 0.9 %, so a 23-clip trial has a standard error of about 0.2 % and
  the best of 30 trials is biased by about 0.4-0.5 %. A pure trial-removal lever at a slow rung
  is worth k x dCPU, 0.07 x 3 % = 0.2 % J: the size of the noise. nn-tools' long-window linear
  studies show the same: almost every best point is dropped on re-check.
- The network's own cost: +11.8 M instructions on 8 frames of 720p (+0.29 %, callgrind), with the
  stream unchanged at a near-zero readout.

Moved (coordinator, 22:15) to a decision whose linear form passed held-out: HEVC medium's zero
gates (G2), where k is 0.18 and the gates act on every superblock: `docs/handoff/stop-network.md`
section "Zero-gate network".

## Zero-gate network (HEVC medium, from 22:30)

`nc_analysis::gate_net` (`analysis.zero_gate_net_*`): per superblock, before its search path is
chosen, 12 integer inputs (zero SAD per pixel, noise, moving neighbours and their vector length,
the last frame's co-located vector, static share, source variance, visible share, frame lambda,
role and static share) -> 32 -> 8 -> 1; its terms are added to the zero gates' scale shift on top
of the landed linear G2 shift (all 0: today's HEVC medium exactly; identity 387/387 against
252a1f0e). Hidden layers fitted on a gates-off HEVC medium dump (254 jobs, 1.42 M inter
superblocks; the label is the share of the zero-vector SAD the full search removes; held-out
correlation 0.96). Offline the absolute SAD gain is just the zero SAD (correlation 0.98): the
gates' variable already orders it, so the closed loop decides whether the network's context
(noise, motion around, role) adds anything.

Studies `hevc-medium-gatenet-1` / `-2` (rotations `nn-leg-e` / `nn-leg-f`), 600-frame windows,
both key shares, k 0.1788, 9 output terms from 0: *running*.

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

## Closed loop

*Running.*

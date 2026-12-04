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

> **Removed 2026-12-04** (source-history removal step 2, `docs/handoff/source-history-removal.md`):
> weight 0 on every preset, it read the scene grid of the delayed source levels. `gate_net.rs`,
> its weights, `analysis.zero_gate_net_*`, the label dump's `sb.gate_inputs`/`sb.gate_sads`,
> `eval/learned/gate_{export,train}.py` and `eval/tune_spaces/gate-net.txt` are gone; the
> record below is history.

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
both key shares, k 0.1788, 9 output terms from 0 (start = HEVC medium as shipped, with the landed
G2 point); stopped at 21 and 29 full trials (5 min a trial, two at a time).

- Every network trial costs CPU x1.005-1.007 (the inputs and the forward per superblock):
  0.09-0.13 % J at this k before it gains anything.
- Study 1's best trial: J -0.14 % at x1.006 (score -0.03). Study 2's: -0.41 % at x1.005 (t25),
  -0.26 % (t4, which shrank to -0.05 % on its re-check), -0.26 % (t14).
- **Checked on the day's draw** (`nceval.quick`, L1 = 24 clips at 150 frames, plus the 600-frame
  probe = 12 clips, mean of the two key shares), all four best trials are **worse than today**:

| trial | its study's clips | L1 J (90 % CI) | 600-frame probe J |
|---|---|---|---|
| gatenet-2 t25 | -0.41 % | +0.41 % [+0.04, +0.77] (static +2.11 %) | +0.06 % [-0.08, +0.18] |
| gatenet-2 t4 | -0.26 % | +0.14 % [+0.02, +0.25] | +0.17 % [+0.05, +0.26] |
| gatenet-2 t14 | -0.26 % | +0.05 % [-0.02, +0.12] | +0.08 % [+0.00, +0.19] |
| gatenet-1 t13 | -0.14 % | +0.12 % [+0.02, +0.22] | +0.14 % [+0.01, +0.27] |

## Stop network at AV1 slower and HEVC veryslow (from today's search, stopped)

`av1-slower-stopnet-2` (k 0.0436) and `hevc-veryslow-stopnet-2` (k 0.1078), the linear and
network terms together from 0, stopped at 24 and 12 full trials: the best scores were -0.24
(J -0.29 % at x1.011, AV1 slower) and +0.02 (HEVC veryslow). The stop's bookkeeping costs
x1.012-1.019 on its own at these rungs: a trial whose stop never fires codes today's stream at
CPU x1.018 (HEVC veryslow). The planned candidate's parts and summary are priced at every planned
node before the score is known; that cost would have to come off before any stop can pay there.

## What this night says (measured)

1. **The closed-loop tuner cannot tell these networks from noise.** On 16-23 clips of 600 frames
   a trial's J has a standard error of about 0.2 % (per-clip spread about 0.9 %). The best of
   20-40 trials sits 0.3-0.5 % below its true value. That is the whole size of what these
   decisions are worth at their rungs' k. Six studies, two decisions, four rungs: every best
   point shrank on fresh clips or lost on the day's draw. The linear studies show the same
   (nn-tools' re-checks drop almost every best point; the AV1 slow linear stop failed held-out).
   Adding parameters (nine readouts against eleven linear terms) makes the curse worse, not
   better.
2. **The network's own CPU is not free at these prizes**: +0.3 % (stop, AV1 slow), +0.5-0.7 %
   (zero gates, HEVC medium).
3. **The offline fits don't tell us either**: the stop network beat the linear stop offline by
   1.5 points of gain at equal work (89.7 % against 88.2 %). The zero-gate network's value
   follows the zero SAD the gates already read (correlation 0.96-0.98). Neither predicts an
   encode.

What would be needed before another learned-parameter search: an objective with much smaller
noise per decision, i.e. fishtest's approach. Each iteration evaluates on a fresh draw (as
`nceval.quick` does), the iterations are averaged (SPSA over the readouts, hundreds of clip runs,
not 20 trials picked by their best), and adoption is a sequential test. A tool for that does not
exist yet. Until it does, a learned term with more than two or three tuned parameters will only
find noise.

## Kept

Landed default-off (preset_identity 387/387 each): the stop network (`stop_inputs.rs`,
`stop_value.rs`, `planner.rd_split_stop_net_*`, 252a1f0e3), the zero-gate network
(`nc_analysis::gate_net`, `analysis.zero_gate_net_*`, eed05677d), the shared integer input
helpers (`nc_analysis::net_inputs`), the dump columns (`node.stop_inputs`, `node.admitted`,
`sb.gate_inputs`, `sb.gate_sads`) and the training scripts (`eval/learned/stop_*.py`,
`gate_*.py`). Data and fits: `~/nanocodec-data/work/nn-leg/` (stop1, gate1: tables, fits; the
study logs). Studies: `~/nanocodec-data/tuning/{av1-slow-stopnet-1,-2, av1-slower-stopnet-2,
hevc-veryslow-stopnet-2, hevc-medium-gatenet-1,-2}.sqlite`.

## SPSA pilot (2026-11-23): `nceval.tune spsa` / `sprt` on HEVC slow's context shift

The tool the night's results asked for (`eval/nceval/tune_spsa.py`, `eval/nceval/spsa.py`;
PROCEDURES "Fishtest-style tuning"). Unit tests on synthetic objectives with the encoder's
noise (`eval/tests/test_spsa.py`): SPSA finds a two-parameter optimum through 12-sample noise
(median error under 0.25 of the half-range in 40 iterations), and the SPRT adopts a real
0.5 % gain in 90+ of 100 runs while adopting noise or a loss in at most 8.

Pilot: `hevc-slow-spsa-pilot-1`, the two biases of the landed context shift (fc351808e:
deepen -0.68, merge +0.29), walked from 0 with the other shift terms as shipped, against
HEVC slow as shipped, k 0.0627, 8 samples a draw, build 86049640.

| | value |
|---|---|
| cost of an iteration (8 samples, both sides, callgrind) | $0.031, about 2.5 min on the box; 10 iterations took 39 min wall in 4 slices, $0.31 |
| walk | u from (0, 0) to (+0.30, -0.41): deepen bias +0.45, merge bias -0.61. It did not return to the landed biases: it moved towards more search |
| SPRT, the walk's end against shipped (32 test-half samples, 4 rounds, $0.11) | J -0.77 %, callgrind CPU +8.9 %, score -0.21 % (sd 1.90): undecided |
| the same with rented-core CPU (Graviton 3 / 4, Zen 5: +7.67 / +7.31 / +7.73 % cycles) | dCPU +7.61 %, score -0.29 %: undecided |
| SPRT, the start (biases 0) against shipped (the same 32 samples, $0.11) | J -0.05 %, CPU +3.8 %, score +0.19 %: undecided |
| end minus start, paired on the same samples | -0.40 % (sd 1.00, SE 0.18) |

- **The known gain is recovered in the measurement:** with the two biases at 0, the rung costs
  3.8 % more CPU at equal J (-0.05 %). That is the landed lever's measured effect (-3 % CPU at
  equal quality).
- **SPSA steered somewhere else.** It found a slower point: J -0.77 % for +7.6 % CPU, which
  lies on the front's slope at this k (score -0.29 %). It is not a speed-up. Ten iterations
  at this step size are noisy: steps of up to 0.55 of the half-range.
- **No false adoption:** both tests ended undecided after 32 samples.
- **The pool is the limit.** One sample's score against the shipped rung spreads by about
  2 %. The test half holds 56 samples (36 at 1/150, 20 at 1/300), so an SPRT there resolves
  about 0.7 % (expected n about 2 x 2.94 x sigma^2 / delta^2: about 50 at delta 0.7, about 150
  at 0.4). A gain of a few tenths cannot be adopted on this pool by any test. More long
  clips, or several starts per clip, would be needed.
- Iterations needed: with 8 samples a draw, a step's gradient noise is about as large as the
  pilot's whole signal. Expect 30+ iterations ($1, about 2 h) for two parameters, with a
  smaller first step (0.1) than the pilot's 0.25.

Spend on the pilot: about $0.65 (SPSA $0.31, two SPRTs $0.22, the rented-core CPU A/B about
$0.1).

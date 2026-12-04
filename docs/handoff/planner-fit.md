# Planner fit: why the partition moved, and the offline ground truth for the planner and the static gate

Owner (2026-12-03): "why the partition and transform-size choices moved when only the analysis
inputs changed ... figure out a way to optimally tune it offline!" Inventory item: class A
item 6 of `docs/analysis/offline-refit-inventory-2026-12-03.md` (the planner cost model).

## 1. The cause (measured 2026-12-03)

`tools/dev/frame_cost.py run --labels`, AV1 medium, 30 frames, rung 800, build box; v0.12.0
(bc39d6fb) against 81c79b7a3 (the one analysis path) and main (257d5a0b). Shares of the coded
inter leaf area (frame 0 left out); Ir per T0 frame.

| clip | static-offered | leaf 64 / 32 / 16 / 8 | static search path | Ir per frame |
|---|---|---|---|---|
| drone_rounda c004 | 41.5 -> 88.1 -> 87.8 % | 24.6/42.2/28.0/5.2 -> 52.5/36.0/7.1/4.4 -> 54.1/34.7/6.8/4.4 | 24 -> 75 -> 75 % | 181.5 -> 175.7 -> 174.0 M |
| crowd_mot20_04_540p | 19.5 -> 9.4 -> 3.3 % | 16.7/49.5/32.8/1.0 -> 20.3/46.5/31.7/1.5 -> 20.1/44.8/33.7/1.4 | 1.2 -> 0.2 -> 0.0 % | 74.6 -> 64.8 -> 73.6 M |
| static_chirla_s000c3 | 58.2 -> 63.7 -> 64.0 % | 37.7/49.0/12.4/1.0 -> 39.7/45.4/13.7/1.2 -> 39.3/46.1/13.4/1.2 | 37.8 -> 37.4 -> 37.4 % | 96.1 -> 107.2 -> 106.0 M |
| ducks_take_off | 1.3 -> 2.8 -> 0.3 % | 51.2/39.0/9.8/- -> 54.2/36.5/9.2/- -> 52.5/38.7/8.8/- | 0.5 -> 1.3 -> 0.1 % | 143.2 -> 144.5 -> 150.9 M |

- **The decision that moved** is the planner's static-node rule
  (`partition_plan.rs` `plan_node`: a node whose cells pre-analysis calls static is never split;
  `decision.rs` `is_static` -> `Scene::all_static`). Its input is the scene static flag,
  limit `static_level_limit` = clamp(3 x 0.8 sigma_L, 1, 10) per level sample
  (`scene_change.rs`, constants marked provisional). No registered parameter.
- **The input changed meaning, not scale.** v0.12.0 AV1 fast and medium analysed on the
  reconstruction (`analysis.recon_reference` 1) with a rate-relative static rule: a block whose
  change against the reconstruction is under `analysis.recon_static_step` 0.15 x its layer's
  step is static, with the measured per-8x8 reference error taken out. 81c79b7a3 replaced it
  with the scene rule (source against the reference's source at the half level,
  noise-relative, no quantiser term). The drift has opposite signs by content (drone up, crowd
  down), so no scale of the new input restores the old one.
- **Causal check** (a diagnostic build in which the planner ignores the static rule, not
  landed; main against it on drone): 64x64 54.1 -> 12.0 %, 32x32 34.7 -> 44.4, 16x16 6.8 ->
  37.0, 8x8 4.4 -> 6.5; `forward_64` 2.20 -> 0.49 M Ir a frame, `forward_8` 0.42 -> 1.60 M;
  Ir +23.4 %. v0.12.0 sits between the two.
- For AV1 medium no planner cost term or threshold of non-static nodes had an input whose
  meaning changed at the switch: the search vectors, `me_dist`, the 8x8 spread (size cap,
  bias steps) and the split selector's SADs were already against the reconstruction at
  v0.12.0, and depth removal is off at medium. Not isolated term by term (thin).
- The extra CPU at main on chirla / crowd is not the partition (unchanged there): it is the
  search paths (window-at-zero 0.2 -> 11.5 % on chirla) and the coding behind them.
- HEVC medium on drone (v0.12.0 analysed the source): static-offered 80.4 -> 89.1 %, 64x64
  69.9 -> 74.7 %, 16x16 10.1 -> 7.3 %, Ir -3.5 %: the same direction, smaller. VP9, AV2, VVC
  and the other AV1 rungs were not measured (VP9's callgrind arm overran and was stopped).
- Better or stale: not decidable from single clips (30-frame diagnostics go both ways). It is
  a rule whose input changed meaning by accident; the gate proof below decides it.

## 2. The static / zero-vector gate, offline (rankings, not bounds: see the box)

> **Read first (coordinator, 2026-12-03, from real encodes).** Two flaws in the offline tables
> of sections 2, 5 and 6, so none of them chooses an operating point:
> 1. **Label leak.** The "left/top coded as copies" evidence (the static-copy predicate,
>    `mv_range.py copy`, and the static rule in `mv_range.py rule`) is main's own decisions,
>    i.e. the truth. In the encoder the neighbours are the rule's own decisions and cascade;
>    without the leak the same rule cost 2-6 % J on low-light clips, and the loops measured
>    +1.9..+2.5 % dJ on the pool.
> 2. **Single-frame loss.** Every loss column here (the gate forms' RD loss, `rule`'s dJ / dD)
>    prices one frame. A block accepted against the reconstruction keeps an error up to the
>    bound every frame; two changes priced at ~0.03-0.05 % J here measured +2..+5 % in real
>    loops. Main's scene flag (source against source) is what prevents that carry-over.
> The tools print this warning. The tables stay valid as rankings of evidence (AUC, recall,
> stability across rate and content); they are not a quality bound.


The owner's definition: "fully refined means it would not be chosen to be improved at the
current QP anyway"; static skip only on fully refined background. One definition is shared
with the analysis designer and the data agent.

- **Data:** `tools/dev/mv_range.py record` keeps, besides the analysis' per-block results,
  per frame the quantizer, its sample step (`frame/step`, new label column), λ and the noise
  sigma, and per 16x16 block of every frame the reconstruction's coded SSE and the source's
  spatial variance. Sets: H.264 and AV1 medium at rungs 300, 800 and 1500, the 162 graded dev
  clips, 30 frames. The exhaustive oracle (`mv_range.py oracle`, GPU) runs on the r300 and
  r1500 sets; their reconstructions are staged in scratch only while it runs.
- **Proof:** `mv_range.py gate DIR...` (`eval/nceval/gate_forms.py`): truths (zero-good: the
  zero vector within 2 SAD-λ bits of the oracle's RD best; static: zero-good and the
  reference's coded MSE within step^2/12), forms (`scene` today, `recon`, `recon/step` with
  v0.12.0's 0.15 as a named point, `recon-ref/step`, `recon/noise`, `refined` = the owner's
  predicate at gate time), one threshold fitted on half the families at a loss budget,
  reported on the other half by rung, codec and content class with the spread of the called
  share and loss (stability). Still to add: the compute-vs-RD front priced by the rung's k
  (`eval/configs/front_k.json`) with frame_cost's per-path cost calibration, and the three
  rungs' points.

## 3. The planner's ground truth (capture design)

Two label-dump options, exact for the stream (the preset's own encode is what is written):

- `--label-plan-terms`: the plan table, one row per square node of every planned inter
  superblock, parents before children, every node costed as a leaf whether or not the plan's
  early exit reached it (`partition_plan/terms.rs`): variance and mean energy at the search
  and zero vectors, λ, leaf and split bits, the bias after the split selector, the
  superblock's limits and their inputs, flags (static, noise split, may be leaf / split).
  The planner's whole decision can be recomputed offline under other parameters
  (`docs/analysis/nn-dataset-schema.md`, "plan/").
- `--label-tool-nodes` with a first `--label-tool` that switches the RD partition search on
  and widens it: each superblock is coded once more in a trial that is undone, and that
  trial's nodes are recorded with every candidate coded in full (leaf, quad split; static
  nodes' alternatives too, recorded and never chosen): per node the coded J, distortion, bits,
  time and work of the leaf and of the split. That is the oracle the plan table is fitted
  against: per node, RD cost lost by the planner's choice against the better coded one, and
  the work each choice costs.

Fit (to come, as a `tools/dev/refit.py` target): the planner's parameters (λ scale, split
rate factor, bias base / slope / clamps, dc bits, distortion cap, the static rule) as a
cost model against that truth, objective RD cost lost against the oracle choice per
instruction saved, fitted on half the pool by family and reported on the other half, one
form for every codec unless the data shows a codec reason, monotone across rungs. Transform
size is not in this capture (the choice is inside each backend); `node/max_tx` and
`tx_blocks` record what each candidate coded. Validation before any screen: one whole-pool
`tools/dev/pool_ab.py` run of the fitted setting, its predicted change stated in advance.

## 4. First fits (2026-12-03, `planner_capture.py fit`, dataset planner-capture-2026-12-03)

The planner recomputed from the plan table matches the encoder's leaf cost exactly (median
difference 0.00 %). RD is the truth trial's coded J of the plan's leaves over the oracle tree's
(bottom-up cheaper of each node's coded leaf and its quadrants), summed over the clips; FIT 75
clips, CHECK 86, by family. Grid: lambda_scale, split_rate_factor, dc_bits as 0.5-2x of shipped,
bias x0.9-1.1, the static rule on/off.

| rung | shipped CHECK | fitted (on FIT) | fitted CHECK | leaves / oracle shipped -> fitted |
|---|---|---|---|---|
| AV1 medium | 1.87 % | lambda_scale 3, split_rate_factor 1, static rule off | 1.78 % | 1.32 -> 1.47 |
| AV1 slow | 1.97 % | lambda_scale 4, split_rate_factor 1, static rule off | 1.80 % | 1.31 -> 1.40 |
| HEVC medium | 2.47 % | split_rate_factor 4.5, bias x1.1 | 2.62 % (worse: FIT gain 0.01) | 1.37 -> 1.39 |

- AV1: a small, consistent gain on the held-out half (0.09 / 0.17 points of the trial's J), at
  more leaves (more mode decisions); monotone in direction (slower rung, larger λ scale). By
  content it is not uniform: drone loses (1.30 -> 1.45 %), pan, static, lowlight, videocall,
  bodycam gain. The static rule off is part of the fitted point (the owner's static question).
- HEVC: the shipped point is at this model's optimum; the grid's best on FIT does not hold.
- The shipped planner codes 27-37 % more leaves than the oracle tree; part of that is the
  capture's limit: 16x16 splits are mostly abandoned at the leaf's cost, so the oracle keeps the
  16x16 leaf (a bias towards larger blocks in the oracle).
- What it is not: the benchmark's dJ (no rate control, no later frames, a J in the trial's own
  units), and no CPU figure beyond leaf counts and the trial's wall clock. Nothing is proposed
  for a screen before one whole-pool `tools/dev/pool_ab.py` run of the fitted AV1 point with
  its prediction stated in advance.

## 5. The static-rule predicate on AV1 medium (`mv_range.py rule`, 2026-12-03)

The static-rule agent's predicate (work/static-rule 7a0041467: zero SAD vs recon <= t x step,
zero the analysis' best, left/top coded as zero-vector copies), on gate-records-2026-12-03 and
the same encodes' reconstructions, 162 clips per rate. Analysis zero is approximated per leaf
(the records keep the analysis vector of each leaf, not of each cell); AV1 medium is one layer.
dJ = the mistakes' (zero-copy SSE - coded SSE - lambda x coded bits) over the frames' J; dD the
distortion part only (an upper bound).

| rate | t | area | recall | precision | dJ % / dD % |
|---|---|---|---|---|---|
| 300 | 0.10 | 24.6 % | 0.670 | 0.9967 | -0.005 / +0.005 |
| 300 | 0.15 | 26.8 % | 0.730 | 0.9954 | -0.003 / +0.015 |
| 800 | 0.10 | 18.9 % | 0.604 | 0.9932 | -0.005 / +0.006 |
| 800 | 0.15 | 22.5 % | 0.716 | 0.9891 | +0.003 / +0.030 |
| 1500 | 0.10 | 15.5 % | 0.549 | 0.9912 | -0.004 / +0.006 |
| 1500 | 0.15 | 19.7 % | 0.692 | 0.9848 | +0.004 / +0.031 |

Smooth path (the left 16x16's coded vector, whole samples, non-zero, SAD <= 0.05 x step): area
24.8 / 15.0 / 9.6 %, residual-free in main 62 / 57 / 57 %, dD +0.48 / +0.28 / +0.16 % (r300 /
800 / 1500). Its dJ is negative (-0.5..-1.4 %), which needs the frame table's lambda checked
against the trial's J units before it is believed.

## 6. Results of the gate and copy tables (2026-12-03; flawed as the box in section 2 says)

- **Static-copy predicate** (`mv_range.py copy`, gate-records-2026-12-03, truth = main coded a
  zero-vector copy without residual): with the leaked same-frame neighbours, AV1 medium P 0.991
  R 0.68 on 22 % of the area, H.264 P 0.991 R 0.13; with only the blocks outside the
  superblock (no leak), AV1 R 0.02, H.264 R 0.085. So without the leak no pre-search evidence
  separates main's copies from their near-misses at 99 % precision. The near-misses (what main
  coded instead): AV1 a zero vector with a tiny residual (51 %, median 2.2 bits) or a shift
  under half a sample (38 %); H.264 a zero vector with a residual of ~0 luma bits (96 %).
- **Gate forms by rate** (`mv_range.py gate`, H.264 medium, one threshold fitted at a 0.1 %
  single-frame budget, CHECK): called share r300 / r800: scene 20.4 / 10.6 %, recon/step 11.3 /
  4.4 % (drifts 2.6x with rate), recon-ref/step 2.7 / 4.0 %, refined (the owner's predicate at
  gate time) 2.2 / 2.4 % (most stable; AUC vs static 0.90). Taking the reference's coded error
  out is what keeps the operating point fixed across rate. The r800 records are a5377117b's
  build (scene is another statistic there). Same build at r300 and r1500 (both main's records,
  243 clip-rate sets): called share r300 / r1500 at the one fitted threshold: scene 18.2 / 18.0 %
  (loss 0.068 / 0.050 %), recon 6.9 / 15.5 %, recon/step 11.2 / 3.4 %, recon-ref/step 2.8 /
  4.9 %, recon/noise 2.4 / 5.2 %, refined 2.3 / 2.4 %. On one build the scene input (source
  against source, rate-blind by construction) is both the most rate-stable and the widest at
  equal single-frame loss (18 % at 0.06 %; main's own 0.5 limit: 28 % at 0.23 %, precision
  0.74); the forms read against the reconstruction drift with rate unless the reference's error
  is taken out. With the carry-over of section 2's box, this favours keeping the scene flag as
  the static input, which is what the real loops found.
- **Datasets:** /mldata/nanocodec-datasets/gate-records-2026-12-03 (records; the H.264 r300 and
  r1500 oracles under `h264-medium-r300/oracle`, `h264-medium-r1500/oracle`, computed against
  the first record run's reconstructions of the same streams) and planner-capture-2026-12-03.

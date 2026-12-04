# Handoff: tunable parameters and Pareto tuning

## Current protocol (2026-11-11; `eval/nceval/tune_pool.py`)

Everything a study does is in the `tune_pool` module docstring; this is the
short version and what was measured.

```sh
cd eval
python3 -m nceval.tune search --study av1-fast-1 --codec av1 --preset fast \
    --binary BIN --commit COMMIT --space tune_spaces/av1-fast.txt --trials 100
python3 -m nceval.tune front --study av1-fast-1
python3 -m nceval.tune finalists --study av1-fast-1   # search runs it after the last trial
python3 -m nceval.tune write-presets --study av1-fast-1
python3 -m nceval.tune agree --studies X-a,X-b        # two --half a/b studies of one preset
```

- **Objectives** (both vs the preset tuned): J_real quality (PSNR-YUV, VMAF v1,
  MS-SSIM on every frame, GPU metrics, equal thirds, class-balanced; the same
  Runner and points as `nceval.screen`) and x86 callgrind instructions per frame
  (`tune.COST_CLIPS`, key + 12 P at fixed QP, amortised over 300 frames).
  Pareto front over (J, CPU); J_real's class and buffer guards are constraints.
- **Clips:** the train-split families of the study's pool draw L1+L2 (rotation
  key recorded), 32 trial clips round-robin over strata, the rest re-check
  clips (`--half a|b`: alternate clips, for two agreeing studies). L3 of the
  same key never shares a family with them. TEST and adv12 never enter.
- **One rung per clip** (rungs cycled over the set, fixed per study): the
  candidate's point is priced on the anchor's cached full curve as an
  equivalent rate delta (`jreal.point_quality`). A trial whose per-clip delta
  trends with the rung (> 1 % over the ladder, |t| > 2.5) reshapes the curve
  and is re-measured on the full ladder (fidelity `ladder`).
- **Stages:** 16 clips first (callgrind runs alongside); a confident loss
  (interval lower bound > +0.5 %) or a lower bound worse than a cheaper front
  point stops the trial with its stage-1 values (fidelity 1); otherwise all 32.
- **Trust region:** at most 20 parameters; each domain is the preset value
  +-15 % of its registered range and within x/÷2 of a positive value (explicit
  bounds in the space file win); an edge the front presses on is widened every
  25 trials, when the front is also re-measured on 16 fresh re-check clips and
  any point whose gain shrinks by more than half is dropped.
- **Finalists:** top 5 of the front by J + k dCPU (`--k`, 0.6; 0.1 for
  Default quality arms): Jetson cycles (`nceval.jetson`, jperf on the cost
  clips under the timing lock; build shared with chart refresh), then L3 of the
  study's draw, single-point (one rung per clip over the whole disjoint L3
  pool; the full ladder if the change reshapes the curve), J with dCPU =
  (2 Jetson + x86) / 3. Only BETTER
  passes. The report gives each finalist's trial J vs L3 J (the overfit gap);
  a study whose L3 gains are under half its trial gains is DISTRUSTED.
- **Output:** `write-presets` writes `eval/preset_candidates/<preset>-<study>-tN.toml`
  for passed finalists and `$NC_DATA_ROOT/tuning/<study>/{report.md,front.png}`.
  Nothing lands automatically.
- **Mechanics:** Optuna TPE (multivariate, constant liar), 2 trials at once
  sharing <= 8 workers, machine-wide CPU/GPU slots, streamed cached points (no
  YUV), studies in `$NC_DATA_ROOT/tuning/<study>.sqlite`: rerun `search` to
  resume. The study refuses a changed binary. Spaces: `eval/tune_spaces/`.

### Study design: sensitivity first, CPU as a constraint (owner, 2026-11-11)

The presets were tuned one lever at a time, so they are unlikely to be a
local optimum, and 40 trials over 15 guessed parameters settle nothing:

1. `tune sensitivity --space tune_spaces/<codec>-sensitivity.txt`: ~30
   candidates, two values each side of the preset, one at a time, single-point
   J on the first 16 trial clips plus x86 CPU. Writes
   `$NC_DATA_ROOT/tuning/sens-<codec>-<preset>-<rotation>/{sensitivity.md,
   space.txt}`: the table, and the live parameters (at most 20, by effect)
   with ranges widened 2x where the swept edge lost no more than 2 % J.
2. `tune search --space .../space.txt --cpu-max 1.01` (maximise J at equal
   speed) and `--cpu-max 0.90` (a faster point), 150 trials each, multivariate
   TPE; finalists (J < 0, feasible) through single-point L3 with the overfit gap.
   The first AV1 Fast equal-CPU study (`av1-av1-fast-eq-2026-11-11`, 120
   trials over the 20 widened live parameters) found nothing: 94 trials broke
   the CPU cap, most of the rest the class guard, only the preset was
   feasible. Joint moves of every parameter sum many small losses, so a new
   study now starts from the sweep's own improvements: the best 1, 2, 3, 5
   and 8 single moves within the cap combined (`sensitivity_seeds`), then TPE.
3. `tools/dev/tune_overnight.sh COMMIT [ROTATION [TRIALS]]` runs 1-2 (equal CPU
   only, 120 trials) unattended for a queue of presets, two at a time:
   AV1 Fast, HEVC Faster, H.264 Default, AV1 Default, HEVC Default, AV1
   Faster, H.264 Faster, AV2 Default, VP9 Default (owner's order,
   2026-11-11). Every codec's space includes `rate.cadence_scale` (layer
   cadence was just re-tuned). Resumable; logs
   `$NC_DATA_ROOT/tuning/overnight-<rotation>*.log`. Finalists that pass L3
   with a clear gain are landed by hand (guards as guidance), the overfit gap
   in the commit.

### Spatial SVC presets (2026-11-13)

The four SVC presets (AV1 L2 Medium, AV1 L2 Fast, VP9 L2 Medium, VP9 L2 Fast;
two spatial layers, 720p over a 360p base) tune through the same `search`,
`sensitivity`, finalists and levels as every preset:

- **Objective:** J of the full-size output (operating point 0) at the total
  stream rate (both layers). Nothing changes for that: our encoder's
  reconstruction is the full-size output and the stream's bytes are both
  layers.
- **Base-layer guard:** every CBR point of a two-layer setting (`--param
  spatial.layers=2`, detected by `nceval.cbr`) also decodes and scores its
  base layer (operating point 1) at its own rate against the source
  downscaled to the base size (`nceval.svcbase`: AV1 dav1d at the base's
  operating point; VP9 vpxdec on `nanocodec extract --base-only`; both must
  equal the encoder's `--layer-md5`; pool clips' rotated starts work). The
  trial's class-balanced base-layer single-point J is an Optuna constraint,
  at most `jreal.SVC_BASE_GUARD_PCT` (+2 %); the full-ladder path (curve
  reshaping, L2/L3) has the same guard in `jreal.objective` ("svc
  base_quality"), so screens and `levels` report it too.
- **CPU:** the two-layer encode's callgrind instructions (both layers).
- **Queue:**

  ```sh
  cd eval
  cat tune_spaces/av1-sensitivity.txt tune_spaces/svc-spatial.txt > /tmp/av1-svc.txt
  python3 -m nceval.tune sensitivity --codec av1 --preset l2-medium --binary BIN \
      --commit C --space /tmp/av1-svc.txt
  # then search --space <the sweep's space.txt> --cpu-max 1.01, as any preset;
  # likewise AV1 L2 Fast, VP9 L2 Medium and VP9 L2 Fast (vp9-sensitivity.txt)
  ```

  `tune_spaces/svc-spatial.txt` adds the SVC levers (base rate share, box
  downscale, bilinear proxy); `spatial.layers`, `spatial.base_scale` and
  `spatial.inter_layer` are the operating point's definition, not levers.
  A two-layer point is one encode of both layers plus a base-layer decode and
  its metrics at quarter size. The SVC chart (`nceval.svc_chart`) stays the
  published view.
- **Note for the VP9 L2 Fast study** (vp9-svc-opt, 2026-11-13, after the
  per-layer contexts, spatial-svc.md section 11): `spatial.base_box_downscale
  = 0` on VP9 L2 Fast is quality-neutral on op 0 (L1 J +0.07%
  [-0.16, +0.33], n 24) and improves the base layer by -5.2% balanced
  (median -2.1%), at the cost of the Lanczos-3 downscale (about 14% of an
  AV1 L2 Fast encode's instructions). It is a speed/base trade for the tuner,
  not adopted. Also measured (L1, VP9 L2 Medium): `spatial.enhancement_intra_gate =
  0` neutral (J -0.14%), base share 0.42 worse (J +2.4%).

### Three-layer SVC presets: AV1 L3 Medium, AV1 L3 Fast (2026-11-13)

New tuning targets (720p over 360p over 180p, L3T1; spatial-svc.md section 12):
`presets/av1/l3-medium.toml` (AV1 Default + `spatial.layers = 3`) and
`presets/av1/l3-fast.toml` (AV1 L2 Fast's levers at three layers),
tracked on the SVC chart (`nceval.svc_chart`: op 0 at the total rate, the
360p operating point vs AV1 Default at 360p, the 180p one vs AV1 Default at
180p).

- **New levers:** `spatial.s0_rate_share` (0.08, range 0.05-0.60) and
  `spatial.s1_rate_share` (0.26, 0.10-0.70), the 180p and 360p layers' caps
  (their sum at most 0.90; the 720p layer takes the rest plus their unspent
  bits). Gemini's defaults from 10 pool clips; achieved shares 5 / 20 / 75 %.
  The trade: a larger `s1_rate_share` helps the 360p operating point and
  costs op 0 (spatial-svc.md 12.8). The three-layer controller's own
  constants (`THREE_LAYER_*_FLOOR_RATIO`, `THREE_LAYER_*_LEAD`,
  `MIDDLE_LAYER_KEY_BOOST_SCALE` in nc-encoder `spatial.rs`) are not params
  yet; register them before a study if the shares alone stall.
- **Not ready in the harness:** `nceval.cbr` / `svcbase.is_spatial` know two
  layers only (`spatial.layers=2`), so a three-layer CBR point today gets no
  lower-layer guard. Before a study: extend the guard to the 360p operating
  point (op 1: `own_base_layer(..., spatial_id=1)`, rate = S0 + S1 bits,
  `av1_operating_point_bits(stream, 1)`) and the 180p one (op 2:
  `spatial_id=0, steps=2`), as `svc_chart` already scores them, and add
  `tune_spaces/svc3-spatial.txt` with the two shares.

### Landing a study's finalist (2026-11-12)

1. Re-check the finalist's moves against the current head on the pool levels of
   the STUDY's rotation (so L3 shares no family with the study's clips); decide
   on the disjoint L3 alone, not the L2+L3 pool (L1/L2 contain study clips).
2. A rate-control or structure move (rate.*, layers.*, cadence, key, LTR) runs
   the long-horizon check BEFORE landing: 720 frames, keys every 10 s, full
   ladder, old vs new, on the long clips (`long.json`). H.264 Fast's QP cadence
   1.3 passed L3 (-2.27%) yet lost +3.3% J and +24% worst-1% on the long static
   clip; it was reverted (c142e2f7). The tuner's finalist stage now runs the
   three long clips as a guard for such moves (`long_horizon_guard`),
   calibrated on run-to-run noise: HEVC Fast vs six quality-neutral
   perturbations (`decision.lambda_scale` 0.995/1.005, `hevc.inter_rounding`
   127/129, `hevc.lambda_scale` 0.997/1.003; 720 f, full ladder) gave per-clip
   null mean / sd of J static -1.14 / 2.09 %, crowd -0.08 / 0.12, pan -0.32 /
   0.48; worst-1 % PSNR BD static +11.8 / 14.9 % (crowd 0.5, pan 0.75 sd); key
   pulse static +0.49 / 0.45 dB. The static clip's worst-1 % and pulse are
   noise on their own, so each term is a z-score against its clip's null and
   averaged over the three clips; mean z > 2 fails (J first). By that guard
   the reverted cadence 1.3 (J z -2.6) and HEVC Fast's three finalists would
   have passed; the revert stands (owner's call: J was worse on static), and
   the lambda alone landed (3bc00fc9). Nulls exist for HEVC and H.264 (H.264
   Fast: static J +2.49 / 3.25 %, crowd 0.06, pan 0.04 sd; worst-1 % PSNR
   static +6.7 / 9.6 %; pulse static +0.24 / 0.29 dB); other codecs use HEVC's.
   One clip beyond 3 noise-SD also fails. Re-tested with the calibrated guard,
   H.264 Fast's cadence 1.3 failed it (3-clip J +2.91 %, static z +4.7).
3. A Default change goes into the codec's `DEFAULT_PARAMS`; every preset of the
   codec that does not set the moved parameters pins the previous values, and
   their streams are compared byte for byte before landing.

### Measurements behind the design (2026-11-11)

- **One rung on more clips beats the full ladder on fewer**, at equal points
  (102 recorded screens' curves rebuilt from the point cache; 21 candidates with
  >= 20 clips; target the full-ladder J on a disjoint half of each candidate's
  clips, 200 splits): 8 points, single-point on 8 clips r 0.38 / sign 74 %
  vs full ladder on 2 clips r 0.27 / 63 %; 12 points r 0.43 / 74 % vs 0.32 /
  68 %. Per clip, the single-point estimate tracks the clip's full BD at r 0.98
  / 0.97 / 0.93 on rungs 1 / 2 / 3 but only 0.57 at the lowest rung (the
  curve's end is extrapolated): rung 0 points are the noisiest.
- **Stopped trials:** returning stage-1 values vs flagging them infeasible made
  no difference to TPE on a synthetic two-objective problem (hypervolume 2.95 +-
  0.32 vs 2.98 +- 0.42, 12 seeds); values are kept (simpler, no false
  constraint model).
- **Clip subsets** (`eval/nceval/clipselect.py`): on 31 recorded candidates
  (|J| <= 3 %) x the 29 TRAIN+VAL clips, greedy subsets chosen on training
  candidates predicted held-out candidates' 29-clip J at r 0.945 (k 8) and
  0.959 (k 12), sign 98-99 %, against 0.824 / 0.902 (sign 92 / 97 %) for random
  stratified draws; CUR (pivoted QR on the top components) did no better than
  random (0.77 / 0.87). Components: static vs moving (30 %), bodycam/static vs
  pan (24 %), crowd/lowlight vs static/pan (14 %). The greedy subsets differ
  from fold to fold (none in more than 38 % of folds at k 8), so rotate them.
  The pool itself has no such data yet (3 pool runs): `tools/dev/
  clipselect_overnight.sh BIN` measures it (H.264 Fast, then AV1 Fast, 16
  trust-region perturbations on one clip per pool family each; resumable).
  Until it reports, studies take the stratified draw above.

### Verification study `tp-av1-fast-v1`

AV1 Fast, 15 parameters (`eval/tune_spaces/av1-fast.txt`), 20 trials, on
2026-11-11 with the GPU slot queue saturated by other agents (52 waiters):

- **Wall time:** anchor curves of the 32 trial clips about 25 min once (shared
  with any study of the same build and preset); a trial stopped at stage 1 took
  175-250 s (median ~190), a full trial 340-470 s; two trials in flight gave 20
  trials in 72 min (3.6 min per trial). 14 of 20 trials stopped at stage 1,
  saving ~180 s each (about half a full trial). A 100-trial study is about 6 h
  on a machine this loaded, roughly half that on a quiet one, plus finalists.
- **Sanity:** the preset itself measured J +0.00 %, CPU x1.001 (Jetson +0.0 %);
  front: preset, #13 J -0.62 % at CPU +3.4 %, #18 J -2.79 % at +8.3 %, a
  quality-for-CPU curve. At k 0.6 neither beats the preset, so there were no
  finalists (L3 runs only for points with J + k dCPU < 0); at k 0.1 #18 would
  qualify. No trial was escalated by the rung-trend guard.
- **Start-up trials:** all 12 TPE random starts (all 15 parameters moved at
  once) lost 2.5-7 % J, while single moves of similar size on the same clips
  were within +-1.3 % (`av1.near_count` 2 -0.92 %, `av1.chroma_delta_q` -35
  -1.33 %, `decision.exact_rank_margin` 1.5 -0.49 %, `av1.cdef_local_search_period`
  3 +1.00 %: leads, not evidence). Start-up trials now move a third of the
  parameters each (`sparse_moves`).
- Not run to the end: L3 of a finalist (79 clips in 7 parts, ~26 min a part on
  this load); the Jetson cost and the L3 start were exercised.
- Since then (coordinator, 2026-11-11): L1 screens are single-point, and L3 is
  single-point for parameter-only changes (`nceval.levels`, PROCEDURES). L1's
  chosen sets wait for the pool response matrix: the screen-history greedy
  sets cannot be used, since about half their clips (bodycam_bc1,
  crowd_mot17_09, static_cam22, ...) are not in the graded pool. When
  `tools/dev/clipselect_overnight.sh` finishes, run `nceval.clipselect select
  --matrix ... --k 8,12,16 --l1-out eval/clipset/l1_sets.json` (it writes sets
  only if greedy beats random draws' p90) and land the file.

### `tp-av1-fast-v1` resumed to 40 trials (single-point L3 finalists)

- Trials 20-39 were all full fidelity (TPE had left the losing region), 180-340
  s each; median over the 40 trials 250 s, 14 stopped at stage 1, none
  escalated by the rung-trend guard.
- Re-check at 25 trials on 16 fresh clips: every front point held its gain
  (#13 -0.62 -> -1.63 %, #20 -2.32 -> -2.35, #21 -2.83 -> -3.09, #22 -3.45 ->
  -2.84); none dropped.
- Front: a quality arm, J -2.3 % at CPU +6 %, -4.0 % at +9 % (#26), -5.5 % at
  +21 % (#33). At Fast's k 0.6 nothing beats the preset (best score +1.3), so
  `search` proposed no finalist. The common moves: `av1.near_count` 2, lower
  `planner.depth_removal_qp_scale`, more chroma (`chroma_delta_q` about -33,
  `chroma_noise_scale` about 4), higher `exact_rank_margin`, lower
  `codec_subpel_seed_lambdas`. Re-ranked as a quality arm (`finalists --k 0.1`)
  the best point was #33 (J -5.46 %, x86 +21.4 %, Jetson cycles +12.2 %). Its
  single-point L3 (79 disjoint clips, one rung each, dCPU (2 x 12.2 + 21.4) / 3,
  k 0.1): J -3.11 % [-5.50, -0.23], BETTER; overfit gap +2.35 points (L3 keeps
  57 % of the trial gain: not distrusted). Wall 43 min, of which 33 for the
  anchor's 306 curve points (once per anchor build; later finalists reuse them),
  5 for the 79 candidate points and 7 for the periodic-key pass, on a loaded
  machine. Candidate file and report: `$NC_DATA_ROOT/tuning/tp-av1-fast-v1/`
  (not landed: it is slower than Fast, so it belongs to a Default / between
  preset decision).

## AV1 Fast toward SVT M12's CPU (av1-fast-speed, 2026-11-13)

Fast is ~10% slower than M12 on the Jetson and ~17% on x86 (chart). The
profile is flat ([av1-fast.md](av1-fast.md), "AV1 Fast vs SVT-AV1 M12"):
Fast codes ~45% more blocks and ~80% more coefficient blocks than M12, and
per-block glue scales with that. So the parameter route to M12's CPU is
fewer, larger P-frame blocks. Suggested for the next AV1 Fast study (these
were not in `eval/tune_spaces/av1-fast.txt`): `planner.lambda_scale`,
`planner.split_rate_factor`, `planner.leaf_bits`, `planner.rect_min_log2`
(M12 has no non-square P blocks), `planner.depth_removal_qp_scale`, with
`av1.keyframe_intra_modes` now 0 (landed) and `planner.intra_min_log2`
4 (x86 -17..-18% key-frame instructions, measured with the old intra set) as key-frame levers.

## Requests from the encoder structure agent (enc-chart, 2026-11-13)

The 7eb909e8 chart's weakest presets, whose remaining levers are parameter
values, so they are the tuner's. Instructions are x86 callgrind,
crowd_mot17_09 720p at the chart's 600 kbps timing QP. "Per P" means
(40 f − key only) / 39, in M instructions.

- **AV2 Fast** (-46.5 % BD-J @ 41.2 Jetson / 101.6 x86 fps) is dominated by
  HEVC Default (-49.3 % @ 50.0 / 126.9) and level with AV1 Fast (-45.2 % @
  62.7 / 147.8). Default/Fast separation is 1.33x (bar 1.5x).
  - P frame 88.1 vs AV1 Fast 60.0; key frame 1.41G vs 0.71G.
  - The P-frame excess is spread over many items: deblock +6.8 (AV1 Fast has
    `av1.loop_filter` 0), coefficient trial pricing +5.3, zero tests and
    variance +6.3, P-frame intra +3.5 (about 10 % of P blocks are intra),
    memset/memcpy +4.3, per-block glue +5.9.
  - No single exact cut is worth more than about 1 %. b24e10b1 (exact)
    gives -0.3 %.
  - Single-lever instruction headroom on AV2 Fast (40 f, total):
    `av2.p_tx_split` 0 -3.7 %, `av2.skip_estimate` 16 -3.2 %,
    `av2.trial_distortion` 2 -0.7 %.
  - A port of SVT's linear end-of-block rate to AV2 trial pricing (as
    `av1.coeff_rate_linear`) saved only -1.4 % of P instructions, with
    -1.7 % bytes at fixed QP. Not landed: the walk under frozen models is
    already cheap.
  - The route is joint values for the AV2 Fast speed levers, with AV1 Fast's
    CPU as the target. Since 8158f7a3, `nonbase.*` lets every `av2.*` lever
    take a separate non-base value.
- **VVC Default** (-53.4 % @ 25.2 / 60.9) is dominated by AV2 Default; its
  bar is <= 1.3x HEVC Default CPU and it runs at 2.0x.
  - P frame 145.5 vs HEVC Default 81.1; key frame 2.80G vs 0.78G.
  - P-frame excess by tool: ALF decision +19.0 (6.3 of it is
    `alf_exact_decision` filtering every candidate CTB; statistics and bank
    derivation about 7), deblock +9 and transform/quant +15 (kernel side,
    Astra), intra direction search in P frames +6 (`block_mode`:
    `luma_cost`, `DirectionProxy`), inter decision +7 (choose_inter_mode
    31.2 vs 24.0).
  - Levers in place: `vvc.alf_exact_decision`, `vvc.alf_stats_row_step`,
    `vvc.alf_skip_unchanged` 2, `vvc.alf_fixed_sets`, the inter-intra
    direction search gate.
- **VVC Fast** (-46.5 % @ 44.8 / 91.9) is dominated by HEVC Default too:
  P frame 84.3 vs 81.1, key frame 1.28G vs 0.78G.

## New lever from vvc-default-speed (2026-11-13)

- `vvc.pairwise_merge_check` (Default 1; 0 takes an off-grid pairwise merge candidate on its
  SATD rank alone, without the two luma RD codings): x86 P instructions -3.1% (crowd -2.3%,
  lowlight -6.2%, bodycam -0.9%; 720p CBR 600, 30 f). The SATD winner wins the RD check in
  71-85% of checks. L1 J -1.27%, L2 (ladder, 48 clips) J -1.29% [-1.74, -0.91] at k 0.6, but
  quality +0.5% (full / low): at Default's k 0.1 about +0.2%, so not adopted alone. A
  candidate for VVC Fast-like trade-offs or a joint study (with `vvc.pairwise_merge_reach`).

## New levers from the encoder speed agent (vvc-enc-speed, 2026-11-13)

- `vvc.alf_bank_interval` (Default 4; range 1-16, suggested search 2-12) with
  `vvc.alf_reuse_on_only` (Default 1): L2 neutral at 4 and 8 (x86 P -5.6% / -6.0%);
  joint with `vvc.alf_stats_row_step` (derivation pictures only now) and
  `vvc.alf_lambda_scale`. docs/handoff/vvc.md "vvc-enc-speed".
- Every ALF search setting (`vvc.alf_*` but the SPS flag `vvc.alf`) takes a non-base
  value since vvc-enc-speed step 2: `nonbase.vvc.alf_bank_interval` 16 with a base value
  of 1 derives the bank on base (cadence) pictures only and reuses it on the others
  (crowd 12 f: streams differ from interval 1 everywhere, as intended); not screened.
  The remaining P-frame ALF cost on Default is about 15 M of 146 M (exact pass 6.6, of
  it filtering 5.5 that the chosen CTBs need anyway; classification 2.4; statistics
  and derivation on derivation pictures).
- Key-picture levers (vvc-enc-speed step 3, landed off; x86 tune cost key frame vs 3869.5 M,
  COST_CLIPS geometric mean): `vvc.chroma_rd_candidates` (full chroma RD only for the N
  cheapest by SATD; range 1-4) 2 -2.4%, 1 -3.8%; `vvc.isp_residual_gate` 1 (no ISP where
  the best whole-CU direction codes no luma residual) -0.7%; both (2 + 1) -3.1%. P frames
  unchanged. Existing key levers with more headroom: `vvc.rd_candidates`
  (`vvc.rd_proxy_margin` removed 2026-12-02, param purge round 2), `vvc.angular_step`, `vvc.angular_candidates`, `vvc.isp_modes`.
- Existing levers measured on VVC Default (x86 tune cost P vs 183.2 M):
  `vvc.inter_intra_dc_only` 1 -2.9%, `decision.intra_directional` 0 -0.9%.

## Steady-state levers from the stream-analysis agent (2026-11-14)

From docs/analysis/steady-state-tools-2026-11-13.md, findings 2 and 3. Finding 3 is for a
joint study with a 600-frame final (`--final-frames`); finding 2's lever was not landed.

**`decision.moving_zero_bits` / `decision.moving_zero_camera`: built and measured, NOT
landed.** It lives on branch `movingzero-lever` (2f980694, on e305a19a). The lever is a
shared-engine term (`decision.rs` `moving_zero_bits`). It adds this many bits (times λ) to
the zero vector's rate on blocks whose motion-search vector moves at least a sample, in
frames whose camera displacement is at least `moving_zero_camera` samples. Intra still
competes with the winner's plain cost.

Why it was not landed:
- It gained nothing material (below).
- Its off path, though stream-identical for every codec's Default and Fast
  (`tools/dev/offpath_ab.sh`), cost +0.04 to +0.27% x86 instructions (H.264 Fast the most).
  That is a per-candidate check in the ranking.
- Landing it free would need the ranking split by a const generic. That is not worth it
  for a lever with no measured gain.

- **Cause it targets.** The motion is found and then lost. An instrumented encode (not
  landed) logged search, chosen and skip vectors per block.
  - H.264 pan (`pool_pan_bdd100_bdd_00ce8219`, 350 kbps): 33-36% of macroblocks after
    frame 75 chose the zero vector although the search found ≥ 1 sample of motion. In all
    of them zero was the P_Skip vector (H.264 §8.4.1.1).
  - H.264 body-cam 212 kbps: 23%. AV1 body-cam 212 kbps: 20%.
- **Existing gates cleared** (same clip, 600 f, both rates):
  - sub-pel gates off (`h264.subpel_skip_variance`, `decision.codec_subpel_seed_lambdas`,
    `decision.skip_no_refine_lambdas` 0): sub-pel area +4-6 points, zero area −1;
  - `h264.static_skip` 0: no change;
  - the zero-SAD search shortcuts (`analysis.static_sad_per_pixel`,
    `analysis.one_position_sad_per_pixel`, `analysis.skip_hme_sad_per_pixel` 0): no change.
  - None of them changes quality by more than 0.03 dB.
- **What the lever does** (8 bits, diagnostic clips, steady windows):
  - H.264 pan 350: zero area 67 → 36% (x264 23%), sub-pel area 15 → 28%, +0.29 dB PSNR-Y
    and +0.35 dB MS-SSIM at +1% bits.
  - Pan 999: +0.05 dB.
  - Body-cam: within ±0.05 dB.
  - AV1: zero area −2 to −14 points, quality −0.2 to 0.0 dB (MS-SSIM −0.18 dB on body-cam 71).
  - At 24 bits, H.264 body-cam 71 kbps lost 0.7 dB.
- **BD, 600 frames, key every 300** (`nceval.cbr --baseline-binary`, CBR ladder, held-out
  pool clips, PSNR-YUV / VMAF v1):

  | Codec | Clip | PSNR-YUV | VMAF v1 |
  |---|---|---:|---:|
  | H.264 | pan bdd 00d7268f | +0.92% | +0.58% |
  | | pan jaad 0199 | −0.46% | −0.56% |
  | | crowd mot20_02 | −0.11% | −0.63% |
  | AV1 (350 / 1000 kbps rungs) | pan bdd | +0.26% | +0.33% |
  | | pan jaad | +0.45% | +0.97% |

  - Body-cam arrest_a has only 2 legal rungs, so it gives no BD: +0.07 / +0.13 dB PSNR-YUV
    at 128 / 223 kbps.
  - The drone clip, static chad_4_109, meva_bus_g506 and crowd chad_1_093 are
    byte-identical: the camera gate is never met.
- **Reading.** The zero-vector chain is real and the lever removes it, but the quality it
  costs is small. Finer vectors are not where the steady-state pan loss to x264 sits.
  If a later study wants it, rebase the branch and make the off path free first.

**Finding 3: AV1 partitions and transforms shrink as qindex falls (SVT's hold).**

- **What the study showed.** In steady state on crowd and static our AV1 lowers qindex by
  about as much as SVT M8 (crowd 999: 169 → 154 vs 173 → 146). Our share of blocks ≥ 32
  then drops 2-8 points (crowd 999: 84 → 75%), and our inter transforms ≥ 16 drop 2-26
  points (static 880: 74 → 48%). SVT's block share moves −2.4 to +1.3 points, its
  transforms −2.5 to −10. On crowd 999 SVT is 1.2 dB ahead at 3% more bits with 90% skip
  (ours 85%).
- **λ.** Our AV1 λ is a fixed ratio to the squared quantizer step at every qindex
  (`av1.lambda_per_step_squared` 0.135 × step² × `decision.lambda_scale`). So λ alone does
  not tilt toward splitting as qindex falls. The q-dependence comes from the planner and the
  transform gate:
  - `planner.bias_base` − `planner.bias_q_slope` × q (1100 − 150 q ‰, clamped to
    `bias_min` / `bias_max`): the parent multiplier rises toward 1100 as q falls, which
    favours splitting;
  - the 64 → 32 cap `planner.high_8x8_cost_variance` × `qp_weight(qp)`: `qp_weight` falls
    with qp, so more superblocks are capped at 32 at fine quantizers;
  - depth removal (`planner.depth_removal_th_32_16`, `_16_8`, `_qp_scale`,
    `depth_removal_min_quantizer`): its headroom term grows as qp falls;
  - `av1.inter_tx_split_energy` (0.25 λ): the transform-split trial runs where the
    prediction error per sample is above 0.25 λ. λ falls with the step, so more blocks pass
    the gate at fine qindex. `av1.ceiling_tx_split` also scales with λ.
- **Earlier evidence.** docs/analysis/av1-heldout-gap.md: λ × 2 lost 10-11%, λ × 0.75 was
  noise, both on 150 frames.
- **Suggested study.** A joint AV1 search over `planner.bias_q_slope` (0-400),
  `planner.bias_base`, `planner.high_8x8_cost_variance` and `av1.inter_tx_split_energy`
  (0.25-1), with a 600-frame final. Steady state is where qindex is lowest, so a
  150-frame study under-weights these. Not fixed here (coordinator: tuner's lever).

## Cyclic spatial cadence for the long-window L3 (inframe-rc agent, 2026-11-14)

**Closed: not adopted (2026-11-14).** The AV1 Default 600-frame final was J +2.01% [+1.33, +2.66] with the pan
guard tripped. The per-frame cause and a failed deeper-boost probe are in
`docs/analysis/within-frame-rate-control-2026-11-14.md` section 5.2. The lever stays off. The text below is
kept as the record of the request.

**Lever.** `rate.cadence_spatial=1`, registered and default off. In steady state the QP cadence's base boost goes to
a rotating 1/period band of still quant squares every frame, instead of to whole base frames. Band squares take
the zero vector with no search, and the start-up cadence after each key is unchanged.

**Why.** It removes the bimodal base-frame bursts behind AV1's long-window overshoot on still scenes, without a
size bound. The six still points (600 frames, key every 10 s), table in
`docs/analysis/within-frame-rate-control-2026-11-14.md` section 5:
- AV1's over-target points (+2.8% to +3.7%) land at −0.6% to +1.5%.
- Re-codes fall 84→46 (AV1) and 43→27 (H.264).
- At matched rate, PSNR-YUV moves −0.25 to +0.25 dB and VMAF −0.31 to +1.04.

**Flags (judge on the bundle).** These are for the current version, with the noise-robust candidates (section 5.1):
- H.264 meva admin 388 kbps worst-1% PSNR-Y falls 0.52 dB.
- On synthetic noisy stills AV1 loses 0.26-0.33 dB against the clean scene with the band alone. With the noise
  skip and skip budget it adds 6-43% rate. H.264 matches the skip alone.
- CPU, x86 instructions, measured before 5.1: H.264 +3.5%; AV1 +15.6% on static_cam22, mostly adaptive
  resolution staying at 720p longer.
- Moving content, a5392646, lowest rung, 600 frames: pool_pan_jaad_video_0194 and pool_bodycam_bc1_540p.
  - The rate, frame sizes and re-codes are unchanged; PSNR-YUV moves −0.01 to −0.07 dB.
  - VMAF v1 moves −0.26 to −0.56 at equal rate. This is probably the strength-scaled frame cadence missing in
    steady state, not the band (whose strength is 0 under camera motion). Not isolated.
- Build to screen: a5392646 or later.

**Long-window rate (AV1, 114 streams; measured before the 5.1 candidates).**

| | Default | Band |
|---|---:|---:|
| Median achieved / target | 0.989 | 0.991 |
| Streams more than 2.5% over target | 26 | 23 |

**Noise skip.** Band squares stay open to the noise skip alone and are settled by it, so the band does not refine
noise when `decision.noise_skip` is on. Measuring both together waits for the skip-aware budget.

**Not tested.** HEVC, VVC, VP9 and AV2 (it applies there too: engine-level, via their block-QP or segment
syntax). Fixed-QP sweeps.

**Request.** L1 and L2 on the usual draw, then the 600-frame long-window L3 for AV1 and H.264 Default. Port to the
other codecs only if those pass.

**Not handed over.**
- `inframe.budgets`: bounds bursts but costs 0.03-0.72 dB PSNR-YUV at matched rate on still scenes.
- `inframe.startup_only` (v3): costs 0.6-1.5 dB in frames 0-60.

Both stay as deployment options.

## Noise skip and noise-relative floor (static-noise agent, 2026-11-14)

Both levers are registered and off by default; every preset is byte-identical. Evidence is in
docs/analysis/static-noise-2026-11-14.md.

- **`decision.noise_skip` (c, suggested 4) with `decision.noise_skip_chroma_ratio` (suggested 2).**
  - It is a quality lever for every Default that has a static-skip path (AV1, HEVC, H.264).
  - A still block (zero vector about as good as the best match for 4 frames) whose zero-vector
    residual MSE is at most c times its cell's measured noise variance becomes a zero-vector skip.
  - The rate stays at target, because rate control re-spends the bits elsewhere.
  - At the same rate, PSNR against the clean scene rises:
    - synthetic camera-sigma still: H.264 +2.0 dB, AV1 +0.1 dB;
    - synthetic sigma 2.9 still: AV1 +1.4 dB, H.264 +0.9 dB;
    - still webcam: AV1 +0.6 dB, HEVC +0.4 dB.
  - Wanted: an L1/L2 screen per Default, with the static, lowlight and bodycam classes looked at.
    Metrics score against the noisy source, so the PSNR term may read noise removal as a loss.
- **`rate.max_quality_qp` = 10 in every preset (owner decision, 2026-11-14).**
  - It is a fixed backstop: step 2.0 samples, AV1/VP9 qindex 9, the same step in every codec.
  - Census of the day's L1 draw (588 streams: every Default, every rung, plus the 600 f long list): no
    frame of any stream is finer.
  - Sampled points: 42/42 byte-identical with it on. QP 14 would bind on one static long-window H.264 point.
  - Needs only the identity proof on a sample and the preset unit tests.
  - For AV2, see the step-mapping suspicion in docs/handoff/rate-control.md before setting it there.
- **Pair fixed 2026-11-14 (analysis §9).** Re-screen the noise skip + skip-aware budget from the fix
  commit on. The acceptance points are pan_jaad_0194 at 150 kbps (AV1), chirla cam 7 at 187 kbps over
  600 f (AV1), and meva_admin and meva_hospital_g301 (H.264).
  - Caveat: the noise skip *alone* still runs chirla cam 7 at 1.023 of target (off 1.006). Adopting the skip
    without the budget needs that looked at.
- **`rate.skip_budget` 1 with the noise skip (owner's report: a still room must not spend the target).**
  - The frame budget follows the share of the picture that the skip did not take; the underspend is
    forgiven.
  - Strength follows bits per pixel: `rate.skip_budget_starved` 0.3.
  - Webcam:
    - 1000 kbps: 199-476 kbps, within 0.2 dB of uncapped against the scene;
    - 300 kbps: 159-247 kbps, within 0.3 dB.
  - The ramp and object tests pass.
  - Tables are in docs/analysis/static-noise-2026-11-14.md §7.
  - L1 (quick, the day's draw, skip + budget against Default), J with a 90% interval:
    - H.264 −0.26% [−0.62, +0.11]
    - HEVC −0.31% [−0.74, +0.14]
    - AV1 −0.76% [−1.10, +0.13]
  - `fit_lowlight_police` is worse in every codec (+1.5 to +2.3%), as it is with the skip alone; look at it
    before adopting.
  - `pool_dancers_pristine` is better by 3-6%.
- **`planner.noise_split` 1 (AV1)** with the skip and the budget.
  - It splits large still leaves where the noise skip passes in part.
  - Webcam: AV1 1000 kbps 476 → 285 kbps at −0.07 dB against uncapped; 300 kbps 247 → 204 kbps at +0.07 dB.
  - Partition bits rise from 0.4% to 1.6% of P bits.
  - HEVC loses 0.44 dB at 1 Mbps with it: leave HEVC off.
- **`rate.noise_floor_scale` (k) with `rate.quality_floor_cadence` 1.** (Removed 2026-12-04 (source-history removal step 2, `docs/handoff/source-history-removal.md`); history below.)
  - Finest step = k × the running sigma of zero-vector blocks; it lifts on frames with under 25% still
    blocks.
  - This is what makes a still scene undershoot. With the skip, k 16 codes synthetic stills at 5-7% of a
    1 Mbps target, 1.2-1.7 dB better against clean at sigma 2.9 and 7.
  - It costs quality at camera sigma 1.15: AV1 -0.8 dB, H.264 -2 dB against clean. k = 6, 8 and 11
    are worse.
  - It is a rate-versus-refinement trade for the owner, not a tuning default.
  - Without `rate.quality_floor_cadence` 1 the floor falls below the uncapped rate-quality curve: every
    frame codes noise at the floor and no base frame refines.

## CBR ceiling and the 150-frame window (tuner, 2026-11-13)

**Ceiling grid** (`rate.*` only; 6 codecs' Default x 11 VAL clips x ladder = 50
points each, 150 f, 1 s buffer, the audit's leaky-bucket replay
`cbr_stats.replay_buffer`; `~/nanocodec-data/tuning/rate-ceiling/grid.json`):

| setting | points over target (of 50, per codec) | over 1.0 buffer | worst rate / peak |
|---|---|---|---|
| Default | 50 everywhere (median 1.031-1.047) | 6-8 | 1.19 / 1.40 |
| audit strict (re-code 1, key cap 1 buffer, repay 1 s) | 9-20 | 0 | 1.10 / 0.99 |
| re-code 1, key cap 1, repay 4 s | 10-20 | 0 (AV2: 4, peak 1.09) | 1.10 / 1.09 |
| same, repay 3 s / first-key boost 1.5 | 8-21 | 0 (AV2: 5) | 1.10 / 1.10 |

No `rate.*` setting meets "every point at or under target". The points still
over (static_otw_homes390, static_london_bus, pan_jaad_0101, crowd_pp22_051,
every rung) are the controller aiming the 150-frame average at the target and
landing above it on bursty content: a bucket held under one buffer still allows
+20% over a 5 s window. Probes (HEVC / AV1, strict plus): start-up cadence off
17 / 22 over, `rate.level_step_scale` 1 13 / 18, QP cadence off 4 / 15 (and peak
0.59). The ceiling needs a controller target margin (aim below the target, or
end the window near an empty buffer): a rate-control code change, not a value.

**J cost of the two compliant-peak settings, 150 vs 600 frames** (5 `long`
clips, full ladder, keys every 10 s, paired J vs that codec's Default):

| codec | Default rate/target 150 / 600 f | strict J 150 / 600 f | repay 4 s J 150 / 600 f |
|---|---|---|---|
| HEVC | 1.060 / 1.003 | +6.42 / +2.35 | +2.57 / +1.12 |
| AV1 | 1.063 / 1.004 | +6.93 / +5.74 | -0.27 / +2.34 |
| H.264 | 1.077 / 1.006 | +7.20 / +1.08 | +1.77 / -0.03 |

The cost sits on the static clip (strict +3.6 to +18.9% at 600 f; repay 4 s
-0.1 to +7.1%): the 1-buffer key cap shrinks every key, and on static content
a key is referenced for its whole period. Most of strict's cost is the 1 s
repay. Next round, if wanted: a cap on the first key only (or on keys while
the buffer is near full), repay 4 s, plus the target margin above.

**The objective rewards the first-key loan** (audit: long clips 150 -> 600 f,
BD-J vs x264 medium AV1 -54.7 -> -50.6, HEVC -52.2 -> -46.7, H.264 -24.5 ->
-15.9; the Default's own rate goes from 6-8% over target to on target).
Proposal, cheapest first:
1. **Ceiling guard on every screen point** (no extra encodes): a point whose
   150-frame rate exceeds its target (beyond a small tolerance, e.g. 1%) is
   priced at its target's quality only, or counted as a guard failure, so a
   change cannot buy quality with an unrepaid loan.
2. **L3 and the tune finalists on 600 frames with keys every 10 s** (two keys):
   the decision level then sees steady state and a repaid loan. Cost: L3's
   encodes x4 (about +30-45 min per L3 at 3 workers; single-point L3 keeps it
   to 79 points); L1/L2 and study trials stay at 150 f as cheap rankers.
3. Not recommended: excluding the first N frames from the score (it drops the
   key's benefit but keeps its repayment, so it penalises keys instead).
Recommendation: 1 now (code in jreal/levels, small), 2 for adoption decisions
of rate, key, cadence and key-frame-quality parameters (and the final check of
any preset bundle).

**Adopted (coordinator, 2026-11-13; both implemented):**
- **Ceiling guard** (`jreal.ceiling_guard`, `CEILING_*`): a point's achieved
  rate may exceed its target by at most 1%. Every screen and study reports it
  by name ("ceiling: ...") and the tuner treats it as a constraint
  (`singlepoint.ceiling_constraint`, also on the ladder path). Until the
  rate-control ceiling lands (rate-ceiling agent, docs/handoff/rate-control.md)
  every Default point overshot, so `CEILING_MODE` was "relative": the
  candidate's mean excess over target may not exceed the anchor's by more than
  0.25 points. **Since the debit term landed (62788659, 71cad753) the mode is
  absolute** with a 2.5% tolerance (the Default's worst 600-frame point is
  1.022 of target): on windows of at least 19 s (600 frames) any candidate
  point over target fails. 150-frame windows still end in the controller's
  last-second burst (3-12 of 50 Default points over, worst 1.13), so there
  the relative comparison stays.
- **Long-window L3** (`levels.LONG_FRAMES` 600, keys every 10 s, not pooled
  with L2; only the L3 clips with 600 frames take part, from frame 0: about 25 of 79, so its interval is wide): `screen --final-frames`
  for changes to rate, keys, cadence or key-frame quality;
  `levels final-check` uses it by default (`--final-frames 0` for the old
  150-frame L3); tune finalists use it automatically when a finalist moves a
  rate/structure parameter (`tune_pool.rate_or_structure`). L1, L2 and study
  trials stay at 150 frames.

**Parameters likely fitted to the 150-frame single-key window** (re-check on
the 600-frame window before they are trusted): `rate.first_key_boost_scale`
(2.5), `rate.key_repay_seconds` (10), `rate.first_key_lookahead`; the start-up
QP cadence (`rate.cadence_startup_period` / `_base_boost` / `_frames`: 100 of
150 frames), `rate.cadence_scale` per preset (H.264 Faster 1.15, VP9 Fast 1.3,
AV1 1.4, the held VP9 Faster #4 at 1.7); key-frame quantiser offsets
(`h264.keyframe_qp_offset`, `hevc.key_qp_offset_delta` (removed 2026-12-02, param purge round 2), `av1/vp9.keyframe_step_permille`,
`av2.key_dc_delta_q`, `av2.key_rounding_q7`, `av1.keyframe_rounding_q7`);
key-frame trellis (`quant.trellis_key`, `vvc.trellis_key_lambda_scale`);
key-frame quality arms (VVC `vvc.isp` and key chroma search, AV1
`keyframe_*` search levels, H.264 `intra8x8`); `hold.refine_octaves`; and
today's H.264 Default `h264.intra_rd` 2 (every frame, but its gain is largest
on key frames). The lambda and rounding moves landed today act on every frame
and are less exposed.

## Archive: the legacy protocol (`tune search-legacy`)

Kept to read archived studies only (`front-legacy`, `write-presets-legacy`,
`stats`). Its fixed TRAIN proxy, VMAF NEG and subsampled metrics are what the
project overfit to; nothing below is adoption evidence.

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

## Legacy caveats

- **The cost axis is now instructions per P frame** (callgrind on two clips, about 1 minute per trial). Wall time on a quiet machine is still worth a final check.
- **The proxy is 150 frames with one key frame**, against 300 in the real 10 s clips, so key-frame parameters (`h264.keyframe_qp_offset`) are still somewhat over-weighted.
- **BD-rate is against our defaults, not an external anchor.** Absolute positions come from the harness with `nanocodec-<codec>@<preset>`.
- **An earlier run hit a thread race** in the core pool (two trials on one core, truncated reconstructions). It's fixed with a per-call context manager, and failed trials are caught and recorded.

## New AV2 Fast levers (av2-fast-speed, 2026-11-13)

- `av2.deblock_chroma` (adopted 0 in AV2 Fast; Default 1): x86 -2.8%,
  Jetson -2.7%. `nonbase.av2.deblock_chroma` works too.
- `av2.cdef_check_row_period` (default 4; 8 / 16 x86 -1.0 / -1.4%, streams
  identical on crowd and bodycam): rows of 8x8 units on which CDEF's model
  strengths (`av2.cdef` 1) are checked per plane type.
- Key-frame levers on AV2 Fast, key-only x86 instructions (chart clips):
  `av2.intra_rd_candidates` 1 -17%, `av2.intra_chroma_candidates` 1 -2%,
  `av2.intra_modes` 0 -27% (1 and 2 cost MORE than 3: +14 / +25%),
  `planner.intra_min_log2` 4 (with the DC cut) a further -24%,
  `av2.intra_tx_types` 0 a further -11%. The whole cut (DC, 1, 1, min 4)
  failed L2 (quality +2.0%, static/drone class guards): search the milder
  ones jointly (the key is ~9.4% of a 150-frame run).

## AV1 Default speed levers measured by av1-enc-speed (2026-11-14)

Registered parameters only, measured against the head after the exact
speedups (bbc9a4f6). Jetson: chart clips, 150 f CBR 600, perf user cycles,
min of 2 rounds. J: `nceval.screen --max-level 1` (pool draw 2026-11-14,
quick 24 clips, k 0, so CPU is not credited). None changes the Default here;
they are for the next AV1 Default study.

| lever (Default value) | Jetson cycles | Jetson instructions | L1 J (k 0) |
|---|---|---|---|
| `av1.inter_tx_split_energy` 1 (0.25) | -2.3% | -3.2% | -0.03% [-0.38, +0.51] |
| `av1.inter_tx_split` 0 (1) | -4.5% | -4.9% | +0.59% [+0.34, +1.01] (ladder) |
| key-frame set off: `av1.keyframe_directional`, `_angle_deltas`, `_filter_intra` 0 (1) | -2.5% | -3.1% | +0.49% [-0.09, +0.79] |
| `av1.inter_tx_split_concentration` 1.5 (0) | -0.4% | -1.3% | not screened |
| `quant.trellis_chroma` 0 (0.25) | -0.2% | -0.6% | not screened |

The transform-split trials (`tree_transform_cost`: five trial transforms
and a coefficient-cost walk per tried block) are AV1 Default's largest
pricing item in P frames (x86: 2.4 M instructions per P frame on
crowd_mot17_09, 5.1 M on lowlight_city_night); HEVC Default has no
counterpart, which is most of AV1's extra pricing against HEVC. The energy
gate at 1 looks free at L1 and is the first candidate (values 0.25-2) for
the study; the key-frame set is the other large one (the Default key frame
spends 590-700 M x86 instructions in residual RD).
Logs: `~/nanocodec-data/work/av1-enc-speed/screens/`.

## VVC Default pruning levers (vvc-default-prune, 2026-11-14)

Structural decision pruning for VVC Default, all landed off (every shipped
preset byte-identical, 52/52; the off path is free on the Jetson, -0.4%
noise). Jetson: chart clips (lowlight_city_night, crowd_mot17_09,
bodycam_bc1), 150 f, CBR 600, perf user cycles, min of 3 interleaved
rounds, against the same binary with the levers off (59.0 Mc/frame; HEVC
Default 33.1). L1 J: `nceval.screen --max-level 1`, 2026-11-14 draw,
quick 24 clips, single point. Win rates and the derivation:
docs/handoff/vvc.md "vvc-default-prune".

| lever (off value) | value | Jetson cycles | L1 J |
|---|---|---|---|
| `vvc.zero_residual_texture` (0) | 0.5 | 0.0% | 0.00% [-0.07, +0.07] |
| | 1 | -2.4% | -0.15% [-0.33, +0.10] |
| | 1.25 | -4.1% | +0.06% [-0.10, +0.34] |
| | 1.5 | -4.7% | +0.54% [+0.16, +0.77] |
| `decision.seed_refine_ratio` (0; shared engine) | 1.1 | -1.7% | -0.09% [-0.19, +0.14] |
| | 2 | 0.0% | -0.02% |
| `vvc.pairwise_merge_sure_ratio` (0) | 0.9 | -0.2% | -0.24% [-0.38, -0.08] |
| | 0.97 | -0.4% | -0.15% [-0.28, +0.02] |
| `vvc.early_merge_lambdas` (0) | 0.03 | -0.9% | +0.27% [-0.07, +0.67] |
| | 0.1 | not timed | +2.7%, WORSE (crowd / low-light guards) |
| zero 1 + seed 1.1 | | -4.05% | -0.01% [-0.17, +0.21] |
| zero 1.25 + seed 1.1 + sure 0.97 | | -5.9% | +0.25% [+0.12, +0.46] |
| `vvc.inter_intra_estimated_only` (0) | 1 | -2.9% | +0.45% [+0.16, +0.96]; with zero 1 + seed 1.1 +0.85%, WORSE |
| existing `vvc.inter_intra_dc_only` 1 | | -4.4% | (with zero 1 + seed 1.1) +1.41%, WORSE |

The cheapest -8% is not in this table at equal quality: zero 1.25 + seed 1.1
(not screened together; about -5.7% if additive) is the strongest
quality-neutral candidate; the P-intra cuts buy the rest at about +0.5-1.4% J.

Suggested search ranges for a VVC Default study: `vvc.zero_residual_texture`
0.5-1.5, `decision.seed_refine_ratio` 1.0-2 (0 is off; values under 1 refine
neither seed when they are close), `vvc.pairwise_merge_sure_ratio` 0.85-0.99
(SATD leads are small: 0.8 changes nothing), `vvc.early_merge_lambdas`
0-0.05. `decision.seed_refine_ratio` is engine-wide: unmeasured on the other
codecs, so it may also suit HEVC/AV1 (both rank exact-filter seeds the same
way).

## Still-camera noise handling as a named setting (2026-11-14, demo-sources)

The owner wanted the static-noise pair available as one setting, ON in the demo
and OFF in every engine preset. `nc_encoder::still_camera_params(codec)`
(`crates/nc-encoder/src/still_camera.rs`) is the only list of its parameters:

| parameter | value | codecs |
|---|---|---|
| `decision.noise_skip` | 4 | all |
| `decision.noise_skip_chroma_ratio` | 2 | all |
| `rate.skip_budget` | 1 (bits-per-pixel strength curve) | all |
| `planner.noise_split` | 1 | AV1 only |

It lies over the preset, and explicit parameters still win:

- **CLI:** `--still-camera` sits after `--preset` and before `--params`/`--param`.
- **C API:** `nc_encoder_config.still_camera`, documented in `nanocodec.h`. It sits under the `nc_param` entries.
- **nc-web:** `BrowserEncoder`'s last constructor argument `still_camera`. It sits under the free-form overrides.

Presets are unchanged and byte-identical.

The evidence is in docs/analysis/static-noise-2026-11-14.md §§7-9:

- On benchmark content the tuner's screens found the pair roughly neutral, at +1.4-2.6% CPU.
- Known risk: on AV1 the pair can run a long still stream slightly over target (chirla cam 7, 600 frames: 1.048 of target against the Default's 1.032). Periodic-key planning, which the persistence agent is working on, addresses it.

## Still-scene switches to screen (persistence agent, 2026-11-14)

Four registered switches, all off by default. With all four off, every codec's Default and every shipped
preset is byte-identical (56/56 streams). Evidence and mechanism: `docs/analysis/persistent-region-coding-2026-11-14.md`.

| Parameter | What it does |
|---|---|
| `rate.key_hold_still` (buffers, 0 = off) | A periodic key of a still scene (running unchanged share ≥ `rate.key_repay_still_from`) is planned at the quality the inter frames hold. It is bounded only by the strict buffer, with room of at least N buffers whatever the debt. The frames after it repay it. |
| `rate.prekey_quiet` (s) | In the last N s before a scheduled key: no cadence base boost, and still blocks are held. |
| `rate.hold_still`, `rate.refine` | Removed 2026-11-15 ("Removed levers" below). |

**Screens requested** (coordinator, 2026-11-14). Pool levels L1, L2 and L3, then the 600-frame final. Report
the worst 1 s window (× target) and the long-run (600 f) rate beside J for every arm:

1. `rate.key_hold_still` = 1.5 and = 2 on AV1 Default and H.264 Default.
   - Measured on the six still points (AV1, N = 2): mean PSNR-Y +0.1 to +0.7 dB, post-key window +0.6 to
     +4.6 dB.
   - Costs: worst 1 s window up to 3.4× target (Default about 2×). AV1 chirla 187 ends at 1.050 of target
     over 600 f (Default 1.015).
   - N = 1.5 is milder but not monotone (meva 194's post-key window −0.5 dB).
   - The moving controls are unchanged.
   - The owner chooses N from the window/quality curve, so report it.
2. `rate.prekey_quiet=1` + `rate.hold_still=1` on H.264 Default, each alone and together.
   - H.264, six still points:
     - `prekey_quiet`: mean 0 to +0.55 dB, post-key window up to +2.9 dB. Misses: meva 388 worst-1% −0.9 dB,
       and re-codes +1 to +4 per 600.
     - `hold_still`: similar gains, but meva 388 −0.3 dB mean.
   - Do not screen these on AV1. They lose there until AV1 codes per-8x8 quantizers (segmentation, in
     progress), because 64x64 delta-q dilutes the hold.

Conformance with each switch on: the landing check's AV1 and H.264 cases (scratch presets with each group
on, 247/247 streams bit-exact in aomdec, dav1d, JM, ffmpeg and ours). Also 300-frame still streams with a
periodic key and refinements (4/4 bit-exact).

## Second reference for AV1 and VP9 (ctc-improve, 2026-11-14)

`refs.second` 1 with `refs.second_full` 1 (the last high-quality frame, key or cadence base, as a second
reference with the full mode decision; AV1/VP9 flat streams since 9fe4dd1b, off by default; rejected with
temporal layers, LTR and intra refresh). Both lenses, AV1 Default:

| Lens | Result |
|---|---|
| Normal screen, `--clips adopt` draw 2026-11-14, CBR | L1 J −3.13% [−4.34, −2.15] n=24; L2 −1.92% [−2.45, −1.41] n=48; L3 (single point) **−2.21% [−2.75, −1.73] n=126 → BETTER**, no guard |
| Standards lens (AOM CTC v8 LD, 12 seq, fixed QP), paired vs Default | Weighted −6.0%, J −5.0% (vs x264 medium −14.4 → −19.2 Weighted) |
| CPU, x86 instructions | +16.1% (FourPeople 270p, fixed QP); +17.4% (crowd_mot17_09 720p, 600 kbps CBR, 60 f) |

At k 0.1 the L3 gain nets about −0.5%: a Default candidate at a CPU price, or a slower-preset arm. Not run:
the 600-frame long window, Jetson cycles, `static_recovery` with it on. The cheap ranking (`refs.second_full` 0)
gives about half the lens gain (−2.2% J) at +11.2%. VP9 lens: −4.5% Weighted / −3.8% J (not screened).
Detail: docs/analysis/standards-lens-improvement-2026-11-14.md.

**Starved-clip losses are adaptive-resolution switches, not a decision bug (2026-11-14).** The tuner's outliers
(AV1 Default, 150 kbps CBR, 720p: `pool_chad_4_109` 600 f from frame 0 +29.7% J; `pool_pan_jaad_video_0194`
150 f, cheap arm +67.7% J) are frames coded at 640x360 by `resolution.adaptive` (rate log `width,height`):
jaad cheap arm half size from frame 31 (Default never switches); chad cheap arm 445-504, full arm 209-269
(both Default and the arms also switch once at frames 31-95). The "same QP, 9x fewer bytes, -2.5 dB" frames are the
half-size frames, and the loss lasts until the switch back up (the big frames at 505/507). Per-block
dumps of jaad frame 32 show only the 640x360 area coded; at full size the compound and secondary blocks
predict as ranked. Mechanism: these streams sit past qindex 255 with the policy's averaged planned step just
under `resolution.down_step_ratio` 1.25. The arm spends slightly more bits per frame at a given level
(jaad frame 18, qp 298 in both: 63 vs 37 bytes, at better PSNR), so rate control's level runs 4-5 qindex
units higher from frame 19, and the average crosses the threshold. Disabling compound (`av1.compound 0`)
or `refs.second_compound_margin 0` keeps jaad under it, which is why compound looked guilty.
With `resolution.adaptive 0` in both arms the arm is neutral to slightly positive: jaad 150 f Y-PSNR
26.23 → 26.27 (cheap, full and compound-off alike), chad 600 f 24.77 → 24.66. Half size itself loses
on these clips: chad Default 24.55 (adaptive on) vs 24.77 (off). So the fix belongs in the adaptive-
resolution policy (its trigger is the level, which any change that spends more bits per level moves;
it fires on content where half size is worse), a Default change that needs its own screen. Nothing was
changed in the second reference. Probe: per-frame Y-PSNR with the rate log's `width,height` columns.

**Re-screen on the evidence-based resolution policy (32993d2c, 2026-11-14).** AV1 Default vs the same build
with the arm, `--clips adopt` draw 2026-11-14, CBR, VMAFx serve5:

| Arm | L1 | L2 | L3 (L2+L3 pooled, n=126) | 600-frame final (n=31) | Jetson cycles (tuner) |
|---|---|---|---|---|---|
| cheap (`refs.second 1`) | −1.57% [−3.02, −0.17] | −1.26% [−1.68, −0.83] | −1.42% [−1.84, −1.02] BETTER | −1.62% [−2.45, −0.91] BETTER | +11.9% |
| full (`+ refs.second_full 1`) | −2.87% [−4.02, −1.91] | −1.96% [−2.49, −1.44] | −2.00% [−2.48, −1.61] BETTER | −2.49% [−3.25, −1.86] BETTER | +17.6% |

No guards at L2/L3 (L1 cheap: crowd quality +3.11 > +3.00, judged noise: L2/L3 crowd fine). About 0.12-0.14% J
per 1% Jetson cycles for both arms; at Default's k 0.1 each nets about −0.2% (full −2.0 + 1.76, cheap
−1.42 + 1.19). The +29.7% (chad) and +67.7% (jaad) outliers are gone: neither clip switches size now.
### Second reference: where to try it (`refs.second_screen_*`, second-ref-gate, 2026-11-14)

Goal (owner): spend the second reference's mode decision only where it is likely to win. Target: at least 80%
of the full arm's J for at most +4% Jetson cycles. **Not reached.** The best screen gives a better J per cycle
than the full arm, but the J is too spread out for a cheap block statistic to concentrate it.

**Where the cost and the wins are.** Per-block traces of the full arm (AV1 Default, qindex 160, 150 f,
`resolution.adaptive 0`; 20 pool clips, four per class, plus 15 held-out clips at qindex 200):

- **Tries and wins.** 99% of decided leaves try the second reference; it wins on 11-15% of tries (single
  reference 92%, compound 8%).
- **Saving by class.** The RD-cost saving is 2.1% of block cost overall: static 5.7%, lowlight 3.9%, pan
  1.9%, bodycam 1.6%, crowd 0.5%.
- **Saving by block size and distance.** Leaves of 16x16 hold 64% of it. It falls with distance from the HQ
  frame: 2.9% at distance 2, 1.5% at distances 5-8.
- **Fixed cost is small; the per-try cost is the price.**
  - x86, 25 f, 720p: instructions +0.2-0.4% with no tries (`second_gate_lambdas 64`).
  - Jetson, 31 f: cycles +0.3-0.9% with no tries.
  - Full decision: +8 to +21% instructions per clip (x86); Jetson cycles +19 to +24%.
- **The saving is concentrated but hard to predict.** An oracle that tries only the best 5% of blocks keeps
  78-84% of it, and the best 10% keep 95%. Cheap predictors keep far less:
  - The existing primary-cost gate is the wrong way round: 55% of the saving is on blocks under 0.5 λ per
    sample.
  - Previous-frame wins persist: a block next to one wins 45% of the time, against 5% elsewhere. That alone
    keeps 46% of the saving at 17% of tries.
  - A held-out gradient-boosted model on 12 cheap features keeps only 77% at 20% of tries.

**Predictor (`second_screen.rs`).** It needs three whole-sample SADs per leaf:

- `s`: the better second-reference SAD, at the zero vector or at the scaled seed.
- `p`: the primary reference's SAD at the primary winner's vector.
- `c`: the primary choice's cost per sample, in λ.

The leaf tries the second reference when `s/p < ratio · c^0.2`, with the limit multiplied by 1.65 next to a
previous-frame win (an 8x8 win map, dilated by one cell). This is a log-linear score fitted on the traces.

On the traces (fitted set → held-out set), the share of tries kept and of the RD saving kept:

| ratio | tries kept | saving kept |
|---|---|---|
| 1.2 | 13% → 10% | 68% → 45% |
| 1.5 | 24% → 21% | 81% → 62% |
| 1.8 | — → 34% | — → 77% |

Registered and off by default: `refs.second_screen_ratio` 0 = off; `_cost_exponent` 0.2; `_persist` 1.65.
The screen costs nothing when off. Its own cost with ratio 0.01 (it runs but almost nothing passes): Jetson
instructions +1.3-1.6%, cycles +3.6-4.4%. The cycles are cache misses on the HQ picture, which nothing else
reads at that point; reading only even rows saved nothing.

**J vs Jetson cycles.** AV1 Default CBR, `--clips adopt` draw of 2026-11-14 with `resolution.adaptive 0` on
both sides, against Default. Jetson figures are min-of-3 cycles at 31 f, qindex 160, for crowd / bodycam /
lowlight 720p.

| Arm | L1 J (n=24) | L2 J (n=48) | L3 J (L2+L3, n=126) | Jetson cycles | x86 instr (25 f) |
|---|---|---|---|---|---|
| full (`second_full 1`) | −2.87% | −1.95% | (coordinator, adaptive fix: −2.00%; 600 f −2.49%) | +19.2 / +23.8 / +23.5% | +14.6% |
| cheap ranking (`second_full 0`) | — | — | (coordinator: −1.42%; 600 f −1.62%) | +12.3 / +13.3 / +15.9% | +7.3% |
| full + screen 1.2 | — | — | — | +5.8 / +5.0 / +5.3% | +2.5% |
| full + screen 1.5 | −1.80% | −0.69% | **−0.63% [−0.86, −0.38] BETTER** | +7.1 / +5.0 / +6.0% | +3.7% |
| full + screen 1.8 | — | — | — | +9.0 / +6.0 / +8.3% | +4.8% |
| full + screen 3.0 | −2.46% | −1.60% | **−1.64% [−2.10, −1.20] BETTER** | +13.5 / +10.4 / +18.1% | — |

- **Screen 3.0.** It prunes only the clearly hopeless blocks. It keeps 82% of the full arm's J (L2 −1.60 vs
  −1.95 on the same draw; L3 −1.64 vs the coordinator's −2.00) for about 60% of its Jetson cycles (about +14%
  vs +22%). At about the same CPU as the cheap ranking (+13.8%, L3 −1.42%) it gains more, so it dominates
  that arm. This is the best point found; the 600-frame long window has not been run.
- **Screen 1.5.** It keeps about a third of the full arm's J (L2 on the same draw: −0.69 vs −1.95) for about
  a quarter of its cycles: 0.10-0.12% J per 1% of cycles, against 0.09-0.14 for the arms.
- **Why the RD proxy overstated it.** The blocks the screen drops each save little, but together they carry
  much of the J. The likely cause is that quality propagates through the reference chain (small savings in
  many blocks keep the HQ detail alive), which a per-block decision cost does not see.
- **The +4% target is blocked by a cost floor.** Any block screen that reads the HQ picture costs about +4%
  Jetson cycles on its own.

**What would move it:**

- statistics that do not touch the HQ picture per block (source-domain pyramid SADs against the HQ source,
  kept by the analyzer; or a per-region win rate with exploration, which reads no pixels);
- or a cheaper per-try decision: the full decision against the second reference costs about 0.8x the
  primary's.

**Arms for the tuner:** `refs.second=1 refs.second_full=1` with `refs.second_screen_ratio` in {1.5, 1.8,
3.0} (and `_persist` in [1, 3], `_cost_exponent` in [0, 0.5]) as a low-CPU continuum between off and the
full arm.

**Gate A: predictors that never read the full-size HQ picture (offline, 2026-11-14).** Re-traced 20 pool
clips (full arm, qindex 160). Each predictor's kept share is listed against three proxies: RD saving, win count
and win area. They are calibrated on the two screened points:

| Screened point | Tries kept | Win area kept | Real L3 J kept |
|---|---|---|---|
| screen 1.5 | 24% | 64% | 31-35% |
| screen 3.0 | 68% | 98% | 82% |

Every proxy overstates the tight gates. Win area tracks J best, roughly J kept ≈ 33 + 1.44 · (win area − 64).
Results by predictor:

- **Low-resolution source SADs** (HQ source against the previous source, at 1/4 or 1/16 of the bytes): no
  better than the full-size screen at the same tries. At 1/16 bytes the screen rule keeps win area 40% at 20%
  of tries and 51% at 30%; ratio < 2 keeps 46% at 25%.
- **Per-region win-rate map** (16x16 cells, decay 0.5-0.7, rotating exploration 1/8-1/16, simulated closed
  loop): win area 76-81% at 20-27% of tries.
- **Frame-level switch** on the previous frame's win area, closed loop with a full probe every N frames:
  - t 0.05, N 8: win area 77% at 22% of tries;
  - t 0.1, N 8: 71% at 19%;
  - t 0.05, N 16: 74% at 16%.
- **Combinations** (low-res or region, frame-level and region): no better than the region map or the
  frame-level switch alone.

None of these clears the gate of 60% of the full arm's J at 20% of tries or fewer. On the calibration, every
point at 20% of tries or fewer maps to about 45-55% of the J, so Gate B (implementation) was not started.
Expected cost floors:

- the frame-level switch: none (an off frame drops the second reference altogether);
- the region map: the gate floor, +0.3-0.9% Jetson cycles (it reads no pixels);
- low-res SADs: the gate floor plus a 1/16-size read of the HQ picture.

Most of the J lies in the static and pan classes: 55% and 37% of the win area. Without J measurements,
these gates cannot be told apart with confidence. The next step would be a screened closed-loop arm
(frame-level t 0.05, N 8) rather than more offline proxies.

**Frame-level switch, screened (`refs.second_frame_min_share`, `refs.second_frame_probe`; 2026-11-14).**
`second_reference.rs` `FrameSwitch` drops the second reference from a frame when the last frame that offered it
chose it on less than `min_share` of the offered area. Every `probe`-th frame offers it again. The frames it
switches off pay nothing: no screen, no gate floor.

Setting: on top of screen 3.0, `min_share 0.05`, `probe 8`. Same protocol as above: AV1 Default CBR, `--clips adopt`
2026-11-14, `resolution.adaptive 0` on both sides.

- **J:** L1 −1.29% (n=24), L2 −0.30% (n=48), **L3 −0.51% [−0.74, −0.30] BETTER** (n=126), no guards.
- **Jetson cycles** (min of 3, 61 f, qindex 160):

  | Clip (720p) | full | screen 3.0 | + switch |
  |---|---|---|---|
  | crowd | +20.8% | +13.8% | +4.7% |
  | bodycam | +24.1% | +10.5% | +2.0% |
  | lowlight | +28.5% | +24.5% | +3.8% |
  | static_cam22 | +14.8% | +14.9% | +2.6% |
  | pan_jaad_0101 | +19.1% | +15.3% | +2.5% |
  | mean | +21.5% | +15.8% | **+3.1%** |

- **J per Jetson-%:** about 0.16, against about 0.10-0.12 for screen 3.0 (−1.64% at ~+14-16%) and about 0.09 for
  the full arm. It is the most efficient point, and the only one inside +4% cycles, but it keeps only about 25% of
  the full arm's J.
- **Why so little J:** at 5% almost every frame of these clips switches off, so the second reference is used
  mostly on probe frames and in runs of strongly winning frames.
- **For the tuner:** hand it to the tuner as the low-CPU end of the curve, with `min_share` in [0.01, 0.1] and `probe` in [2, 16].
  A lower share or a shorter probe moves along the curve towards screen 3.0.
- **The owner's target** (80% of the J at +4% cycles or less) is not reached by any gate tried. This closes the
  second-reference gating line.

**Extra references (oracle, coordinator's question).**

- **Method.** In the same traces, each leaf also ran the full decision against three virtual references:
  the previous-but-one and previous-but-two reconstructions, and the HQ frame before the current one. The
  saving was scored as the best single reference over the primary. The virtual trials disturb the coded
  stream slightly (1 of 15 clips changed size by 19%); compound with the extra references and their index
  syntax are not counted.
- **Results.** Saving as % of block cost (ALL / static / lowlight / bodycam / pan / crowd):

  | Reference set | ALL | static | lowlight | bodycam | pan | crowd |
  |---|---|---|---|---|---|---|
  | primary + HQ | 1.86 | 5.57 | 2.68 | 1.33 | 1.76 | 0.33 |
  | + previous-but-one | 2.51 | 6.00 | 5.15 | 2.31 | 2.23 | 0.57 |
  | + older HQ | 2.51 | 6.45 | 4.77 | 2.60 | 2.04 | 0.65 |
  | + both | 3.07 | 6.78 | 6.73 | 3.39 | 2.50 | 0.87 |
  | + previous-but-two too | 3.41 | 7.07 | 7.89 | 4.10 | 2.69 | 0.99 |

  - Each extra reference wins on 5-7% of the blocks it is tried on.
  - Each adds about +0.65 points: a third of the HQ reference's own saving.
  - Lowlight and bodycam gain most from extra references, probably noise averaging. Static gains least,
    because the HQ frame already covers it.
- **Cost.** Each extra reference is another full decision per block (+15-20% Jetson cycles ungated). With
  gating at today's J-per-cycle rate, a third reference would pay about −0.4 to −0.6% J for +4-6% cycles,
  no better than the second.
- **Decoder memory.** One more held 8-bit 4:2:0 picture: 1.4 MB at 720p, 3.1 MB at 1080p, plus borders.
  That applies to the Jetson and the WASM decoder alike. AV1/VP9 slots are already allocated by the
  standard decoders; H.264 needs `max_num_ref_frames` 3.
- **Recommendation.** Generalise `FrameReferences::secondary` into a short candidate list only once a gate
  reaches the target on the second reference. The marginal curve (2 → 3 → 4 references: +1.86, +0.65,
  +0.56, +0.34 points) is real but diminishing, and every reference pays the same cost floor.

## Key-period ceiling `rate.period_ceiling` (persistence agent, 2026-11-14)

Registered, off by default (56/56 streams byte-identical off). `period_ledger.rs` enforces the target as a
ceiling over every key-period duration of stream time:

- **Room per inter frame.** An inter frame may take at most what the rest of the period can repay of the
  stream's spend above the target line. It keeps a quarter budget per later frame, and a frame over its room
  is re-coded coarser.
- **Key reserve.** On a fixed camera (unchanged share 0.8 to 1), a key due in the period keeps up to a buffer
  of strict-buffer room, so a burst just before it cannot starve it.

AV1 Default, 600 f, key every 10 s, rate / Δ mean PSNR-Y / Δ worst-1% / Δ PSNR-Y in frames 300-359
(Default rate in brackets):

- **Still points:**
  - chirla 47 / 93 / 187: 0.997 / 0.983 / 0.949 (1.001 / 1.037 / 1.015); mean +0.93 / +0.36 / +0.08;
    worst-1% +3.11 / 0 / 0; post-key +3.0 / +2.5 / +2.5.
  - meva 97 / 194 / 388: 0.977 / 0.972 / 0.977 (0.984 / 1.033 / 1.028); mean +0.01 / +0.10 / +0.26;
    worst-1% −0.02 / +0.09 / +2.51.
  - Re-codes rise on 3 of 6 points (chirla 93 8 → 18, chirla 187 23 → 29, meva 194 8 → 15).
- **Moving set** (pan 150/600, crowd 85/340, chad 150, otw_homes 150/600): every point ≤ 0.994 of target.
  Mean −0.12 to +0.32, post-key −0.46 to +1.94.
  - Cost: crowd worst-1% −1.3 / −2.4 dB, on the frames just before keys that the key reserve squeezes
    (crowd counts as a fixed camera).
  - Re-codes rise from 0-18 to 2-20.
- **H.264 still points:** all at or under target already; ledger 0.961-0.994, mean 0 to +0.50.

Screen alone and with `rate.key_hold_still=1.5`. Report the 600-frame rate and the worst 1 s window beside
J, and watch crowd's worst-1% and the re-code count.

### Hold that lets poor blocks recover (`rate.hold_recover`, 2026-11-14)

`rate.hold_recover=1` holds a still block only when its measured error is no worse than the frame's step
would deliver, so blocks left poor (for example after a starved key) are coded at the level and recover.
Measured on AV1 with segment ids, 600 frames, a key every 10 s, six still points (Δ mean PSNR-Y / Δ worst-1% /
rate):

- **Hold alone:** better than the old hold (old: −0.63 to +0.29 dB mean).
  - chirla 47/93/187: +0.25 / +0.30 / −0.59 dB mean; chirla 187 −7.96 dB worst-1% at 1.039× target.
  - meva admin 97/194/388: −0.44 / −0.04 / +0.14 dB mean.
- **Hold with `rate.period_ceiling`:** every point at or under 0.993× target; mean −0.20 to +0.41 dB;
  worst-1% −0.26 to +3.11 dB. It does not beat the period ceiling alone (mean −0.02 to +0.93 dB on the same
  points, on an earlier base build).
- **With `rate.prekey_quiet` instead:** worse (meva 194 −5.8 dB worst-1%).

Not recommended for the Defaults. It stays registered for combined screens.
### Refinement-aware level (`rate.held_quality`, 2026-11-14)

`rate.held_quality=1` (with `rate.held_exponent`, default 1) is the attempt to stop the drift at its source:
- `held_quality.rs` keeps the step the still picture holds;
- it prices a frame finer than that step with the refinement it triggers, learning the price online;
- rate control includes that price when it solves the level (a bisection in `inter_level_step`).

Results, AV1 Default, six still points, 600 frames, a key every 10 s (rate / re-codes per 600 / Δ mean PSNR-Y):

- **What improves:**
  - rate 0.964-1.007× target (Default 0.984-1.037);
  - re-codes 1-10 (Default 7-23);
  - largest inter frame down to 22-40U.
- **What it costs:**
  - mean PSNR-Y −0.69 to +0.06 dB (meva 97 −0.56, chirla 93 −0.69);
  - exponents 0.5 and 2 are no better.
- **With `rate.period_ceiling`:** mean −0.41 to +0.19 dB, re-codes 2-13. That is worse than the ceiling alone.

Like every earlier attempt to remove the bursts, it gives up quality the bursts deliver. Not recommended for
the Defaults. It is a lever for deployments that value few re-codes (Jetson deadlines) over still-scene quality.

### Key-period ceiling in AV1 Default (rc-cost agent, 2026-11-14)

The key reserve no longer squeezes the frames before keys:
- A periodic key is not charged to the period before it, except in proportion to the still share.
- The strict-buffer room is `2 × last key × still`, not a whole buffer.

AV1 Default now runs `rate.period_ceiling = 1`, and the other AV1 presets pin it off.
- 600-frame L3: J −1.27% [−2.23, −0.49], no guard; static −5.0%, moving classes unchanged.
- Achieved/target max 1.000.
- Re-codes on the static and crowd points: 6.1 → 11.0 per 1000 frames.

Evidence and the variants tried: `docs/analysis/rc-cost-decomposition-2026-11-14.md`. H.264 Default next.

## Removed levers (efficiency, 2026-11-15)

Off in every Default and preset and failed or neutral in their screens, so their code was deleted
(streams byte-identical for every Default and preset, `tools/dev/preset_identity.py`). The code is in
git history before the removal commit; re-adding one means re-screening it.

- `rate.fixed_overhead` (`fixed_overhead.rs`): pool screen AV1 L1 +0.12%, L2 +0.04%, L3 -0.02% [-0.39, +0.38], neutral (docs/analysis/rc-cost-decomposition-2026-11-14.md).
- `rate.held_quality`, `rate.held_exponent` (`held_quality.rs`): fewer re-codes but mean PSNR-Y -0.69..+0.06 dB on the six still points; worse than `rate.period_ceiling` alone (above).
- `rate.hold_still`, `rate.hold_recover`: hold alone -0.63..+0.29 dB, recover variant no better than the period ceiling alone (above); `ReuseTerm::hold_still` stays for `rate.prekey_quiet`.
- `rate.refine` and `rate.refine_*` (7) (`planned_refinement.rs`, the loan in `refinement_loan.rs`, `ReuseTerm::plan_refinement`): "not ready, fails on both codecs" (persistence agent, above).
- `rate.cadence_spatial` (`cyclic_cadence.rs`): the tuner's AV1 Default screens were worse (docs/analysis/within-frame-rate-control-2026-11-14.md §5).
- `inframe.*` (7) (`inframe.rs`, the backends' `coded_bits`): budgets cost 0.03-0.72 dB on still scenes, start-up-only 0.6-1.5 dB in frames 0-60 (above).

## Fast-end joint retune (2026-11-23)

The fast rungs had been screened at k 0.6, but their front slopes are 0.10-0.26
(`eval/configs/front_k.json`). One `nceval.tune search` was run per rung on the rung's
effort and decision pins, each between the rung's value and medium's
(`eval/tune_spaces/tf-<codec>-<rung>.txt`). Settings: 600 f, keys every 10 s plus
`--second-key-share 5:150`, k = the front slope, 30-35 trials, about $0.45-0.64 a study.
Finalists were held out with `nceval.quick`, `aws_cpu_ab --key-shares` (Zen 5, Graviton 3/4)
and `nceval.train`.

| rung | trial (callgrind) | held out (train, rented-core CPU charged) | outcome |
|---|---|---|---|
| HEVC fast | t21 J -4.78 % x1.113 | L3 -1.18 %; final -1.29 / -1.49 %; CPU +12 / +9 % | landed 759ed7f4c |
| H.264 veryfast | t12 J -3.79 % x1.194 | L3 -0.97 %; final -1.30 / -1.73 %; CPU +23 / +21 % | held: ladder (see below) |
| VP9 fast | t26 J -2.83 % x1.004 | L3 -0.60 %; final -0.29 % WORSE on worst-1 % BD +2.83 | rejected |
| H.264 faster | t6 J -4.30 % x1.241 | L3 +0.23 % AMBIGUOUS; final -0.92 %; CPU +22 % | rejected |
| H.264 fast | t9 J -4.29 % x1.169 | L3 -0.26 % AMBIGUOUS; final -0.99 %; CPU +16 % | rejected |
| AV1 fast | t27 J -1.81 % x1.025 | quick: L1 -0.15 %, probe -0.43 % (quality only); CPU +0.2..+3.9 % | not queued |
| AV1 faster | t5 J -1.15 % x1.020 | - | not taken further |

- **H.264's lever is `decision.final_stage`.** Every H.264 point that gained much turned it on.
  On veryfast, the held point has about -3.3 % quality at +23 % CPU. That makes veryfast about as
  good as faster while still faster, so faster would drop off the front. It waits until the
  H.264 fast end is respaced as a whole.
- **Gains shrank between trial clips and held-out clips:** HEVC -4.8 -> -4.3 % quality, VP9
  -2.8 -> -0.6 %, AV1 fast -1.8 -> -0.15 %.
- **Callgrind under-priced H.264's CPU:** faster t6 counted x1.24 and measured +22-24 %.

## Slow-end joint studies (tune-slow, 2026-11-23)

Long-window `tune search` studies (600 f, keys every 10 s and 5 s, `--k` the rung's front
slope, 24-32 TPE trials) of the slow rungs' effort and decision parameters; spaces in
`eval/tune_spaces/slow-*.txt` and `slower-*.txt`; ideas `tsl-*` in the ledger. About $5.

- **H.264 slower: landed (92a9d8966).** The intra SATD gates back (9.44 / 22.58) and the
  key-frame Intra_8x8 search (5 modes, gate 11.99). Train L3 J -1.32 % [-1.54, -1.10],
  final check -1.03 % [-1.17, -0.88], CPU -13 % zen5, -14..-19 % Graviton. But a direct
  L3 of the new slower against slow (quality only) is J -0.01 % [-0.67, +0.66]: slower is
  still not better than slow, only less far behind. The ladder needs slower rebuilt.
  Carrying the change to slow loses (L1 +0.82 %, CPU +2 %).
- **Wide spaces fail at the slow rungs.** AV1, AV2 and VP9 slow with 19 terms (RD split
  window and gates, context, margin, tail SATD, selector scale, exact-rank margin, key
  search, codec effort): 27-30 of 32 trials stopped at stage 1, losing 5-18 % J; TPE never
  recovered. Keep slow-rung spaces to about ten terms and leave the planner gates out
  unless they are the subject.
- **8x8 inter CUs on HEVC (`planner.inter_min_log2` 3) gain on average and lose on
  videocall and bodycam.** HEVC slower t1: quick L1 -2.57 %, final check -1.13 %, but
  L3 class guards bodycam +4.6 %, videocall +3.6 %. HEVC slow with the context gate
  loosened plus 8x8: L1 -3.39 % (videocall +3.33 %), final check -1.14 % BETTER, L3
  +0.55 % AMBIGUOUS at about +30 % CPU. A class-aware gate on 8x8 inter is the lead.
- **HEVC slow context gate half-way looser** (deepen bias +0.068, merge -0.461): L1
  -1.16 %, final check -0.51 % BETTER, L3 -0.20 % AMBIGUOUS at +6..+8 % CPU: not passed.
- **VVC slow:** turning on the key RD search (margin 1.3) with 7 angular candidates is
  quality -0.5..-0.7 % for +3..+5 % CPU, about zero at k 0.0896.
- Callgrind against rented cores differed widely: H.264 slower t22 counted -7.4 % and
  measured -1..-4 %; HEVC slower t1 counted +11 % and measured +15.5 % zen5, +5 % Graviton.

## Fine-floor gate (gate8x8, 2026-11-23)

`planner.fine_floor_*` (`crates/nc-encoder/src/fine_floor.rs`, default off,
preset_identity 387/387 identical) gates the inter floor per superblock: the floor
`planner.inter_min_log2` holds where `bias + w · [ln(1 + camera motion), static share,
ln(16x16 SAD / 8x8 SAD), ln(1 + 16x16 SAD per sample / step)] ≥ 0`, else it is one
level higher, for the planner and the RD partition search.

**Why 8x8 loses on videocall and bodycam** (HEVC slow, `inter_min_log2` 3 alone
against the preset, 150 f from frame 0, 8 clips, PSNR-YUV BD at fixed QP 27-42 and
on the CBR ladder; `diag8` scripts, build box):

| clip | class | BD fixed QP | BD CBR | camera motion (samples/frame) | static share |
|---|---|---|---|---|---|
| ios indoor slowmotion | videocall | +3.02 % | +3.43 % | 2.30 | 0.44 |
| android indoor mediummotion lowlight | videocall | +2.70 % | +2.08 % | 13.28 | 0.06 |
| ios outdoor mediummotion | videocall | +1.54 % | +1.44 % | 6.41 | 0.17 |
| android indoor fastmotion | videocall | +5.61 % | +4.19 % | 3.87 | 0.37 |
| bodycam knife_drawn_05 | bodycam | +1.73 % | -0.61 % | 8.43 | 0.40 |
| bodycam bwc116 360p | bodycam | -5.83 % | -4.31 % | 1.10 | 0.63 |
| drone roundabout | drone | -9.19 % | -3.59 % | 0.00 | 0.85 |
| wildtrack cam1 | crowd | -19.05 % | -10.37 % | 0.06 | 0.84 |

- It is not rate control: the losers lose at fixed QP too. There 8x8 raised the rate
  1.2-12 % for +0.0-0.33 dB luma, with chroma down by up to 0.21 dB; on the winners
  it cut the rate 1.3-15.8 % with luma up (crowd: -13 % rate, +0.2 dB).
- The split is the camera: the winners have a fixed camera (motion 0-1.1 samples per
  frame, static share 0.63-0.85), the losers a moving one (2.3-13.3, 0.06-0.44). As
  `moving_camera.rs` found for key offsets, a moving camera replaces the picture
  within a second, so the finer partition's bits are not inherited.
- A hand gate on camera motion alone (bias 1, camera -1: open below about 1.7
  samples per frame) kept every winner's gain (crowd -10.37 %, drone -3.59 %, bwc116
  -3.33 % CBR) and took the losers to +1.84, -0.00, +0.05, +1.55 % (knife +0.04 %).
- The label dump's per-superblock tool trial (`--label-tool` with `inter_min_log2`
  3) priced nothing: it keeps the 16x16-floor plan, and the slow context gate never
  deepens into 8x8 beside 16x16 neighbours.

## AV1 joint retune (av1-retune, 2026-11-23)

`nceval.tune search` per rung: 600 f, keys every 10 s plus `--second-key-share 5:150`,
k the rung's front slope (veryfast 0.305 from the coordinator). Spaces in
`eval/tune_spaces/ar-av1-*.txt`. Ideas in the ledger, see the `av1-*` records of
2026-11-23 below.

| rung | study | trials | best held-out point | outcome |
|---|---|---|---|---|
| medium | ar-av1-medium (11 terms) | 36, $0.72 | `quant.trellis_lambda_scale` 0.8 alone (in every top trial at 0.74-0.89): train L3 -0.66 % [-1.13, -0.17], final -0.99 % [-1.21, -0.78] | landed 7c1c5334f; re-judged under the consistent CPU method when front_k is CBR-timed |
| slow, slower | (carried) | - | 0.8: train L3 -1.11 / -0.72 %, final -1.36 / -1.08 % | passed, held for the re-judge |
| l2/l3-medium | (carried) | - | quick: l3 probe -0.14 % [-0.42, +0.07]; l2 KILL (1/300 worst-clip pulse +1.56 dB) | keep 0.6 |
| faster | ar-av1-faster (fixed gates) | 32 | nothing beat the preset | rejected |
| faster | ar-av1-faster-3 (overhauled adaptive thresholds) | 32 | t5: adapt.depth, adapt.quarter, quarter_predict 1, seed 0.2333: train L3 -0.29 % [-0.53, -0.04], final -0.64 % [-0.87, -0.41]; Graviton -2.5 %, Zen 5 ~0 | passed, held for the re-judge |
| fast | (faster t5 carried) | - | quick L1 +1.39 % KILL | rejected |
| veryfast | ar-av1-veryfast-2/-3 (gates, adaptive thresholds) | 26 + 32 | t10 held out at quality ~0, Graviton -2 %, Zen 5 +0.6..+1.2 % | rejected |
| veryfast | VP9 veryfast's key moves (intra_plan 2, period ceiling, key still boost 1.33) | - | quick L1 -1.69 %, probe -1.95 %; static_recovery AV1 4/4 | in train (a950812b53, run by adaptive-thresholds) |

- **Trellis scale is per codec.** HEVC, VVC and AV2 medium at 0.8 and 1.2 (quick) did not
  gain (HEVC 0.8 KILL; VVC 1.2 probe -0.19 % [-0.79, +0.19]); the engine default 1.0 stays.
- **Winner's curse again:** veryfast-3 t10 J -0.62 % on trial clips, +0.22 % L1 held out;
  medium t28 (-2.11 % trial) held out like trellis alone.
- **Adaptive thresholds on x86:** the veryfast set cut Graviton cycles 2 % and raised Zen 5's
  by 0.6-1.2 %; faster t5 was flat on Zen 5. Check Zen 5 for every adaptive-threshold change.

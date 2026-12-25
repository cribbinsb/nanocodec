# Rectangular-partition decision: how SVT-AV1 does it, what we lack, one shared design (2026-12-01)

> **Built for HEVC, 2026-12-24** (docs/handoff/hevc.md "Rectangular inter partitions"). Of the
> gates in §3.3, half-error imbalance and D/R balance did not separate winners there; the SAD
> the analysis vectors save, the leaf's coded cost, one direction per node and a ranking-cost
> bound do the work, in the shared `rd_split/shape_gate.rs`.

**Question (owner, 2026-12-01).** "Consider this common work across all codecs that support
rectangular partitions" and "check how SVT-AV1 does fast decision". Gap #4 of
`tool-coverage-2026-12-01.md` (rectangular inter partitions: HEVC 2NxN/Nx2N/AMP, AV1/VP9/AV2
HORZ/VERT) and #5 (AV1 key HORZ/VERT below slower).

**Sources.** SVT-AV1 v4.3.0 as built for the benchmark,
`~/nanocodec-data/anchors/x86_64-opt-bp4/src/svtav1-v4.3.0/Source/Lib/` (paths below are under
it). Our engine at `f45c18690` (main), plus branch `feature/vvc-mtt-intra` at `1ca8ff31c` for the
VVC key-shape levers, which are not on main yet. Everything here was read from code. **No
encodes were run** (see §1.6).

## Summary

1. **The SVT bar codes no rectangular blocks in our benchmark.**
   - In `--rtc` mode SVT's NSQ ("non-square") search level starts at 19, its most pruned level.
   - It is then offset by the *sequence* QP knob (`seq_qp_mod = 2`, set unconditionally):
     - QP ≤ 48: +1..+3 levels, which is past 19, so **0 = NSQ off**;
     - QP 49–56: unchanged (19);
     - QP > 56: one step less pruned (18).
   - Our chart runs `--rtc 1 --rc 2 --tbr …` with no `--qp`, so the knob stays at
     `DEFAULT_QP` 35. Only VBR and first-pass encodes map the bitrate to a QP.
   - So M8–M13 `--rtc` CBR searches **no H/V on any frame, key or inter**. The only H/V blocks
     are the ones forced at incomplete blocks on the picture edge.
   - The same offsets apply in the default (non-rtc) path from M7 up.
   - Of the SVT anchor settings, NSQ runs only in fixed-QP sweeps at QP ≥ 49, and in
     non-rtc low-complexity content at low QP.
   - **Our AV1's gap to the M12 bar is therefore not about rectangles.** Rectangles are a
     slow-rung tool, where libaom and x265 do get value from them (libaom LD +1.1 %, x265
     +6.8 % at 2x CPU, libaom all-intra keys +25.5 %).
2. **When SVT does search NSQ, it uses one mechanism for all shapes and both frame types.**
   - The square is always coded first, through full mode decision (MD).
   - Before each non-square shape, **cheap gates read the square's coded result**:
     - its cost against the partition-signalling rates;
     - its distortion/rate balance;
     - how its reconstruction error is spread over the two halves;
     - a non-normative transform-split coefficient count (enabled from level 17).
   - Each shape that survives gets the **same full MD as the square**, with its own small
     motion search on inter frames. It is cut off as soon as its partial cost exceeds the best.
   - Speed comes from deciding **where** to look:
     - only at the one PD0-predicted depth;
     - not in superblocks (SBs) sent to the light PD1 path;
     - nowhere at low sequence QP.
   - Presets differ by a threshold table (levels 1–19), not by different code.
3. **What we lack, compared with `rd_split`.** We have the square-first coded search, the
   exact partial-cost bound, the skip exit (inter, before splits), the ternary-after-binary
   margin (VVC) and a motion gate (inter). We lack all of SVT's square-result gates:
   - signalling-rate ratios;
   - the cheap-split veto;
   - D/R balance;
   - half-error imbalance with an intra-mode modulation;
   - coefficient-count direction prediction;
   - an SB-level "easy, no shapes" detector;
   - tighter thresholds below the planned depth.

   The VVC branch's gradient gate and leaf-cost gate are source-side and absolute analogues of
   two of these.
4. **Design (§3):** one `ShapeSearch` stage inside `rd_split`, used by keys and inter frames
   in every codec.
   - Seven continuous gates read the coded square.
   - Codecs supply only their shape set, each shape's parent direction and its
     context-coded signalling bits.
   - Presets differ only in thresholds.
   - The first hookups are AV1 inter H/V and VP9 H/V on syntax we already write. HEVC
     2NxN/Nx2N comes next, then AV2, then the VVC levers lifted into it. H.264 is last.

## 1. SVT-AV1's NSQ decision

### 1.1 Shape set (`nsq_geom_level`, `Codec/enc_mode_config.c:5052`)

| level | shapes | min NSQ square | used by |
|---|---|---|---|
| 0 | none | - | allintra ≥ M7 |
| 1 | H, V, HA, HB, VA, VB, H4, V4 | any | default ≤ M0; allintra ≤ MR |
| 2 | H, V, H4, V4 | any | default M1–M5; allintra M1–M3 |
| **3** | **H, V** | **sq > 8 (16x16 to 128)** | **every `--rtc` preset** (`get_nsq_geom_level_rtc` :8401); default M6+ |
| 4 | H, V | sq > 16 | - |

- The order is fixed by the enum: N, H, V, then HA, HB, VA, VB, H4, V4
  (`set_blocks_to_test`, `enc_dec_process.c:1394`).
- 8x8 squares get N only. With `rtc` 4x4 blocks are disallowed, and from M10 8x8 blocks are
  too (`get_disallow_8x8_rtc` :8365).
- Incomplete edge blocks get the one legal H or V (`inj_hv_incomp`), even with NSQ off.

### 1.2 Search level (`nsq_search_level`, `set_nsq_search_ctrls` :5112, tables :5144–5420)

- Level 0 is off. Levels 1–19 are progressively more pruned.
- Every level runs the same gates; only their thresholds change.
- **Level 19 is the rtc start point** (`get_nsq_search_level_rtc` :8496). The default path
  uses 2/3 (M0), 7 (≤ M2), 9 (M3), 12 (M4), 15 (M5–M6), 18 (M7) and 19 (M8+)
  (`get_nsq_search_level_default` :8419).

| control (`md_process.h:546`) | meaning | level 19 | level 15 | level 7 |
|---|---|---|---|---|
| `nsq_split_cost_th` (‰) | skip the shape if λ·R(this shape's partition symbol) > th‰ · J(square) | 35 | 40 | 80 |
| `rate_th_offset_lte16` | at sq ≤ 16: subtract from the above; add to the two rate ratios and the split-cheap gate | 15 | 10 | 10 |
| `H_vs_V_split_rate_th` (%) | skip H if R(H)·th > R(V)·100 (and V likewise): the context-coded partition prior | 85 | 60 | 0 |
| `non_HV_split_rate_th` (%) | the same for HA..V4 against the best partition so far | 70 | 50 | 0 |
| `lower_depth_split_cost_th` (‱) | skip all NSQ here if λ·R(SPLIT) < th‱ · J(square), when deeper depths will be tested | 20 | 20 | 5 |
| `component_multiple_th` (x) | skip NSQ if max(D, λR)/min(D, λR) of the square > th | 5 | 15 | 80 |
| `max_part0_to_part1_dev` (%) | skip H if the square's recon error in the top and bottom halves differ by < th (V likewise); modulated (below) | 80 | 20 | 0 |
| `psq_txs_lvl` | non-normative split-transform coefficient counts (below) | 1 | 0 | 0 |
| `sq_weight`, `hv_weight` (%) | HA/HB/H4 only if J(H) ≤ sq_weight·J(N) and J(H) ≤ hv_weight·J(V) | 90, 75 | 90, 75 | 95, 100 |
| `sub_depth_block_lvl` | blocks below the PD0-predicted depth use tighter values: sq_weight ≤ 85, split_cost ≤ 60, rate ratios ≥ 60 (`faster_md_settings_nsq`, `product_coding_loop.c:10425`) | 1 | 1 | 1 |

**QP scaling.** With `nsq_qp_based_th_scaling` (on for rtc, `Globals/enc_handle.c:3853`):
- `component_multiple_th` and `nsq_split_cost_th` are multiplied by w(QP). w = QP/63 below
  QP 46, else 1.05 − e^{−(QP−35)/10} (`svt_aom_get_qp_based_th_scaling_factors`,
  `enc_mode_config.c:26`).
- `max_part0_to_part1_dev` is reduced by 5·w.
- Lower QP therefore prunes harder, so rectangles survive mostly at high QP, where partition
  bits matter most.

**Picture-level switch** (§ Summary 1):
- `coeff_lvl` offsets: HIGH → off, LOW → −3. In rtc they are never applied, because
  `coeff_lvl` is not derived (`md_config_process.c:913`).
- Then the `seq_qp_mod` QP offsets (:8512): QP ≤ 39 +3, ≤ 43 +2, ≤ 48 +1, > 56 −1. Any
  result above 19 means off.

**ME-distortion modulation** (inter, above MR, :5127): in an SB whose 8x8 ME distortion is
≤ 3 per sample and whose 8x8 ME cost variance is ≤ 10000, the level goes up by 1.

### 1.3 Where NSQ is searched at all (the "where" gates do most of the saving)

- **PD0 never searches NSQ** (`sig_deriv_enc_dec_pd0` :7380, `md_disallow_nsq_search = 1`).
  - PD0 is a light square-only pass that predicts the depth.
  - At rtc M10+ it is PD0 level 6/7 (`set_pic_pd0_lvl_rtc` :8882). That level does no
    transform, and uses ME-based costs plus a `parent_cost_bias` from QP and ME variance.
- **Pred-depth-only.**
  - rtc ≥ M8 (and default ≥ M8) uses `pic_block_based_depth_refinement_level = 10`
    (:10030), i.e. `PD0_DEPTH_PRED_PART_ONLY`.
  - PD1 tests **only the depth PD0 chose**, with no depth refinement, so NSQ runs at one
    depth per block.
  - If NSQ is also off, the partition is fixed (`fixed_partition`, `enc_dec_process.c:3055`).
  - Lower presets refine ±1 depth around PD0 with cost-band and split-rate gates (levels
    8/9, :6980).
  - Those levels include a parent-side `lower_depth_split_cost_th` that also skips the
    parent's NSQ (`enc_dec_process.c:1566`).
- **Light PD1 has no NSQ** (`sig_deriv_enc_dec_light_pd1_rtc` :7744, :7971).
  - Per SB, `lpd1_detector_post_pd0` (`enc_dec_process.c:2110`) sends it to light PD1 when
    all of these hold:
    - the PD0 cost is below a λ-scaled threshold, or the PD0 non-zero coefficient count is
      below its threshold;
    - the PD0 MV is short;
    - the 8x8 ME cost variance is low;
    - the reference's co-located SB was not intra.
  - Key frames never take light PD1 (`pic_lpd1_lvl = 0` on I slices).
  - On inter frames the thresholds grow with the preset:
    - M10: base 0, non-base 3–4;
    - M11: base 2, non-base 3–5;
    - M12: base 4, non-base 5–8 (:10048).
  - At M12, level 5+ thresholds are enormous (cost_th_dist 256 << 10, nz 512). In practice
    every inter SB but the hardest takes light PD1, so **even with NSQ enabled, M12 inter
    frames search it only in rare hard SBs**. M10 base frames run regular PD1 everywhere.

### 1.4 Order, pricing and how much RD a shape gets (`test_depth`, `product_coding_loop.c:10885`)

1. **Order.** For each depth the shape list runs in order. The square N is always first and
   always full MD; `md_encode_block` (:9358) is the full multi-stage MD.
2. **Gates before each NSQ shape**, all reading the coded square
   (`get_skip_processing_nsq_block` :10376, in this order):
   - **split-rate** (:9729): `nsq_split_cost_th`, `H_vs_V_split_rate_th`,
     `non_HV_split_rate_th`, `lower_depth_split_cost_th` and `component_multiple_th`. The
     rates are AV1's context-coded partition symbol, so neighbours' partitions act as the
     prior.
   - **psq-txs** (:10085): if both directions' halves predict at least
     `hv_to_sq_th`·nz(square) non-zero coefficients, skip all NSQ.
     - The counts come from a non-normative split transform of the square's residual,
       `non_normative_txs`, after the square's MD (:9723).
     - Otherwise skip the direction whose halves code more coefficients than the other's,
       once they exceed `h_to_v_th`·nz(square).
     - With `psq_txs_lvl` 1: 1000 % and 100 %.
   - **recon-dist** (:9868), the half-error imbalance:
     - the square's src-to-recon SSE per quadrant gives top/bottom (H) and left/right (V)
       deviations in %;
     - the threshold scales with the square's D/J ratio: 0 below 50 % distortion, linear to
       100 %;
     - it grows with the deviation inside each half;
     - it is **modulated by the square's best mode**: ×0.75 for NEWMV; ×2 for DC, H, V,
       NEAREST and NEAR; ×4 for diagonals, smooth, Paeth and GLOBAL;
     - H is never skipped when the square chose H_PRED, and is ×4 harder to try under
       V/D67/D113/D45/D135; V mirrors this.
   - **shape-family** (:10006): HA/HB/H4 need H to have come within `sq_weight` of N and
     `hv_weight` of V. Not reached in rtc (geom 3).
3. **NSQ RD.** A surviving shape's parts get the same full MD as a square of that size,
   with these differences:
   - inter frames only: `faster_md_settings_nsq` turns global-MV injection off unless the
     square chose global motion, and applies the sub-depth thresholds;
   - inter frames only: a **separate NSQ motion search**, `md_nsq_mv_search_level` 2
     (`md_nsq_motion_search_controls` :3427). This is a full-pel 16x8 window around the
     candidate with variance distortion and PSAD, beside the square's 0-level SQ search;
   - HA/HB parts identical to an earlier block are copied (`redundant_blk`, geom 1 only).
4. **Exact bound.** After each part, the shape stops as soon as λR(partition) + Σparts ≥
   the best cost so far (:10995). The partition rate is added up front, so a shape with
   expensive signalling dies after part 0.
5. **Choice.** Lowest J among N, the surviving shapes and SPLIT. SPLIT is tested by
   recursion only if the depth plan allows it.

### 1.5 What M12 rtc enables, and M8 for contrast

| | M12 `--rtc` (our bar) | M10 `--rtc` | M8 default (non-rtc) |
|---|---|---|---|
| shapes | H, V on 16..64 | H, V on 16..64 | H, V on 16..128 |
| search level | 19, then **0 at QP ≤ 48** | same | 19 (M8+), r0/coeff/QP-modulated; **0 at QP ≤ 48** unless coeff LOW |
| CBR without `--qp` (QP knob 35) | **off: keys and inter** | **off** | **off** (CRF 35 likewise) |
| fixed QP 49–56 / > 56 | keys: on (regular PD1). Inter: on only in SBs that fail the light-PD1 detector (rare) | keys on. Inter base frames on everywhere; non-base where the detector fails | on, with depth refinement around PD0 (levels 8/10) |
| depth | PD0 depth only | PD0 depth only | PD0 depth only (level 10 at M8) |
| NSQ MD | full MD + 16x8 NSQ ME | same | same |

What each rule saves is **not published by SVT and not measured here** (§1.6). How each one
saves:
- **Where gates** (PD0-only depth, light PD1, QP switch) remove NSQ from almost all blocks.
  Each removed node saves about 2 full MDs (H and V parts at half size each, ≈ 2x the
  square's MD cost).
- **`nsq_split_cost_th` and `component_multiple_th`** kill the cheap and skip-like squares,
  the commonest block in low-delay P frames.
- **The rate-ratio and half-error gates** usually leave one direction of the two.
- **The exact bound** usually stops a losing shape after its first part.

### 1.6 Measurement (not run; plan)

- SVT has no command-line switch for the NSQ level.
- In the benchmark configuration the NSQ level is 0 by construction. So SVT's "own NSQ cost
  at M10/M12 in our setting" is 0 % CPU and 0 % J, and nothing needs measuring to state it.
- The informative measurement is the opposite one: **what forcing NSQ on would buy SVT at
  M10/M12**. This is the ceiling of a well-gated H/V search at real-time speed.
- Plan:
  - patch: a 3-line env override of `nsq_search_level` at the end of
    `svt_aom_get_nsq_search_level_rtc`;
  - built on the build box;
  - 10 non-sealed dev clips from the 2026-11-23b history pool;
  - single-frame keys, plus 150-frame low-delay CBR;
  - levels {0 = shipped, 19, 15};
  - M10 and M12;
  - 120 encodes, about 10 min on one c8g spot box, < $0.50 (`tools/dev/aws_choose.py`).
- A cheaper confirmation of the static reading:
  - decode one shipped SVT M12 CBR stream with `nanocodec stat` from an analysis build;
  - no H/V should appear off the picture edge.
- I did not run either. The code reading is unambiguous (`DEFAULT_QP` 35,
  `enc_settings.h:22`; `seq_qp_mod = 2`, `enc_handle.c:4027`; CBR leaves the QP knob alone,
  `enc_handle.c:4003`), and both checks need an SVT patch or an analysis build on the box.

## 2. Our engine against SVT's rules

Our search is `rd_split.rs`:
- `RdSplit::of` (inter, `planner.rd_split`) and `RdSplit::of_key` (`planner.key_rd_split`);
- `search_node` → `candidates()`, which takes shapes from `CodecBackend::partition_shapes`;
- `ShapeReach` is `rd_split_shapes` 0/1/2 (planned, at planned leaves, wherever a leaf is
  tried).

The planners propose shapes from proxies:
- inter: `partition_plan.rs:901`, with `rect_motion_gate`, `rect_bias`, `rect_rd` and
  `rect_min_log2`;
- key: `key_plan.rs:188`, `key_shape_ratio`.

| SVT rule | ours | status |
|---|---|---|
| square coded first, full MD | planned choice first, then alternatives; the leaf's coded cost is the bound | **have** |
| exact partial-cost bound (incl. partition rate up front) | "a split or shape stops as soon as its coded parts cost the best" | **have** (check that `shape_bits` is charged before part 0) |
| skip-square exit | `rd_split_skip_exit` (inter only, stops everything after a skipped leaf) | **have, inter**; keys none (a key leaf is never skipped) |
| ternary/AB/4-way only after its binary direction came close (`sq_weight`, `hv_weight`) | `rd_split_tt_margin` (VVC TT after BT) | **have for VVC TT**; not general (AV1 AB/4-way, AMP) |
| motion separates the parts | `rd_split_shape_gate` / `rect_motion_gate` (inter) | **have** (SVT has none: its half-error gate plays this role) |
| shape signalling rate vs J(square) (`nsq_split_cost_th`) | branch: `planner.key_rd_shape_min_cost`, no shape when J(leaf) < k·λ per 8x8: absolute, keys only | **partial**: make it relative to the shape's own bits, both frame types |
| split is cheap, so skip shapes (`lower_depth_split_cost_th`) | none | **lack** |
| H vs V partition-rate prior (`H_vs_V_split_rate_th`) | none (`shape_bits` may be context-free in some backends) | **lack** |
| D/R balance of the square (`component_multiple_th`) | none | **lack** |
| half-error imbalance, mode-modulated (`max_part0_to_part1_dev`) | branch: `planner.key_rd_shape_gradient`, source luma change across vs along the cut, keys only | **partial**: source-side analogue; no residual-side gate, no mode modulation |
| split-transform coefficient direction predictor (`psq_txs`) | none | **lack** (lowest priority) |
| tighter thresholds below the planned depth (`sub_depth_block_lvl`) | none | **lack** |
| SB-level "easy, no shapes" (light PD1 detector) | none for shapes. `rd_split_frame_period`, static nodes keep the plan, and the context gate exists for depth | **lack** |
| one depth only (pred-depth-only) | `ShapeReach::PlannedLeaves` (`rd_split_shapes` 1) | **have** |
| QP/λ scaling of thresholds | costs are λ-relative already | implicit |
| NSQ motion: own small search | per-part vectors from the planner search; `rect_rd` uses `inter_leaf_cost` | **have** (check window size against SVT's 16x8) |
| inherited intra modes for parts | branch: `vvc.split_inherited_modes`, `vvc.shape_inherited_modes`, `vvc.shape_rd_candidates` (VVC only) | **partial**: lift to the engine |

**Per-codec status.**

| codec | shapes in syntax | ours today | engine shape hookup |
|---|---|---|---|
| VVC | BT H/V, TT H/V (MTT) | `vvc.mtt` (inter), `vvc.intra_mtt` (keys, branch): one MTT level, all 0 | done (`RECTANGULAR_LEAVES`, `split_choices` `nc-vvc/src/backend.rs:1690`) |
| AV1 | H, V, HA..VB, H4, V4 | key H/V with `av1.key_rect_partitions` (slower only); inter none | keys done (`nc-av1/src/backend.rs:1310`); inter H/V missing |
| VP9 | H, V | frame edge only (`nc-vp9/src/backend.rs:1917`) | missing (`partition_shapes` empty) |
| AV2 | H, V, uneven 4-way, extended | none (asserts `!RECTANGULAR_LEAVES`) | missing, and needs syntax work |
| HEVC | 2NxN, Nx2N, AMP (PU shapes inside a CU) | 2Nx2N only | missing; PU shapes, not tree nodes (§3.4) |
| H.264 | 16x8, 8x16, 8x8 | codec-local SATD gate (`nc-h264/src/partition.rs:186`, `h264.split_gate_satd`) | not in the engine (H.264 has no engine partition tree) |

**Why our earlier attempts lost, in SVT's terms.**
- VVC inter MTT under `rd_split` gained J −1.6 for +184 points of P instructions
  (`docs/handoff/vvc.md`, about l. 280). VVC key shapes gained −2.1 at 1.53–1.60x key CPU.
- Both searched shapes wherever a leaf was tried, using only proxy or motion gates.
- SVT spends the same full MD per shape. It is cheap because it is **gated by the coded
  square** (five gates) and **confined to one depth and to hard SBs**.
- Its bar configuration turns shapes off entirely at real-time speed. That agrees with x265,
  which searches `--rect` only from its slow presets, and with our own "about 0 on fast rungs"
  estimate.

## 3. Design: one shared rectangular-shape search

### 3.1 Principle

- One stage, `ShapeSearch`, in nc-encoder, run by `rd_split` for **every** node where shapes
  are reachable, on keys and inter frames, in every codec.
- It decides which of the backend's shapes to code after the square leaf has been coded.
- Codecs supply three things: the shape set, each shape's family, and context-coded shape
  bits. Nothing else.
- Every gate is a continuous threshold. 0 is off and reproduces today's streams exactly.
  Presets differ only in values.
- A monotone-ladder rung switch is just "all gates at their loosest" against "shapes off".

### 3.2 Inputs, all already available after the square's trial

- `J_sq`, `D_sq` and `R_sq`: from `node_trial_cost` / `node_trial_parts`.
- `nz_sq` and the skip flag: from `node_trial_summary` and `last_cu_skipped`.
- The square's best mode class (intra direction, or inter NEWMV/merge/global): a new
  read-only `node_trial_summary` field, `mode_class: ModeClass { Directional(dir),
  NonDirectional, InterNew, InterMerge }`. The backend maps its own mode set onto it.
- The square's **half errors**:
  - SSE of recon against source over the top/bottom and left/right halves (luma);
  - computed by the engine from `pictures.recon` / `pictures.source` with the shared nc-dsp
    SSE kernel;
  - no codec code.
- `λ·bits(shape)` and `λ·bits(SPLIT)`: from `shape_bits` and a `split_bits`. These must use
  the coder's current partition contexts (the neighbours' partitions), as SVT's do.
  Backends whose `shape_bits` is context-free get the context-free value; gate 3 then
  degrades to a constant ratio.
- The planner's per-node evidence (`NodeMargins`, motion vectors) for the existing motion
  gate.

### 3.3 Gates (params `planner.shape_*`, evaluated in this order, cheapest first)

| # | gate | rule (skip the shape when …) | SVT analogue | replaces / absorbs |
|---|---|---|---|---|
| G1 | where | node outside `ShapeReach`, smaller than the codec's minimum, or in an SB whose plan cost is below `shape_sb_easy`·λ per 8x8 (inter) | pred-depth-only, light-PD1 detector | `rd_split_shapes` (kept), new SB gate |
| G2 | skip square | the square coded as skip, or `nz_sq` ≤ `shape_min_nz` | component gate's commonest case | extends `rd_split_skip_exit` to shapes and keys |
| G3 | signalling | λ·bits(shape) > `shape_bits_frac`·J_sq | `nsq_split_cost_th` | `key_rd_shape_min_cost` (made relative) |
| G4 | split is cheap | deeper depth reachable and λ·bits(SPLIT) < `shape_split_cheap`·J_sq | `lower_depth_split_cost_th` | - |
| G5 | D/R balance | max(D_sq, λR_sq)/min(...) > `shape_dr_ratio` | `component_multiple_th` | - |
| G6 | direction evidence | for H: the top/bottom half-error deviation (%) < `shape_half_dev` × f(mode_class, direction) × clamp((D_sq/J_sq − 0.5)/0.5); V mirrors. Keys before coding (proxy-only planning) may use the source gradient ratio instead (`key_rd_shape_gradient`) | `max_part0_to_part1_dev`, with SVT's mode modulation | `key_rd_shape_gradient` (kept as the pre-coding form) |
| G7 | family | derived shapes (VVC TT, AV1 HA..VB / H4 / V4, HEVC AMP) only if their parent binary shape in the same direction came within `shape_family_margin` of the best; the second binary direction only if the first's rate prior is not `shape_hv_rate` worse | `sq_weight`, `hv_weight`, `H_vs_V_split_rate_th` | `rd_split_tt_margin` (generalised) |

- **Tightening below the plan:** at nodes below the planned depth, every threshold is
  multiplied by `shape_below_plan` (≥ 1 tightens). This is SVT's `sub_depth_block_lvl`.
- **Exact bound:** charge λ·bits(shape) before part 0 (SVT adds `part_rate` first), so G3's
  borderline shapes die after one part at no risk.
- **Order:** code the binary direction with the stronger G6 evidence first. G7 then reads
  that result for the other direction and the derived shapes.
- **Mode decision for parts (cost, not gates):**
  - Key parts search planar/DC plus the square's best N directions plus their MPMs. This is
    `shape_inherited_modes`, lifted from `vvc.shape_inherited_modes`. The backend maps
    directions through a `ModeClass` → codec-mode table it already has for MPMs.
  - Inter parts start from the square's vector and run the existing small refinement. The
    window is a parameter; SVT uses 16x8 full-pel.
- Every gate states in its doc comment what it skips, why that is safe, and its measured
  effect (CLAUDE.md speed-heuristic rule).

**Rough presets** (starting points for screening, not decisions):
- **slower:** all gates at SVT level ~15:
  - `shape_bits_frac` 0.04;
  - `shape_split_cheap` 0.002;
  - `shape_dr_ratio` 15;
  - `shape_half_dev` 0.20;
  - `shape_family_margin` 0.10;
  - `shape_below_plan` 1.5;
  - `ShapeReach` leaves.
- **slow / medium:** SVT level ~19 values (0.035, 0.002, 5, 0.80), planned leaves only, plus
  the SB easy gate.
- **fast and up:** shapes off, as SVT rtc at our rates.
- Whether medium carries shapes is a screen result, per codec, by the monotone-ladder rule.

### 3.4 Codec hookups

- **Trait changes, `nc-encoder/src/backend.rs`, all with defaults:**
  - `fn shape_family(&self, shape) -> Option<PartitionShape>`: the parent binary shape of a
    derived shape.
  - `fn split_bits(&self, node) -> f32`: context-coded, like `shape_bits`.
  - A `mode_class` field in `NodeTrialSummary`.
  - Extend `PartitionShape` with the derived variants the codecs need (`HorizontalA/B`,
    `Horizontal4`, `AsymUp/Down/Left/Right` for AMP), each with `parts()`. `ShapeSet` is a
    `u8`; widen it to `u16`.
- **AV1 inter H/V (first):**
  - `partition_shapes` returns H/V on inter frames too (16..64).
  - Inter parts are inter leaves; the syntax is the `PARTITION_HORZ` / `PARTITION_VERT`
    that key frames already write.
  - The shared exact bound and motion seeds apply.
  - 4-way and A/B stay off (libaom +0.00 at speed 5).
- **VP9 H/V:** the same as AV1. HORZ/VERT are written today at frame edges; enable them at
  inner nodes. 8x8 and up only (VP9 sub-8x8 shapes are separate syntax).
- **VVC:**
  - BT is a shape and TT is its family child (G7 replaces `rd_split_tt_margin`).
  - Lift the branch's `vvc.split_inherited_modes` / `vvc.shape_inherited_modes` to
    `planner.shape_inherited_modes`, once the VVC partition agent lands them.
  - `vvc.mtt` / `vvc.intra_mtt` stay the codec's shape-set switches.
- **HEVC 2NxN/Nx2N then AMP:**
  - These are prediction-unit shapes inside one CU. The transform tree still spans the CU.
  - So the backend exposes them as shapes with `RECTANGULAR_LEAVES` whose parts share one
    residual coding: the backend codes the CU once with two PUs.
  - The engine's view (a node with H/V parts and one cost) is unchanged.
  - AMP shapes are family children of 2NxN/Nx2N.
  - Merge-candidate restrictions on the second PU are codec syntax and stay in the backend.
- **AV2:** H/V first, on the AV1 pattern. The partition syntax (no-split /
  horz / vert / uneven) needs writer work in nc-av2.
- **H.264, last:**
  - 16x8/8x16 at the MB level could run through the same gates G2–G6 by giving the H.264
    backend a one-node "tree" (16x16 root, two shapes, no split).
  - This retires `h264.split_gate_satd` only if it screens at least equal. Otherwise keep the
    codec-local gate and state that reason in its module doc.

### 3.5 Build steps

1. **Engine, identity first.**
   - Add `shape_search.rs`: the gates as pure functions over a `ShapeEvidence` struct, with
     unit tests per gate.
   - Wire it into `rd_split::candidates()` / `search_node`.
   - Add the half-error SSE (shared nc-dsp kernel), `split_bits` and `mode_class`.
   - All params default 0 (off). `preset_identity` over all presets must show identical
     streams.
   - One agent, about 1 day.
2. **AV1 and VP9 inter H/V hookup.**
   - Do this after the AV1 cheap-wins agent lands; do not touch its code before then.
   - Conformance via `landing_conformance.py` with shapes forced on.
3. **Fast loop, then sized screen.**
   - AV1 slower, slow and medium with gates at the level-15 and level-19 values against
     shapes off; ≤ 5-min targeted loop first.
   - Then `nceval.quick` on both chips with the front-k gate.
   - Key and inter are screened separately, then together. Keys: carry the
     `av1.key_rect_partitions` result.
4. **VVC lift.**
   - After the VVC partition agent lands `1ca8ff31c`, move its gradient, min-cost and
     inherited-mode levers into the shared gates (G3, G6, part MD), with identical defaults.
   - Then re-screen VVC MTT inter with the full gate set. The earlier +184 points is the
     number to beat.
5. **HEVC 2NxN/Nx2N** (backend PU-shape coding, then AMP as family children), screened
   at slower/slow.
6. **AV2 H/V syntax and hookup**, then optionally H.264's MB shapes through the engine.
7. **Optional ceiling measurement** (§1.6): SVT with NSQ forced on at M10/M12, to size what a
   gated H/V search can give at real-time speed before tuning our fast rungs.

**Coordination.**
- Steps 2 and 4 touch code the AV1 cheap-wins and VVC partition agents own today. They start
  only after those agents land, through the coordinator.
- Step 1 touches only `rd_split.rs`, a new `shape_search.rs`, `backend.rs` defaults and
  nc-dsp. It does not conflict with the branch, apart from `params.rs` additions.

**Expected value (from the reference ablations, not ours).**
- Slow rungs:
  - AV1/VP9 inter: −0.5..−1.5 %;
  - AV1 keys: −1..−2.6 % of key bits (already measured);
  - HEVC: −2..−5 % at slower (x265 +6.8 % at 2x its CPU);
  - VVC: −1.6 % or more if the gates halve the +184 % CPU.
- Fast rungs about 0, matching SVT's own choice to switch NSQ off at real-time speeds.

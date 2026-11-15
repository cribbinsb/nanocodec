# Unified frame structure — design and Gate A (2026-11-14)

Owner: unified-structure agent. Worktree `~/nanocodec-data/worktrees/unified-structure`
(branch `feature/unified-structure`), build dir `~/nanocodec-data/targets/unified-structure`,
work dir `~/nanocodec-data/work/unified-structure`.

Status: **stage 1 (the reference plan, `structure.unified`) is in the AV1, VP9, HEVC, VVC and AV2 Defaults; the adaptive cadence depth of stage 3 (`structure.inherited_depth`) is in the AV1, HEVC, VP9, VVC and AV2 Defaults** (sections 11 and 13.6). The Gate A estimate
and its decision are in section 9. Sections 3 to 5 describe the target; only the reference plan
of the chain shape exists in code.

## 1. Why

Four mechanisms decide today what a frame is, each with its own inputs and gates:

| Mechanism | Decides | Where | Inputs |
|---|---|---|---|
| QP cadence | which frames are finer, and by how much (CBR and fixed QP) | `qp_cadence.rs`, `rate.cadence_*` | position after the key, still share, motion gate |
| Layer ladder | the same, for layered mini-GOPs | `LayerLadder`, `layers.*_step_ratio`, `layers.cbr_*` | layer |
| Adaptive layers | flat or L1T3 per mini-GOP | `structure.rs` `AdaptiveRule`, `layers.adaptive_*` | running motion averages |
| Second reference | whether a frame, and a block, may also predict from the last HQ frame | `second_reference.rs`, `second_screen.rs`, `refs.second_*` | distance, still share, block SADs, last frame's win share |

They interact, but nothing joins them:

- The second reference pays in proportion to how much finer the HQ frame is than the previous
  frame. That is the cadence strength, which the second reference never sees.
- The cadence marks HQ frames by position. Rate control may code such a frame coarser (the
  key-period ceiling's room, a re-code), and the references still treat it as HQ.
- `second_reference()` rejects `refs.second` whenever `temporal_layers > 1`, even while the
  adaptive structure codes flat mini-GOPs, and `backend_defaults` strips a backend's `layers.*`
  defaults when `refs.second` is on. H.264 Default (adaptive layers) can therefore never use it.

## 2. The model

Every frame has three properties. One procedure in `nc-encoder` chooses all three.

1. **Tier**: HQ, middle or LQ. The tier is the frame's quantizer offset from the stream level.
2. **Reference set**: one or two of the kept frames.
3. **Kept or disposable**: whether any later frame may reference it.

The kept frames (at most three pictures beside the one being coded):

| Name | Holds | Replaced by |
|---|---|---|
| `P` | the last kept frame | every kept frame |
| `H` | the last HQ frame (key or HQ tier) | every HQ frame |
| `L` | the acknowledged long-term reference (`ltr.rs`), when `ltr.interval` is set | the LTR policy |

`P` and `H` name the same picture right after an HQ frame; a frame then has one reference.
A third candidate (the HQ frame before `H`, or the previous-but-one frame) is left out of the
first version: the oracle gives it a third of the second reference's saving (+0.65 points after
+1.86) at the same cost per block.

Today's structures are instances:

| Structure | LQ / middle frames | HQ frames | Disposable |
|---|---|---|---|
| Flat | `P` | `P` | none |
| Flat + second reference | `P`, `H` | `P`, `H` (the previous HQ) | none |
| L1T3 | the nearest kept frame of a lower layer | `H` | LQ |
| HQ chain with disposable LQ | `H` | `H` and `P` (the last middle frame) | LQ |

### Mini-GOP shape

The procedure works in mini-GOPs. A mini-GOP starts at an HQ frame and has a period of 4
(8 in the start-up cadence). Its **shape** fixes kept/disposable and the primary reference:

- **chain**: every frame is kept and predicts from `P`.
- **layered**: odd positions are LQ and disposable; the middle position is kept; primaries are
  as in L1T3.

Its **reference plan** says which tiers also carry a secondary:

- chain: `H` for frames whose `P` is younger than `H`;
- layered: for the HQ frame, the last middle frame (`P`, two frames back) beside the previous
  HQ (`H`, four back); for the last LQ frame, `H` beside the middle frame.

The shape and the plan change only at an HQ frame. Inside a mini-GOP nothing changes, so every
codec's reference signalling is one of a small fixed set.

## 3. The decision procedure

### 3.1 Inputs

All of these exist today; none reads a reference picture.

- `MotionTrend` (`structure.rs`): running averages of camera motion, compensable share, still
  and static fraction, repeat share, camera jitter and motion-compensated residual.
- Cadence strength (`QpCadence::strength`): 0..1 from the static share and the motion gate.
- Rate control state: the level, the buffer, the period ledger's room, the quality cap.
- The **realised tier** of the last HQ frame: its coded quantizer against the level.
- The **secondary win share** of the last mini-GOP: the area that chose the secondary over the
  area offered it (`SecondReference::observe_leaf`; today it feeds only the frame switch).

### 3.2 Once per mini-GOP (at the HQ frame)

1. **Depth** `s` (0..1): how much finer the HQ frame is. CBR: the cadence strength, limited by
   what rate control can pay (section 4). Fixed QP: 1, always (section 5).
2. **Shape**: layered when the adaptive rule allows it (`AdaptiveRule`, unchanged gates) and
   the stream may have disposable frames; otherwise chain. Intra refresh and an LTR recovery
   frame force chain, as `set_hold_flat` does today.
3. **Reference plan**: the secondary is offered to a tier when its expected saving is worth
   its decision cost. The expected saving is `s` times the tier's measured win share, with the
   distance from `H` (the saving falls from 2.9% of block cost at distance 2 to 1.5% at 5-8).
   The cost is a budget: a share of frames that may carry a secondary (section 7). Tiers are
   filled in a fixed order (section 9 gives the measured order) until the budget is used.
   A tier whose win share stays under a floor loses its secondary; it is offered again after
   a number of mini-GOPs (a probe), so a scene can re-qualify.

### 3.3 Per frame

Nothing is decided per frame except what rate control does to the quantizer. After a frame
is coded:

- `H` is replaced only when the frame's coded quantizer is finer than the level by at least
  half the tier offset. A frame that was planned HQ and coded coarser is a middle frame for
  every later decision: references follow the tiers rate control gave.
- The win share is updated.

### 3.4 Hysteresis

- Shape: `layers.adaptive_enter_ratio`, as today.
- Reference plan: a tier is added at a win share of `w` and dropped below `w / 2`; the probe
  interval doubles after each failed probe, up to 16 mini-GOPs.
- Depth: `s` moves by at most 0.25 per mini-GOP.

### 3.5 Per block

Mode decision chooses among the frame's references per block (`decide_inter_leaf`,
`with_secondary`). No block-level gate remains: the lambda gate, the SAD screen and the win
map go (section 8). The per-block cost is paid on the frames the plan chose, in full.

## 4. CBR: tiers and rate control

- **One ladder.** `rate.cadence_base_boost`, `rate.cadence_leaf_penalty` and
  `layers.cbr_base_step_ratio` / `layers.cbr_middle_step_ratio` become one tier ladder in QP
  units, scaled by the depth `s`. A layered mini-GOP uses a deeper ladder than a chain one
  (its LQ frames are disposable, so their error does not propagate): the two ladders stay two
  named constants per shape, not two mechanisms.
- **Rate control owns the level, the structure owns the offsets.** `RateControl` already takes
  the role (`CadenceRole`) and solves the level per cycle. It will take the role from the
  structure's plan, not from `QpCadence::role` and `LayerPosition` separately.
- **Key-period ceiling (`rate.period_ceiling`).** The ledger gives each inter frame a room.
  The HQ frame's boost is planned inside the room: the depth is reduced until the HQ frame's
  predicted size fits, so the ceiling no longer causes a re-code of the frame the references
  depend on. If a re-code still happens, 3.3 demotes the frame.
- **`rate.prekey_quiet`.** A mini-GOP that would place its HQ frame inside the quiet window
  before a periodic key runs at depth 0: nothing inherits that HQ frame for long, and the key
  replaces `H` anyway.
- **Start-up cadence.** The first frames after a key keep period 8 with the deeper boost
  (`rate.cadence_startup_*`); it is a mini-GOP period and a ladder, both inside this procedure.

## 5. Fixed QP

`--qp` must not adapt the quantizer to content. So:

- The **tier pattern is a static per-position profile** (`rate.fixed_qp_profile`, supplied by
  the fixed-QP agent: period, offset per position, lambda per level). Depth is always 1.
- **References, their order and kept/disposable may adapt** (encoder decisions): the shape and
  the reference plan follow 3.2 with `s = 1`.
- **Strict mode** (`structure.adaptive 0`): shape and reference plan are fixed too, as the
  profile states them. Results are reported in both modes; the strict one is the CTC-style
  number.

## 6. Signalling per codec

The engine hands each backend `FrameReferences` (primary, optional secondary, refresh mask,
kept flag). Backends only map it; no backend decides structure.

**Temporal ids.** In every codec a frame may reference only frames of its own or a lower
temporal layer. In a layered mini-GOP the HQ frame references the middle frame, so the middle
frame cannot be a higher temporal layer than HQ. The unified structure therefore signals **two
temporal layers: kept frames (0) and disposable frames (1)**. A relay can still drop the
disposable half. A caller that asks for three droppable layers (`--temporal-layers 3`) gets
them as a constraint on the plan: no secondary that crosses layers upwards.

| Codec | Kept frames | Disposable | Two references | Limits |
|---|---|---|---|---|
| H.264 | sliding window for `P` and the middle frame; `H` long-term (MMCO 3 on the HQ frame, `LongTermFrameIdx` 0), as `refs.second` does now | `nal_ref_idc` 0, no `dec_ref_pic_marking` | `num_ref_idx_active_override`, `ref_pic_list_modification` to put the primary first | `max_num_ref_frames` 3; Level 3.1 holds 5 frames at 720p, Level 4 holds 4 at 1080p |
| HEVC | short-term RPS from the SPS list (one set per position and shape); `H` long-term (`lt_idx_sps` or slice entries) | `TRAIL_N`, TemporalId 1 | `num_ref_idx_active`, list order from the RPS order | every RPS the plan can produce must be in `REFERENCE_SETS`; `sps_max_dec_pic_buffering` 4 |
| VVC | `ref_pic_list_struct` in the SPS, one per position and shape; long-term entry for `H` | non-reference picture flag, TemporalId 1 | two active entries in list 0 | as HEVC; TMVP collocated picture must be a kept frame |
| AV1 | `refresh_frame_flags` per kept name; 8 slots | `refresh_frame_flags` 0; OBU extension `temporal_id` 1 | two distinct `ref_frame_idx` entries; compound allowed (`av1.compound`) | operating points for 2 layers; frame ids sized by `reference_reach` |
| VP9 | `refresh_frame_flags`; 8 slots | `refresh_frame_flags` 0 (no temporal id in the stream) | LAST and GOLDEN; no compound (both references are past frames with one sign bias) | 3 active references |
| AV2 | as AV1 (its second-reference signalling is being landed by another agent) | as AV1 | as AV1 | as AV1 |

## 7. CPU budget (Jetson first)

- Measured: a frame that carries a secondary with the full decision costs about +17.6 to +21.5%
  Jetson cycles; with the cheap ranking +11.9 to +13.8%. A frame without one costs nothing
  beyond the switch floor (+0.3 to +0.9% when the feature is configured at all).
- Budget: **+3% Jetson cycles**. That is a secondary on about 1 frame in 7 with the full
  decision, or 1 in 4 with the cheap ranking.
- The plan's budget is a named constant, the share of frames per mini-GOP that may carry a
  secondary. Disposable LQ frames of a layered mini-GOP may run the lighter non-base effort
  (`nonbase.*`), which the H.264 Fast presets already use; that is a separate, later lever.
- Decoder memory: one more held picture than today's Defaults in chain shape (`H`), two in
  layered shape with a secondary (`H` and the middle frame): 1.4 MB each at 720p, 3.1 MB at
  1080p, plus borders, on the Jetson and in the WASM decoder alike.

## 8. What is removed when the unified path is adopted

- `refs.second_gate_lambdas`, `refs.second_screen_*` and `second_screen.rs`,
  `refs.second_frame_min_share` / `_probe` and `FrameSwitch`, `refs.second_max_distance`,
  `refs.second_min_still`: no separate second-reference decision. The win share stays as an
  input of 3.2.
- The exclusion in `second_reference()` (`temporal_layers > 1`) and the `layers.*` stripping
  in `backend_defaults`.
- `Encoder::is_high_quality` by position; `H` follows the realised tier.
- The split between `QpCadence` offsets and `LayerLadder`: one tier ladder.
- `layers.adaptive` as a separate switch: the adaptive rule becomes the shape step of 3.2.

`--temporal-layers N` and `ltr.interval` stay as caller constraints.

## 9. Gate A: estimated gain

Gate: build only if the estimate is at least 0.5% J on CBR for AV1 or HEVC Default at no more
than +3% Jetson cycles.

### 9.1 Probe: the second reference by tier (AV1 Default, CBR)

A probe build (two throwaway parameters, not landed: a cadence-role mask and a least cadence
strength for frames that carry the secondary) on 5dd01a46. Screens: `nceval.screen --clips adopt`,
draw 2026-11-14, anchor the clean 5dd01a46 build, L1 single-point (n=24) and L2 ladder (n=48).
**L1 and L2 only: this ranks ideas and is not adoption evidence.** Jetson: cycles per frame,
min of 3 interleaved rounds, 150 f CBR 600 kbps at 720p, lowlight_city_night / crowd_mot17_09 /
bodycam_bc1. In these 150-frame runs 100 frames are in the start-up cadence (period 8), so HQ
frames are about 17% of frames; in steady state (period 4) they are 25%.

| Secondary offered to | Decision | L1 J | L2 J | Jetson cycles (lowlight / crowd / bodycam) |
|---|---|---|---|---|
| every frame (the existing full arm) | full | −2.87% | −1.96% | **+21.7%** (+24.2 / +21.1 / +20.2) |
| HQ frames only | full | −1.39% [−2.30, −0.84] | −0.88% [−1.25, −0.49] | **+5.8%** (+8.6 / +5.5 / +3.9) |
| middle frames only | full | −1.37% [−2.00, −0.80] | — | — |
| LQ frames only | full | −1.59% [−2.11, −1.10] | — | — |
| HQ and middle frames | full | −2.33% [−3.54, −1.49] | — | — |
| HQ frames only | cheap ranking | −1.17% [−1.88, −0.77] | −0.70% [−1.02, −0.37] | **+4.2%** (+7.2 / +4.2 / +1.7) |
| every frame with still share ≥ 0.5 (`refs.second_min_still`) | full | −0.38% [−0.54, −0.19] | — | — |
| HQ frames with depth ≥ 0.25 | cheap ranking | −1.13% [−1.82, −0.72] | — | +3.3% (+7.5 / +3.1 / +0.1) |
| HQ frames with depth ≥ 0.5 | cheap ranking | −1.14% [−1.84, −0.70] | −0.62% [−0.91, −0.30] | +3.5% (+7.6 / +3.8 / −0.1) |
| HQ frames with depth ≥ 0.75 | cheap ranking | −0.99% [−1.70, −0.53] | **−0.58% [−0.87, −0.26]** | **+2.8%** (+7.5 / +1.5 / +0.3) |
| HQ frames with depth ≥ 0.5 | full | — | — | +4.2% (+9.4 / +4.2 / +0.2) |

What it shows:

- **The tiers overlap.** Each tier alone keeps about half of the every-frame gain (L1: −1.4 to
  −1.6 of −2.9); HQ and middle together keep 81%. The saving is not additive over frames: a
  block that predicts from `H` on one frame of a mini-GOP passes the detail on to the others.
- **HQ frames are the cheapest place.** HQ-only keeps 45% of the every-frame J (L2) for 27% of
  its Jetson cycles; with the cheap ranking 36% for 19%.
- **Depth gates the cost, not the gain.** Dropping the secondary from HQ frames whose cadence
  strength is under 0.75 removes the whole cost on the shaking-camera clip and two thirds on
  the crowd clip, and keeps 85% of the L1 gain. The still-share gate does not work (−0.38%).
- **Class pattern is not stable across draws** (HQ-only full, L1 / L2: static −3.6 / −1.8,
  lowlight −3.4 / −1.4, crowd −0.8 / −2.7, pan −1.7 / −1.1), so the plan must follow the
  measured depth and win share, not a content class.

### 9.2 The tuner's adaptive-layer screens (AV1 Default, CBR, same draw; partial)

| Arm vs flat Default | L1 J | L2 J | Per class (L2) |
|---|---|---|---|
| `layers.count 3`, engine gate | −0.74% [−2.16, +2.50]; bodycam, texture guards | −0.16% [−1.64, +1.24]; drone guard | static −5.2, pan −4.1, lowlight +2.8, drone +3.9 |
| `layers.count 3`, H.264 Default's re-fitted gate | +0.63% [−1.42, +2.72]; bodycam guard | −1.57% [−3.60, +0.18]; no class guard | texture −5.3, pan −4.4, crowd −1.7, static −0.7, lowlight +0.6 |

The re-fitted gate's L3 (L2 and L3 pooled, n=126, single point): **J −1.22% [−3.35, +0.30]**,
BETTER by the level rule, no guard. Class means on L3: pan −2.1, lowlight −1.0, bodycam −0.5,
static −0.2, crowd +1.1. The spread per clip is large both ways: +20.6% and +16.1% on two crowd
clips, +14.5% and +13.1% on two static ones, −20.0% and −17.0% on the best. The gate is right
on average and wrong by 10 to 20% on single clips. 

The re-fitted gate's **600-frame final** (31 clips, keys every 10 s, single point): **J +1.24%
[−0.47, +2.86], AMBIGUOUS**, with two guards: lowlight +6.3% and the key-period pulse +0.59 dB
(limit 0.25). Class means: lowlight +6.3, crowd +0.7, pan −0.7, static −1.4; worst clip +21.1%
(a still scene). The 150-frame gain does not survive the long window, so **AV1 layers are not
adoptable with either gate**. The other four codecs were still running when this was written.

### 9.3 The in-budget point, through L3

The arm "HQ frames with depth ≥ 0.75, cheap ranking" was taken through L3 on the probe build
(`work/unified-structure/d75-l3.{log,json}`): the single-point L3 trended with the rung, so
the harness re-measured it on the full ladder.

| Level | J | n | Guards |
|---|---|---|---|
| L1 (single point) | −0.99% [−1.70, −0.53] | 24 | none |
| L2 (ladder) | −0.58% [−0.87, −0.26] | 48 | none |
| **L3 (ladder, L2 and L3 pooled)** | **−0.53% [−0.76, −0.27] BETTER** | 126 | none |

L3 class means: lowlight −1.5, static −1.4, crowd −0.9, bodycam −0.1, pan −0.1. Jetson cycles
**+2.8%** (150 f; table above). Not run on it: the 600-frame final, `static_recovery`, a long
single-key run, conformance. It is a probe build, so this is an estimate and not an adoption.

### 9.4 Estimate

- **Chain shape, secondary on HQ frames, cheap ranking, depth-gated: −0.53% J at +2.8% Jetson
  cycles** for AV1 Default CBR. That is 0.19% J per 1% of cycles, against 0.16 for the best
  existing gate (screen 3.0 with the frame switch: −0.51% at +3.1%) and 0.09 for the
  every-frame arm (−2.00% at +17.6%).
- **Against the better of the two existing options.** Inside +3% cycles, flat + second
  reference gives −0.51% today, and adaptive layers alone give −1.22% [−3.35, +0.30] at about
  no CPU cost, with single clips 13 to 21% worse. The tier rule by itself is **no better than
  the existing in-budget gate** (−0.53 against −0.51). Its merits are a simpler mechanism (a
  rule on the frame's tier and depth, no block statistics, no reads of the HQ picture) and
  that it is part of the structure's plan, so it can run beside layers.
- **Where a gain over both could come from, unmeasured:**
  - *Layers and the secondary together.* They are exclusive by configuration today. The
    re-fitted layer gate keeps most static and lowlight clips flat, and those are the classes
    where the HQ secondary gains (−1.4, −1.5). If the two add on different clips, the sum is
    about −1.2 − 0.4 = −1.6% at +3% on 150-frame windows, that is about 0.4% better than
    layers alone. **The long window removes the base of this sum for AV1**: layers lose there
    (+1.24%, 9.2), on still lowlight scenes and at keys, so for AV1 the combination is worth
    measuring only after layered CBR is fixed in steady state, or with a layer gate that keeps
    such scenes in chain shape.
  - *A second reference for the HQ frame of a layered mini-GOP* (the middle frame, two back,
    beside the previous HQ, four back). The layer gate's large single-clip losses are layered
    HQ frames predicting over four frames where that is expensive (1.3 to 1.7 times a flat P
    frame on moving content). A nearer second reference on that one frame in four attacks
    exactly that. Nothing measures it yet; it needs the exclusion removed first.
- **Risks.** (a) One draw, 150-frame windows. (b) In steady state the HQ share is 25%, not
  17%: the same plan costs about half as much again in cycles unless the budget thins it to
  every other HQ frame, at an unmeasured J. (c) The margin over the gate's 0.5% is 0.03, far
  inside the interval. (d) HEVC is unmeasured.

### 9.5 Decision

The gate (at least 0.5% J at no more than +3% Jetson cycles, AV1 or HEVC Default) is **met on
the point estimate only**: −0.53% [−0.76, −0.27] at +2.8%. The estimated gain over the better
existing option is about zero for the tier rule alone, and the larger
gain hoped for from layers and the secondary together has lost its base for AV1 (9.2: layers
fail the 600-frame final).

Plan, staged so that each stage can stop the work:

1. **Stage 1 (engine only, off by default).** The reference plan of section 3 in chain shape:
   the secondary on HQ frames, gated by depth, cheap ranking; it replaces `refs.second_*`
   gates behind one switch, and the `temporal_layers > 1` exclusion goes, so an adaptive
   stream's flat mini-GOPs carry it. Backends that already signal a second reference (H.264,
   HEVC, AV1, VP9) need no change. Stop rule: the full screen on a clean build must repeat
   L3 ≤ −0.5% at ≤ +3% Jetson cycles, with the 600-frame final.
2. **Stage 2 (the oracle for the larger gain).** With layers and the secondary no longer
   exclusive: the re-fitted layer gate plus stage 1, and the layered HQ frame's second
   reference, on a codec whose layer arm passes its 600-frame final (H.264 Default is layered
   already; AV1 is not a candidate until layered CBR holds over the long window). Stop rule: at least 0.5% J over the better of stage 1 and layers alone.
3. **Stage 3.** One tier ladder in rate control, the realised-tier rule for `H`, the
   fixed-QP profile, VVC and AV2 signalling, removal of the superseded gates.

## 10. Reproducing the probe

- Patch: `~/nanocodec-data/work/unified-structure/probe2.patch` on 5dd01a46 (parameters
  `refs.second_roles`, `refs.second_min_depth`; throwaway, not for landing).
- Screens: `probe1.sh`, `probe3.sh`, `probe4.sh` and their `*.log` / `*.json` in the same
  directory. Jetson: `jcyc.py`, outputs `jcyc1.out`, `jcyc2.out`.

## 11. Stage 1: the reference plan in the engine (`structure.unified`)

Code: `second_reference.rs` `TierPlan`; `structure.unified` (0), `structure.secondary_min_depth`
(0.75); `CodecBackend::SECOND_REFERENCE_WITH_LAYERS` (AV1). With the plan on, a high-quality
frame (key or cadence base) carries the second reference when the cadence strength on that
frame is at least the minimum depth; no other frame does. `refs.second_full 1` picks the full
decision on those frames; the default is the cheap ranking. The plan steps aside (stream as
without it) for a long-term reference, spatial layers and intra refresh. The second reference
and temporal layers are no longer exclusive where the backend declares the capability: in an
adaptive AV1 stream the flat mini-GOPs carry the plan. Off, streams are byte-identical (AV1,
H.264, HEVC, VP9).

AV1 Default with `structure.unified 1` against the Default (clean build c5738d1f, anchor
5dd01a46, draw 2026-11-14, CBR):

| Check | Result |
|---|---|
| L1 (single point, n=24) | J −0.99% [−1.70, −0.53] |
| L2 (ladder, n=48) | J −0.58% [−0.87, −0.26] |
| **L3 (ladder, L2 and L3 pooled, n=126)** | **J −0.53% [−0.76, −0.27] BETTER**, no guard |
| **600-frame final (n=31, keys every 10 s)** | **J −0.37% [−0.80, +0.04] BETTER**, no guard; crowd −0.9, static −0.4, pan −0.2, lowlight −0.2 |
| Jetson cycles (150 f, min of 3) | **+2.9%** (lowlight +6.6, crowd +2.1, bodycam +0.7); instructions +2.3% |
| Jetson cycles, period 4 throughout (`rate.cadence_startup_period 0` in both arms) | +1.4% (lowlight +1.8, crowd +2.2, bodycam +0.3): no higher in steady state |
| Long single key (900 f, PSNR-Y per third vs Default) | chirla 300 kbps −0.03 / +0.04 / +0.03 dB; crowd_mot20_02 600 kbps +0.03 / +0.05 / +0.04; pan_bdd 600 kbps 0.00 / +0.01 / 0.00; sizes equal; no drift |
| `static_recovery` with the plan on (cheap, and full at depth 0) | passes |
| Landing conformance with the plan on (AV1, 201 streams, aomdec + dav1d + ours), also at depth 0 | 201/201 bit-exact; includes the three-layer cases |

**Adopted into AV1 Default** (`structure.unified 1` in the backend's `DEFAULT_PARAMS`; the
other AV1 presets pin 0). Final-check of the adoption on f151cc10, which has the key still
boost (`python3 -m nceval.levels final-check`, 600-frame L3, ladder, 31 clips): **J −0.58%
[−0.82, −0.37] BETTER**, no guard: more than on the earlier base (−0.37%), as a finer key is
a better frame to predict from.

The same plan with the full decision on the HQ frames (`refs.second_full 1`): L1 −1.23%, L2
−0.68% [−1.04, −0.30], L3 −0.61% [−0.88, −0.32], Jetson +4.0%. No better per cycle than the cheap ranking (0.17 against
0.20% J per 1%), so the cheap ranking stays.

Against the gate it replaces (screen 3.0 with the frame switch, L3 −0.51% at +3.1%): equal J,
slightly fewer cycles, and no block statistics. The long window gives less than the 150-frame
levels (−0.37% against −0.53%).

Fixed QP (from the fixed-QP agent, AV1, 16 clips, not re-measured here): the second reference
on base frames only, full decision, J −1.8% [−2.7, −1.0] at +5.7% Jetson cycles. In this
structure that is `structure.unified 1`, `structure.secondary_min_depth 0`, `refs.second_full 1`.

### Other codecs (plan on against each Default, flat, CBR, draw 2026-11-15, one build both arms)

| Codec | L1 | L2 | L3 (ladder, n=126) | Jetson cycles (lowlight / crowd / bodycam) | Status |
|---|---|---|---|---|---|
| VP9 | −1.38% [−2.14, −0.73] | −0.74% [−0.97, −0.50] | **−0.67% [−0.88, −0.45] BETTER** | **+0.8%** (+1.3 / +1.1 / 0.0) | **adopted into VP9 Default.** 600-frame final-check (27 clips, keys every 10 s, ladder): J −0.58% [−0.78, −0.38] BETTER, no guard (crowd −0.8, static −0.8, lowlight −0.4) |
| HEVC | −0.52% [−0.88, −0.19] | −0.35% [−0.66, −0.10] | −0.33% [−0.62, −0.09] BETTER | +2.2% (+5.2 / +2.1 / +0.2) | **adopted into HEVC Default**, a small gain: 600-frame final-check J −0.19% [−0.63, +0.25], BETTER by the level rule, no guard (crowd −1.2, static −0.4, lowlight +0.5) |
| H.264 | — | — | — | — | conformant with the plan on; not screened: it cannot signal the plan beside its Default's layers yet |
| VVC, AV2 | — | — | — | — | screens queued (`work/unified-structure/plan-{vvc,av2}.log`) |

Landing conformance with the plan on at depth 0: 470/470 streams bit-exact in every decoder
(H.264, HEVC, VP9, AV1). In H.264, HEVC and VP9 the plan steps aside for explicit temporal
layers; an explicit `refs.second` is still refused there.

## 12. Stage 3: the shape and depth choice (first diagnosis, 2026-11-15)

Question: why does layered CBR lose over long windows on lowlight and some still scenes (the
tuner's 600-frame run, section 9.2: all six lowlight clips +1.3 to +11.0%), while two
`otw_homes` clips gain 13 to 18%?

Probe: `work/unified-structure/shape_diag.py` (AV1 Default, 600 f, keys every 10 s, CBR, one
rate per clip; per-frame bytes and quantizer from the rate log, PSNR-Y of the reconstruction
through FIFOs). **Three clips, one rate each: a diagnosis, not evidence for any setting.**

Mean PSNR-Y against the flat Default at equal rate:

| Arm | otw_homes_00015 (layers win), 600 kbps | fit_lowlight_bdd_still (layers lose), 200 kbps |
|---|---|---|
| layered, re-fitted gate, ladder 0.35 / 0.7 | **+0.90 dB** | −0.37 dB (worst-1% −1.26) |
| layered, ladder 0.5 / 0.75 | — | −0.47 |
| layered, ladder 0.7 / 0.85 | — | −0.82 |
| layered, no ladder (structure alone) | −1.63 | −1.58 |
| flat, cadence boost 6, static scaling 0 | +0.28 | −0.25 |
| flat, cadence boost 9, leaf 2, static scaling 0 | −0.07 | −0.94 |
| flat, cadence boost 9, leaf 2 | −0.29 | −0.61 |

- **The layered structure alone costs about 1.6 dB on both clips.** The whole layered gain is
  the deep ladder; a milder ladder is worse on the loser too. So the loser is not a ladder
  mistake: it is a clip that should not have been layered.
- **A deep cadence in a chain does not reproduce the layered gain** (+0.28 at best against
  +0.90): in a chain every frame predicts from the coarse frame before it; in a layered
  mini-GOP the coarse frames are disposable and predict straight from the fine ones. Depth and
  shape are one decision, as the owner's model says.
- **What separates the two clips is how much of the HQ frame the other frames inherit**, and
  the flat stream already shows it. Steady cadence (frames 100-299 and 400-599), base frames
  against leaf frames:

  | Clip | Quantizer gap (qindex) | PSNR-Y gap | dB lost per QP unit of offset | Static share | Layers / depth |
  |---|---|---|---|---|---|
  | otw_homes_00015 | 17.8 | 0.27 dB | 0.09 | 0.06 | win |
  | fit_lowlight_bdd_still | 30.0 | 1.66 dB | 0.36 | 0.60 | lose |
  | static_chirla_seq_024_cam7 | 28.6 | 0.03 dB | 0.005 | 0.97 | already flat by the gate |

  On the winner the frames after a base frame keep almost all of its quality although they
  are coded 18 qindex coarser; on the loser the quality falls back by 1.7 dB within the
  mini-GOP (noise is not inherited), so every bit a base frame spends above the level is
  wasted, in a chain and more so in layers.
- **Today's inputs point the wrong way on both clips.** The cadence strength follows the
  static share: 0.06 on the winner (so its flat cadence is shallow, −2.2 QP, although it
  inherits) and 0.60 on the loser (so its cadence is deep, −3.4 QP, although it does not).
- **A flat mini-GOP of an adaptive stream is not coded like a flat stream.** On the chirla
  clip the gate keeps every mini-GOP flat (the ladder has no effect), yet the mean quantizer
  is 79.4 against 76.5 and PSNR-Y −0.09 dB. That difference is a defect of today's adaptive
  path, to be found before any layered Default.

### Proposed stage 3 design (not built)

1. **Measure inheritance in the engine**: per mini-GOP, the reconstruction error of the frames
   after the HQ frame against the HQ frame's, per QP unit of their offset (frame SSE against
   the source, which the reuse term already measures per block). A running average with the
   structure's time constant.
2. **Depth follows inheritance** in both shapes, replacing `rate.cadence_static_scaling` and
   the motion gate as the strength: full depth where the loss per QP unit is near 0, none
   where it approaches the un-inherited slope.
3. **Shape follows depth and motion**: layered (deep ladder, disposable LQ) only where
   inheritance is high and the motion gates allow; chain otherwise. A layered mini-GOP keeps
   measuring inheritance (LQ against HQ), so a wrong choice corrects itself within a few
   mini-GOPs.
4. First experiment: the inheritance statistic offline over the tuner's 31 long-window clips
   against their layered J (does 0.1 to 0.3 dB per QP unit separate winners from losers?),
   before any engine code.

## 13. Stage 3: Gate A and the build (2026-11-15)

### 13.1 Gate A (offline)

`work/unified-structure/gate_a3.py`, `gate_a3_analyse.py`: the tuner's 31 long-window clips
(draw 2026-11-14, 600 f from frame 0, keys every 10 s, each at the tuner's single-point rung),
AV1 Default of build 5dd01a46, seven arms. The encoder's SSE log gives per-frame PSNR; nothing
is decoded. **Quality here is a PSNR-YUV rate proxy, not J** (an arm's dB gain over flat turned
into rate with the flat arm's own slope between two rungs). On the gate arm it tracks the
tuner's per-clip J (r 0.96; J = 0.99 × proxy − 1.18): J is about 1.2 points kinder to layers.
One draw, one rung per clip: this ranks the idea, it is not adoption evidence.

The statistic: luma PSNR the leaf frames lose against the base frames, per QP unit of offset,
in the steady cadence of the full-strength arm (`rate.cadence_static_scaling 0`).

| Question | Result |
|---|---|
| Does it predict layered-vs-flat? | Rank correlation with forced L1T3 against flat **+0.60**; the static share −0.26 (the wrong way). Below 0.16 dB/QP layering wins on 13 of 18 clips (mean −3.2%); at or above on 3 of 13 (mean +6.8%; the six lowlight clips +5.6 to +14.3%) |
| Is it the same in both shapes? | Yes: measured in the forced-layered stream it is 0.96 of the chain's value (rank correlation 0.96), so a shape switch does not move it |
| Does it predict the best depth? | Weakly. The Default's depth (boost 3, leaf 1) is near the best almost everywhere: no cadence +3.8%, boost 6 +3.8%, boost 9 / leaf 2 +16.3%. Full strength everywhere (no static scaling) −0.67% [−1.12, −0.25] |
| Estimated choice "layered below 0.16, else flat" | **−1.19% [−2.30, −0.05]** against flat Default (leave-one-out with depth cuts −1.11%); the re-fitted gate +2.92% in the same proxy (tuner J +1.24%); the flat/layered oracle −2.26% |

Not explained by inheritance: three still clips with a low loss where forced layering loses
(`chad_4_109` +21.5%, `otw_homes_00004` +8.8%, `uvg_volleyball` +2.9%). Decision: build
(estimate at least 0.5% better than flat Default).

### 13.2 The "flat-adaptive is not flat" defect: closed, not a structure defect

- At fixed QP an adaptive stream whose gate never layers is the flat stream byte for byte
  apart from the AV1 OBU extension that carries `temporal_id`: every inter frame +1 byte,
  each key +5 (uvg_volleyball, 240 f, QP 120, head e17fce9d: 238 of 238 inter frames). Cadence
  position and roles, reference refresh, the reference plan and block decisions are identical.
- In CBR the quantizers are identical until the accumulated bytes move a budget by a couple
  of bits and a level rounds the other way (frame 13 in that run); the two runs are then
  different trajectories of one controller.
- A plain flat stream with `av1.frame_ids 1` (+3 bytes per frame, no layers) moves the same
  clips as much (build 5dd01a46, six still clips: −0.39 to +0.03 dB against −0.71 to −0.01).
  So the earlier −0.09 dB on chirla was rate control's sensitivity to a fixed per-frame
  byte on near-empty frames (26 to 42 bytes), reported to the rate-control agent
  (`rate.fixed_overhead`). At the current head the rate-control agent measures a mean of
  +0.01 dB over 12 still clips (range −0.18 to +0.41): spread, not bias.
- Consequence for reading tables: single-clip CBR deltas under about 0.2 to 0.4 dB on still,
  starved clips are inside that spread.

### 13.3 The build (`inheritance.rs`; off by default)

- **Measure** (`Inheritance`): after each coded frame, its luma squared error (the pass the
  refinement-gain cap already has, `refinement_gain::luma_mse`) and its quantizer. Per
  mini-GOP: the mean, over the frames at least 1 QP unit coarser than the mini-GOP's
  high-quality frame, of the PSNR they lose per QP unit; a running average over about ten
  mini-GOPs. A key ends the open mini-GOP and is not compared. Flat and layered mini-GOPs
  are measured alike.
- **Shape** (`layers.adaptive_max_inheritance_loss`, 4 = off): one more gate of the adaptive
  rule, with the rule's entry margin. An unmeasured scene stays flat (a flat mini-GOP with a
  cadence measures it). It is meant to replace `layers.adaptive_max_static` and
  `layers.adaptive_max_noise_residual`, which are proxies for it.
- **Depth** (`structure.inherited_depth`, with `structure.depth_full_loss` 0.25 and
  `structure.depth_zero_loss` 0.75): under rate control the cadence is at least as strong as
  the loss allows: 1 up to the first loss, falling linearly to a floor of a quarter at the
  second (the floor keeps the tiers apart so the loss stays measurable). The strength is the
  larger of that and the cadence's own (the static share): the loss is a whole-frame figure,
  the static share says how much of the picture is copied. Unmeasured content starts at the
  floor, as a probe (13.4). It supersedes the motion gate, and the reference plan's depth
  (`TierPlan`) reads the same value. **At a fixed quantizer the depth never follows
  content**: only the shape may.
- Off, streams are unchanged (no measure is built, no extra pass).

First probes of the build (same 31 clips and proxy, AV1 Default at head e17fce9d, which has
the reference plan and the key still boost; `work/unified-structure/gateA2`):

| Arm against flat Default | Class-balanced | Classes | Worst clip |
|---|---|---|---|
| depth from inheritance (`structure.inherited_depth 1`) | **−0.79% [−1.20, −0.41]** | pan −2.3, crowd −0.5, static −0.4, lowlight +0.1 | +5.3 |
| full strength everywhere (`rate.cadence_static_scaling 0`) | −0.47% [−0.93, −0.03] | pan −2.2, static −0.4, crowd +0.1, lowlight +0.6 | +5.3 |
| shape from inheritance (limit 0.16, motion limits of the re-fitted gate) | −0.20% [−1.16, +0.77] | static −0.9, crowd −0.4, pan +0.2, lowlight +0.3 | +17.1 (`chad_4_109`) |
| shape and depth | −0.89% [−1.91, +0.14] | pan −2.5, static −0.8, crowd −0.5, lowlight +0.2 | +17.1 |
| the re-fitted gate | +2.89% [+1.41, +4.31] | lowlight +9.1, crowd +2.4, pan +1.9, static −1.9 | +13.5 |
| forced L1T3 | +3.45% [+1.61, +5.40] | lowlight +11.4, pan +2.7, crowd +1.5, static −1.9 | +20.0 |

- The inheritance gate removes the layer gate's losers: lowlight +9.1% becomes +0.3%, and the
  worst crowd clips (+7 to +11%) become 0.
- On this proxy the shape adds little beyond the depth (−0.89 against −0.79). Its gains on
  still clips (−6 to −19% on five) are offset by three still clips that lose with a low loss
  (`chad_4_109` +17.1, `otw_natural_noise` +6.8, `otw_homes_00004` +6.8); neither the engine's
  motion limits (camera motion 2, compensable 0.68) nor a loss limit of 0.10 keeps them flat.
  `chad_4_109` is coded at the top of the quantizer range (qindex 232 to 248 of 255, 24.8 dB).
  J is kinder to layers than this proxy, so the shape is to be judged on the pool levels.

### 13.4 Risk checks of the depth, and what they changed

- **Jetson cycles** (150 f, min of 3, lowlight / crowd / bodycam; first version of the lever):
  AV1 −0.3%, HEVC −1.5%, VP9 −0.7% (instructions +0.1 / −1.0 / −0.6%). The luma error pass
  costs nothing measurable.
- **Long single key** (900 f, first version): no drift, equal bytes; PSNR-Y per third AV1
  chirla 0.00 / +0.04 / +0.01, crowd_mot20_02 +0.04 / +0.08 / +0.04, pan_bdd +0.10 / +0.12 /
  +0.14 dB; HEVC 0.00 / 0.00 / 0.00, +0.05 / +0.05 / +0.04, +0.09 / +0.19 / +0.18 dB.
- **`static_recovery` found two things.**
  1. A stronger cadence makes the frame after a key, a cadence leaf, coarser, and that is
     the frame on which the reuse term refines a starved key's still half, once. Fix:
     `persist.reuse_level_price` (`reuse.rs`): a refinement is priced against the inter
     level, so on a leaf it takes back the leaf's offset. Without it VP9 fails with the
     depth on (recovered 38.6 against 39.4 dB).
  2. With unmeasured content at the full depth the undisturbed AV1 stream ran its still half
     2.4 dB higher (49.0 dB) than one refinement frame can buy back (48.3). That start was
     wrong anyway (next point).
- **The first HEVC screen's guards pointed at the pan class** (L3 single-point worst-1%
  term: pan +16.8%, `pool_jaad_0110` +60%; L2 worst-1% VMAF: pan +6.7%). On `pool_jaad_0110`
  (150 kbps) the first start-up base frame was coded −7.2 QP units finer where nothing
  inherits it, and frames 16 to 27 ran 1.5 to 1.7 dB below the Default (worst 4-frame window
  22.06 against 22.92 dB). Fix: unmeasured content starts at the floor depth and rises once
  the loss is measured low. With it `static_recovery` passes on AV1, HEVC and VP9 with the
  test unchanged (AV1 still half: undisturbed 46.6 dB, recovered 49.2; 48.4 as shipped).
- Superseded screens (full-depth start; **not adoption evidence**): HEVC L1 −1.20%, L2
  −1.57% [−3.75, +0.14], L3 (single point, n=126) −1.17% [−2.97, +0.27], 600 f −0.59%
  [−0.97, −0.20]; AV1 L1 +0.15% (texture guard), L2 −1.41% [−2.65, −0.43].

The bundle to screen and adopt is therefore `structure.inherited_depth 1` with
`persist.reuse_level_price 1`.

### 13.5 The reference plan on VVC

`structure.unified 1` against VVC Default (flat, CBR, draw 2026-11-15, build ea7d2a93): L1
−0.73% [−1.46, +0.08]; L2 −0.73% [−1.17, −0.28]; **L3 (ladder, n=126) J −0.76% [−1.17,
−0.33] BETTER**, no guard (lowlight −2.0, crowd −1.6, static −1.0, pan −0.4, bodycam −0.3).
Landing conformance with the plan on at depth 0: 13/13 VVC streams bit-exact in every
decoder. Jetson cycles with the depth on in both arms: **+0.6%** (lowlight +0.7, crowd +1.5,
bodycam −0.3; instructions +0.5%). Long single key (900 f, PSNR-Y per third): chirla +0.04 /
−0.03 / −0.03 dB, crowd_mot20_02 +0.05 / +0.05 / +0.04, pan_bdd +0.02 / +0.01 / +0.02; sizes
equal. **Adopted into VVC Default (9521a088)**; VVC Fast pins it off. Beside explicit
temporal layers VVC lists no second reference (the plan steps aside, as in HEVC and VP9). Its
600-frame final-check (27 clips, keys every 10 s): **J −1.13% [−1.73, −0.56] BETTER**, no guard
(`work/unified-structure/fc-vvc-plan.log`). AV2: section 13.10.

### 13.6 Adoption of the depth (CBR, draw 2026-11-15, build 51b0ec30)

`structure.inherited_depth 1` against each Default. L1 and L3 single point, L2 full ladder;
L3 pools L2 and L3 (n=126); 600-frame final on 27 clips with keys every 10 s. No guard on
any row. Jetson: cycles per frame, 150 f, min of 3, mean of lowlight / crowd / bodycam.

| Codec | L1 | L2 | L3 | 600 f | Jetson cycles | Landed |
|---|---|---|---|---|---|---|
| HEVC | −1.19% [−2.86, −0.02] | −1.86% [−3.54, −0.48] | −1.33% [−2.74, −0.18] | −0.49% [−0.74, −0.23] | −0.7% | 4f3dd13c |
| AV1 | −1.93% [−3.32, −0.84] | −1.57% [−2.65, −0.66] | −1.17% [−2.01, −0.48] | −0.95% [−1.53, −0.46] | +0.1% | 3dfedfff |
| VP9 (with `persist.reuse_level_price 1`) | −1.62% [−2.78, −0.68] | −1.57% [−2.61, −0.71] | −1.21% [−2.03, −0.53] | −0.56% [−0.95, −0.16] | +0.5% | b762bf2e |
| VVC | −1.19% [−2.47, −0.37] | −1.64% [−2.81, −0.66] | −1.24% [−2.19, −0.40] | −0.62% [−0.95, −0.30] | 0.0% | with this note |
| AV2 | −0.98% [−1.25, −0.53] | −1.38% [−2.46, −0.54] | −0.91% [−1.76, −0.21] | −0.51% [−0.76, −0.27] | −0.8% | with this note |

- **Where it gains and loses** (L3 class means, HEVC / AV1 / VP9 / VVC / AV2): pan −3.4 / −3.0 /
  −3.5 / −3.4 / −2.2; crowd −0.9 / −0.6 / −0.9 / −0.4 / −0.4; lowlight −0.3 / −0.3 / −0.6 /
  −0.4 / −0.4; static +0.1 / −0.4 / −0.4 / −0.2 / +0.1; **bodycam +0.3 / +0.4 / +0.9 / +0.8 /
  +0.7**. A shaking camera gets the probe and floor cadence where it had none. The floor
  (a quarter) and the two loss limits are untuned first values: the bodycam cost is the
  place to look.
- **`persist.reuse_level_price` is only in VP9**, whose starved-key recovery needs it under
  the stronger cadence. HEVC and AV1 recover without it, and on HEVC it cost the long
  window (with it 600 f −0.24% [−0.72, +0.28]; `meva_hospital` +10%).
- **H.264**: its Default is layered; the depth applies to its flat mini-GOPs. Not adopted
  yet: its Jetson cost is +2.3% cycles (+3.3% instructions), the luma error pass being a
  larger share of the fastest encoder. Screens: `work/unified-structure/depth-h264*.log`.
- The long window of these draws holds crowd, lowlight and static clips only (the pool's
  600-frame clips), so the 600-frame numbers do not include the pan gain.
- Fixed QP is untouched by the depth.

### 13.7 Final-check of the depth adoptions (8dc3c5ed to 7839381e)

`python3 -m nceval.levels final-check`, 600 frames, keys every 10 s, ladder, 27 clips, no guard
on any codec: AV1 **−0.83% [−1.23, −0.49]**, HEVC **−0.39% [−0.64, −0.13]**, VP9 **−0.77%
[−1.18, −0.38]**, VVC **−0.67% [−1.03, −0.35]**, AV2 **−0.34% [−0.52, −0.16]**: all BETTER
(`work/unified-structure/fc-depth.log`).

### 13.8 The bodycam cost of the depth: diagnosed, no fix adopted

A trace build (`work/unified-structure/trace.patch`, `bodytrace.py`; AV1, 150 f, one rung per
clip, draw 2026-11-15) printed the measured loss, the depth and the motion trend per frame.

- **It is not the floor.** Shaking clips measure a loss of 0.33 to 0.42 dB per QP unit
  (`bodycam_bc1` 0.37, `antare_pub_garden` 0.40, `bwc_video118` 0.39, `foodvan` 0.33), which
  the limits 0.25 / 0.75 turn into a depth of 0.7 to 0.85; the mean cadence offset rises from
  0.1-1.0 to 1.0-1.2 QP units. Only one clip sat at the floor (`knife_drawn_05`, loss 0.91).
- **The loss does not separate them from clips that gain.** Pans that gain measure 0.14 to
  0.26, but `fit_pan_bdd_ce82` (0.32, −1.0%), `jaad_0340` (0.37) and `antare_test` (0.31) are
  in the bodycam range and want the depth.
- **Tighter limits lose** (AV1 Default, pool levels): full 0.2 / zero 0.4: L1 **+0.34% [+0.15,
  +0.60]**, L2 +0.55% [−0.07, +1.51] with the texture guard (bodycam −0.42, pan +0.56,
  `texture_stockholm` +14.7%, `pool_fit_pan_jaad_0202` +2.1%); full 0.15 / zero 0.35: L1
  **+0.84% [+0.35, +1.54]**. The limits stay.
- **Camera jitter does not separate them either**: `bodycam_bc1` (jitter 6.3) gains 1.1% from
  the depth and loses it again under the tight limits (+1.0%), `bwc_video118` (2.0) is the
  other way round, `handheld_mot17_10` (2.3) gains 2.4%.
- Per clip the bodycam class is ±1 to 3% both ways around a mean of +0.1% (L2) to +0.4% (L3);
  no input the engine has predicts the sign. Not pursued further.

### 13.9 The shape lever and H.264, on the pool levels (draw 2026-11-15)

- **The shape lever is rejected: flat with the depth beats adaptive layers with the
  inheritance gate.** Arm: `layers.count 3`, `layers.adaptive 1`,
  `layers.adaptive_max_inheritance_loss 0.16`, camera motion 16, compensable 1, repeat share
  0.25, camera jitter 2, against each Default (flat, depth and plan on).
  - AV1: L1 **+2.18% [+0.44, +2.64]** (drone +10.8%, static +4.5%, the ceiling guard), L2
    +0.49% [−0.56, +1.66] with the drone guard (+6.2%; static −1.3, crowd −1.1).
  - HEVC: L1 **+2.19% [+1.09, +2.66] WORSE** (drone +6.6, texture +2.8, static +2.2, pan +1.6).
  - `layers.adaptive_max_inheritance_loss` stays for H.264's adaptive Default to try; nothing
    else uses it.
- **H.264, the plan beside its adaptive layers: not adopted.** L1 +0.25% [+0.03, +0.56], L2
  −0.73% [−1.19, −0.24], **L3 (n=78) −0.04% [−0.34, +0.32] AMBIGUOUS**, Jetson cycles +2.0%.
  With the depth as well: L2 −0.07% [−0.53, +0.35], a bodycam guard at L1, Jetson +4.5%. The
  capability (2c97f3be) stays, off.
- **The cadence motion gate cannot be deleted yet.** Fixed-QP streams read it (AV1 and H.264
  streams change with it off; the depth never applies at a fixed quantizer), and H.264 CBR has
  no depth. Under rate control with the depth on it changed one AV1 stream in five
  (`lowlight_city_night`). Its removal belongs with the fixed-QP profile.

### 13.10 The reference plan on AV2 (adopted, 4fe6db28), and a conformance gap closed

`structure.unified 1` against AV2 Default (flat, depth on, CBR, draw 2026-11-15, build
9521a088): L1 −1.46% [−1.78, −0.63]; L2 −1.51% [−2.37, −0.63]; **L3 (n=78) J −1.16% [−1.54,
−0.79] BETTER**, no guard (static −2.3, crowd −1.6, lowlight −1.0, pan −0.5, bodycam −0.4).
Jetson cycles +1.3% (lowlight +3.5, crowd +0.9, bodycam −0.1; instructions +1.1%). Long
single key (900 f, PSNR-Y per third): chirla +0.12 / +0.12 / +0.09 dB, crowd_mot20_02 +0.05 /
+0.04 / +0.05, pan_bdd 0.00 / 0.00 / +0.01; sizes equal. `static_recovery` passes. AV2 Fast
pins it off. Its 600-frame final-check on the fixed streams (27 clips, keys every 10 s):
**J −0.15% [−0.74, +0.56] AMBIGUOUS**, no guard (crowd −1.4, lowlight +0.1, static +0.4;
median −0.5%, 11 of 27 clips worse; `work/unified-structure/fc-av2-plan.log`). Kept: not
worse, no guard, the same shared mechanism as the other four codecs, at +1.3% Jetson cycles.
The long window does not confirm the 150-frame gain; if AV2 needs the cycles back this is the
first line to pin off.

- **The screened streams were not conformant on still scenes.** The AV2 backend kept its
  second-reference slot mapping (`physical_slots.rs`) for an explicit `refs.second` only, so
  under the plan the first high-quality frame after a key named a slot the key had not
  filled: avmdec "Inter frame requests nonexistent reference", ours "missing key" (dav2d
  decoded it), on `lowlight_city_night` in CBR and at a fixed quantizer. Fixed in the same
  commit (the mapping follows `nc_encoder::second_reference_enabled`, flat streams). The
  screens scored the encoder's reconstruction of the unfixed streams, so the final-check is
  the measurement of the fixed ones.
- **Why nothing caught it:** screens never decode, and no landing-conformance stream had a
  still scene whose first high-quality frame after a key carries the second reference (in CBR
  the depth probe usually keeps it off that frame). `tools/ci/landing_conformance.py` now has
  `still` and `stillqp` for every codec (lowlight 720p, keys every 12 frames,
  `structure.secondary_min_depth 0`). All six codecs pass them: no other codec had the bug.
- Found by that run and not part of this work: the HEVC `slow` preset (`presets/slow.toml`,
  explicit `refs.second 1`) is refused in the landing `layers` and `refresh` cases; reported
  to the coordinator.

### 13.11 Open after this


- The fixed-QP profile for the plan (`structure.unified 1`, `structure.secondary_min_depth 0`,
  `refs.second_full 1`): `nceval.fixedqp` on two draws and the AOM CTC lens.
- Removed (2026-11-15, streams byte-identical in every codec, with and without `refs.second`):
  `refs.second_gate_lambdas`, the second-reference screen (`second_screen.rs`), the frame
  switch, `refs.second_min_still`; `refs.second_max_distance` is the constant 64. No preset
  used them. The motion gate is still to go (13.9).
- The second reference for the high-quality frame of a layered mini-GOP: dropped (coordinator,
  2026-11-15). H.264 is the only layered Default, and its plan beside layers gained nothing at
  L3.

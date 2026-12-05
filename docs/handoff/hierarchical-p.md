# Hierarchical P and temporal layers — handoff

Last updated 2026-11-08 (hier-p agent). Worktree
`~/nanocodec-data/worktrees/hier-p`, build dir `~/nanocodec-data/targets/hier-p`,
work dir `~/nanocodec-data/work/hier-p`.

## Why

Real deployments want hierarchical-P structures for seeking and trick play:
a decoder (or a relay) plays only T0, or T0+T1, without re-encoding.
Rate control must handle these structures as part of its normal test matrix.

## What exists

`EncoderConfig::temporal_layers` (CLI `--temporal-layers 1|2|3`) selects the
structure; 1 is the flat IPP chain, byte-identical to before.

**Explicit counts are exact (owner, 2026-12-05).** A caller's count (CLI
`--temporal-layers N` or `--scalability LxTN`, the C API's `temporal_layers`
1..3, the web module's `BrowserEncoder` `temporal_layers`) becomes `layers.count=N layers.adaptive=0`
(`nc_encoder::requested_temporal_layers`), laid over the preset and under the
caller's own `--param`/`--params`: exactly N layers on every frame, 1 flat.
Without a count (CLI: no option; C API: 0, the default; web: "Preset's own")
the preset's own structure applies, e.g. H.264's gated L1T3. Before, 1 and
"not given" were the same and kept a layered preset's layers, 2 and 3 went
through the adaptive rule (often coding flat) and lost to a preset's
`layers.count` (veryfast asked for 2 coded 3).
Stored own-encoder commands from before the change carry `--temporal-layers 1`
meaning the preset's structure: the benchmark record and the chart timing plan were
migrated; history days re-run by curvecheck and fastfront are translated where they
are read (`nceval.legacy_layers`, decided by the day's encoder commit).

```text
flat  T0 <- T0 <- T0 ...                         slot 0
L1T2  pos0 T0 -> prev T0 (d=2), refresh slot 0   pos1 T1 -> pos0 (d=1), non-reference
L1T3  pos0 T0 -> prev T0 (d=4), refresh slot 0   pos1 T2 -> slot 0 (d=1), non-reference
      pos2 T1 -> slot 0 (d=2), refresh slot 1    pos3 T2 -> slot 1 (d=1), non-reference
```

One reference per frame, so coding order is display order. T0 references only
T0, and top-layer frames are droppable. Keys (periodic or requested) refresh
every slot and restart the pattern.

### Engine (`nc-encoder`, `nc-analysis`)

- `structure.rs`: the ref/GOP manager. `TemporalStructure::next` gives each
  frame `FrameReferences`: `LayerPosition`, reference slot and distance, and
  refresh mask. It travels in `FramePlan::references`;
  `FrameMetadata::temporal_layer` reports it.
- `references.rs`: recon pool with a slot → picture map (no copies; flat =
  the old current/previous swap).
- `nc-analysis/link.rs` + `Analyzer::with_reference_slots/analyze_linked`:
  - source and pyramid kept per slot;
  - motion and pre-analysis run against the reference's source;
  - temporal seeds (last HME, 32x32/16x16 fields, global motion) rescaled by
    the distance ratio;
  - the noise estimate is updated only on distance-1 frames.
- Per-layer QP ladder: `layers.base_step_ratio` 0.40 and
  `layers.middle_step_ratio` 0.70 (SVT layered CQP), as step ratios. They
  become QP-unit offsets (`qp_cadence.rs::LayerLadder`) applied through the
  backend's step table. Keys keep the configured QP; backends apply their key
  boost.
- Rate control (`rate_control.rs`) receives the real `LayerPosition`:
  - model slot per layer role: T0 = Base, T1 of three = Middle, top = Leaf;
  - the ladder offsets enter the per-cycle level solve and the final QP.
- `decision.base_lambda_scale` cadence: base = T0 when layered.

### Signalling (all strictly standard)

- **VVC**: SPS sublayers/DPB, NAL TemporalId, non-reference picture flags,
  local RPLs retaining the base picture, and per-slot distance-scaled TMVP.
  Uses the shared structure and supports CLI extraction; see
  [VVC temporal-layer handoff](vvc-temporal-layers.md).

- **H.264** (`nc-h264/references.rs`):
  - `nal_ref_idc`: T0 = 2 (as flat P), T1 = 1, top = 0 (no
    `dec_ref_pic_marking`). IDR and parameter sets use 3.
  - `frame_num` = PrevRefFrameNum + 1.
  - Sliding window with `max_num_ref_frames` = slots (L1T2 1, L1T3 2).
  - One `ref_pic_list_modification` (abs_diff_pic_num) on L1T3 T0 frames.
  - L1T3 sets `gaps_in_frame_num_value_allowed_flag`, so T0-only extraction is
    legal. Exactly one non-existing frame is inferred per mini-GOP, and it
    never evicts the referenced T0. JM and ffmpeg confirm this; no
    long-term/MMCO is needed.
- **HEVC** (`headers.rs`, `collocated.rs`):
  - TemporalId = layer, VPS/SPS sub-layers, temporal nesting.
  - One SPS st_ref_pic_set per position. L1T3 position 3 keeps its T0 at −3
    as not used by the current picture.
  - `short_term_ref_pic_set_idx` = position; TRAIL_N for the top layer.
  - TMVP stays on: collocated motion per slot, POC-distance scaling
    (§8.5.3.2.8) in encoder and decoder.
- **AV1** (`obu.rs`):
  - `ref_frame_idx[*]` = reference slot, with per-slot CDFs.
  - `refresh_frame_flags` = refresh mask (0 for the top layer).
  - Frame OBUs carry an `obu_extension_header` with `temporal_id`.
  - The sequence header lists one operating point per layer count kept
    (op 0 = all).

### Decoders (native and WASM share the crates)

- H.264: `decoder/dpb.rs` handles short-term DPB, gap filling, sliding window
  and list modification.
- HEVC: `decoder_dpb.rs` handles POC derivation, RPS application and the DPB
  with grid + motion distance.
- AV1: eight slots of `Rc<SavedFrame>` (picture + CDFs); parses extensions
  and operating points.

### Trick play / extraction

`nanocodec extract --codec C --temporal-layers N --max-layer M --input in --output out`
keeps layers ≤ M:

- H.264 by `nal_ref_idc`;
- HEVC by TemporalId (§10);
- AV1 by `temporal_id`; IVF timestamps are kept.

`tools/ci/temporal_layers_conformance.sh [codecs]` encodes a scrolling noisy
pattern and checks every operating point bit-exact against the encoder recon
of the kept frames. Shapes:

- ip 11 and 6 cut mini-GOPs;
- a cropped size;
- ip300 × 45 frames crosses H.264 `frame_num` wraps;
- 64x64 × 262 crosses the HEVC POC LSB wrap.

Decoders checked:

- own decoder;
- JM + ffmpeg;
- HM + ffmpeg, and HM `-t M` on the full stream;
- aomdec + dav1d + ffmpeg, and dav1d/aomdec `--oppoint` on the full stream.

All pass. ffmpeg needs `-fps_mode passthrough` on extracted IVF, otherwise it
duplicates frames into timestamp gaps. The unit tests
`layered_*_decode_exactly` in each codec also cover requested keys mid-GOP.

## Measurements

### Static clips: layered wins (2026-11-08, nceval.screen, native VMAF)

The run used `nceval.screen` and binary fbf5b4e (layered = wrapper adding
`--temporal-layers N`; flat = the same binary). Settings:

- 4 static TRAIN clips, 150 frames;
- the flat anchor's calibrated 4-QP grid;
- the screen gate: our decoder on every point, standard decoders on the
  first QP of each curve;
- default T0-anchored ladder.

Logs: `work/hier-p/screen/screen1.log`, `*.json`. BD-rate vs flat; negative
means layered saves bits:

| Codec | L1T2 PSNR-YUV | L1T2 VMAF v1 | L1T3 PSNR-YUV | L1T3 VMAF v1 |
|---|---:|---:|---:|---:|
| H.264 | −7.14% | −5.12% | −10.95% | −8.68% |
| HEVC | −8.10% | −6.40% | −11.02% | −7.19% |
| AV1 | −6.97% | −7.14% | −10.46% | −9.71% |

**Low-light and slow-pan clips** (same protocol; lowlight_pp22_004,
lowlight_city_night, pan_jaad_0117, pan_jaad_0223; `screen2.log`):

| Codec | L1T2 PSNR-YUV | L1T2 VMAF v1 | L1T3 PSNR-YUV | L1T3 VMAF v1 |
|---|---:|---:|---:|---:|
| H.264 | −9.02% | −7.46% | −13.73% | −10.53% |
| HEVC | −12.00% | −8.51% | −13.87% | −7.68% |
| AV1 | −10.15% | −8.78% | −13.17% | −10.53% |

The fast pan pan_jaad_0117 (camera motion about 6.5 px/frame) loses in every
codec and structure (+2.4 to +11.5% PSNR). The two low-light clips and the
slow pan pan_jaad_0223 win, lowlight_pp22_004 by 22–35%.

Per clip (static set):

- **static_meva_hospital:** the largest gain, −18 to −37%.
- **cam22, chirla_s024c2, otw_homes432:** −2 to −8% PSNR. VMAF is mixed
  on cam22: H.264 L1T2 +1.2%, L1T3 +2.0%; HEVC L1T3 +1.8%.

Combined with the moving-content H.264 losses below (handheld, crowd), the
structure choice is content-dependent:

- static or surveillance cameras: L1T3;
- moving cameras: flat.

Next:

- the low-motion classes (low-light, slow pan) through the same screen;
- then VAL-150 with the full gate before recommending a per-content default
  or an automatic choice.

Moving content (earlier, harness `measure_curve`). Status: **partial**. The screen was stopped at the coordinator's request
(no new measurement runs until the streaming point engine lands), so only
these numbers exist. On these moving clips, no layered structure has won.

**Gated BD-rate vs flat** (H.264):

- 150 frames, ip300, harness `measure_curve` with per-structure calibration
  under the 50%-of-source cap;
- every point passed two standard decoders and our decoder, bit-exact with
  the encoder reconstruction;
- default ladder, T0-anchored;
- curves in `work/hier-p/bd/r3/` (r2 for the first run; identical
  numbers), script `work/hier-p/bd/run.py` (variants L2/L3/L2-l06/L3-l06);
  `partial.py` prints the table.

| Clip | L1T2 PSNR-YUV | L1T2 VMAF v1 | L1T3 PSNR-YUV | L1T3 VMAF v1 |
|---|---:|---:|---:|---:|
| handheld_mot17_11 | +3.68% | +5.54% | +9.68% | +11.99% |
| crowd_mot17_09 | +1.75% | +6.33% | +4.72% | +11.17% |
| handheld, ladder 0.6 (/0.8) | +2.99% | +3.61% | +10.15% | +11.86% |
| crowd, ladder 0.6/0.8 | — | — | +7.82% | +13.45% |

Positive means layered needs more bits. HEVC, AV1 and the static, low-light
and pan clips are unmeasured. bodycam_bc1 has no 2x legal rate span under its
710 kbps cap at 150 frames even flat, so the clip set uses handheld_mot17_11.

**Ungated ladder screen** (PSNR-Y only, single encodes, H.264 crowd, 60
frames, QP 32–44; a direction check, not a result):

| Structure | Ladder | BD-rate vs flat |
|---|---|---:|
| L1T2 | 0.40 | +9.7% |
| L1T2 | 0.60 | +7.4% |
| L1T2 | 0.80 | +9.2% |
| L1T2 | 1.0 (none) | +14.7% |
| L1T3 | 0.40 / 0.70 | +16.2% |
| L1T3 | 0.60 / 0.80 | +14.4% |
| L1T3 | 0.80 / 0.90 | +16.8% |

The cascade recovers part of the structural loss, but not all of it. The
longer reference distance itself is expensive on moving content: on crowd at
QP 36 without a ladder, L1T2 T0 frames (d=2) cost 1.3–1.5x a flat P frame and
T1 frames about the same. Static content (chirla) is neutral. The cost is intrinsic to the content, not
an encoder defect. T0 frames of L1T2 (ladder off, QP 36, 48 crowd frames)
cost the same as a flat encode of every second source frame (83/88/80/91/101
vs 84/89/80/91/103 hundred-byte units), and L1T3 T0 frames match a flat
encode of every fourth frame (114/117/142/138 vs 115/120/143/142).

**CPU** (callgrind instructions per frame):

- setup: 32 frames, ip300, same QP (H.264/HEVC 32, AV1 160);
- `work/hier-p/cg/cg1.txt` with the ladder, `cg2.txt` without.

| Clip / codec | Flat | L1T2 | L1T3 |
|---|---:|---:|---:|
| crowd H.264 | 65.2M | 76.2M | 74.2M |
| crowd HEVC | 127.7M | 148.4M | 143.5M |
| crowd AV1 | 112.4M | 133.4M | 123.9M |
| bodycam_airport H.264 | 27.0M | 30.3M | 28.3M |
| bodycam_airport HEVC | 60.6M | 72.1M | 69.3M |
| bodycam_airport AV1 | 46.5M | 49.5M | 48.3M |

At the same QP the T0-anchored ladder was not yet applied in this run (the
top was anchored), so layered streams were finer and larger. Without a ladder
(structure cost only) the overhead is +3.7..9% instructions with +12..20%
bytes, mostly from coding more residual. Compare at matched rate before
drawing CPU conclusions.

**To finish:** the 5-clip x 3-codec screen was paused again at the
coordinator's request (finished curves stay cached in `r3/`; `run.py`
resumes). Restart it on native VMAF when allowed. Clips: handheld_mot17_11, crowd_mot17_09, lowlight_pp22_004,
pan_jaad_0117, static_meva_hospital. Include ladder 0.6 as a variant. A win
is most plausible on static/low-motion content, where the T0 cost is small.

## Adaptive structure (`layers.adaptive`: a layered preset's, or with `--param layers.adaptive=1`)

**VAL-150 confirmation** (nceval.screen `--clips val`, staged, full gate,
binary 54cbb3c with hysteresis; adaptive 3-layer vs flat; `val2.log`):

| Codec | Stage | PSNR-YUV | VMAF v1 | Decision |
|---|---|---:|---:|---|
| H.264 | val-proxy-5 | −11.46% | −8.97% | better |
| HEVC | val-proxy-5 | −6.88% | −10.86% | better |
| AV1 | val (11 clips) | −5.30% | −2.15% | better |

- **Moving clips** stay flat: ±0.1%.
- **Losses:**
  - bodycam_airport: HEVC PSNR +12.7% (VMAF −12.5%); AV1 +8.7% / +5.7%.
  - static_cam29: AV1 +3.1% / +2.7%.
- **Why airport loses:** the scene changes in ways motion cannot compensate,
  such as people appearing or new content. Its compensable share (0.19) and
  camera motion (0.05) therefore look still, but the change still grows with
  distance: L1T3 T0 frames cost about 1.7x a flat P frame at QP 34 with the
  ladder off. The current signals cannot see this.
- **Tested and rejected: a cost-growth fallback.** The idea was to fall back
  to flat when the best-match cost at the T0 distance grows against distance
  1. Measured: mean analysis SAD/px at distance 4 ÷ distance 1, over 150
  frames:

  | Group | Clip | Ratio |
  |---|---|---:|
  | Loser | bodycam_airport | 2.00 |
  | Loser | static_cam29 | 2.38 |
  | Winner | static_cam22 | 2.42 |
  | Winner | lowlight_city_night | 2.52 |
  | Winner | static_london_bus (−20%) | 1.99 |
  | Winner | lowlight_pp22_049 | 1.94 |
  | Big winner | static_meva_hospital | 1.31 |
  | Big winner | static_otw_homes390 | 1.34 |
  | Big winner | lowlight_pp22_004 | 1.40 |
  | Loser (already flat) | crowd_mot17_09 | 2.41 |

  No threshold drops airport and cam29 without dropping clear winners, so the
  fallback was not built.
- **Written lead (not built): a bits-based rule.** Airport's P frames are
  tiny (about 100–800 bytes at the screen QPs), so the cascade saves little
  while T0 frames still grow about 1.7x. Inside a layered mini-GOP the rule
  would compare actual T0 packet bits with the leaves', after removing the
  ratio the QP ladder alone predicts, and fall back to flat when T0 is
  disproportionately expensive. Net VAL is clearly better without it, and
  airport's loss is mixed (HEVC VMAF −12.5%).

**Presets can set the layer count:** `layers.count` (1-3) takes precedence
over `EncoderConfig::temporal_layers` whenever a preset or `--param` sets it
(`encoder.rs::configured_temporal_layers`); an explicit `--temporal-layers N`
sets it too, over the preset (since 2026-12-05). Unset, streams are
byte-identical to before.

Since VAL confirmed, `layers.adaptive` defaults to 1. It acts on a layered
preset's structure; an explicit `--temporal-layers N` fixes the layers
(`layers.adaptive=0`) since 2026-12-05.
Whether layering becomes the overall default is Mark's call, after the
rate-control agent fixes layered CBR. `layers.adaptive=0` gives the fixed
patterns.

### Design

With adaptive layering (a preset's, or `--param layers.adaptive=1` beside
`--temporal-layers N`), each mini-GOP is flat or the full N-layer pattern (`structure.rs::TemporalStructure::adaptive`),
switching only at T0 frames.

- **Decision:** layered while the running averages (weight 0.1 per frame) of
  camera motion and compensable share stay at or under the thresholds.
  Entering layering from flat needs both under `layers.adaptive_enter_ratio`
  (0.9) of them (hysteresis). The thresholds:
  - `layers.adaptive_max_camera_motion` = 2.0 px/frame, measured as global
    translation plus zoom at the picture edge, per frame of distance;
  - `layers.adaptive_max_compensable` = 0.68, from
    `MotionAnalysis::compensable_share`: Σ(zz SAD − best 8x8 SAD) / Σ zz SAD,
    on distance-1 frames only. It is near 0 for still scenes, even noisy
    ones, and approaches 1 for motion.
- **Defaults:** chosen from 60-frame analysis stats of the TRAIN clips (the
  `analyze` example prints `compensable`). They put every measured win on the
  layered side and every loss on the flat side:

  | Clip | Camera motion (px/frame) | Compensable share | Measured result |
  |---|---:|---:|---|
  | meva | 0.6 | 0.57 | win |
  | cam22 | 0.0 | 0.49 | win |
  | otw | 0.0 | 0.12 | win |
  | chirla | 0.0 | 0.2 | win |
  | lowlight_pp22_004 | 0.06 | 0.22 | win |
  | city_night | 0.0 | 0.48 | win |
  | pan_jaad_0223 | 0.39 | 0.32 | win |
  | handheld_mot17_11 | 3.0 | 0.81 | loss |
  | crowd_mot17_09 | 0.52 | 0.78 | loss |
  | pan_jaad_0117 | 6.5 | 0.74 | loss |

- **Signalling:**
  - The stream keeps its N-layer signalling.
  - A flat or L1T2 mini-GOP inside a 3-layer stream labels its leaf T2.
  - HEVC chooses each picture's reference set by content from the SPS list,
    which covers T0 distances 1, 2 and 4.
  - H.264 (sliding window, list modification) and AV1 (slots) are generic.
- **Mixed TRAIN screen** (adaptive vs flat, 3-layer capacity; meva, cam22,
  lowlight_pp22_004, crowd_mot17_09, handheld_mot17_11, pan_jaad_0117;
  `adaptive1.log`):
  - H.264 −10.99% PSNR / −9.58% VMAF.
  - HEVC −10.60% / −9.18%.
  - AV1 −9.90% / −8.89%.
  - Handheld and the fast pan stay flat: ±0.05%, the extra layer signalling.
  - crowd_mot17_09 is borderline. It is partly layered, at PSNR ±0.4% and
    VMAF +2.5–3.2%: its running compensable share hovers near 0.7. A lower
    threshold or hysteresis would fix it; meva (0.57) bounds it from below.
- **Tests:** `temporal_layers_conformance.sh` adds still-then-pan adaptive
  streams. `nanocodec extract --list` gives the per-AU layers. All operating
  points are bit-exact.

## Layer QP ladders (fixed QP vs rate control)

The ladder is now split:

- fixed QP: `layers.base_step_ratio` / `layers.middle_step_ratio`;
- rate control: `layers.cbr_base_step_ratio` / `layers.cbr_middle_step_ratio`.

The rate-control agent sets the CBR ratio (its CBR data favours 0.35).

Fixed-QP screens vs 0.40 (adaptive 3 layers, 4 TRAIN clips × 60 frames):

| Ratio | H.264 PSNR / VMAF | HEVC PSNR / VMAF | AV1 PSNR / VMAF |
|---|---:|---:|---:|
| 0.3 | +2.24% / +2.67% | +0.99% / +1.05% | +1.37% / +2.00% |
| 0.5 | −0.75% / −1.55% | −0.10% / −0.81% | +0.00% / −0.94% |

Further checks:

- **0.6 vs 0.5:** H.264 +1.30% / +0.41%.
- **0.5 vs 0.4, full-length single-key** (H.264, static_meva_hospital and
  crowd_pp22_027): +0.88% / +0.34%. crowd_pp22_027 loses 2.9%;
  static_meva_hospital wins 1.1%.

- **0.35 vs 0.4, full-length single-key** (same clips): +0.44% / +0.51%.
  crowd_pp22_027 −0.3%, static_meva_hospital +1.2%.

So 0.40 is bracketed at full length too. Over long GOPs a finer T0 pays
back up to a point, and the fixed-QP default stays 0.40.
The 0.5 default was landed briefly and then reverted. Short 60-frame
screens favour a milder ladder; trust full-length runs for ladder
decisions.

## Conference content (layers-conf probe, 2026-11-10)

Question: on pristine conference content, do adaptive layers beat flat CBR?
Real-use CBR (1 s buffer, LADDER_KBPS scaled, single key, 150 f; the adv12
clips have 130), Default, `--gate sample` (a probe: not reportable as an
adoption result). Clips: adv_johnny_720p, adv_fourpeople_270p,
adv_meridiantalk_1080p (held-out adv12; KristenAndSara is not on disk), plus
static_cam22 and static_meva_hospital. Arms: `L3` = `--temporal-layers 3`
(adaptive, `cbr_base_step_ratio` 0.35); `casc8s0` = flat with
`rate.cadence_period` 8, `cadence_base_boost` 6, `cadence_leaf_penalty` 1,
`cadence_static_scaling` 0. Runner and curves:
`work/realuse` cache; script and JSON in the agent's scratchpad (not kept).

BD vs flat CBR (PSNR-YUV / VMAF NEG, %), worst-1% PSNR-Y BD, flicker delta:

| Codec | Arm | johnny | fourpeople | meridian | cam22 | meva | conf worst-1% Y | conf flicker |
|---|---|---|---|---|---|---|---:|---:|
| HEVC | L3 | -12.2 / -8.4 | -6.0 / -7.4 | -11.8 / -13.4 | +1.8 / +0.4 | -22.6 / -22.7 | +12.5 | +0.35 dB |
| HEVC | casc8s0 | -18.9 / -15.9 | -19.9 / -16.8 | -15.4 / -12.7 | -11.0 / -13.0 | -16.4 / -20.0 | -0.7 | +0.26 dB |
| H.264 | L3 | -18.3 / -12.6 | -8.3 / -8.1 | -12.7 / -11.3 | +4.6 / +5.2 | -23.0 / -25.3 | +16.1 | +0.46 dB |
| H.264 | casc8s0 | -10.4 / -8.5 | -16.1 / -15.4 | -12.1 / -9.4 | -6.9 / -8.1 | -3.7 / -5.4 | +1.6 | +0.30 dB |
| AV1 | L3 | -19.5 / -7.2 | -3.5 / +0.5 | -7.4 / -5.8 | +1.2 / +0.5 | -25.1 / -22.9 | +22.5 | +0.45 dB |
| AV1 | casc8s0 | -18.7 / -15.2 | -12.0 / -8.8 | -11.4 / -12.0 | -7.0 / -7.4 | -13.6 / -12.5 | +2.7 | +0.30 dB |

HEVC extras: L2 -11.8 / -3.9 / -7.0 (johnny / fourpeople / meridian PSNR),
cam22 +7.6; ladder 0.5/0.8 -7.3 / -1.5 / -7.5 (flicker +0.26 / +0.10 /
+0.24); ladder 0.7/0.85 +5.3 / +9.7 / +3.3: milder ladders lose the gain
faster than they remove flicker. `casc8` with the default static scaling:
fourpeople -18.2, johnny -0.9, meridian +0.8.

CPU (callgrind, johnny, 60 f, 600 kbps, instructions vs flat): L3 H.264
-14.1%, HEVC -18.8%, AV1 -29.1%; casc8s0 -14.6%, -25.1%, -33.4% (bytes
within ±5%). The saving is the coarse leaves, not the structure.

**Findings.**
- The gain on conference content is real (about -10..-19% PSNR-YUV), but it
  is the frame QP pattern, not the reference structure: a flat 8-period
  cascade with static scaling off matches or beats L3 on the conference
  clips in HEVC and AV1 (H.264 is mixed: L3 wins johnny by 8%, the cascade
  wins fourpeople by 9%), with far better worst-1% (about +1..+3% against
  +12..+22%) and less flicker. Real layers add clearly only on meva (L3 a
  further -8..-20% over casc8s0).
- **Why the earlier static screens missed it:** the adaptive gate is not the
  cause (it layered 31 of 32 mini-GOPs on all five clips; `extract --list`).
  The cause is `rate.cadence_static_scaling`. On these pristine talking-head
  clips the still-block share is low, so flat CBR codes them almost at flat
  QP (johnny HEVC planned QPs 32/33/33/33; fourpeople 38/41/40/41 gets the
  full cadence). Layers bypass that scaling with their own ladder, so they
  show a big gain over flat there. On the noisy TRAIN static clips the
  scaled cadence already runs, so layers had little to add (cam22 +1..+5%),
  while casc8s0 still gains 7-11% on cam22.
- Every winning arm raises PSNR-Y flicker by +0.25..+0.5 dB, far over the
  J_real guard (0.05 dB), while VMAF NEG improves. It is a 2-4 frame QP
  sawtooth at 60 fps. Whether the guard should apply at that period is open.

**Proposal (not landed):** do not switch layering on automatically for
compression; keep `--temporal-layers` for scalability and loss resilience,
with the current 0.35 ladder. The lever is the flat cascade's static
scaling: drive it from the layer gate's motion signals (camera motion and
compensable share), not only the still-block share, so that low-motion
pristine scenes get the deep cascade while camera motion keeps it off. This
is shared-engine rate-control code, so it belongs to the qp-cascade agent.
It must pass the flicker and worst-1% guards on TRAIN or VAL, with a
long-GOP check.

## Layer gate (layer-gate agent, 2026-11-11)

Question: when should a real-time stream layer, decided from past frames
only? Protocol (Mark): fit on fresh clips in neither TRAIN, VAL nor adv12,
then test the frozen gate on TRAIN and VAL.

**Fitting set.** 44 clips of 150 frames (`~/nanocodec-data/clips/layergate_fit.json`,
29 clips over all classes plus conference; `layergate_fit2.json`, 15
bodycam clips from `bwc-videotext`, added when TRAIN's
`bodycam_antare_0815` showed the first set had too little shaking
footage). Labels: J_real (k 0, CBR ladder, sample gate) of fixed L1T2 and
L1T3 (H.264 Faster plus the disposable-frame bundle, CBR ratios 0.6 and
0.5/0.75) and of flat `refs.second` 1, each against flat H.264 Faster,
per clip. Driver, features and fit scripts: `~/nanocodec-data/work/layer-gate/`
(`labels.py`, `fitfeat.py`, `rules.py`; probe `bin/gate-probe`).

**Labels (first set, class-balanced J vs flat; 0 = flat):**

| arm | bodycam | crowd | lowlight | pan | static | CB |
|---|---:|---:|---:|---:|---:|---:|
| fixed L1T2 | -7.5 | +3.3 | +13.0 | -6.5 | +3.7 | +1.2 |
| fixed L1T3 | -12.8 | -2.3 | +8.4 | -13.7 | +0.4 | -4.0 |
| oracle L1T3 or flat | -12.8 | -4.1 | -2.3 | -18.3 | -2.9 | -8.1 |
| `refs.second` 1 (flat) | -0.2 | -1.2 | -0.7 | -0.8 | -0.3 | -0.6 |

- **Depth:** L1T3 beat L1T2 on 27 of 29 clips (mean -4.9 points), so the
  gate chooses flat or the full pattern; no clip asked for L1T2.
- **`refs.second`:** -0.6% at +11-23% CPU, and it excludes temporal
  layers: not a gate option for a Fast preset.
- **Moving content gains:** handheld and pan gained most (bodycam -10%,
  pan -14..-35%), the opposite of the old motion limits (camera 2 px/frame,
  compensable 0.68), which keep exactly that content flat.

**Features** (Spearman rho with the L1T3 label, repeat clips excluded;
positive: higher value, worse layering): static fraction +0.72, still
fraction +0.63, distance-1 best SAD/px -0.75, zero-vector SAD/px -0.71,
distance-2/distance-1 cost ratio +0.37, distance-4/1 +0.31, half-sample
gain (share of the whole-sample SAD a half-sample offset removes) -0.58,
sub-sample vector share -0.65, MV magnitude -0.54, MV jerk -0.42, camera
motion -0.48, compensable share -0.39, noise -0.17. The interpolation
signals point the way the blur argument predicts (more sub-sample motion,
more gain from fewer re-filterings) but add nothing over the motion and
static signals once those are in. A linear regression of the gain on two
features explains at most LOO R² 0.46 (distance-1 SAD + half-sample gain);
thresholds realise more of the oracle gain than predicting the magnitude.

- **Repeated inputs** were the biggest losers (+46%, +18%): two dashcam
  sources repeat every other frame. A first half-sample-gain gate looked
  perfect on them, but only because a repeat has no difference to measure:
  the artifact, not the blur. The gate detects repeats directly
  (`preanalysis::repeats`: 98% of 8x8 blocks with unchanged sum and
  spread against the previous input).
- **Mostly static scenes** (static fraction > 0.68 on distance-1 frames)
  lose or gain little: flat H.264 Faster already codes them cheaply.
- **Shaking cameras:** on the 21 bodycam clips the mean gains but the worst
  1% of 4-frame windows lose 11%. Camera jitter (change of the camera motion
  between distance-1 frames two apart, so flat and layered streams measure
  it alike) separates them: up to 2 the bodycam gain stays (-6.8%) and the
  worst windows hold (+0.6%). LOO picks 2.0-3.0.

**Rule (frozen before TRAIN/VAL):** layer (L1T3) unless the running
averages show repeat share > 0.25, static fraction > 0.68 or camera jitter
> 2 (the last needs a measurement first); camera motion stays limited to 16
px/frame, the search reach of a distance-4 base frame with H.264 Faster's
narrow window. Fitting set, class-balanced: J -6.4% (L1T3 fixed -3.5%),
worst-1% PSNR-Y -1.7% (fixed +8.1%). Params `layers.adaptive_max_repeat_share`,
`layers.adaptive_max_static`, `layers.adaptive_max_camera_jitter` (all off
by default; off is byte-identical).

**Test (H.264 Faster + gated L1T3 + disposable bundle +
`rate.periodic_key_boost_scale` 0.75 vs H.264 Faster, k 0.6, quality only):**

- TRAIN (staged): proxy-6 BETTER, J_real -4.2% (crowd -5.5..-8%, pan
  -5.6/-12.5%; bodycam_antare_0815 and static_cam22 flat, 0), no guard; but
  the periodic-key pulse +0.26 dB against the +0.25 guard (crowd_mot20_02
  +1.48 dB, pan_jaad_0117 +0.92; the boost scale barely moves them). Without
  the jitter gate (`gate2`) bodycam_antare_0815 layered and lost 13%.
- VAL (staged, full gate): val-proxy-5 BETTER, J_real -3.6% (crowd_pp22_051
  -16%; bodycam_airport and lowlight_pp22_049, the old candidate's losers,
  stay flat), pulse +0.14 dB, no guard.
- CPU (x86 callgrind, 90 f CBR 600): crowd -2.2%, bodycam_bc1 +0.4%,
  static_cam22 +0.7% (both flat: the adaptive structure's own cost).

**Frozen candidate (2026-11-11, no boost scale; rebased onto 8c370f0a,
which already moved the periodic key; same binary both arms, full gate,
k 0.6, dCPU +0.04%):**

- TRAIN, all 18 clips: BETTER, J_real **-8.0%** (full -7.2%, low -8.8%),
  no guard, periodic-key pulse +0.13 dB. Per class J-full: bodycam -4.2,
  crowd -2.2, lowlight -2.7, pan -7.8, static -8.5, texture -18.1. Seven
  clips stay flat (both bodycam_antare_0815 and bodycam_bc1,
  lowlight_city_night, static_cam22, static_otw_homes432,
  texture_tunnelflag_720p); losers crowd_mot17_09 +4.4% and
  lowlight_bdd_00c497ae +10.1%, within their classes' guards.
- VAL, all 11 clips: BETTER, J_real **-7.0%** (full -6.5%, low -7.4%), no
  guard, no clip worse, pulse +0.13 dB. Per class J-full: bodycam -1.6,
  crowd -14.1, lowlight -4.4, pan -12.4, static -0.2; bodycam_airport,
  lowlight_pp22_049, pan_bdd_00cef86b, static_cam29 and static_london_bus
  flat.
- Long GOP (900 f, one key, PSNR-YUV per third): long_crowd_mot20_02
  (CBR 600) +0.22 / 0.00 / -0.08 dB, long_pan_bdd_00c12bd0 (600)
  +0.02 / +0.19 / 0.00, long_static_chirla_s024c2 (300) identical (flat).
- CPU (x86 callgrind, 90 f CBR 600): crowd_mot17_09 -1.0%, bodycam_bc1
  +0.4%, static_cam22 +0.7% (flat: the gate's own measurements); not
  measured on the Jetson.

**Status:** adopted into H.264 Faster (2026-11-11, 8390b8ae) and H.264 Fast
(below). Earlier lead on the key pulse (key floor from the layer ladder's
level quantizer, `RateControl::key_step_floor`) not needed at +0.13 dB.

**Other Fast presets** (same gate plus the engine disposable-frame levers,
`decision.nonbase_disposable_only`, `nonbase.decision.subpel_half_only`,
`nonbase.analysis.window_half_width` 1, `nonbase.decision.intra_gate_variance`
1024, `nonbase.analysis.hme_from_seed`; H.264 also `nonbase.h264.deblock_inter`
0 and `nonbase.h264.inter_zero_luma_scale` 3; J_real k 0.6 quality only, the
proxy-6 clips at 150 frames, `work/layer-gate/{av1fast,hevcfast,h264fast}-p6.log`):

| preset | J_real | crowd | pan | guards |
|---|---:|---:|---:|---|
| AV1 Fast | -0.4% | +3.4 | -3.5 | crowd quality, worst-1% (WORSE) |
| HEVC Fast | +2.3% | +8.2 | +3.2 | crowd, pan, worst-1% (WORSE) |
| H.264 Fast (ratios 0.5 / 0.75) | -3.5% | -5.4 | -6.2 | none (BETTER, pulse +0.11 dB) |
| VP9 Fast (ratios 0.35 / 0.7) | +3.3% | +10.5 | +3.1 | crowd, pan, worst-1% (WORSE) |
| AV2 Fast (ratios 0.35 / 0.7) | -0.6% | +5.1 | -5.3 | crowd, worst-1% (WORSE) |

The richer codecs lose where H.264 gains (crowd_mot20_02 +10.5% AV1,
+14.5% HEVC; pan_jaad_0117 +11% HEVC): their flat Fast streams already
code the base well, and the coarse disposable frames cost more than the
better-funded T0 returns (with ratios 0.5 / 0.75; the engine's 0.35 / 0.7
not tried there). VP9 Fast and AV2 Fast (engine ratios) fail the same way:
crowd_mot20_02 +19.7% / +11.4%, pan_jaad_0117 +14.0% / +1.3%, while
pan_jaad_0223 gains (-7.9% / -12.0%). Not tried: VVC Fast. For these
codecs the gate would need a per-codec fit, or the cheap-frame cuts off;
neither was tested.

**H.264 Fast: the long-run drift and the fix (adopted 2026-11-11).** With
H.264 Faster's CBR step ratios (T0 0.5, T1 0.75) H.264 Fast screened well
(TRAIN -7.0%, VAL -5.9%) but drifted down over 900-frame single-key runs
(CBR 600, PSNR-YUV per third vs flat): long_crowd_mot20_02 -0.05 / -0.21 /
-0.26 dB, long_pan_bdd_00c12bd0 -0.10 / -0.15 / -0.16. Long-run probes
(`work/layer-gate/longgop*.log`, a few minutes each) located it:

| variant (H.264 Fast +) | crowd thirds | pan thirds |
|---|---|---|
| layers only, ratios 0.5 / 0.75 | -0.10 / -0.29 / -0.36 | -0.16 / -0.15 / -0.06 |
| + `decision.nonbase_disposable_only` | identical | identical |
| full cheap-frame bundle, T2 deblocking kept | -0.03 / -0.19 / -0.23 | -0.09 / -0.13 / -0.14 |
| full bundle, ratios 0.85 / 0.93 | -0.75 / -1.25 / -1.44 | -0.71 / -0.54 / -0.84 |
| full bundle, ratios 0.7 / 0.85 | -0.39 / -0.73 / -0.86 | -0.39 / -0.31 / -0.50 |
| **full bundle, ratios 0.35 / 0.7 (engine default)** | **+0.07 / -0.03 / 0.00** | **-0.08 / -0.16 / -0.08** |
| full bundle, ratios 0.25 / 0.6 | +0.03 / +0.03 / +0.06 | -0.19 / -0.36 / -0.18 |
| full bundle, ratios 0.18 / 0.5 | -0.09 / -0.10 / -0.05 | -0.44 / -0.65 / -0.46 |

The drift is the layering's rate split, not the cheap frames (they cost
0.02-0.03 dB and nothing references them): with too little T0 boost the
base layer starves in steady state. At the engine's 0.35 / 0.7 the drift is
gone. H.264 Fast adopted with them: J_real vs flat H.264 Fast (k 0.6, x86
dCPU -0.4%: crowd_mot17_09 -2.1%, bodycam_bc1 +0.4%, static_cam22 +0.5%,
full gate): TRAIN 18 clips **-8.8%** (bodycam -4.8, crowd -4.6, lowlight
-5.5, pan -6.9, static -5.5, texture -18.5 J-full), pulse +0.03 dB; VAL 11
clips **-8.3%** (crowd -21.6, bodycam -7.7, pan -7.2, lowlight -2.3, static
+0.2), pulse 0.00 dB; no guard (`h264fastr-{train,val}.log`).

**H.264 Faster at full length** (1500 / 1200 frames, PSNR-YUV per sixth vs
flat): with 0.5 / 0.75 crowd +0.27 / +0.03 / -0.10 / -0.10 / -0.02 / -0.06,
pan -0.04 / +0.33 / +0.02 / -0.05 / -0.04 / -0.06: the same trend, smaller.
With 0.35 / 0.7: crowd +0.37 / +0.21 / +0.17 / +0.19 / +0.21 / +0.28, pan
+0.02 / +0.35 / -0.04 / -0.02 / 0.00 / -0.08.
H.264 Faster adopted the engine ratios too (2026-11-11): J_real vs 0.5 /
0.75 (k 0.6, full gate, `fasterr-{train,val}.log`): TRAIN 18 clips -2.1%
(every class but static +0.7 better), VAL 11 clips -2.1% (crowd -7.0),
no guard, pulse +0.01 dB TRAIN, -0.03 dB VAL.

**H.264 Default (adopted 2026-11-11).** The backend's `DEFAULT_PARAMS`
carry the gate (layers alone, engine step ratios, no disposable-frame
cuts). An explicit `EncoderConfig::temporal_layers` above 1
(`--temporal-layers`) drops the backend's `layers.*` defaults
(`backend_defaults` in `encoder.rs`), so explicit structures are unchanged;
`--param layers.count=1` keeps a stream flat. Intra refresh holds an adaptive
structure flat (`TemporalStructure::set_hold_flat`): the mini-GOP in
progress finishes and the sweep starts on the first flat frame; fixed
layered structures still refuse it. H.264 Fast, H.264 Faster and
`--temporal-layers 3` streams are byte-identical to before. Long runs
(900 f, CBR 600, PSNR-YUV per third vs flat): crowd +0.03 / -0.02 / -0.05
dB, pan -0.09 / -0.09 / +0.03; with H.264 Fast's cheap cuts pan -0.07 /
-0.32 / +0.04, so they stay out. J_real on the new score (PSNR-YUV, VMAF
v1, MS-SSIM thirds; k 0.1; full gate; `work/layer-gate/def-{train,val}.log`):

| set | J_real | PSNR-YUV | VMAF v1 | MS-SSIM | guards |
|---|---:|---:|---:|---:|---|
| TRAIN 18 clips | -8.6% | -6.7 | -6.7 | -10.9 | none (pulse -0.05 dB) |
| VAL 11 clips | -5.7% | -2.3 | -3.1 | -10.9 | none (pulse -0.06 dB) |

VAL per class: crowd -16.6, pan -5.4, bodycam -3.6, lowlight -2.3,
static +0.7 (static_otw_homes390 +2.0). x86 instructions (90 f, CBR 600):
crowd +0.9%, bodycam +0.2%, static +0.3%. Jetson fps not measured here.

**Reuse term on layered streams (fixed 2026-11-11).** The reuse term
(`reuse.rs`) assumed each frame copies the one before. Under L1T3 it refined
still cells on the disposable T2 after a starved key, then took them as done
when the T0 (predicting from the key) came: the static half stayed 7.5 dB
down, worse than with the term off. This hit H.264 Fast and H.264 Faster too
(landed with gated layers earlier the same night). Now the term sees only
keys and base-layer frames (`on_reuse_chain` in `encoder.rs`), and a T0
predicting from the previous T0 counts as a copy. Flat streams are
byte-identical. `crates/nc-cli/tests/static_recovery.rs` covers flat H.264,
the layered Default, H.264 Fast and H.264 Faster: a layered stream recovers
at the next base frame (46.5 dB from 19.9; 36.0 with the term off).
Re-screen with the fix (d316e2d6, new score, layered vs flat with
`layers.count` 1, full gate on VAL; `work/layer-gate/fix*-*.log`):

| arm | stage | J_real | PSNR-YUV | VMAF v1 | MS-SSIM | guards |
|---|---|---:|---:|---:|---:|---|
| Default (k 0.1) | proxy-6 | -3.4% | -2.9 | -2.7 | -3.2 | none |
| Default (k 0.1) | VAL, 11 clips | -4.9% | -1.9 | -1.8 | -9.6 | none (pulse -0.09 dB) |
| H.264 Fast (k 0.6) | proxy-6 | -4.7% | -3.6 | -3.3 | -4.9 | none |
| H.264 Fast (k 0.6) | VAL-proxy-5 | -3.9% | -2.4 | -1.9 | -6.2 | none |
| H.264 Faster (k 0.6) | proxy-6 | -5.2% | -4.4 | -4.2 | -5.3 | none |
| H.264 Faster (k 0.6) | VAL-proxy-5 | -3.5% | -2.2 | -2.0 | -5.7 | none |

The only VAL loser, static_otw_homes390 (+0.6% full, +4.9% low), is a
gate miss, not the reuse term: the gate layers all its mini-GOPs (static
fraction under 0.68) and at 300 kbps layered luma is 0.18 dB lower at every
layer position for +2% bits; the fix moves it by under 0.05 dB
(`work/layer-gate/pf/`). VAL-proxy-5 tripped the static quality_low guard
on that one clip (+4.87); the full VAL, with its two flat static siblings,
does not.

### Layer gate re-fit (layer-gate2 agent, 2026-11-11)

Fixed L1T3 vs flat, relabelled under the current score (PSNR-YUV, VMAF v1,
MS-SSIM thirds; VMAFx CUDA; J = mean of full and low BD), per gated preset;
H.264 Faster on all 44 fitting clips, the others on the 30 clips the
static and jitter thresholds can move (static > 0.6 or jitter 1-4) plus
homes390. Scripts and data: `~/nanocodec-data/work/layer-gate2/`
(`labels2.py`, `fit2.py`, `hold.py`; jitter = camera-motion change between
frames two apart).

| preset | always L1T3 | oracle | current rule | best re-fit (in-sample) | LOO |
|---|---:|---:|---:|---:|---:|
| H.264 Faster (44) | -5.4 | -8.0 | -6.3 | -7.4 (static off, jitter 2) | -7.4 |
| H.264 Default (31) | -0.1 | -2.1 | -0.3 | -1.2 (static off, jitter 2, compensable >= 0.2) | -0.4 |
| H.264 Fast (31) | +2.1 | -2.3 | -0.5 | -1.6 (static off, jitter 1.5) | -1.1 |
| AV1 Faster (31) | +3.9 | -1.4 | +0.2 | -1.2 (static off, jitter 1, compensable >= 0.2) | -0.4 |

- **Static gate off does not transfer.** On the fitting clips the static
  ones gain with layering under the new score (otw283 -8..-13%,
  meva_school330 -5..-12%), so every fit drops the static limit. On the
  adopt screen it loses: TRAIN static class +3.3..+3.5% (static_cam22 +3.3,
  static_meva_hospital +8.7 on H.264 Faster), lowlight_city_night +4.9,
  periodic-key pulse +0.66..+0.94 dB; AV1 Faster's bodycam_airport (static
  0.93) +45.6%. Not adopted: keep `adaptive_max_static` 0.68.
- **AV1 Faster jitter:** the fit wants jitter <= 1 (bodycam with jitter
  1.5-2 loses 5-15% under AV1); screened only together with the static
  change (above), so untested alone.
- **static_otw_homes390** loses with L1T3 in every preset (+1.2 faster,
  +2.5 fast, +3.3 Default, +10.0 AV1 Faster). Its features: static 0.34,
  camera still, compensable share 0.08, but the largest motion-compensated
  residual of all 81 probed clips (best-match SAD 2.3-2.5 per sample; next
  1.35, fit_static_otw399, which gains 5-15% with the same compensable
  share). The difference image is dense temporal noise over grass: no
  reference predicts it, so the boosted base passes nothing on and the
  coarse upper layers only lose. Fix: the noisy-still gate,
  `layers.adaptive_max_noise_residual` (residual limit, running average,
  distance-1 frames; 64 = off) applied while the compensable share is
  below `layers.adaptive_noise_compensable` (0.2); set at 1.8, midway
  between the two clips. Off is byte-identical (H.264, AV1).
- **H.264 Default with the noise gate** (adopted; k 0.1): adopt screen
  BETTER: TRAIN 18 clips 0.0% (identical streams), VAL 11 clips -0.3%
  (homes390 -5.6%: PSNR -8.4, VMAF -3.3, MS-SSIM -4.9), pulse 0.00 dB, no
  guard. Held-out (broad_independent_v1, 14 clips, every class; 12
  scored): +0.001%, every clip within 0.01% (none is a noisy still scene). H.264 Faster's val-proxy-5 gave -0.6% (homes390) before the run was
  stopped; H.264 Fast and AV1 Faster not screened with it yet.

### L1T2 inside adaptive three-layer streams (l1t2 agent, 2026-12-01)

The adaptive rule now chooses flat, L1T2 or L1T3 per mini-GOP: a layered
mini-GOP of a three-layer stream is L1T3 only while the camera-motion trend is
at or below `layers.adaptive_deep_max_camera_motion` (64 = off, the default:
streams unchanged), else L1T2 (leaf labelled T2; H.264, HEVC, AV1, VP9, AV2 and
VVC streams with L1T2 mini-GOPs decode bit-exactly in ours and the reference
decoders). Two-layer mini-GOPs have their own CBR T0 ratio,
`layers.cbr_base_step_ratio_two` 0.5.

- **Fast loop (H.264, CBR, 150 frames, 300/500 kbps rungs, PSNR-YUV and
  J):** opening the static gate for L1T2 lost on every clip but one talking
  head (+3 to +17 %; on static scenes L1T2 lost more than L1T3, +17 % against
  +8 %), so L1T2 keeps L1T3's gates. Where the gate layers, L1T2 beat L1T3 on
  moving cameras (bodycam, driving, pans with mean camera motion 1.1 to 3.0:
  -0.7 to -4.5 %, two pans +2 and +6 %) and lost on still ones (+0.7 to
  +12.6 %, two talking heads -0.2 and -0.5 %). Ratio 0.35 against 0.5 for
  L1T2: mixed.
- **Local screen, H.264 Veryfast, camera limit 1 (draw 2026-12-01, 60
  clips):** DOES NOT IMPROVE: dJ -0.74 %, dCPU +0.54 %, score -0.55
  [-1.27, +0.19]; LOOK pool_otw_homes_00015 (static, noisy) +10.0 %. Lead: a
  noisy still scene whose global-motion fit reads above the limit takes L1T2;
  pair the camera limit with a compensable-share floor, or use the
  inheritance loss, on the next draw.

### Layered rate control fixes (l1t2-defect agent, 2026-12-01)

Reference check first (H.264 CBR, 150 frames, 300/500 rungs scaled, PSNR-YUV
2-point BD, each encoder against its own flat; scripts and per-frame data in
`~/nanocodec-data/scratch/l1t2-defect/`): SVT-AV1 rtc M12 `--hierarchical-levels
1` vs 0 gains on every clip (vidyo4 -3.3, kristen_sara -5.9, static_cam29
-4.4, lowlight_pp22_093 -9.6, pan_jaad_0223 -11.2, pan_jaad_0202 -13.1;
mean -7.9 %); openh264 two layers lose +11.8 % (its rate control gives
the layers nearly equal bits). Ours at fixed QP: L1T2 vs flat without the
cadence -4 to -16 % (mean -9 %); under CBR the static clips kept only -0.6
to -4 %, and against our cadence flat L1T2 lost +0.6 to +7.7 % on them while
winning -6 to -12 % on slow pans. Two defects:

- **No cadence on the base layer.** Inside layered mini-GOPs the QP cadence
  was off, so every T0 sat at the level: a period-2 chain could never refine
  still content as finely as flat's rarer boosted frames. `layers.base_cadence`
  (1 = T0 frames take the flat cadence's offsets at their distance from the
  key, in the frame offset and the per-cycle level solve). Forced L1T2 vs our
  flat, 6 clips: medium -0.4 -> -3.7 %, veryfast -0.35 -> -3.5 %, every clip
  better. Not: the non-base cuts, the L1T2 step ratio (0.35-0.8), base-frame
  lambda, motion window, the static rate-control terms (each under a point).
- **First-key refinement on a frame the base chain does not use.**
  `rate.first_key_refine_frame` 2 is a T1 frame in L1T3 (T0 frame 4 predicts
  from the key): the 9-QP-finer refinement was spent on one frame and the base
  chain inherited the starved key (static_cam29, 97 kbit/s: frame 2 6216 B at
  QP 33, frame 4 598 B at QP 41, 28.5 dB). Moving it to the first base-layer
  frame (frame 4) fixed forced L1T3 on static clips (medium vs flat:
  static_cam29 +20.8 -> +0.4 %, kristen_sara +14.0 -> +1.3 %, vidyo4 +16.4 ->
  +5.5 %) but NOT ADOPTED: in the shipped adaptive presets static scenes are
  flat anyway, and on layered moving content the move cost (medium, 150
  frames: crowd_mot17_09 +2.2 %, ducks_take_off +1.3 %, mot20_08 +0.6 %); the
  local screen of the bundle with it stopped at stage 1 (+0.18). Lead: refine
  on frame 4 only on still scenes, or keep the first mini-GOP flat.

Gates re-checked with both fixes (14 clips x 2 rates, medium and veryfast):
opening the noisy-still gate (`adaptive_max_noise_residual` 64) costs nothing
on four noisy still clips and gains pan_jaad_0223 -5 to -7 %; the static gate
(0.68) stays (opening it wins school330 -4/-13 % and crowd pp22_027, loses
vidyo4 +3/+7 % and lowlight +4 %); jitter stays (mixed, small).

Local screens (draw 2026-12-01, 60 clips, score = dJ + k dCPU), all on the
shipped adaptive presets: `layers.base_cadence=1` medium IMPROVES (-0.23,
upper bound -0.02; dJ +0.01 %, dCPU -1.14 %), veryfast DOES NOT (+0.35
[+0.06, +0.64]; dJ +0.06 %, dCPU +0.78 %); with the noise gate off too,
medium -0.13 [-0.56, +0.21], veryfast -0.38 [-0.90, +0.07], both DOES NOT;
with the refinement move as well, medium stopped at stage 1 (+0.18).
Quality is flat in every one (|dJ| <= 0.27 %) and the CPU halves swing by
about 1 point between runs of the same change: in the shipped adaptive
presets the fixes are neutral, because the gates keep the static scenes,
where the defects cost, flat. Nothing landed; `layers.base_cadence` and
the refinement move are on branch `l1t2-probes` (5f115a056 probe, 1111e7940 refinement move).

**Landed (2026-12-01):** `layers.base_cadence` 1 for fixed structures only
(`layers.adaptive` off: `--param layers.adaptive=0`, the web and C ABI fixed
L1T2/L1T3 sessions; `LayerParams::rate_control_ladder` gives adaptive
structures none, so every adaptive preset is byte-identical). The noisy-still
gate stays (its removal did not pass a screen); the refinement move is not
landed.

### Full-score follow-up, layered bundle and cheap leaves (2026-12-02)

All local screens: `nceval.quick --local`, draw 2026-12-02, full score
(PSNR-YUV, VMAF v1, MS-SSIM thirds; k 0.349 veryfast, 0.218 medium); scripts and
per-clip data in `~/nanocodec-data/scratch/l1t2-defect/` (`timed.py`, `score.py`,
`metrics.py`, `screen-*.log`).

- **PSNR says layer, the full score does not.** Timed (8 clips x 300 frames, CPU
  and PSNR from the same encodes, 5 interleaved runs, identical streams within
  0.5-2 %), forced L1T2 against our cadence flat: veryfast dJ(PSNR) -4.0 %, dCPU
  -9.7 %, score -7.4; medium -3.4 %, -6.2 %, -4.8 (the owner's ~12 % class of
  gain, on PSNR). On the full score, fixed L1T2 everywhere is neutral: veryfast
  -0.01 [-1.97, +2.33] (dJ +1.8 %, dCPU -5.2 %), medium -0.21 [-1.80, +1.91].
- **Why:** on still and talking-head content the leaves lose 2-5 VMAF per frame
  while the base frames gain 0 to +1 (vidyo4, wildtrack, lowlight_pp22_093):
  per clip VMAF BD is 2-8x the PSNR BD (vidyo4 +6.5 % PSNR / +11.1 % VMAF,
  wildtrack +1.7 / +13.0). It is not the leaves' deblocking (deblocked in the
  scored streams; medium never turns it off and loses alike) and not their cheap
  settings (veryfast, each removed in turn, stage 1: all off +0.19, sub-pel full
  +0.57, window 2 +0.37, zero-luma 1.25 +0.39). A smaller leaf offset is worse
  (fast loop: T0 ratio 0.5 dJ +0.6 %, 0.6 +5.2 % against 0.35).
- **The static gate (0.68) is right on the full score.** Opened, with
  `layers.base_cadence_adaptive` and `layers.adaptive_align` (branch
  `l1t2-bundle`, not landed): veryfast stage-1 +0.41, medium +0.95 (vidyo1 +2.6 /
  +3.0 %, waterfall +4.6 / +8.0 %, smoke_sauna +1.9 / +3.8 % dJ).
- **Alignment matters for adaptive layering** (`layers.adaptive_align`, branch
  only): an adaptive layered stretch starting at an odd frame put leaves on the
  cadence's boosted frames (vidyo4 medium: frames 32, 40, 48, -1.8 to -2.3 dB).
  Fast loop: unaligned bundle failed, aligned -4.59; the draw did not confirm.
- **Repeated-frame sources:** fixed L1T2 codes every real frame twice on a
  source that repeats every other frame (fit_pan_bdd_ce82, +52 % dJ); the
  adaptive repeat gate keeps such sources flat.
- **Landed 1b9571c84, exact:** a frame nothing references whose reconstruction
  nobody reads runs no in-loop filter in a backend that signals it
  (`CodecBackend::signals_unseen_filters`, H.264; `row_filter.rs`), and the
  possible-intra map with the per-macroblock reconstruction skip (default off;
  removed 2026-12-02: an analysis-only verdict cannot tell where intra wins, even
  against the reconstruction (fit_gate.py, 128 encodes), and on-demand
  reconstruction of coded macroblocks was judged not worth its storage, 3-4 % of
  a disposable frame). The benchmark's timed encodes ask for no
  reconstruction (no --recon / --display-recon / --layer-md5 / --sse-log), so
  they take this path. Identity 387/387.
- **Cheaper leaves that change streams, veryfast stage 1:** intra map 0.1
  +0.36 (dJ +0.59 %, dCPU -0.76 %; waterfall +11 %); recon analysis +0.07 (dJ
  +1.44 %, dCPU -4.15 %); recon analysis + disposable exit 0.05 +0.01 (dJ
  +1.25 %, dCPU -3.77 %). Each buys about as much quality as it saves in CPU.
- **Leaf deblocking back on at H.264 veryfast, faster, fast (landed):** the
  disposable frames signal deblocking again; the encoder runs none of it on the
  unread path (identical instruction counts), decoders filter. veryfast -0.21
  [-0.37, -0.07] and fast -0.19 [-0.30, -0.08] IMPROVE (dJ -0.20 / -0.19 %);
  faster dJ -0.18 % with +1.1 % time at +0.00 % instructions (noise), taken for
  a uniform ladder.
- **Where layering stands:** the layered rate control is fixed for fixed
  structures; on the benchmark's full score the adaptive presets' gates are
  right as they are, and the remaining lever is the leaves' cost, which the
  exact unread path now takes where it is free.

### T0-to-leaf gap (l1t2-gap agent, 2026-12-02)

An outside diagnosis on wildtrack (forced L1T2, 300 kbps, medium) blamed VMAF's
loss on two-layer streams on the leaves. On its account, the leaves are starved
by the two-layer leaf offset (`layers.cbr_base_step_ratio_two` 0.5, +6 QP)
stacked on `layers.base_cadence`. Their moving foreground then turns into stale
skips, and VMAF's adm/aim spatial pooling punishes that. Four levers to narrow
the gap were tried. **None helps on the full score; nothing landed.** All runs
are forced L1T2 (`layers.count=2 layers.adaptive=0`) at H.264 medium on the
full score. Per-clip, per-metric BDs come from the runs' `scores.jsonl`
(`~/nanocodec-data/scratch/l1t2-defect/metrics.py`). Probes and logs are in
`~/nanocodec-data/scratch/l1t2-gap/`. The code is on branch `l1t2-gap-code`
(each lever defaults off, byte-identical).

- **The gap as measured** (`bin/gap_probe.py`, 150 frames, 300 / 500 kbps; slice
  QP T1 minus T0):
  - wildtrack: mean 6.9, largest 16 (the first-key refinement frame 2 at QP 33,
    then frame 3 at 49); after each period-8 boosted T0, 9-10.
  - vidyo4: mean 6.6, largest 12.
  - T1 takes 0.12-0.17 of T0's bytes.
- **SVT-AV1 rtc M12, `--hierarchical-levels 1`, same clips and rates**
  (`bin/svt_probe.py`, SVT QP via AV1 AC steps in H.264 QP units):
  - mean gap 3.9-4.4, largest 6.3-7.1;
  - T1 takes 0.12-0.16 of T0's bytes, the same split as ours.
  - SVT's gap is smaller, but its leaves get no larger share of the bits.
- **Smaller two-layer leaf offset** (fast loop, 12 clips; local timing):
  - `cbr_base_step_ratio_two` 0.6: score +1.14 [+0.52, +1.77], dJ +0.98 %;
  - 0.65: +1.47 [+0.85, +2.10], dJ +0.91 %;
  - 0.75: +5.83 [+4.23, +7.36], dJ +5.12 %.
  - All three metrics lose, VMAF included: at 0.65, handheld_mot17_11
    +2.4 / +2.7 / +3.5 % (PSNR / VMAF / MS-SSIM) and the vc1k ios clip
    +2.4 / +3.1 / +3.6 %.
  - On the diagnosis clips (2-clip ranking run, scored but unjudged), 0.65 gains
    VMAF (wildtrack -0.50 %, vidyo4 -1.16 %) but loses PSNR (+1.65 / +0.04 %) and
    MS-SSIM (+2.42 / +0.58 %).
  - So the VMAF gain is real but small, and the other two thirds outweigh it,
    even on wildtrack.
- **Leaves follow their T0's base-cadence offset** (`layers.leaf_follow` 1). The
  base cadence then shifts the whole mini-GOP instead of widening the gap
  (wildtrack mean gap 6.9 -> 5.3). Quality only (the run was stopped before its
  CPU half): worse on 9 of 12 clips, at most +1.9 % (aboda +1.8 / +1.9 / +2.1 %).
  Rejected.
- **Refining the blocks that changed in top-layer frames of still scenes**
  (`layers.leaf_moving_qp`, `BlockAq::apply_leaf_moving_refine`; still share
  >= 0.5). Quality only:
  - at 6 QP, it applies on 5 of 12 clips and loses on 4 of them: meva_school
    +3.0 / +4.5 / +1.3 %, drone c004 +2.9 / +3.2 / +3.3 %, chirla +1.5 / +2.1 /
    +1.7 %; aboda is mixed (+0.33 / -0.19 / +0.57 %).
  - at 3 QP, on the two diagnosis clips: VMAF flat (wildtrack +0.04 %, vidyo4
    -0.07 %), PSNR and MS-SSIM worse.
  - Rate control pays for the refined blocks by coarsening the rest of the leaf.
    Rejected.
- **Content-adaptive gap** (`layers.leaf_gap_moving` 0.5: the leaf offset scaled
  from 0.5x with no still blocks to 1x at all still, from the running still
  share). Fast loop (CPU = instructions): FAST LOOP WORSE, score +1.65 [+0.47,
  +2.95], dJ +1.48 %. The moving clips lose most:
  - ducks +3.8 / +5.6 / +7.4 %;
  - handheld +4.4 / +4.9 / +5.8 %;
  - vc1k ios +3.8 / +5.0 / +5.4 %.
  - **Moving content wants the steep gap, the opposite of this rule's premise.**
    Its leaves are cheap only when coarse. A finer leaf takes bits from the T0
    chain, and every later frame predicts from that chain.
- **Where this leaves L1T2:** the current two-layer ladder (0.5 with the base
  cadence) is the best tried on the full score. Whatever drives the VMAF penalty
  on still scenes is not cured by giving the leaves more bits. The adaptive
  gates, which keep those scenes flat, stay the remedy. The gates and forced /
  adaptive L1T2 at veryfast and medium were not re-tested, because no fix
  passed.

### Where forced L1T2 loses on Wildtrack and Vidyo4 (2026-12-02)

Compared one and two layers on the same 150 source frames, 720p30, 300 and
500 kbps, first key only. H.264 medium used fixed layers and base cadence.
SVT-AV1 RTC M12 used low-delay P with zero or one hierarchical level.
OpenH264 used camera realtime, medium complexity, CABAC and disabled frame
skipping. x264 used medium, zerolatency, one thread, two references and either
zero B frames or one fixed disposable B between P frames. Dropping non-reference
VCL NAL units from each x264 two-layer stream gave 76 pictures matching the
retained pictures of the full decode byte for byte (150 pictures, terminal P).
The B picture can predict from the next P and introduces one frame of reordering.
The installed CLI exposes this structure via B-frame options. The controls used
only executable output. [x264 developers' description](https://mailman.videolan.org/pipermail/x264-devel/2009-June/005957.html)

**Same-rate VMAF.** Each number is two-layer minus flat within the same encoder,
on the same even or odd display frames. Each sequence spans 150 frames. Frames
30–147 give 59 complete base/leaf pairs after startup and before the terminal P.
Interpolate each arm's quality against log **achieved** bitrate to 350 kbps,
inside every measured interval. This matters especially for x264 on Vidyo4
(245 and 408–411 kbps at the two targets). These are differences in VMAF points
on two diagnostic sequences. They do not establish a Pareto or BD-rate result.

| Encoder | Wildtrack base | Wildtrack leaf | Vidyo4 base | Vidyo4 leaf |
|---|---:|---:|---:|---:|
| nanocodec H.264 medium | +1.54 | −2.65 | +0.84 | −1.08 |
| SVT-AV1 RTC M12 | +3.68 | −1.96 | +0.36 | −1.26 |
| OpenH264 | −3.39 | −3.83 | −1.13 | −1.44 |
| x264 with disposable B | +0.88 | +0.78 | −0.43 | −0.46 |

**Where the errors land.** Rank the 3,600 16×16 blocks in each frame by mean
absolute luma change between consecutive **source** frames. In our H.264 stream
the most changed tenth accounts for 95% / 89% of the increase in leaf luma SSE
on Wildtrack at 300 / 500 kbps, and 96% / 80% on Vidyo4. These percentages
attribute luma error. VMAF itself is measured on whole frames.

On Wildtrack that active tenth gets almost the same increase in leaf mean squared
error with either low-delay encoder: ours +64 / +57, SVT +67 / +56. The other
90% moves by +0.35 / +0.78 with ours and **−7.1 / −9.3** with SVT. SVT gains
more from its reference pictures and carries that gain into quieter parts of the
leaves. Its flat starting point also matters: at 300 kbps, averaged over frames
100–147, the quieter part of the flat odd pictures has MSE 64.4 for SVT and 59.5
for ours. Vidyo4 shows a much smaller quiet-area dividend for SVT. Its leaf VMAF
loss there is comparable to ours.

**What actually got skipped.** FFmpeg's H.264 decoder printed each displayed
macroblock's type. Within the most changed tenth, blocks that newly become
P_Skip account for 49% / 29% of the *whole leaf's* excess SSE on Wildtrack and
36% / 24% on Vidyo4. Blocks coded in both streams account for another
44% / 58% and 45% / 48%, respectively. Other categories and quiet blocks explain
the balance. Removing both post-quantization luma elimination thresholds on the
leaf recovered at most 1.4 MSE per active pixel and moved leaf VMAF by at most
0.055 points across the four cases. Residual elimination alone cannot explain
the deficit.

**Motion-prediction headroom.** On every sixth measured leaf, for active blocks
newly coded as P_Skip, copy the best 16×16 integer translation within ±8 pixels
of the same position in the preceding *decoded base*. Pick by source luma SSE.
At 300 kbps this could remove 80 of 122 excess MSE on 845 sampled Wildtrack
blocks, and 27 of 35 on 733 Vidyo4 blocks. At 500 kbps the corresponding numbers
are 19 of 62 and 5 of 13. This is an oracle: it keeps the original reconstruction
where the copy loses and charges nothing for signaling an alternative vector.
The next discriminating measurement is whether a legal P16×16 with its actual
predictor-relative CABAC cost beats P_Skip on those same blocks, and whether
the existing search already offered that vector. This separates a missed motion
candidate from an accurate decision to save bits.

The 12-clip perf-instruction ranking also tried ratio 0.40 (dJ +0.03%,
instructions −1.05%, score −0.20 [−0.73, +0.33]) and base decision λ scale 0.65
(dJ −0.36%, instructions +2.35%, score +0.15 [−0.13, +0.42]).
Neither warrants changing the preset. Frame measurements, macroblock attribution
and reproduction scripts: `~/nanocodec-data/work/astra-temporal-diagnosis/`.
The follow-up used main at `8e57aacf9` and its cached encoder build `287a911a9`.
The earlier branch and that encoder gave identical per-frame measurements for
both 300 kbps controls.

### Motion improvements tested on the forced L1T2 leaves (H.264 medium, 2026-12-02)

The comparison above found moving blocks for which a better integer vector existed.
Tested each intervention in the encoder at 300 and 500 kbps on Wildtrack and Vidyo4.
All kept the 0.50 QP step ratio, the base cadence, and ordinary rate control. The
figures below are **leaf VMAF points** against the current forced-two-layer control,
interpolating each arm to the same achieved 350 kbps over frames 30–147 as above.
The 12-clip ranking reports dJ across all three quality metrics and perf instructions
over the whole encode, with medium's CPU weight 0.2184.

| Change on disposable frames | Wildtrack | Vidyo4 | Whole-encode evidence |
|---|---:|---:|---|
| Let the quarter-pel winner walk refine the skip vector on non-static blocks | −0.087 | +0.077 | Mixed on the problem clips |
| Charge 65% of estimated mode and vector bits for NEW candidates during ranking | +0.020 | −0.001 | Little change in the final streams |
| Offer eight explicit two-pixel P16×16 displacements with zero residual beside the early whole-sample skip | +0.042 | +0.048 | dJ −0.04%, instructions +2.06%, score +0.41 |
| Offer the same alternatives only on whole-sample skips produced after quantization | +0.002 | +0.002 | Negligible recovery |
| Remove sub-macroblock partition search on leaves | −0.326 | −0.005 | Wildtrack base also lost 0.24 VMAF |
| Widen the analysis window from 2 to 8 horizontal positions on every searched row | **+0.322** | **+0.214** | dJ −0.50%, instructions +0.81%, score −0.32 [−0.68, +0.01] |
| Widen only the centre row (12 positions instead of 24 with three rows) | +0.165 | +0.211 | dJ −0.27%, instructions +0.39%, score −0.19 [−0.48, +0.09] |
| Add the missing centre-row positions only when the existing mixed-motion detector fires | −0.034 | +0.075 | Mixed on the problem clips |

The explicit-vector trial computed SSE on all three planes and priced P_Skip and
P16×16 with the active CABAC contexts before emitting the winning mode. FFmpeg
decoded the four streams of each variant to the encoder's reconstruction on all
150 frames. Its small gain despite the larger unpriced oracle result shows the
difference between these **particular** signallable two-pixel alternatives and a
free choice anywhere in the full ±8-pixel search.

The best candidate used the existing `nonbase.analysis.window_half_width=4`.
On Wildtrack it reduced moving-leaf MSE by 8.48 and improved base VMAF by 0.096.
On Vidyo4 the corresponding changes were −1.14 and +0.221.
With normal adaptive H.264 medium settings, the same 12-clip screen was essentially
flat in quality (dJ −0.01%, instructions +0.42%, score +0.08 [−0.04, +0.25]).
The forced-layer results apply to that session configuration.

On a fresh 16-clip draw, the wider search improved dJ by 0.35%
(95% interval −0.54% to −0.14%). Fourteen clips improved. The largest
regression was static_meva_hospital (+0.78% dJ). At medium's CPU weight,
the mean quality gain pays for 1.60% more encoding time. Local encoding
time rose 2.32%, but the timing cross-check on a subset gave +14.88% time
versus +1.11% instructions. That discrepancy triggered the paid screen.

The paid screen passed on 62 clips. Whole-stream dJ improved 0.38%
(95% interval −0.49% to −0.28%). Encoding CPU rose 0.55% on Granite Rapids
(score −0.26) and 1.03% on Graviton4 (score −0.15). The combined score was
−0.21 with a one-sided 95% upper bound of −0.11 and no flagged clips.
For H.264 medium CBR sessions requiring exactly two temporal layers, use
`--param layers.count=2 --param layers.adaptive=0 --param nonbase.analysis.window_half_width=4`.
This is a tested configuration on the existing encoder. The adaptive medium
preset retains its own motion-search settings.

The run records and per-frame results are in `~/nanocodec-data/work/astra-leaf-motion/`.
Prototypes: early CABAC trial `15d9f3a8e`, narrow side rows `c744a07f2`, and
mixed-motion expansion `6e19a9a22`.

### Leaf motion and L1T2 against flat with no QP cadence (leaf-me, 2026-12-02)

Build `251538da7`, H.264 medium, CBR, forced structures (`layers.adaptive=0`).
"Flat" here means `layers.count=1 rate.cadence_period=1 rate.cadence_startup_period=1`:
one quantizer level for every P frame. Medium ships `layers.count=3`, so a flat
base must set `layers.count=1` explicitly. Without it the base is forced L1T3.

**Leaf motion (wildtrack_cam1 and vidyo4, 300 kbps, frames 30–62).** Used
`--label-dump` leaf vectors and modes, the analysis field (`sb/block_mv`) and each
arm's `--display-recon`. On the most-changed tenth of 16×16 blocks, a ±8 whole-sample
search against the decoded reference served as the oracle. The leaf's *search* is not
the defect:

- The analysis field lands within one sample of the oracle equally often in both
  structures: 0.74 for the leaf and 0.73 for flat on Wildtrack, and 0.64 against
  0.62 on Vidyo4. The field slope against the oracle in x is also the same: 0.35
  against 0.39, and 0.49 against 0.51. No vector is mis-scaled for distance.
- Both encoders miss **vertical** motion. Regressing the chosen y on the oracle y
  on Wildtrack gives 0.11 for the leaf and 0.16 for flat. The oracle vectors on the
  people near the camera are (1..3, 7..8). The analysis centres each 64×64
  superblock on one HME vector (±16 vertical at quarter resolution, set by the
  background) and refines it by only ±1 row. This is a shared engine limit, not
  a leaf one.
- Flat hides the same misses with residual bits. At equal prediction quality the
  leaf's error is larger because its quantizer is coarser. Over frames 30–63 the
  average quantizer was 47.7 for leaves, 40.9 for base frames and 41.4 for flat on
  Wildtrack, and 44.0, 37.9 and 38.4 on Vidyo4. That is the 0.5 CBR step ratio,
  6 QP. Base frames take 1,874 bytes each against 225 for a leaf on Wildtrack
  (flat: about 960). T0 predicts from two frames back, so it costs about twice as
  much as a flat P at nearly the same quantizer.
- Restoring the four `nonbase.*` settings to their base values reduced the leaf's
  extra active-block MSE by 15% on Wildtrack (67.8 to 57.3) and 30% on Vidyo4 (13.5
  to 9.4). Halving the leaf decision λ (`nonbase.decision.lambda_scale=0.5`) did
  not change which vectors it chose.
- A smaller gap loses on the full score. With 12 fast-loop clips and forced L1T2
  as base, `layers.cbr_base_step_ratio_two` 0.63 scored +1.40 on medium and +1.44
  on veryfast. A ratio of 0.71 scored +3.23 and +2.86. dJ was worse in every case,
  so the leaves' VMAF loss is the price of a gap that pays overall.

**Rate control on static clips.** Fast loop, 12 clips, L1T2 against flat with no
cadence:

| L1T2 arm | dJ | instructions | static clips dJ (chirla, aboda, chad, school) |
|---|---:|---:|---|
| no cadence anywhere | −1.83 % | −18.3 % | −7.7, −5.9, −0.4, −13.8 |
| shipped fixed L1T2 (base cadence on T0) | **−5.31 %** | **−21.2 %** | −11.3, −11.7, −10.7, −23.5 |
| same, both sides `rate.key_cap_buffer_first=0.3 rate.key_still_boost=0` | −6.86 % | −22.4 % | −15.0, −14.0, −10.3, −27.0 |
| no cadence, smaller first key | −2.84 % | −19.2 % | −6.2, −6.4, −1.6, −17.9 |

Under CBR the static clips now gain the most: 11–24% with the shipped fixed L1T2,
plus 28–38% fewer instructions. The 0.6–4% figure in "Layered rate control fixes"
predates `layers.base_cadence` and used two-point PSNR BD. The fast-motion clips
lose: vc1k fastmotion +6.4%, bodycam +4.1% and lowlight +2.1%. Adaptive keeps
those flat.

**The first key's head start.** The owner's hypothesis is supported in part. On
both sides, a smaller first key (cap 0.3 of the buffer, no still boost) widens
L1T2's lead by 1.0 to 1.6 points: up to 3.7 on chirla and 5 on drone c001.
Long windows widen the no-cadence L1T2 lead from −1.83% at 150 frames to
−3.26% at 600 frames with one key every 150, and −4.85% at 900 frames with one
every 300. Instructions fell by 19% in both long windows. Examples:
meva_hospital −10.9%, otw_homes_00168 −18.4% and chad_1 −5.1% at 1/300. In both
windows the first key took a median 0.38 of the 1 s buffer. As frames get further
from the first key, its large size helps flat less, and layering gains.

Records: `~/nanocodec-data/work/leaf-me/` (the results JSON files and the
per-block dumps `*-lay.json`). Per-block analysis scripts: `py/mvdiag.py` and
`py/summ.py`.

### Quadrant search (me-vertical-reach, 2026-12-02)

> Historical (before the one-path bundle, 81c79b7a3, 2026-12-03): names removed options.

**Mechanism, confirmed.** Each 64×64 SB gets one HME centre (the best of zero,
last frame's vector and the camera motion, then a 33×9 quarter-resolution window
and an 8×3 half-resolution refinement). The full-pel window around it reaches only
±1 row, and the extra candidates (neighbour SBs, last frame's 32×32 and mixed-motion
16×16 vectors) carry only motion already found. A mover over part of an SB of
still background never gets its own centre. The HME's ±16 vertical reach is not
the limit, and H.264 medium runs HME on every non-static SB (its zero gates are 0).
On the leaf-me data, blocks whose field misses the oracle by more than one row in y
hold 42 % (Wildtrack) and 64 % (Vidyo4) of the field's excess error. Flat H.264
medium, 300 kbps: Wildtrack field-y slope 0.10, |oracle y| ≥ 3 caught within one
row 0.09; Vidyo4 0.64 and 0.51. SVT-AV1 M12 also has one centre per SB; its slower
presets widen the full-pel window to 24×16–32×16 instead.

**Fix** (`nc_analysis` `motion/quadrant.rs`, `analysis.quadrant_min_sad_per_pixel`).
Each 32×32 quadrant whose best SAD per pixel after the window is at least the
gate searches its own vector at half resolution, ±16 × ±8 luma around the SB
centre (the HME's 16×16 even-row scan, bounded by the best so far), tried as one
extra full-pel position. On Vidyo4 the field's excess error fell from 58.6 to
44–47 per block. On Wildtrack it fell only from 112 to 102–107. There, even the
best vector per 16×16 leaves large error (field 792, best per 32×32 700, best per
16×16 526, oracle 477 per pixel on the most-changed blocks).

**Cost.** Every quadrant searched with its vector and four neighbours cost +5.0 %
instructions (fast loop). `frame_cost` (crowd_mot17_09, base frames) put +4.7 M
of the +5.2 M per frame in the search and its extra grid positions, the codec's
functions within ±0.1 M: the codec does not refine extra candidates. The gate, one
position and the bounded scan bring it to +1.0–1.7 %.

**Fast loops** (12 clips, instructions, gate 4):

| Rung | dJ | instructions | score |
|---|---:|---:|---|
| H.264 medium | −0.67 % | +1.08 % | −0.43 [−0.88, −0.00] |
| H.264 veryfast | −1.08 % | +1.71 % | −0.48 [−1.06, +0.15] |
| AV1 medium | −0.74 % | +1.29 % | −0.56 [−1.01, −0.16] |
| HEVC medium | −0.29 % | +0.87 % | −0.20 [−0.44, +0.01] |
| VP9 medium | −0.47 % | +0.50 % | −0.39 [−0.66, −0.13] |
| AV2 medium | −0.47 % | +0.63 % | −0.39 [−0.64, −0.15] |
| VVC medium | −0.17 % | +0.89 % | −0.01 [−0.33, +0.38] |
| H.264 medium, forced L1T2 both sides | −0.75 % | +1.40 % | −0.44 [−0.84, −0.05] |
| H.264 veryfast, forced L1T2 | −1.17 % | +1.54 % | −0.64 [−1.64, +0.29] |
| AV1 medium, forced L1T2 | −0.65 % | +1.20 % | −0.48 [−0.89, −0.08] |
| HEVC medium, forced L1T2 | −0.26 % | +0.98 % | −0.16 [−0.46, +0.13] |

Rejected variants (H.264 medium fast loop): every quadrant, five positions
(score +0.36); gate 2 (−0.21); gate 8 (−0.24); a full-resolution search per
16×16 at gate 12 (dJ −0.62 %, +2.61 %, score −0.05).

**Local screens** (draw 2026-12-02, 62 clips): H.264 medium dJ −0.83 %, CPU
+1.60 %, score −0.48 [−0.72, −0.24]; slower dJ −0.49 %, +1.45 %, −0.47 [−0.67,
−0.26]; both IMPROVE (time and instructions agreed). Landed on H.264 medium, slow
and slower (`DEFAULT_PARAMS` 4; fast, faster and veryfast pin 0). The veryfast and
AV1 screens were stopped unfinished for the timing cores (stage-1 means: H.264
veryfast −0.47; AV1 medium −0.30, veryfast −0.08, slower −0.52).

**AV1** (base 430e1865f, AV1's recon reference is its default; 62 clips): medium
dJ −0.62 %, CPU +1.14 %, score −0.46 [−0.66, −0.27]; slower dJ −0.44 %, +0.47 %,
−0.41 [−0.56, −0.27]; both IMPROVE. Landed 1057a96b4 on medium, slow and slower;
fast, faster, veryfast and the l2/l3 SVC presets pin 0. The medium arm's stage 2
was refused once by box.py's V5 check (a raw clip not wholly in the page cache
while the PC was loaded) and taken up with `nceval.quick --local --resume`.

**HEVC medium** (`--both-param analysis.recon_reference=1`): dJ −0.47 %, CPU
+1.45 %, score −0.31 [−0.51, −0.13], but NO VERDICT: the local CPU check's time
(−0.18 %) and instructions (+2.72 %) disagreed by 2.9 points (over the 2-point
limit). Re-run locally on a quiet PC rather than a paid screen.

**VP9 and AV2** (`--both-param analysis.recon_reference=1`, 62 clips): VP9 medium
dJ −0.48 %, CPU +1.52 %, score −0.23 [−0.42, −0.04]; slower −0.46 %, +0.48 %,
−0.42 [−0.57, −0.28]. AV2 medium −0.51 %, +1.17 %, −0.37 [−0.53, −0.22]; slower
−0.41 %, +0.06 %, −0.41 [−0.57, −0.26]. All IMPROVE; landed on medium, slow and
slower (VP9 7408bb243, fast, faster, veryfast and SVC presets pinned 0; AV2
f934db7bb, fast and faster pinned 0).

**H.264 veryfast** (62 clips): dJ −1.27 %, CPU +2.94 %, score −0.24 [−0.79, +0.36]:
DOES NOT IMPROVE; one clip, vc1k android indoor slow-motion dark light, lost 13.0 %
(the gate may fire on noise in dark content: not yet looked at). Veryfast stays off.

**HEVC** (`--both-param analysis.recon_reference=1`): medium re-run dJ −0.47 %,
CPU +1.49 %, score −0.31 [−0.50, −0.13] (time and instructions now agree);
veryslow dJ −0.32 %, +0.03 %, −0.32 [−0.46, −0.18]: both IMPROVE.

**Fast-end switch point.** H.264 fast DOES NOT IMPROVE: dJ −0.83 % for CPU
+3.22 %, score +0.06 [−0.38, +0.48]. With veryfast also out, the switch is between
fast and medium. The fast rungs paid more CPU for the search (+2.9 to +3.2 %
against +0.1 to +1.6 % from medium down); why is not measured.

**One engine default (2db94a59a).** `analysis.quadrant_min_sad_per_pixel` is 4 in
the engine; the per-codec values are gone. Every codec's fast rungs pin 0 (H.264
fast, faster, veryfast; AV1 and VP9 fast, faster, veryfast and their SVC presets;
AV2 fast, faster; HEVC fast, faster). VVC keeps 0 in its `DEFAULT_PARAMS` (fast
loop neutral, −0.01 [−0.33, +0.38]). preset_identity: only HEVC medium to veryslow
changed with the move.

**Open:** the vc1k android dark slow-motion clip lost 13 % at H.264 veryfast; the
gate (4 per pixel of SAD) may fire on noise in dark content, and a noise-relative
gate might let the fast rungs gain. A local screen whose stage 2 runs past its
caller's `timeout` is taken up with `nceval.quick --local --resume RUN`.

## Search reach at distance (me-distance, 2026-12-05)

Question (owner): does the motion search collapse at reference distance 2 and 4? Branch
`work/me-distance-exact`; all four pieces are off by default (main's streams exactly).

- **Code.** The coarse (quarter-level) window is ±64 x ±16 luma around the best of zero, last
  frame's vector and the camera motion; the seeds are rescaled by distance ratio
  (`link.rs`), nothing else scaled with distance. H.264 medium and slower rungs take the
  predictive search (`predict.rs`), whose walk trigger compares a superblock with its
  neighbours, so a frame-wide miss never triggered.
- **Classic search, exhaustive oracle** (`/mldata/nanocodec-datasets/mv-oracle-2026-12-03`, 57
  clips with both distances): analysis 16x16 SAD over the oracle's +8.1 % at d=1, +20.7 % at
  d=4; a ±64 square around zero +0.6 % / +6.8 %. The scaled temporal seed lands within 16 luma
  of the oracle vector on 72 % of blocks at d=1, 50 % at d=4.
- **Current encoder** (mv_range records, 6 clips, 30 frames, H.264 medium, rung 800, fixed
  L1T3; analysis SAD / coded bytes / coded SSE at d=4 against main): the predictive path is not
  search-limited: an always-walk, radius-2, distance-scaled search gives -1.2 % / -0.3 % /
  -0.2 %; `fit_pan_bdd_ce82`, `pool_dancers` and the darklight call do not move. The classic
  path (predict 0, the fast rungs) gains with `analysis.hme_distance_scale` 4: -4.4 % / -0.8 % /
  -0.6 % at d=4, -2.3 % SAD at d=2; `pool_bodycam_oxford_street` -14 % / -3.1 % / -8.4 %.
  Instructions (perf, 150 frames): +0.5 % (L1T2) to +1.3 % (L1T3) on the classic path, about 0
  on the predictive one; flat streams identical.
- **Params** (all off): `analysis.hme_distance_scale` (window grows by min(d, scale), each side
  at most ±64 luma; quarter-level positions 297 / 561 / 1089 at d=1/2/4),
  `analysis.predict_distance_scale` (also divides the walk trigger by the distance factor),
  `analysis.predict_walk_keeps_zero` and `analysis.hme_centre_per_axis` (Astra's review
  2026-12-05, findings 3 and 2; both change distance-1 streams).
- **Not the cause of the layered losses.** The large L1T3 losses on still clips are the bit
  split: T1 frames spend 13-14 % of P bits that nothing keeps and T0 sits about 2 QP coarser
  than flat's chain (`pool_meva_hospital_g301`, `fit_static_otw283`).

## Next steps

- **Overall default:** layering as the overall default is Mark's call. It
  waits for the rate-control agent's layered-CBR fix; L3 CBR lost to L1 CBR
  on static clips in steady state. Layered CBR is the RC agent's area: it
  owns `layers.cbr_*` and the `--temporal-layers` cases in its CBR matrix.
- **Adaptive misses:** bodycam_airport and static_cam29 have new,
  non-compensable content. The written lead is the bits-based T0/leaf rule
  under "Adaptive structure".
- **Sweeps:** the nceval nanocodec adapter accepts
  `CodingStructure.temporal_layers` 2/3, so sweeps can compare against SVT
  `--hierarchical-levels` and openh264 temporal layers.
- **Tuning:** `layers.*` (ladders, adaptive thresholds, `enter_ratio`) are
  registered params that the joint tuner can search. Judge ladder changes on
  full-length single-key runs.
- **Quadrant search:** on from medium to the slow end everywhere but VVC;
  a noise-relative gate is the lead for the fast rungs ("Quadrant search" above).
- **Motion search reach:** the window (±64 x ±16 at quarter-res HME, plus
  seeds) does not scale with distance. On fast motion, T0 at d=4 relies on
  the seeds; adaptive keeps such content flat.

## Gotchas

- `CodecBackend::supports_temporal_layers` gates layered configs. A new
  backend must map `FramePlan::references` before opting in.
- HEVC picks each picture's reference set by content from the SPS list
  (`reference_set_index`). A structure change that creates a new set panics
  there until `REFERENCE_SETS` lists it.
- The H.264 layer convention (`nal_ref_idc` 2/1/0) is informative only (all
  non-zero values mean "reference"). `access_unit_layer` relies on it.
- Adaptive streams keep the N-layer signalling even in flat mini-GOPs. AV1
  pays about +0.05% for the extension headers and operating points.
- Rate-control frame dropping (`drop_next`) skips a flat mini-GOP frame
  without consuming its index, and a layered top-layer frame by keeping its
  place.

### Why layers lose outside H.264 (2026-12-03)

Measured per layer and per frame, H.264, HEVC, VP9 and VVC under one forced structure:
`docs/handoff/engine-cpu.md`, "Why layers lose outside H.264". In short:

- The structure, the leaf offset (about 6 QP units) and the bits returned to T0 are the same
  in every codec, and T1 frames are as cheap in bytes as H.264's.
- Against flat WITHOUT the QP cadence layers gain in HEVC (-4.86 % dJ, fast loop) and VVC
  (-1.37 %) as in H.264 (-2.22 %); the shipped flat arm's cadence already holds about 4
  points of that outside H.264, which is what the earlier "layers lose" runs compared with.
- Compute: H.264 saves 16 % of instructions against its shipped flat arm, the others about
  4 %, because HEVC and VVC T0 frames cost a third more under layering (their residual path
  costs about twice H.264's instructions per coded byte).
- VP9: every inter frame of a layered stream was error resilient (contexts reset each frame,
  no previous-frame vectors), worth +10.8 % dJ by itself; without it (top layer no longer
  droppable) layers are about neutral (+0.82 %). Since 2026-12-03 only frames that do not
  predict from the frame before them carry the flag (the base frames; +10.18 %): the
  standard allows no less for a droppable top layer.
- HEVC faster: fixed L1T2 ranks -1.70 [-4.40, +0.77] against shipped, better than H.264's
  gate values there (+0.13 with two layers, +1.37 with three): a screen candidate.

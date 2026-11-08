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

## Adaptive structure (`layers.adaptive`, on whenever `--temporal-layers` > 1)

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

Since VAL confirmed, `layers.adaptive` defaults to 1. This applies only
when `--temporal-layers` > 1; plain flat remains the overall default.
Whether layering becomes the overall default is Mark's call, after the
rate-control agent fixes layered CBR. `layers.adaptive=0` gives the fixed
patterns.

### Design

With `--temporal-layers N` (adaptive is the default), each mini-GOP is flat
or the full N-layer pattern (`structure.rs::TemporalStructure::adaptive`),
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

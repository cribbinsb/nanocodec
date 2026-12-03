# Long-held second reference ("background reference"), 2026-11-21

Owner idea (2026-11-21): fixed cameras (surveillance, docked bodycams, calls) show one
background that objects cover and uncover; a long-lived second reference should keep it.
Literature: `docs/analysis/literature-ideas-2026-11-21.md` §10. Branch `bg-ref`
(worktree `~/nanocodec-data/worktrees/bg-ref`), scratch and logs in
`~/nanocodec-data/work/bg-ref/`.

## What exists (engine)

- `refs.second` (shared Slow: 2, full decision) / the unified plan (Default: HQ frames
  only) predict from the **last high-quality frame** (key or cadence base) held in the
  long-term slot, replaced by every HQ frame, at most 64 frames back
  (`second_reference.rs`).
- `ltr.interval` (loss recovery) is not a block reference and refuses `refs.second`.
- New here, default off (streams identical):
  - `refs.second_hold` (seconds): an HQ frame replaces the held frame only once it is
    this old; a frame at the codec's reach replaces it in any case.
  - `CodecBackend::SECOND_REFERENCE_REACH` (default 64): VP9 and AV1 255
    (`MAX_REFERENCE_AGE - 1`, about 8.5 s at 30 fps); used only with a hold.
  - `refs.second_hold_min_share`: a held frame used by less than this share of a
    frame's coded area is replaced by the next HQ frame before the hold ends (the
    refresh / invalidation rule for a stale reference).
  - The second reference's scaled seed is clamped to the picture (`within_picture`).

## What limits the reach, per codec (our subset, read from our code)

| codec | second reference syntax | limit | lifted by |
|---|---|---|---|
| VP9 | a slot by `ref_frame_idx` | none (engine age 256) | done (255) |
| AV1 | a slot; `enable_order_hint` 0 | none; frame ids only with LTR, which `refs.second` refuses | done (255) |
| H.264 | long-term frame (MMCO 6, list modification idc 2) | none in the syntax; engine age 256 | done (255; a held frame is re-marked before `frame_num` wraps) |
| HEVC | short-term RPS entry (`long_term_ref_pics_present_flag` 0), 8-bit POC LSB | < 128 (§8.3.1 half range) | done: 16-bit POC LSBs only with a hold (255) |
| VVC | RPL entry, 8-bit POC LSB | 126 | done: 16-bit POC LSBs only with a hold (encoder POC u16, our own-stream decoder path reads the SPS's length) (255) |
| AV2 | slot with 8 order-hint bits | about 127 | done: 10 order-hint bits only with a hold (255; distances clamp to 127 in encoder and decoders alike) |

Our decoders: VP9 and AV1 streams with the hold decode bit-exactly in vpxdec / aomdec and
ours (VP9 Medium and AV1, 300 f, meva_bus 360p: all equal to the reconstruction). A
modelled (not shown) background frame is not built: see step 2.

## Measurements

### Step 1, fixed QP (ranks and sizes only)

Pool draw `fixedqp-2026-11-21`, final level, first 54 clips, 300 frames = one 10 s key
period, per-clip J by class (`by_class.py`):

| arm (anchor) | J [95 %] | static | crowd | drone | pan | bodycam | lowlight | videocall |
|---|---|---|---|---|---|---|---|---|
| VP9 Slow hold 5 s (Slow) | -4.4 [-6.0, -1.4] | -8.9 | -9.8 | -21.5 | +0.7 | +0.4 | +1.6 | +0.5 |
| VP9 Slow hold 8.5 s (Slow) | -5.3 [-7.1, -1.6] | -10.2 | -12.1 | -26.2 | +0.9 | +0.3 | +2.3 | +0.5 |
| AV1 Slow hold 5 s (Slow) | -5.3 [-6.8, -1.8] | -10.4 | -10.0 | -26.9 | +1.2 | +0.4 | +1.3 | +0.1 |
| AV1 Slow hold 8.5 s (Slow) | -6.1 [-7.9, -1.8] | -11.0 | -12.1 | -32.2 | +1.6 | +0.4 | +2.3 | +0.4 |
| VP9 Medium + every-frame 2nd ref (Default) | -0.4 [-0.8, -0.2] | -1.0 | -0.7 | +1.0 | -0.7 | -0.9 | -1.7 | -0.5 |
| VP9 Medium + every-frame + hold 8.5 s (Default) | -6.8 [-8.5, -3.2] | -12.1 | -12.9 | -27.9 | 0.0 | -0.7 | -1.1 | +0.1 |

Class n: static 9, crowd 9 (fixed cameras), drone 1 (hovering), pan 9, bodycam 8,
lowlight 9, videocall 7-8. Median clip about -0.1: the gain is concentrated. Best
clips -31..-39 % (antare_cart_shouting_fixed, nyc_crowd, wildtrack_cam1,
drone_roundabout_c001); losers lowlight_pp22_004 +22..+29 %, pan_jaad_0223 +6.5..+8.0,
fit_static_jaad_0269 +4..+6.

Why (per-frame, VP9 Slow QP 120, our analysis decoder): on antare_cart the held frame is
the key (46.7 dB against 38-39 dB P frames at fixed QP) and takes 30-86 % of the inter
area (bytes -4.5 % at +0.41 dB). On lowlight_pp22_004 the held key is used by 0 % of the
inter area on every frame while the last-HQ frame it displaced took 20-67 %: bytes
+14.6 % at -0.46 dB. So at fixed QP the gain is mostly the finely coded key kept as the
static scene's reference, not uncovered background.

### Step 2, modelled background (offline, source luma)

`bgmodel_estimate.py`: 16x16 blocks, previous frame with a ±8 search, a frame held 150
frames, a still-block background model; 600 frames. A held frame beats the previous frame
by > 20 % SAD on 0.00-0.24 % of blocks; a modelled background adds 0.00-0.14 % SAD
(towncentre 1.66 %). Uncovering is rare on these clips; the model is not built.

### Step 1b, CBR (product mode): the fixed-QP gain is mostly an artefact

`nceval.screen` real mode, `--levels final --final-frames 600 --final-estimator ladder`:
the 34 clips of the 2026-11-21 L3 draw with 600 frames, from frame 0, keys every 10 s,
every ladder rung; 90 % interval; anchor = the same binary at the preset's values
(`cbr_class.py`). Class n: static 16, crowd 9, lowlight 5, pan 2, bodycam 1, drone 1.

| arm (anchor) | J [90 %] | crowd | static | lowlight | pan | drone | worst clip |
|---|---|---|---|---|---|---|---|
| VP9 Slow hold 5 s | -0.30 [-0.76, +0.37] | -2.6 | +2.0 | +0.6 | +0.5 | -1.3 | otw_homes_00015 +13.9 |
| VP9 Slow hold 8.5 s | +0.31 [-0.34, +0.97] | -2.8 | +2.7 | +0.7 | +0.5 | +1.0 | otw_homes_00015 +17.2 |
| AV1 Slow hold 5 s | -0.35 [-0.95, +0.52] | -2.8 | +2.2 | +0.5 | +0.9 | -2.3 | otw_homes_00015 +17.4 |
| AV1 Slow hold 8.5 s | -0.09 [-0.80, +0.74] | -3.4 | +2.9 | +0.6 | +0.9 | -0.5 | otw_homes_00015 +21.0 |
| VP9 Medium + every-frame 2nd ref + hold 8.5 s (Default) | -0.81 [-1.54, -0.30] BETTER | -4.1 | -0.2 | -0.2 | 0.0 | +0.6 | otw_homes_00015 +3.6 |
| VP9 Slow hold 5 s + min_share 0.05 | -0.03 [-0.12, +0.08] | +0.1 | 0.0 | +0.1 | 0.0 | -0.2 | otw_homes_00015 +3.1 |
| VP9 Slow hold 5 s + min_share 0.15 | -0.06 [-0.15, +0.02] | +0.1 | -0.4 | 0.0 | 0.0 | 0.0 | otw_homes_00323 +1.4 |
| AV1 Slow hold 5 s + min_share 0.05 | +0.14 [-0.07, +0.27] | 0.0 | +0.2 | 0.0 | -0.1 | +0.5 | otw_homes_00015 +2.2 |
| AV1 Slow hold 5 s + min_share 0.15 | -0.01 [-0.14, +0.17] | 0.0 | +0.1 | 0.0 | 0.0 | -0.2 | meva_hospital +3.6 |

Best clips in every unguarded arm: wildtrack_cam1 (-8.9..-12.7), towncentre (-6.8..-10.3),
cevo outdoor crowd (-6.6..-9.6): fixed cameras with people passing, which fits the
uncovering idea. Periodic key pulse: means -0.05..+0.03 dB, max +0.44 dB on one clip.

Why static loses in CBR (VP9 Slow, otw_homes_00015 at 300 kbps, 600 f): the key is the
coarsest frame (23.0 dB; P frames refine to 27-29 dB), the held key is chosen by 0-5 % of
the inter area while the last-HQ frame it displaced took 20-92 %; PSNR -0.32 dB at equal
bytes. Why the usage gate fails: on the crowd clips the held frame is also used by under
5 % of a frame (the uncovered area), so a per-frame share releases it there too and the
crowd gain goes with the static loss.

### Step 1c, what is held: re-arm (`refs.second_hold_rearm`)

The held frame is released when a later HQ frame is coded at least as well (luma error
per sample), so the next HQ frame is held: the hold follows a still scene's refinement
instead of keeping a coarse CBR key. Same CBR protocol (n 34, 90 %):

| arm (anchor) | J [90 %] | verdict | crowd | static | drone | bodycam | lowlight | pan |
|---|---|---|---|---|---|---|---|---|
| VP9 Slower hold 2 s + rearm | -0.58 [-0.81, -0.15] | BETTER | -1.0 | -0.8 | -1.5 | -0.3 | +0.4 | +0.5 |
| VP9 Slower hold 5 s + rearm | -0.69 [-0.96, -0.13] | BETTER | -1.2 | -0.7 | -2.1 | -0.3 | +0.5 | +0.5 |
| VP9 Slower hold 8.5 s + rearm | -0.69 [-0.96, -0.13] | BETTER (same streams as 5 s) | -1.2 | -0.7 | -2.1 | -0.3 | +0.5 | +0.5 |
| AV1 Slower hold 2 s + rearm | -0.41 [-0.67, -0.01] | pulse guard +0.72 | -1.2 | -0.2 | -1.2 | -0.5 | +0.3 | +0.5 |
| AV1 Slower hold 5 s + rearm | -0.73 [-1.22, -0.20] | pulse guard +0.58 | -2.6 | -0.6 | -1.8 | -0.1 | +0.5 | +0.6 |
| AV1 Slower hold 8.5 s + rearm | -0.85 [-1.46, -0.23] | pulse guard +0.58 | -3.6 | -0.8 | -1.8 | -0.1 | +0.5 | +0.8 |
| VP9 Medium every-frame 2nd ref (Default) | -0.37 [-0.49, -0.19] | BETTER | -0.4 | +0.2 | -0.7 | -0.9 | -0.4 | -0.4 |
| VP9 Medium every-frame + hold 5 s + rearm (Default) | -1.17 [-1.38, -0.81] | pulse guard +0.58 | -2.4 | -0.9 | -2.6 | -1.3 | -0.4 | 0.0 |

Remaining losers: otw_homes_00015 / _00323 (+5..+8.5: changing outdoor content, the
held frame goes stale between re-arms: late in the clip the last-HQ frame takes 69-80 %
of the inter area, the held one 1-10 %), crowd_pp22_027 (+3.8..+5.7), the lowlight and
pan classes (+0.3..+0.8).

Pulse-guard clips (PC, 330 frames, key at 300): AV1 Slower meva_hospital_g301 keys
unchanged (40.21 -> 40.21 dB at 300 kbps, 47.24 -> 47.24 at 600), the larger pulse comes
from better P frames before the key (+0.43 / +0.32 dB). VP9 Medium meva_admin: keys
39.13 -> 38.81 / 40.00 -> 40.11 / 40.53 -> 40.13 dB at 150 / 300 / 600 kbps, P frames
before the key -0.49 / +0.13 / -0.29: mixed.

### Other codecs and the moving-camera release (same CBR protocol)

| arm (anchor) | J [90 %] | crowd | static | pan | lowlight | bodycam | drone |
|---|---|---|---|---|---|---|---|
| HEVC Slower hold 5 s + rearm | +0.29 [-0.06, +0.72] | -1.2 | +0.2 | +1.6 | +1.0 | +0.2 | -0.3 |
| VVC Slower hold 2 s + rearm | -0.35 [-0.62, +0.04] | -1.7 | +0.5 | +0.6 | +0.2 | -0.6 | -1.1 |
| AV2 Slower hold 2 s + rearm | +0.08 [-0.22, +0.58] | -1.0 | +0.5 | +1.2 | +1.0 | +0.5 | -1.1 |
| H.264 Medium every-frame 2nd ref + hold 5 s + rearm | +1.38 [+0.28, +2.14] WORSE | -1.5 | +1.0 | +2.1 | +1.8 | +5.7 | -0.9 |
| VP9 Slower hold 5 s + rearm + moving | -0.76 [-1.08, -0.24] | -1.0 | -1.1 | +0.2 | +0.1 | 0.0 | -2.1 |
| AV1 Slower hold 5 s + rearm + moving | -0.83 [-1.34, -0.34] | -2.0 | -1.1 | -0.2 | +0.2 | 0.0 | -1.8 |
| VP9 Medium every + hold 5 s + rearm + moving | -1.14 [-1.39, -0.80] | -2.0 | -1.0 | -0.4 | -0.5 | -0.9 | -2.6 |

(VVC and AV2 ran with hold 2 s, inside the 64-frame reach, before their reach landed.)

### Adoption (`nceval.train`, draw 2026-11-21, k 0.1 Medium / 0 Slower)

| candidate | L3 (150 f, n 108) | final check (600 f, n 34) | outcome |
|---|---|---|---|
| vp9@medium every + hold 5 s + rearm | -0.46 [-1.12, +0.18] | -1.12 [-1.38, -0.83] | PASS (not landed: CPU points go on the ladder, owner 2026-11-21) |
| av1@medium every + hold 5 s + rearm | -0.64 [-1.21, -0.06] | -1.50 [-1.89, -0.91] | PASS (not landed, as above) |
| vp9@medium every-frame 2nd ref alone | +0.03 [-0.19, +0.24] | -0.56 [-0.75, -0.31] | ejected |
| av1@medium every-frame 2nd ref alone | +0.72 [+0.44, +0.98] | -0.51 [-0.63, -0.20] | ejected |
| vp9@slower hold 5 s + rearm | +0.65 [-0.06, +1.36] | -0.09 [-0.43, +0.22] | ejected |
| av1@slower hold 5 s + rearm | +0.38 [-0.40, +1.19] | -1.24 [-1.78, -0.32] | ejected |

Why the 150-frame L3 loses on Slower: by class the loss is pan (+2.1 VP9, +2.7 AV1)
and moving crowds (pp22 detail crowd +9..+14, jaad pans +9..+16): moving cameras, where
the held frame is useless and displaces the last-HQ reference the full decision used;
the long-window crowd gain needs more than 150 frames to show. `refs.second_hold_moving`
and `refs.second_hold_engage` (no hold after a key until an HQ frame is coded as well as
the key; never shipped, removed 2026-12-03) are the two rules tested against it (next table).

Short (L3, 150 f single-point, n 108) and long (600 f ladder, n 34) windows with the
moving release and the engage rule, Slower, hold 5 s + rearm + moving (`hrm`):

| arm | short J [90 %] | long J [90 %] | short pan / crowd / static | long crowd / static / pan |
|---|---|---|---|---|
| VP9 hrm | +0.33 [-0.33, +1.02] | -0.76 [-1.08, -0.24] | +1.2 / -1.0 / +0.4 | -1.0 / -1.1 / +0.2 |
| VP9 hrm + engage | +0.32 [-0.06, +0.74] | -0.54 [-0.77, -0.07] | +0.8 / +0.5 / +0.5 | -0.6 / -0.5 / +0.2 |
| AV1 hrm | -0.12 [-0.88, +0.66] | -0.83 [-1.34, -0.34] | +1.5 / -1.2 / -1.5 | -2.0 / -1.1 / -0.2 |
| AV1 hrm + engage | -0.30 [-0.86, +0.28] | -0.60 [-0.93, -0.18] | +1.1 / +0.5 / -1.5 | -1.1 / -0.9 / -0.1 |

The moving release halves the short-window loss (VP9 +0.65 -> +0.33, AV1 +0.38 -> -0.12);
the pan class still loses +0.8..+1.5 in 150 frames (the smoothed camera motion takes
time to read as moving). The engage rule costs a third of the long-window gain (the
crowd gain needs the early hold) and does not fix the short window: not worth it.

Pulse guard, re-scored with the key-attributed rule (`nceval.pulse_rescore`, 7 clips not
cached and left out): VP9 Medium every + hold + rearm raw worst +0.58 -> key-attributed
+0.10 (2 s window), keys +0.02 dB, P frames +0.10; AV1 Slower hold 5 s + rearm +0.58 ->
+0.19, AV1 hold 8.5 s +0.58 -> +0.42; all pass. The pulse comes from better P frames.

### CPU (`tools/dev/aws_cpu_ab.py`, whole-encode cycles, 5 rounds)

| arm | graviton3 | graviton4 | zen5 |
|---|---|---|---|
| VP9 Slower hold 5 s + rearm | +5.3 % | +5.2 % | +4.0 % |
| AV1 Slower hold 5 s + rearm | +6.7 % | +6.6 % | +5.0 % |
| VP9 Medium every-frame 2nd ref | +7.8 % | +7.6 % | +6.1 % |
| VP9 Medium every + hold 5 s + rearm | +7.3 % | +6.9 % | +5.7 % |
| AV1 Medium every-frame 2nd ref | +14.1 % | +14.2 % | +10.2 % |
| AV1 Medium every + hold 5 s + rearm | +11.1 % | +11.3 % | +7.9 % |
| VP9 Slower hold 5 s + rearm + moving | +3.4 % | +3.4 % | +2.5 % |
| VP9 Slower hold 5 s + rearm + moving + engage | +2.6 % | +2.7 % | +2.1 % |
| AV1 Slower hold 5 s + rearm + moving | +3.9 % | +4.0 % | +3.1 % |
| AV1 Slower hold 5 s + rearm + moving + engage | +4.4 % | +4.4 % | +3.4 % |
| VP9 Medium every + hold 5 s + rearm + moving | +7.0 % | +6.6 % | +4.8 % |
| AV1 Medium every + hold 5 s + rearm + moving | +12.0 % | +11.8 % | +7.9 % |

The hold costs about +5 % on Slower (same search; more blocks find the held frame
competitive, so later trials run further; not broken down). Memory: none (the long-term
slot already exists for the second reference).

### Conformance with the hold forced on

Landing conformance, every shipped preset (layers, SVC, LTR, loss, refresh cases), both
reference decoders and ours: VP9 + AV1 456/456 for each of three parameter sets, HEVC +
H.264 74/74 x2, VVC 33/33 x2, AV2 36/36 x2. Long cases (400 frames, every-frame second
reference + hold 8.5 s + rearm, Medium and Slower, reach past 127): HEVC (HM, ffmpeg,
ours), H.264 (JM, ffmpeg, ours), VVC (VVdeC, ffmpeg, ours), AV2 (avmdec, dav2d, ours),
VP9 / AV1 (vpxdec / aomdec, ours) all equal to the reconstruction. `static_recovery`
runs the shipped presets only, where the hold is off.

## For the preset ladder (owner 2026-11-21: CPU points go on the ladder, Medium keeps its speed)

Nothing here is in a preset; every parameter is off by default. Long = CBR L3 600 f
(n 34), short = L3 150 f (n 108), CPU = graviton3 / graviton4 / zen5 cycles.

- VP9: Slower + `refs.second_hold=5 refs.second_hold_rearm=1 refs.second_hold_moving=1`:
  long -0.76 [-1.08, -0.24] (crowd -1.0, static -1.1, drone -2.1, pan +0.2), short +0.33
  [-0.33, +1.02], CPU +3.4 / +3.4 / +2.5 %. Medium + `structure.unified=0 refs.second=2`
  + the same three: long -1.14 [-1.39, -0.80], CPU +7.0 / +6.6 / +4.8 %; without moving
  train-checked: L3 -0.46, final check -1.12, +6.4 %.
- AV1: Slower + the three: long -0.83 [-1.34, -0.34] (crowd -2.0, static -1.1, pan -0.2),
  short -0.12 [-0.88, +0.66], CPU +3.9 / +4.0 / +3.1 %. Medium + every-frame second
  reference + hold 5 + rearm: L3 -0.64, final check -1.50 at +9.5 % (train PASS).
- VVC Slower hold 2 s + rearm: long -0.35 [-0.62, +0.04] (crowd -1.7, static +0.5); the
  255-frame reach has since landed, longer holds not measured.
- HEVC Slower hold 5 s + rearm: +0.29 [-0.06, +0.72] (neutral); AV2 Slower hold 2 s +
  rearm: +0.08 [-0.22, +0.58] (neutral); H.264 Medium every-frame + hold: +1.38 [+0.28,
  +2.14] worse (bodycam +5.7) - leave H.264 off.
- Not worth it: `refs.second_hold_min_share` (removes the gain with the loss),
  `refs.second_hold_engage` (a third of the long gain, no short-window fix), the hold
  without rearm (static +2..+3 in CBR).

## Side findings landed

- `5264a1ae4` VP9: a NEWMV difference past the coded range (±2048 samples) is priced
  infinite (was a panic path in `MvCosts`; a held reference's scaled seed reached it).
- `e1582d551` H.264: vectors stay within the level's range (Table A-1 MaxVmvR and the
  horizontal limit); the head build coded vertical vectors of -581..-664 samples at level
  3.1 in a forced case. `nanocodec stat --records` also for H.264.

## A motion-following hold (2026-11-21, branch `held-motion`): stopped at the bound

Owner idea: rather than only releasing the hold on a moving camera, add up the per-frame
global motion since the held frame was taken and seed the search into the held frame at
that offset, so that a slow pan or drift can still predict from the held background.

**Today's seeds (read from the code).** Into the second reference the engine seeds
`scaled_vector(block's primary vector, distance ratio)`, clamped by `within_picture`.
That is a constant-velocity extrapolation of the block's own one-frame vector, times up to
255 for a held frame. The cheap ranking (VP9 / AV1 `slow` in CBR) tries zero, the
codec's neighbour candidates and that seed, then refines them sub-pel only. The global
fit (`nc-analysis/global.rs`) is translation plus zoom. It is fitted by least squares to
the textured blocks of the 64x64 full-pel field, with 3 robust refits and at least 8
inliers. It costs 0.2-0.9 % of x86 and 0.1-0.5 % of Jetson time (ledger
`analysis-sparse-camera-motion-estimate`). `moving_camera` calls the camera moving when
an EMA (weight 0.25) of (|t| + |zoom| x w/2) per frame is at least 1 sample per frame.

**Bound (offline, the encoder's reconstruction).** Script:
`~/nanocodec-data/work/held-motion/scripts/held_motion_bound.py`, run on the build box.
Setup:
- Encode: VP9 `slow` CBR at min(0.04 bpp, 0.4 x source kbps), 300 frames, with
  `refs.second_hold_moving=0`.
- Held frame: the rearm hold, emulated from the reconstruction. An HQ frame is a frame
  0.15 dB finer than both its neighbours; the held frame is replaced by an HQ frame
  coded at least as well, or by one 5 s on.
- Blocks and shifts: 16x16 luma SAD of the source against the reconstruction. The
  per-frame camera shift is a phase correlation of the source (translation only).

Arms per block (± is an integer search around the seed):
- B1, the current best: the hold released (prev ±4, plus the last HQ frame ±3).
- K0, the hold kept with today's seeds: prev, plus the held frame at zero ±2, plus the
  held frame at the extrapolated seed ±2.
- KA: K0 plus the held frame at the **accumulated** shift ±2 (the idea).
- KO, the oracle: the held frame at the shift measured directly from the held frame to
  the current one.
- T3: three references (B1 plus the accumulated held frame), a bound only.

Means over the clips:

| class (n, camera px/f) | K0 vs B1 | KA vs B1 | KA - K0 | blocks the accumulated seed adds over today's | T3 vs B1 |
|---|---|---|---|---|---|
| pan (12, 1.5) | -0.65 % | -0.32 % | +0.33 pp | 0.85 % | +1.21 % |
| videocall slow-motion (4, 1.2) | -0.87 % | -0.61 % | +0.26 pp | 0.73 % | +0.59 % |
| bodycam (5, 14.5) | +4.49 % | +6.25 % | +1.76 pp | 2.35 % (oxford_street 6.97, knife_drawn_04 2.75, others 0.5-0.8) | +2.98 % |
| static (4) / crowd (5) / drone (3), controls | +0.48 / +1.06 / +3.52 % | - | - | - | +3.20 / +1.67 / +4.18 % |

(SAD saving, positive = less SAD than B1. On static, crowd and drone clips the hold is
not released today, so B1 is not their baseline there; on those clips the accumulated
offset is about 0 and the seeds agree, for example drone 3.52 = 3.52 %.)

Reading:
- **Pan and slow-motion video calls: under the 1 % bar.** The accumulated offset adds
  0.85 % and 0.73 % of blocks to today's seeds. Even with it, keeping the held frame
  still predicts worse than releasing it for the last HQ frame (-0.32 % and -0.61 % SAD).
  On those classes, 4.8 % and 3.6 % of blocks lose the last HQ frame, against 3.0 % and
  2.2 % that gain from the displaced held frame.
- Today's seeds (zero plus the constant-velocity extrapolation) already find most of it.
  The accumulated seed adds at most 0.41 pp on 10 of 12 pans, and +0.96 / +1.32 pp on the
  two BDD dashcams. The oracle shift does no better than the accumulated one: pan KO
  -0.75 % against -0.78 % for the accumulated plus the extrapolated seed, both without
  the zero candidate. So drift in the sum is not what limits it.
- By hold age, the moving classes lose more the longer the hold runs. Against B1, with
  prev plus the held frame at the accumulated and the extrapolated seeds (pan, bodycam
  and video call together): ages 0-29 +0.62 %, 30-59 -0.57 %, 60-99 -0.45 %,
  100-159 -1.13 %, 160+ -2.22 % SAD. So a release rule by displacement or overlap would
  keep the hold where it loses.
- Bodycam is the exception, but it is outside where the proxy works. The camera moves
  10-35 px per frame there, against short-term searches of ±3-4 samples around one
  translation per frame. The gain comes from two clips. The CBR long run had a single
  bodycam clip: hold + rearm -0.3, with the moving release 0.0.
- A third reference slot (T3) is where the displaced held frame pays: +1.2 % SAD on pan.
  That is a different idea, with a different cost: the ledger's
  `extra-references-beyond-the-second` row measured +15-20 % Jetson per extra reference.

**Not built.** This followed the brief's rule: stop when under about 1 % of blocks
benefit on the moving classes. No engine code and no parameter came of it; nothing was
measured in CBR. `refs.second_hold_moving=1` stays the rule on AV1 / VP9 `slow`.

**Signalling the offset.** AV1 (§5.9.24 `global_motion_params`, §7.10.2.1 GLOBALMV) and
AV2 can send a frame-level model per reference: TRANSLATION, ROTZOOM or AFFINE. A block
that predicts from the held frame at that offset would then code GLOBALMV with no vector
bits. VP9, H.264, HEVC and VVC have no such syntax: there the offset is an ordinary vector
difference against the neighbours' predictors. That would lower the cost of the coded
vector but not the prediction gain measured above, which is the limit.

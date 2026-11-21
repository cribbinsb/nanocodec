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
| H.264 | long-term frame (MMCO 6, list modification idc 2) | none in the syntax; engine age 256 / 8-bit `frame_num` IDR-index-0 rule | not yet: check the IDR index-0 release past a `frame_num` wrap |
| HEVC | short-term RPS entry (`long_term_ref_pics_present_flag` 0), 8-bit POC LSB | < 128 (§8.3.1 half range) | wider `log2_max_pic_order_cnt_lsb` (up to 16 bits) only with a hold, or real LT pictures |
| VVC | RPL entry, `POC_BITS` 8 | 126 (`MAX_LISTED_DISTANCE`) | wider POC LSB only with a hold |
| AV2 | slot with 8 order-hint bits | about 127 | more order-hint bits (the sequence header allows up to 16 here) |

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

## Side findings landed

- `5264a1ae4` VP9: a NEWMV difference past the coded range (±2048 samples) is priced
  infinite (was a panic path in `MvCosts`; a held reference's scaled seed reached it).
- `e1582d551` H.264: vectors stay within the level's range (Table A-1 MaxVmvR and the
  horizontal limit); the head build coded vertical vectors of -581..-664 samples at level
  3.1 in a forced case. `nanocodec stat --records` also for H.264.
